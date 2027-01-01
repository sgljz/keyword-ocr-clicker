use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::config::Region;
use crate::ocr::OcrBridge;
use crate::screen::{bright_count_and_sig, count_bright_bgra, FrameSource, ScreenCapture};
use crate::win32::{self, PostMessageW, WM_APP_LOG, HWND};

pub const LUM_THRESHOLD: u32 = 150;
pub const DELTA_FOR_TRIGGER: usize = 80;
/// 单帧识别墙钟耗时超过该值视为一次超时失败（连续 3 次即停止监听并报错）。
pub const FRAME_TIMEOUT_MS: f64 = 500.0;
const MAX_CONSECUTIVE_FAILS: u32 = 3;

pub struct UiSnapshot {
    pub ocr_starting: bool,
    pub last_ocr_text: String,
    pub last_ocr_ms: i64,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self { ocr_starting: false, last_ocr_text: String::new(), last_ocr_ms: -1 }
    }
}

pub enum ListenOutcome {
    Triggered,
    Stopped,
    Failed(String),
    Error(String),
}

/// 单帧处理轨迹，供 --e2e 统计延迟分阶段数据；生产环境不开启（trace=None）。
#[derive(Clone, Default)]
pub struct FrameTrace {
    pub t_frame: Option<Instant>,
    pub t_ocr_start: Option<Instant>,
    pub t_ocr_end: Option<Instant>,
    pub t_click: Option<Instant>,
    pub matched: bool,
    pub escalated: bool,
    pub fast_text: String,
    pub text: String,
    pub conf: f32,
    pub prep_ms: f64,
    pub infer_ms: f64,
    pub decode_ms: f64,
    pub verify_ms: f64,
    pub ocr_ms: f64,
}

pub type TraceLog = Arc<Mutex<Vec<FrameTrace>>>;

/// 输入动作注入点：生产环境为真实键鼠，--e2e 替换为记录器（不移动鼠标、不点击）。
pub struct ListenHooks {
    pub preposition: Box<dyn Fn(i32, i32) + Send>,
    pub click: Box<dyn FnMut() + Send>,
    pub trace: Option<TraceLog>,
}

impl ListenHooks {
    pub fn real() -> Self {
        Self {
            preposition: Box::new(|x, y| unsafe { win32::SetCursorPos(x, y); }),
            click: Box::new(|| win32::click_current()),
            trace: None,
        }
    }
}

pub struct ListenParams {
    pub rect: Region,
    pub norm_keyword: String,
    pub click_x: i32,
    pub click_y: i32,
    pub count: i32,
    pub interval_ms: u32,
    pub ocr: Arc<Mutex<OcrBridge>>,
    pub hooks: ListenHooks,
}

#[derive(Clone)]
pub struct Notifier {
    tx: mpsc::Sender<String>,
    hwnd: usize,
}

impl Notifier {
    pub fn new(tx: mpsc::Sender<String>, hwnd: HWND) -> Self {
        Self { tx, hwnd: hwnd as usize }
    }

    pub fn log(&self, msg: &str) {
        let _ = self.tx.send(msg.to_string());
        unsafe { PostMessageW(self.hwnd as HWND, WM_APP_LOG, 0, 0); }
    }
}

