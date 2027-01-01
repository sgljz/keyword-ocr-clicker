use std::cell::UnsafeCell;
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::Region;
use crate::keyword;
use crate::listen::{self, FrameTrace, ListenHooks, ListenOutcome, ListenParams, Notifier, TraceLog, UiSnapshot};
use crate::ocr::{self, OcrBridge};
use crate::ocr_win::WinOcrBridge;
use crate::screen::{self, FrameSource, MemoryCanvas, ScreenCapture};
use crate::win32::*;

const KEYWORD_TEXT: &str = "攻防排队即将开始";
const COLORS: [(u8, u8, u8); 4] = [(240, 238, 10), (255, 255, 255), (120, 255, 120), (255, 160, 40)];
const BGS: [(u8, u8, u8); 3] = [(28, 32, 26), (60, 40, 20), (10, 10, 14)];
const TEXTS: [&str; 3] = [
    "系统公告：攻防排队即将开始，请侠士速速前往指定地点排队！",
    "【系统】攻防排队即将开始",
    "※ [12:00:01] 攻防排队即将开始，为公平起见，请侠士速速重新排队。",
];
const NEGS: [&str; 8] = [
    "系统公告：攻防活动即将开始，请侠士积极参加。",
    "※ [12:00:01] 今日维护已完成，祝侠士游戏愉快。",
    "【系统】攻防排队已经结束",
    "帮会频道：晚上八点集合打攻防，记得上线",
    "世界频道：出[五行石]盒子，大量便宜出",
    "【系统】您的好友已上线",
    "门派频道：有人一起打本吗",
    "系统公告：排队即将结束，请未进入的侠士抓紧时间",
];

struct FrameImg {
    w: usize,
    h: usize,
    bgra: Vec<u8>,
}

