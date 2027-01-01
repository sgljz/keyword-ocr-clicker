//! PP-OCR 中文识别引擎（rec-only，ONNX Runtime 动态加载，单 exe 内嵌运行库与模型）。
//!
//! 链路：BGRA 截屏帧 → 亮像素行投影切出文字行带（不做整图文本检测）→ 二值/双线性缩放到高 48 →
//! 快路径模型（PP-OCRv6 rec tiny，内嵌字典）CTC 贪婪解码 → 归一化包含匹配；
//! 快路径未命中但「疑似形近 / 低置信度精确命中」时，再用复核模型（PP-OCRv4 rec）对同一帧复核。
//! 点击判定只看「归一化精确包含 + 平均置信度 ≥ CONF_THRESHOLD」，模糊距离只用来决定是否复核。

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;

use crate::keyword;

const ORT_DLL_NAME: &str = "onnxruntime.dll";
const TEMP_SUBDIR: &str = "KeywordClickerOcr";
const ASSET_ORT_DLL: &[u8] = include_bytes!("../assets/onnxruntime.dll");
const MODEL_FAST: &[u8] = include_bytes!("../assets/PP-OCRv6_rec_tiny.onnx");
const MODEL_VERIFY: &[u8] = include_bytes!("../assets/ch_PP-OCRv4_rec_infer.onnx");

/// 命中所需的最低平均字符置信度（快路径与复核路径一致）。
pub const CONF_THRESHOLD: f32 = 0.80;
/// 文字行带分割的「墨迹」亮度阈值（比初筛阈值 150 低，纳入抗锯齿/模糊后的字缘像素）。
pub const INK_THRESHOLD: u32 = 110;
const REC_HEIGHT: usize = 48;
const CROP_PAD: usize = 6;
const BAND_MIN_HEIGHT: usize = 8;
const BAND_MAX_GAP: usize = 1;
const MAX_BANDS: usize = 16;
const MAX_INPUT_W: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub struct Band {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

#[derive(Clone, Copy, Default)]
pub struct StageMs {
    pub prep: f64,
    pub infer: f64,
    pub decode: f64,
}

pub struct FrameOcr {
    /// 最终用于展示与判定的文本（复核过则为复核文本）。
    pub text: String,
    pub conf: f32,
    pub fast_text: String,
    pub fast_conf: f32,
    /// 是否走了复核引擎。
    pub escalated: bool,
    /// 是否命中（精确包含 + 置信度达标）。
    pub matched: bool,
    /// 快路径张量构造 / 推理 / 解码耗时（ms）。
    pub prep_ms: f64,
    pub infer_ms: f64,
    pub decode_ms: f64,
    /// 复核阶段合计耗时（ms），未复核为 0。
    pub verify_ms: f64,
    /// 整个识别调用墙钟耗时（ms）。
    pub total_ms: f64,
}

struct SubEngine {
    sess: Session,
    dict: Vec<String>,
}

impl SubEngine {
    fn new(env: &ort::environment::Environment, model: &[u8], threads: usize, label: &str) -> Result<Self, String> {
        let sess = Session::builder(env)
            .map_err(|e| format!("{}：会话构建失败 {}", label, e))?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(|e| format!("{}：优化级别设置失败 {}", label, e))?
            .with_intra_threads(threads)
            .map_err(|e| format!("{}：线程数设置失败 {}", label, e))?
            .commit_from_memory(model)
            .map_err(|e| format!("{}：模型加载失败 {}", label, e))?;
        let dict_raw = {
            let meta = sess.metadata().map_err(|e| format!("{}：模型元数据读取失败 {}", label, e))?;
            meta.custom("character")
                .ok_or_else(|| format!("{}：模型缺少内嵌字典 character", label))?
        };
        let dict: Vec<String> = dict_raw.split('\n').map(|s| s.to_string()).collect();
        if dict.len() < 100 {
            return Err(format!("{}：内嵌字典异常（仅 {} 项）", label, dict.len()));
        }
        Ok(Self { sess, dict })
    }

    /// 对一帧内的所有行带依次识别，返回（拼接文本，字符数加权平均置信度，分阶段耗时）。
    fn run_lines(&mut self, bgra: &[u8], w: usize, h: usize, bands: &[Band]) -> Result<(String, f32, StageMs), String> {
        let mut text = String::new();
        let mut conf_sum = 0f32;
        let mut conf_n = 0usize;
        let mut ms = StageMs::default();
        for band in bands {
            let t = Instant::now();
            let (data, nw) = build_input(bgra, w, h, band);
            ms.prep += t.elapsed().as_secs_f64() * 1000.0;
            if nw == 0 {
                continue;
            }
            let shape = [1usize, 3, REC_HEIGHT, nw];
            let tensor = Tensor::from_array((shape, data))
                .map_err(|e| format!("OCR 张量构造失败：{}", e))?;
            let t = Instant::now();
            let outputs = self.sess.run(ort::inputs![tensor])
                .map_err(|e| format!("OCR 推理失败：{}", e))?;
            ms.infer += t.elapsed().as_secs_f64() * 1000.0;
            let t = Instant::now();
            let (shape_ref, vals) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("OCR 输出解析失败：{}", e))?;
            let (line, conf, n) = decode_ctc(shape_ref, vals, &self.dict);
            ms.decode += t.elapsed().as_secs_f64() * 1000.0;
            if n > 0 {
                text.push_str(&line);
                text.push(' ');
                conf_sum += conf * n as f32;
                conf_n += n;
            }
        }
        let conf = if conf_n > 0 { conf_sum / conf_n as f32 } else { 0.0 };
        Ok((text.trim().to_string(), conf, ms))
    }
}