pub fn shorten(s: &str, max: usize) -> String {
    let flat = s.replace(['\r', '\n'], " ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

struct Frame {
    bgra: Vec<u8>,
    w: usize,
    h: usize,
    t_frame: Instant,
}

type FrameSlot = Arc<(Mutex<Option<Frame>>, Condvar)>;

/// 生产入口：抓取真实屏幕。
pub fn run_listen(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    notifier: Notifier,
) -> ListenOutcome {
    let rect = params.rect;
    match ScreenCapture::new(rect.w, rect.h) {
        Some(cap) => run_flow(params, running, ui, notifier, Box::new(cap)),
        None => {
            let e = "监听异常：无法创建截屏缓冲".to_string();
            notifier.log(&format!("监听失败：{}", e));
            ListenOutcome::Error(e)
        }
    }
}

/// --e2e 入口：用合成帧源走同一条监听流水线（验证真实路径）。
pub fn run_listen_with_source(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    notifier: Notifier,
    source: Box<dyn FrameSource>,
) -> ListenOutcome {
    run_flow(params, running, ui, notifier, source)
}

fn run_flow(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    notifier: Notifier,
    source: Box<dyn FrameSource>,
) -> ListenOutcome {
    unsafe { win32::timeBeginPeriod(1); }
    let result = run_flow_inner(params, running, ui, notifier, source);
    unsafe { win32::timeEndPeriod(1); }
    result
}

/// 双线程流水线：初筛线程 1ms 轮询，亮像素出现且画面变化时预定位光标并投递最新帧；
/// OCR 线程快路径识别，命中即点击，近形/低置信度时自动走复核引擎。
fn run_flow_inner(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    n: Notifier,
    source: Box<dyn FrameSource>,
) -> ListenOutcome {
    // 启动 OCR 引擎（内嵌 ONNX Runtime + 模型，首次解包运行库并建会话）
    {
        let mut ocr = params.ocr.lock().unwrap();
        if !ocr.is_ready() {
            if let Ok(mut s) = ui.lock() { s.ocr_starting = true; }
            let started = ocr.start();
            if let Ok(mut s) = ui.lock() { s.ocr_starting = false; }
            match started {
                Ok(lang) => n.log(&format!("OCR 引擎已就绪：{}", lang)),
                Err(e) => {
                    n.log(&format!("监听失败：{}", e));
                    return ListenOutcome::Failed(e);
                }
            }
        }
    }

    let w = source.w();
    let h = source.h();
    if w == 0 || h == 0 {
        let e = "监听异常：框选区域无效".to_string();
        n.log(&format!("监听失败：{}", e));
        return ListenOutcome::Failed(e);
    }
    let base_bright = if source.grab(params.rect.x, params.rect.y) {
        count_bright_bgra(source.bgra(), LUM_THRESHOLD)
    } else {
        0
    };
    if base_bright > 60 {
        n.log(&format!("注意：框内基线亮度像素有 {} 个（框内可能已有内容或背景偏亮），建议监听前保持框内为空", base_bright));
    }
    let need = base_bright + DELTA_FOR_TRIGGER;

    let ListenParams { rect, norm_keyword, click_x, click_y, count, interval_ms, ocr, hooks } = params;
    let ListenHooks { preposition, click, trace } = hooks;
    let (cx, cy) = (click_x, click_y);
    let slot: FrameSlot = Arc::new((Mutex::new(None), Condvar::new()));
    let prod_slot = Arc::clone(&slot);
    let prod_running = Arc::clone(&running);

    let producer = std::thread::spawn(move || {
        let mut last_sig: Option<u64> = None;
        while prod_running.load(Ordering::Relaxed) {
            if !source.grab(rect.x, rect.y) {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            let (bright, sig) = bright_count_and_sig(source.bgra(), LUM_THRESHOLD);
            if bright < need {
                // 回到空框：清空“同一画面”记忆，使同样内容再次出现时仍会重新识别
                last_sig = None;
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            if last_sig == Some(sig) {
                // 同一画面已送识别且未命中，不重复识别
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            last_sig = Some(sig);
            let t_frame = Instant::now();
            // 预热：在 OCR 推理期间并行完成光标移动，命中后无需再等待定位
            preposition(cx, cy);
            let frame = Frame { bgra: source.bgra().to_vec(), w, h, t_frame };
            let (lock, cv) = &*prod_slot;
            let mut guard = lock.lock().unwrap();
            *guard = Some(frame);
            cv.notify_one();
            drop(guard);
        }
    });

    let outcome = consume_frames(
        ocr, &norm_keyword, count, interval_ms, click, trace,
        Arc::clone(&running), ui, slot, n,
    );
    running.store(false, Ordering::Relaxed);
    let _ = producer.join();
    outcome
}

#[allow(clippy::too_many_arguments)]
fn consume_frames(
    ocr: Arc<Mutex<OcrBridge>>,
    norm_keyword: &str,
    count: i32,
    interval_ms: u32,
    mut click: Box<dyn FnMut() + Send>,
    trace: Option<TraceLog>,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    slot: FrameSlot,
    n: Notifier,
) -> ListenOutcome {
    let mut last_logged_ocr: Option<String> = None;
    let mut consec_fail: u32 = 0;
    while running.load(Ordering::Relaxed) {
        let frame = {
            let (lock, cv) = &*slot;
            let mut guard = lock.lock().unwrap();
            while guard.is_none() && running.load(Ordering::Relaxed) {
                let (g, _) = cv.wait_timeout(guard, Duration::from_millis(50)).unwrap();
                guard = g;
            }
            guard.take()
        };
        let Some(frame) = frame else { continue; };

        let t_ocr_start = Instant::now();
        let res = {
            let mut guard = ocr.lock().unwrap();
            guard.recognize_checked(&frame.bgra, frame.w, frame.h, norm_keyword)
        };
        let t_ocr_end = Instant::now();

        let mut tr = FrameTrace {
            t_frame: Some(frame.t_frame),
            t_ocr_start: Some(t_ocr_start),
            t_ocr_end: Some(t_ocr_end),
            ..Default::default()
        };

        match res {
            Ok(r) => {
                tr.escalated = r.escalated;
                tr.fast_text = r.fast_text.clone();
                tr.text = r.text.clone();
                tr.conf = r.conf;
                tr.prep_ms = r.prep_ms;
                tr.infer_ms = r.infer_ms;
                tr.decode_ms = r.decode_ms;
                tr.verify_ms = r.verify_ms;
                tr.ocr_ms = r.total_ms;
                tr.matched = r.matched;
                if let Ok(mut s) = ui.lock() {
                    s.last_ocr_text = r.text.clone();
                    s.last_ocr_ms = r.total_ms.round() as i64;
                }
                if r.matched {
                    for i in 0..count {
                        if !running.load(Ordering::Relaxed) { break; }
                        let t_click = Instant::now();
                        click();
                        if i == 0 { tr.t_click = Some(t_click); }
                        if i < count - 1 {
                            std::thread::sleep(Duration::from_millis(interval_ms as u64));
                        }
                    }
                    if let Some(tl) = &trace { tl.lock().unwrap().push(tr); }
                    return ListenOutcome::Triggered;
                }
                if r.total_ms > FRAME_TIMEOUT_MS {
                    consec_fail += 1;
                    n.log(&format!(
                        "OCR 超时告警：单帧耗时 {:.0} ms（连续第 {} 次，超过 {:.0} ms 阈值）",
                        r.total_ms, consec_fail, FRAME_TIMEOUT_MS
                    ));
                    if consec_fail >= MAX_CONSECUTIVE_FAILS {
                        let e = format!("连续 {} 次识别超时（阈值 {:.0} ms）", consec_fail, FRAME_TIMEOUT_MS);
                        n.log(&format!("监听失败：{}", e));
                        if let Some(tl) = &trace { tl.lock().unwrap().push(tr); }
                        return ListenOutcome::Failed(e);
                    }
                } else {
                    consec_fail = 0;
                }
                if let Some(tl) = &trace { tl.lock().unwrap().push(tr); }
                if last_logged_ocr.as_deref() != Some(r.text.as_str()) {
                    last_logged_ocr = Some(r.text.clone());
                    n.log(&format!("OCR 未命中：{}", shorten(&r.text, 90)));
                }
            }
            Err(e) => {
                consec_fail += 1;
                n.log(&format!("OCR 失败（连续第 {} 次）：{}", consec_fail, e));
                if let Some(tl) = &trace { tl.lock().unwrap().push(tr); }
                if consec_fail >= MAX_CONSECUTIVE_FAILS {
                    n.log(&format!("监听失败：连续 {} 次识别失败（{}）", consec_fail, e));
                    return ListenOutcome::Failed(e);
                }
            }
        }
    }
    ListenOutcome::Stopped
}