struct Sample {
    bgra: Vec<u8>,
    w: usize,
    h: usize,
    is_pos: bool,
    truth: String,
    tag: String,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((p * sorted.len() as f64).ceil() as usize).saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn stats_line(v: &[f64]) -> String {
    if v.is_empty() {
        return "n=0".to_string();
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    format!(
        "n={} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms",
        v.len(), percentile(&s, 0.50), percentile(&s, 0.95), percentile(&s, 0.99), s[s.len() - 1]
    )
}

fn edit_distance_chars(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn cer(pred: &str, truth: &str) -> f64 {
    let p = keyword::normalize(pred);
    let t = keyword::normalize(truth);
    if t.is_empty() {
        return 0.0;
    }
    edit_distance_chars(&p, &t) as f64 / t.chars().count() as f64
}

fn fill_frame(w: i32, h: i32, bg: (u8, u8, u8)) -> FrameImg {
    let canvas = MemoryCanvas::new(w, h).expect("canvas");
    unsafe {
        let brush = CreateSolidBrush(rgb(bg.0, bg.1, bg.2));
        FillRect(canvas.dc(), &make_rect(0, 0, w, h), brush);
        DeleteObject(brush);
    }
    let (cw, ch) = canvas.size();
    FrameImg { w: cw, h: ch, bgra: canvas.bgra().to_vec() }
}

fn render_text(
    lines: &[&str], face: &str, weight: i32, px: i32,
    fg: (u8, u8, u8), bg: (u8, u8, u8), img_w: i32,
) -> FrameImg {
    let pitch = ((px as f32) * 1.45).round() as i32;
    let img_h = pitch * lines.len() as i32 + 20;
    let canvas = MemoryCanvas::new(img_w, img_h).expect("canvas");
    unsafe {
        let brush = CreateSolidBrush(rgb(bg.0, bg.1, bg.2));
        FillRect(canvas.dc(), &make_rect(0, 0, img_w, img_h), brush);
        DeleteObject(brush);
        SetBkMode(canvas.dc(), OPAQUE);
        SetBkColor(canvas.dc(), rgb(bg.0, bg.1, bg.2));
        SetTextColor(canvas.dc(), rgb(fg.0, fg.1, fg.2));
        let face_w = wide(face);
        let font = CreateFontW(
            -px, 0, 0, 0, weight, 0, 0, 0,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY, DEFAULT_PITCH_FF_DONTCARE, face_w.as_ptr(),
        );
        let old = SelectObject(canvas.dc(), font);
        for (i, line) in lines.iter().enumerate() {
            let ws = wide(line);
            let mut rc = make_rect(14, 8 + i as i32 * pitch, img_w - 6, 8 + i as i32 * pitch + pitch);
            DrawTextW(canvas.dc(), ws.as_ptr(), -1, &mut rc, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
        }
        SelectObject(canvas.dc(), old);
        DeleteObject(font);
    }
    let (cw, ch) = canvas.size();
    FrameImg { w: cw, h: ch, bgra: canvas.bgra().to_vec() }
}

fn scale_frame(bgra: &[u8], w: usize, h: usize, f: f64) -> FrameImg {
    let nw = ((w as f64) * f).round() as usize;
    let nh = ((h as f64) * f).round() as usize;
    match screen::resize_bgra(bgra, w, h, nw, nh) {
        Some(v) => FrameImg { w: nw, h: nh, bgra: v },
        None => FrameImg { w, h, bgra: bgra.to_vec() },
    }
}

fn blur3(bgra: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut tmp = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            for c in 0..3 {
                let v = bgra[(y * w + xm) * 4 + c] as u32
                    + 2 * bgra[(y * w + x) * 4 + c] as u32
                    + bgra[(y * w + xp) * 4 + c] as u32;
                tmp[(y * w + x) * 4 + c] = ((v + 2) >> 2) as u8;
            }
        }
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            for c in 0..3 {
                let v = tmp[(ym * w + x) * 4 + c] as u32
                    + 2 * tmp[(y * w + x) * 4 + c] as u32
                    + tmp[(yp * w + x) * 4 + c] as u32;
                out[(y * w + x) * 4 + c] = ((v + 2) >> 2) as u8;
            }
            out[(y * w + x) * 4 + 3] = 255;
        }
    }
    out
}

fn add_noise(bgra: &[u8], seed: u64, sigma: f32) -> Vec<u8> {
    let mut out = bgra.to_vec();
    let mut s = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    let rnd = |s: &mut u64| -> f32 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        (*s >> 11) as f32 / (1u64 << 53) as f32
    };
    for px in out.chunks_exact_mut(4) {
        let n = (rnd(&mut s) + rnd(&mut s) + rnd(&mut s) + rnd(&mut s) - 2.0) * sigma * 1.73;
        for c in 0..3 {
            px[c] = (px[c] as f32 + n).clamp(0.0, 255.0) as u8;
        }
        px[3] = 255;
    }
    out
}