struct Engine {
    _env: ort::environment::Environment,
    fast: SubEngine,
    verify: SubEngine,
}

pub struct OcrBridge {
    engine: Option<Engine>,
    pub language: String,
}

impl OcrBridge {
    pub fn new() -> Self {
        Self { engine: None, language: String::new() }
    }

    pub fn is_ready(&self) -> bool {
        self.engine.is_some()
    }

    pub fn start(&mut self) -> Result<String, String> {
        if self.engine.is_some() {
            return Ok(self.language.clone());
        }
        let dll_path = extract_dll().map_err(|e| format!("OCR 运行库解包失败：{}", e))?;
        let env = ort::init_from(&dll_path)
            .map_err(|e| format!("OCR 运行库加载失败（{}）：{}", dll_path.display(), e))?
            .build()
            .map_err(|e| format!("OCR 运行环境初始化失败：{}", e))?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
        let fast = SubEngine::new(&env, MODEL_FAST, threads, "快路径 PP-OCRv6_tiny")?;
        let verify = SubEngine::new(&env, MODEL_VERIFY, threads, "复核 PP-OCRv4_rec")?;
        self.language = format!("PP-OCRv6-tiny 快路径 + PP-OCRv4 复核（{} 线程）", threads);
        self.engine = Some(Engine { _env: env, fast, verify });
        Ok(self.language.clone())
    }

    /// 识别一帧并做命中判定；必要时自动走复核引擎。
    pub fn recognize_checked(
        &mut self,
        bgra: &[u8],
        w: usize,
        h: usize,
        norm_keyword: &str,
    ) -> Result<FrameOcr, String> {
        if w == 0 || h == 0 || bgra.len() < w * h * 4 {
            return Err("OCR 调用异常：图像尺寸无效".to_string());
        }
        let wall = Instant::now();
        let eng = self.engine.as_mut().ok_or_else(|| "OCR 服务未启动".to_string())?;
        let bands = segment_bands(bgra, w, h);
        if bands.is_empty() {
            return Ok(FrameOcr {
                text: String::new(), conf: 0.0,
                fast_text: String::new(), fast_conf: 0.0,
                escalated: false, matched: false,
                prep_ms: 0.0, infer_ms: 0.0, decode_ms: 0.0, verify_ms: 0.0,
                total_ms: wall.elapsed().as_secs_f64() * 1000.0,
            });
        }
        let (fast_text, fast_conf, ft) = eng.fast.run_lines(bgra, w, h, &bands)?;
        let exact_fast = keyword::contains_normalized(&fast_text, norm_keyword);
        let matched_fast = exact_fast && fast_conf >= CONF_THRESHOLD;

        let mut out = FrameOcr {
            text: fast_text.clone(), conf: fast_conf,
            fast_text: fast_text.clone(), fast_conf,
            escalated: false, matched: matched_fast,
            prep_ms: ft.prep, infer_ms: ft.infer, decode_ms: ft.decode, verify_ms: 0.0,
            total_ms: 0.0,
        };
        if !matched_fast && !norm_keyword.is_empty()
            && (exact_fast || keyword::is_near_miss(&fast_text, norm_keyword))
        {
            // 复核：低置信度的精确命中，或与关键字高度形近（疑似误识）的文本。
            let tv = Instant::now();
            let (text2, conf2, _t2) = eng.verify.run_lines(bgra, w, h, &bands)?;
            out.verify_ms = tv.elapsed().as_secs_f64() * 1000.0;
            out.escalated = true;
            out.text = text2;
            out.conf = conf2;
            out.matched = keyword::contains_normalized(&out.text, norm_keyword)
                && conf2 >= CONF_THRESHOLD;
        }
        out.total_ms = wall.elapsed().as_secs_f64() * 1000.0;
        Ok(out)
    }