fn build_dataset() -> Vec<Sample> {
    let mut out = Vec::new();
    let fonts = [
        ("Microsoft YaHei", FW_BOLD),
        ("Microsoft YaHei", FW_NORMAL),
        ("SimHei", FW_NORMAL),
        ("SimSun", FW_NORMAL),
    ];
    let sizes = [18usize, 22, 26, 30];
    for (fi, (face, weight)) in fonts.iter().enumerate() {
        for (si, &size) in sizes.iter().enumerate() {
            for ti in 0..3usize {
                let fg = COLORS[(fi + si + ti) % 4];
                let bg = BGS[(fi * 2 + si + ti) % 3];
                let img_w = (size * TEXTS[ti].chars().count() + 60) as i32;
                let img = render_text(&[TEXTS[ti]], face, *weight, size as i32, fg, bg, img_w);
                let push = |out: &mut Vec<Sample>, bgra: Vec<u8>, w: usize, h: usize, tag: &str| {
                    out.push(Sample {
                        bgra, w, h, is_pos: true,
                        truth: TEXTS[ti].to_string(),
                        tag: format!("{}/{:?}/{}", face, weight, tag),
                    });
                };
                match ti {
                    0 => {
                        push(&mut out, img.bgra.clone(), img.w, img.h, &format!("{size}/plain"));
                        let noisy = add_noise(&img.bgra, 1000 + (fi * 16 + si * 4 + ti) as u64, 6.0);
                        push(&mut out, noisy, img.w, img.h, &format!("{size}/noise"));
                    }
                    1 => {
                        let s = scale_frame(&img.bgra, img.w, img.h, 1.25);
                        push(&mut out, s.bgra, s.w, s.h, &format!("{size}/scale125"));
                    }
                    _ => {
                        let blurred = blur3(&img.bgra, img.w, img.h);
                        push(&mut out, blurred, img.w, img.h, &format!("{size}/blur"));
                    }
                }
            }
        }
    }
    // 换行（多行）正样本：关键字跨行拼接后命中
    for (fi, (face, weight)) in fonts.iter().enumerate() {
        let lines = ["系统公告：攻防排队", "即将开始，请侠士速速", "前往指定地点排队！"];
        let img = render_text(&lines, face, *weight, 22, COLORS[fi % 4], BGS[fi % 3], 320);
        out.push(Sample {
            bgra: img.bgra, w: img.w, h: img.h, is_pos: true,
            truth: lines.concat(),
            tag: format!("{face}/{:?}/22/wrap3", weight),
        });
    }
    // 边界字号
    for (face, weight, size) in [
        ("Microsoft YaHei", FW_BOLD, 16i32),
        ("Microsoft YaHei", FW_BOLD, 34),
        ("SimHei", FW_NORMAL, 16),
        ("SimSun", FW_NORMAL, 34),
    ] {
        let img_w = size * TEXTS[0].chars().count() as i32 + 60;
        let img = render_text(&[TEXTS[0]], face, weight, size, COLORS[0], BGS[0], img_w);
        out.push(Sample {
            bgra: img.bgra, w: img.w, h: img.h, is_pos: true,
            truth: TEXTS[0].to_string(), tag: format!("{face}/{weight}/{size}/edge"),
        });
    }
    // 负样本：无关文本（含形近短语但不含关键字）+ 空框
    for (fi, (face, weight, size)) in [
        ("Microsoft YaHei", FW_NORMAL, 22i32),
        ("SimHei", FW_NORMAL, 20),
    ].iter().enumerate() {
        for (ni, neg) in NEGS.iter().enumerate() {
            let fg = COLORS[(ni + fi) % 4];
            let bg = BGS[(ni + fi) % 3];
            let img_w = size * neg.chars().count() as i32 + 60;
            let img = render_text(&[neg], face, *weight, *size, fg, bg, img_w);
            out.push(Sample {
                bgra: img.bgra.clone(), w: img.w, h: img.h, is_pos: false,
                truth: String::new(), tag: format!("neg/{face}/{size}/{ni}/plain"),
            });
            let blurred = blur3(&img.bgra, img.w, img.h);
            out.push(Sample {
                bgra: blurred, w: img.w, h: img.h, is_pos: false,
                truth: String::new(), tag: format!("neg/{face}/{size}/{ni}/blur"),
            });
        }
    }
    let blank = fill_frame(520, 120, BGS[0]);
    out.push(Sample { bgra: blank.bgra, w: blank.w, h: blank.h, is_pos: false, truth: String::new(), tag: "neg/blank".into() });
    out
}

/// 合成帧源：--e2e 用它驱动真实监听流水线（初筛线程 + OCR 线程）。
struct TestScreen {
    w: usize,
    h: usize,
    cur: UnsafeCell<Vec<u8>>,
}

unsafe impl Send for TestScreen {}
// e2e 主线程切换帧、监听线程只读；切帧发生在识别完成且监听线程回到轮询的间隙之外时允许短暂读到旧帧，
// 对延迟基准无影响（测试在切换后等待点击）。
unsafe impl Sync for TestScreen {}

impl TestScreen {
    fn new(w: usize, h: usize, bgra: Vec<u8>) -> Self {
        Self { w, h, cur: UnsafeCell::new(bgra) }
    }
    fn set(&self, bgra: Vec<u8>) {
        unsafe { *self.cur.get() = bgra; }
    }
}

struct SharedSource(Arc<TestScreen>);

impl FrameSource for SharedSource {
    fn grab(&self, _x: i32, _y: i32) -> bool { true }
    fn bgra(&self) -> &[u8] { unsafe { &*self.0.cur.get() } }
    fn w(&self) -> usize { self.0.w }
    fn h(&self) -> usize { self.0.h }
}

pub fn run() -> i32 {
    let mut sb = format!("=== {} 自检 ===\r\n", crate::ui::APP_NAME);
    let mut fails = 0usize;
    let mut check = |cond: bool, what: &str, sb: &mut String| {
        sb.push_str(&format!("  [{}] {}\r\n", if cond { "PASS" } else { "FAIL" }, what));
        if !cond {
            fails += 1;
        }
    };

    // ------------------------------------------------------------------ [1]
    sb.push_str("[1] 关键字匹配（忽略空格/标点）与疑似形近判定\r\n");
    check(keyword::contains("攻 防 排 队 即 将 开 始 ！", KEYWORD_TEXT),
        "空格分隔的 OCR 文本命中「攻防排队即将开始」", &mut sb);
    check(keyword::contains("※ [01：24：03] 大 富 大 贵 之 人 ！", "大富大贵"),
        "含时间/图标文本命中「大富大贵」", &mut sb);
    check(!keyword::contains("今 天 你 找 到 喜 欢 的 才 子 了 么 ？", "大富大贵"),
        "无关文本不命中", &mut sb);
    check(keyword::normalize("Abc，123！攻防") == "abc123攻防",
        "Normalize 去标点/小写", &mut sb);
    let nkw = keyword::normalize(KEYWORD_TEXT);
    check(keyword::is_near_miss("系统公告：攻防排邦队即将开始", &nkw),
        "误识「排邦队」判为疑似命中（触发复核而非直接点击）", &mut sb);
    check(!keyword::is_near_miss("系统公告：攻防活动即将开始", &nkw),
        "「攻防活动即将开始」不判为疑似命中（不触发复核）", &mut sb);
    check(!keyword::is_near_miss("系统公告：排队即将结束", &nkw),
        "「排队即将结束」不判为疑似命中", &mut sb);
    check(keyword::min_window_distance("攻防排邦队即将开始", &nkw) == 1,
        "「攻防排邦队即将开始」最小滑窗编辑距离 = 1", &mut sb);

    // ------------------------------------------------------------------ [2]
    sb.push_str("[2] 文字行带切分（亮像素行投影）\r\n");
    let blank = fill_frame(600, 140, BGS[0]);
    check(ocr::segment_bands(&blank.bgra, blank.w, blank.h).is_empty(),
        "空背景不产生文字行带", &mut sb);
    let one = render_text(&[TEXTS[2]], "Microsoft YaHei", FW_BOLD, 24, COLORS[0], BGS[0], 760);
    let b1 = ocr::segment_bands(&one.bgra, one.w, one.h);
    check(b1.len() == 1, &format!("单行公告切出 1 条行带（实际 {}）", b1.len()), &mut sb);
    if let Some(b) = b1.first() {
        check(b.x1 - b.x0 > 600 && b.y1 - b.y0 >= 28,
            &format!("行带覆盖整行文字（{}×{}）", b.x1 - b.x0, b.y1 - b.y0), &mut sb);
    }
    let wrap = render_text(&["系统公告：攻防排队", "即将开始，请侠士速速", "前往指定地点排队！"],
        "Microsoft YaHei", FW_BOLD, 22, COLORS[0], BGS[0], 320);
    let bw = ocr::segment_bands(&wrap.bgra, wrap.w, wrap.h);
    check(bw.len() == 3, &format!("三行换行公告切出 3 条行带（实际 {}）", bw.len()), &mut sb);
    // 墨迹阈值 110 能覆盖模糊后的小字边缘（阈值 150 会截掉末字）
    let dim_font = render_text(&["【系统】攻防排队即将开始"], "SimHei", FW_NORMAL, 16,
        (255, 160, 40), (10, 10, 14), 16 * 12 + 60);
    let dim_blur = blur3(&dim_font.bgra, dim_font.w, dim_font.h);
    let bd = ocr::segment_bands(&dim_blur, dim_font.w, dim_font.h);
    check(bd.len() == 1 && bd[0].x1 >= 195,
        &format!("低阈值行带覆盖模糊后小字右缘（x1={}）", bd.first().map(|b| b.x1).unwrap_or(0)), &mut sb);

    // ------------------------------------------------------------------ [3]
    sb.push_str("[3] OCR 引擎初始化（内嵌 ONNX Runtime + PP-OCR 模型）\r\n");
    let mut ocr = OcrBridge::new();
    let t_init = Instant::now();
    match ocr.start() {
        Ok(lang) => {
            sb.push_str(&format!("  引擎：{}；初始化 {:.0} ms\r\n", lang, t_init.elapsed().as_secs_f64() * 1000.0));
            check(true, "OCR 引擎启动成功", &mut sb);
        }
        Err(e) => {
            check(false, &format!("OCR 引擎启动失败：{}", e), &mut sb);
            sb.push_str(&format!("\r\nE2E: FAIL x{}\r\n", fails));
            println!("{}", sb);
            write_log(&sb);
            return 1;
        }
    }

    // ------------------------------------------------------------------ [4]
    sb.push_str("[4] 合成基准集：识别准确率（含缩放/模糊/噪声/换行/边界字号）\r\n");
    let dataset = build_dataset();
    let pos_n = dataset.iter().filter(|s| s.is_pos).count();
    let neg_n = dataset.iter().filter(|s| !s.is_pos).count();
    let mut hit_final = 0usize;
    let mut hit_fast = 0usize;
    let mut escalated_pos = 0usize;
    let mut false_trig = 0usize;
    let mut false_tags: Vec<String> = Vec::new();
    let mut cer_sum = 0.0f64;
    let mut cer_max = 0.0f64;
    let mut conf_sum = 0.0f64;
    let mut ocr_total_ms: Vec<f64> = Vec::new();
    let mut prep_ms: Vec<f64> = Vec::new();
    let mut infer_ms: Vec<f64> = Vec::new();
    let mut decode_ms: Vec<f64> = Vec::new();
    let mut verify_ms: Vec<f64> = Vec::new();
    let mut miss_tags: Vec<String> = Vec::new();
    for s in &dataset {
        let r = match ocr.recognize_checked(&s.bgra, s.w, s.h, &nkw) {
            Ok(r) => r,
            Err(e) => {
                check(false, &format!("识别失败（{}）：{}", s.tag, e), &mut sb);
                continue;
            }
        };
        ocr_total_ms.push(r.total_ms);
        prep_ms.push(r.prep_ms);
        infer_ms.push(r.infer_ms);
        decode_ms.push(r.decode_ms);
        verify_ms.push(r.verify_ms);
        if s.is_pos {
            if r.matched {
                hit_final += 1;
            } else {
                miss_tags.push(format!("{} text=[{}] conf={:.2}", s.tag, r.text, r.conf));
            }
            if keyword::contains_normalized(&r.fast_text, &nkw) && r.fast_conf >= ocr::CONF_THRESHOLD {
                hit_fast += 1;
            }
            if r.escalated {
                escalated_pos += 1;
            }
            let c = cer(&r.text, &s.truth);
            cer_sum += c;
            if c > cer_max {
                cer_max = c;
            }
            conf_sum += r.conf as f64;
        } else if r.matched {
            false_trig += 1;
            false_tags.push(s.tag.clone());
        }
    }
    let recall_final = hit_final as f64 / pos_n as f64;
    let recall_fast = hit_fast as f64 / pos_n as f64;
    let cer_mean = cer_sum / pos_n as f64;
    let conf_mean = conf_sum / pos_n as f64;
    sb.push_str(&format!("  正样本 {} 张 / 负样本 {} 张\r\n", pos_n, neg_n));
    sb.push_str(&format!(
        "  关键字召回：最终 {}/{}={:.1}%（快路径单引擎 {}/{}={:.1}%，复核触发 {} 次）\r\n",
        hit_final, pos_n, recall_final * 100.0, hit_fast, pos_n, recall_fast * 100.0, escalated_pos
    ));
    sb.push_str(&format!("  误触（负样本命中）：{}/{}\r\n", false_trig, neg_n));
    sb.push_str(&format!(
        "  字符错误率 CER：均值 {:.2}% 最大 {:.1}%；平均置信度 {:.3}（阈值 {:.2}）\r\n",
        cer_mean * 100.0, cer_max * 100.0, conf_mean, ocr::CONF_THRESHOLD
    ));
    let mut sorted_total = ocr_total_ms.clone();
    sorted_total.sort_by(|a, b| a.partial_cmp(b).unwrap());
    sb.push_str(&format!("  OCR 单帧耗时：{}\r\n", stats_line(&ocr_total_ms)));
    sb.push_str(&format!("    prep {} ｜ infer {} ｜ decode {} ｜ verify {}\r\n",
        stats_line(&prep_ms), stats_line(&infer_ms), stats_line(&decode_ms), stats_line(&verify_ms)));
    for t in miss_tags.iter().take(6) {
        sb.push_str(&format!("  漏检：{}\r\n", t));
    }
    for t in false_tags.iter().take(6) {
        sb.push_str(&format!("  误触样本：{}\r\n", t));
    }
    check(false_trig == 0, "负样本零误触（不含关键字的文本一律不点击）", &mut sb);
    check(recall_final >= 0.95, &format!("关键字召回率 ≥ 95%（实测 {:.1}%）", recall_final * 100.0), &mut sb);

    // ------------------------------------------------------------------ [5]
    sb.push_str("[5] 基线对照：旧版 Windows.Media.Ocr（同一合成基准集）\r\n");
    let mut win = WinOcrBridge::new();
    let mut win_recall: Option<f64> = None;
    match win.start() {
        Ok(lang) => {
            sb.push_str(&format!("  Windows OCR 语言：{}\r\n", lang));
            let mut wh = 0usize;
            let mut wn = 0usize;
            let mut wms: Vec<f64> = Vec::new();
            for s in dataset.iter().filter(|s| s.is_pos) {
                if let Ok((text, ms)) = win.recognize(&s.bgra, s.w, s.h) {
                    wn += 1;
                    wms.push(ms as f64);
                    if keyword::contains_normalized(&text, &nkw) {
                        wh += 1;
                    }
                }
            }
            let wr = if wn > 0 { wh as f64 / wn as f64 } else { 0.0 };
            win_recall = Some(wr);
            sb.push_str(&format!("  关键字召回：{}/{}={:.1}%\r\n", wh, wn, wr * 100.0));
            sb.push_str(&format!("  OCR 单帧耗时（旧链路含 2x 放大/写缓冲）：{}\r\n", stats_line(&wms)));
            check(recall_final + 1e-9 >= wr,
                &format!("新引擎召回率（{:.1}%）不低于 Windows OCR 基线（{:.1}%）", recall_final * 100.0, wr * 100.0), &mut sb);
        }
        Err(e) => {
            sb.push_str(&format!("  Windows OCR 基线不可用：{}（跳过对照）\r\n", e));
        }
    }
    drop(win);

    // ------------------------------------------------------------------ [6]
    sb.push_str("[6] 端到端延迟：合成公告帧 → 初筛 → OCR → 匹配 → 点击注入（真实监听流水线）\r\n");
    let sig_text = "系统公告：攻防排队即将开始，请侠士速速前往指定地点排队！";
    let ann = render_text(&[sig_text], "Microsoft YaHei", FW_BOLD, 24, COLORS[0], BGS[0], 660);
    let blank_frame = fill_frame(ann.w as i32, ann.h as i32, BGS[0]);
    let ocr_shared = Arc::new(Mutex::new(ocr));
    let warmup = 1usize;
    let trials = 16usize;
    let mut e2e_ms: Vec<f64> = Vec::new();
    let mut clicked_ok = 0usize;
    let mut stage_trace: Vec<FrameTrace> = Vec::new();
    let mut trigger_ok = 0usize;
    for t in 0..(warmup + trials) {
        let test_screen = Arc::new(TestScreen::new(ann.w, ann.h, blank_frame.bgra.clone()));
        let running = Arc::new(AtomicBool::new(true));
        let ui = Arc::new(Mutex::new(UiSnapshot::default()));
        let (log_tx, _log_rx) = mpsc::channel::<String>();
        let notifier = Notifier::new(log_tx, ptr::null_mut());
        let trace: TraceLog = Arc::new(Mutex::new(Vec::new()));
        let (click_tx, click_rx) = mpsc::channel::<Instant>();
        let click_slot = Arc::new(Mutex::new(None::<Instant>));
        let cs2 = Arc::clone(&click_slot);
        let hooks = ListenHooks {
            preposition: Box::new(|_, _| {}),
            click: Box::new(move || {
                let now = Instant::now();
                *cs2.lock().unwrap() = Some(now);
                let _ = click_tx.send(now);
            }),
            trace: Some(Arc::clone(&trace)),
        };
        let params = ListenParams {
            rect: Region { x: 0, y: 0, w: ann.w as i32, h: ann.h as i32 },
            norm_keyword: nkw.clone(),
            click_x: 0, click_y: 0, count: 1, interval_ms: 20,
            ocr: Arc::clone(&ocr_shared),
            hooks,
        };
        let source = SharedSource(Arc::clone(&test_screen));
        let running2 = Arc::clone(&running);
        let handle = std::thread::spawn(move || {
            listen::run_listen_with_source(params, running2, ui, notifier, Box::new(source))
        });
        std::thread::sleep(Duration::from_millis(12));
        let t_present = Instant::now();
        test_screen.set(ann.bgra.clone());
        let clicked = click_rx.recv_timeout(Duration::from_secs(2));
        let outcome = handle.join();
        if let Ok(t_click) = clicked {
            clicked_ok += 1;
            if t >= warmup {
                e2e_ms.push((t_click - t_present).as_secs_f64() * 1000.0);
            }
        }
        if matches!(outcome, Ok(ListenOutcome::Triggered)) {
            trigger_ok += 1;
        }
        if t == warmup {
            stage_trace = trace.lock().unwrap().clone();
        }
    }
    let e2e_p95 = {
        let mut s = e2e_ms.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        percentile(&s, 0.95)
    };
    sb.push_str(&format!("  端到端（帧点亮 → 点击注入）：{}\r\n", stats_line(&e2e_ms)));
    sb.push_str(&format!("  触发成功 {}/{} 次（含 1 次预热）\r\n", trigger_ok, warmup + trials));
    for tr in stage_trace.iter().filter(|t| t.matched) {
        if let (Some(tf), Some(ts), Some(te), Some(tc)) = (tr.t_frame, tr.t_ocr_start, tr.t_ocr_end, tr.t_click) {
            sb.push_str(&format!(
                "  命中帧分阶段：初筛→OCR 开始 {:.2} ms ｜ 裁剪张量 {:.2} ms ｜ 快路径推理 {:.2} ms ｜ 解码 {:.2} ms ｜ 复核 {:.2} ms ｜ 匹配→点击 {:.2} ms ｜ 初筛→点击合计 {:.2} ms\r\n",
                (ts - tf).as_secs_f64() * 1000.0,
                tr.prep_ms, tr.infer_ms, tr.decode_ms, tr.verify_ms,
                (tc - te).as_secs_f64() * 1000.0,
                (tc - tf).as_secs_f64() * 1000.0,
            ));
            sb.push_str(&format!(
                "  命中帧文本：最终「{}」conf={:.3}；快路径「{}」conf={:.3}；复核={}\r\n",
                tr.text, tr.conf, tr.fast_text, tr.conf, if tr.escalated { "是" } else { "否" }
            ));
            break;
        }
    }
    check(clicked_ok == warmup + trials, &format!("全部试验均注入点击（{}/{}）", clicked_ok, warmup + trials), &mut sb);
    check(e2e_p95 <= 20.0, &format!("端到端延迟 p95 ≤ 20 ms（实测 {:.2} ms）", e2e_p95), &mut sb);

    // ------------------------------------------------------------------ [7]
    sb.push_str("[7] 复用截屏缓冲\r\n");
    let cap = ScreenCapture::new(64, 64);
    let ok = cap.as_ref().map(|c| {
        c.grab(0, 0);
        let _ = screen::bright_count_and_sig(c.bgra(), 150);
        c.grab(0, 0);
        let _ = screen::bright_count_and_sig(c.bgra(), 150);
        true
    }).unwrap_or(false);
    check(ok, "复用位图可反复截图并做亮像素计数/签名", &mut sb);
    let _ = win_recall;

    sb.push_str(&if fails == 0 { "E2E: PASS\r\n".to_string() } else { format!("E2E: FAIL x{}\r\n", fails) });
    println!("{}", sb);
    write_log(&sb);
    if fails == 0 { 0 } else { 1 }
}

fn write_log(sb: &str) {
    let exe_dir = std::env::current_exe()
        .ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = fs::write(exe_dir.join("e2e.log"), sb);
}