    pub fn stop(&mut self) {
        self.engine = None;
        self.language.clear();
    }
}

impl Default for OcrBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for OcrBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn extract_dll() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(TEMP_SUBDIR);
    fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败：{}", e))?;
    let path = dir.join(ORT_DLL_NAME);
    let ok = fs::metadata(&path).map(|m| m.len() as usize == ASSET_ORT_DLL.len()).unwrap_or(false);
    if ok {
        return Ok(path);
    }
    let tmp = dir.join(format!("{}.{}.tmp", ORT_DLL_NAME, std::process::id()));
    fs::write(&tmp, ASSET_ORT_DLL).map_err(|e| format!("写入临时文件失败：{}", e))?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
        let ok = fs::metadata(&path).map(|m| m.len() as usize == ASSET_ORT_DLL.len()).unwrap_or(false);
        if !ok {
            return Err("写入运行库失败（同名文件被占用或权限不足）".to_string());
        }
    }
    Ok(path)
}

/// 亮像素行投影切分文字行带：逐行统计墨迹像素数与 x 范围，按行分组并加裁剪边距。
pub fn segment_bands(bgra: &[u8], w: usize, h: usize) -> Vec<Band> {
    if w == 0 || h == 0 || bgra.len() < w * h * 4 {
        return Vec::new();
    }
    let mut row_cnt = vec![0u32; h];
    let mut row_min = vec![u32::MAX; h];
    let mut row_max = vec![0u32; h];
    for y in 0..h {
        let base = y * w * 4;
        let mut cnt = 0u32;
        let mut mn = u32::MAX;
        let mut mx = 0u32;
        for x in 0..w {
            let p = base + x * 4;
            let b = bgra[p] as u32;
            let g = bgra[p + 1] as u32;
            let r = bgra[p + 2] as u32;
            let lum = (r * 77 + g * 150 + b * 29) >> 8;
            if lum >= INK_THRESHOLD {
                cnt += 1;
                if mn == u32::MAX {
                    mn = x as u32;
                }
                mx = x as u32;
            }
        }
        row_cnt[y] = cnt;
        row_min[y] = mn;
        row_max[y] = mx;
    }
    let mut bands = Vec::new();
    let mut y = 0usize;
    while y < h && bands.len() < MAX_BANDS {
        if row_cnt[y] == 0 {
            y += 1;
            continue;
        }
        let y0 = y;
        let mut y1 = y;
        let mut gap = 0usize;
        let mut yy = y + 1;
        while yy < h {
            if row_cnt[yy] > 0 {
                y1 = yy;
                gap = 0;
            } else {
                gap += 1;
                if gap > BAND_MAX_GAP {
                    break;
                }
            }
            yy += 1;
        }
        if y1 + 1 - y0 >= BAND_MIN_HEIGHT {
            let mut l = u32::MAX;
            let mut r = 0u32;
            for row in y0..=y1 {
                if row_cnt[row] > 0 {
                    l = l.min(row_min[row]);
                    r = r.max(row_max[row]);
                }
            }
            if l != u32::MAX && r + 1 - l >= 4 {
                let x0 = (l as usize).saturating_sub(CROP_PAD);
                let x1 = (r as usize + 1 + CROP_PAD).min(w);
                let by0 = y0.saturating_sub(CROP_PAD);
                let by1 = (y1 + 1 + CROP_PAD).min(h);
                bands.push(Band { x0, y0: by0, x1, y1: by1 });
            }
        }
        y = yy;
    }
    bands
}

/// 行带裁剪 → 双线性缩放到高 48 → BGR 三通道归一化 [-1,1] 的 NCHW 输入。
fn build_input(bgra: &[u8], w: usize, h: usize, b: &Band) -> (Vec<f32>, usize) {
    let cw = b.x1.saturating_sub(b.x0);
    let ch = b.y1.saturating_sub(b.y0);
    if cw < 2 || ch < 2 || b.x1 > w || b.y1 > h {
        return (Vec::new(), 0);
    }
    let nw = (((REC_HEIGHT as f64) * cw as f64 / ch as f64).ceil() as usize).clamp(1, MAX_INPUT_W);
    let plane = REC_HEIGHT * nw;
    let mut data = vec![0f32; 3 * plane];
    let scale_x = cw as f32 / nw as f32;
    let scale_y = ch as f32 / REC_HEIGHT as f32;

    let mut xs0 = vec![0usize; nw];
    let mut xs1 = vec![0usize; nw];
    let mut xf = vec![0f32; nw];
    for dx in 0..nw {
        let f = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (cw - 1) as f32);
        let i0 = f.floor() as usize;
        let i0 = i0.min(cw - 1);
        xs0[dx] = i0;
        xs1[dx] = (i0 + 1).min(cw - 1);
        xf[dx] = f - i0 as f32;
    }
    let inv = 1.0f32 / 127.5f32;
    for dy in 0..REC_HEIGHT {
        let f = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (ch - 1) as f32);
        let j0 = (f.floor() as usize).min(ch - 1);
        let j1 = (j0 + 1).min(ch - 1);
        let yf = f - j0 as f32;
        let row0 = (b.y0 + j0) * w;
        let row1 = (b.y0 + j1) * w;
        let out_base = dy * nw;
        for dx in 0..nw {
            let x0 = b.x0 + xs0[dx];
            let x1 = b.x0 + xs1[dx];
            let tx = xf[dx];
            let w00 = (1.0 - tx) * (1.0 - yf);
            let w10 = tx * (1.0 - yf);
            let w01 = (1.0 - tx) * yf;
            let w11 = tx * yf;
            let p00 = (row0 + x0) * 4;
            let p10 = (row0 + x1) * 4;
            let p01 = (row1 + x0) * 4;
            let p11 = (row1 + x1) * 4;
            let idx = out_base + dx;
            for c in 0..3 {
                let v = bgra[p00 + c] as f32 * w00
                    + bgra[p10 + c] as f32 * w10
                    + bgra[p01 + c] as f32 * w01
                    + bgra[p11 + c] as f32 * w11;
                data[c * plane + idx] = v * inv - 1.0;
            }
        }
    }
    (data, nw)
}

/// CTC 贪婪解码：blank=0，字典从 1 起，超界索引视为空格。
fn decode_ctc(shape: &[i64], vals: &[f32], dict: &[String]) -> (String, f32, usize) {
    if shape.len() < 3 {
        return (String::new(), 0.0, 0);
    }
    let t_len = shape[1] as usize;
    let classes = shape[2] as usize;
    if classes == 0 || t_len == 0 || vals.len() < t_len * classes {
        return (String::new(), 0.0, 0);
    }
    let mut out = String::new();
    let mut sum = 0f32;
    let mut cnt = 0usize;
    let mut prev = usize::MAX;
    for t in 0..t_len {
        let row = &vals[t * classes..(t + 1) * classes];
        let mut bi = 0usize;
        let mut bv = f32::MIN;
        for (i, &v) in row.iter().enumerate() {
            if v > bv {
                bv = v;
                bi = i;
            }
        }
        if bi != 0 && bi != prev {
            if bi - 1 < dict.len() {
                out.push_str(&dict[bi - 1]);
            } else {
                out.push(' ');
            }
            sum += bv;
            cnt += 1;
        }
        prev = bi;
    }
    let conf = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
    (out, conf, cnt)
}
