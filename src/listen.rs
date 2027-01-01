use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::config::Region;
use crate::keyword;
use crate::ocr::OcrBridge;
use crate::screen::ScreenCapture;
use crate::win32::{self, PostMessageW, WM_APP_LOG, HWND};

pub const LUM_THRESHOLD: u32 = 150;
pub const DELTA_FOR_TRIGGER: usize = 80;
const OCR_THROTTLE_MS: u128 = 80;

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

pub struct ListenParams {
    pub rect: Region,
    pub norm_keyword: String,
    pub click_x: i32,
    pub click_y: i32,
    pub count: i32,
    pub interval_ms: u32,
    pub ocr: Arc<Mutex<OcrBridge>>,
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
}

type FrameSlot = Arc<(Mutex<Option<Frame>>, Condvar)>;

pub fn run_listen(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    notifier: Notifier,
) -> ListenOutcome {
    unsafe { win32::timeBeginPeriod(1); }
    let result = run_listen_inner(params, running, ui, notifier);
    unsafe { win32::timeEndPeriod(1); }
    result
}

/// 双线程流水线：初筛线程 1ms 轮询、命中瞬间预定位光标并提交最新帧；
/// OCR 线程取帧识别、命中后直接注入点击。不跳过 OCR 确认，无误触风险。
fn run_listen_inner(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    n: Notifier,
) -> ListenOutcome {
    // 启动系统 OCR 服务（WinRT 直连，首次约 1-2 秒）
    {
        let mut ocr = params.ocr.lock().unwrap();
        if !ocr.is_ready() {
            if let Ok(mut s) = ui.lock() { s.ocr_starting = true; }
            let started = ocr.start();
            if let Ok(mut s) = ui.lock() { s.ocr_starting = false; }
            match started {
                Ok(lang) => n.log(&format!("OCR 服务已就绪：语言 {}", lang)),
                Err(e) => {
                    n.log(&format!("监听失败：{}", e));
                    return ListenOutcome::Failed(e);
                }
            }
        }
    }

    let cap = match ScreenCapture::new(params.rect.w, params.rect.h) {
        Some(c) => c,
        None => {
            let e = "监听异常：无法创建截屏缓冲".to_string();
            n.log(&format!("监听失败：{}", e));
            return ListenOutcome::Error(e);
        }
    };
    let base_bright = cap.bright_count(LUM_THRESHOLD);
    if base_bright > 60 {
        n.log(&format!("注意：框内基线亮度像素有 {} 个（框内可能已有内容或背景偏亮），建议监听前保持框内为空", base_bright));
    }
    let need = base_bright + DELTA_FOR_TRIGGER;

    let rect = params.rect;
    let w = rect.w as usize;
    let h = rect.h as usize;
    let slot: FrameSlot = Arc::new((Mutex::new(None), Condvar::new()));
    let prod_slot = Arc::clone(&slot);
    let prod_running = Arc::clone(&running);
    let (cx, cy) = (params.click_x, params.click_y);

    let producer = std::thread::spawn(move || {
        let mut last_submit: Option<Instant> = None;
        while prod_running.load(Ordering::Relaxed) {
            if !cap.grab(rect.x, rect.y) {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            if cap.bright_count(LUM_THRESHOLD) < need {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            let now = Instant::now();
            if last_submit.map(|t| now.duration_since(t).as_millis() < OCR_THROTTLE_MS).unwrap_or(false) {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            last_submit = Some(now);
            // 预热：在 OCR 推理期间并行完成光标移动，命中后无需再等待定位
            unsafe { win32::SetCursorPos(cx, cy); }
            let frame = Frame { bgra: cap.bgra().to_vec(), w, h };
            let (lock, cv) = &*prod_slot;
            let mut guard = lock.lock().unwrap();
            *guard = Some(frame);
            cv.notify_one();
            drop(guard);
        }
    });

    let outcome = consume_frames(params, Arc::clone(&running), ui, slot, n);
    running.store(false, Ordering::Relaxed);
    let _ = producer.join();
    outcome
}

fn consume_frames(
    params: ListenParams,
    running: Arc<AtomicBool>,
    ui: Arc<Mutex<UiSnapshot>>,
    slot: FrameSlot,
    n: Notifier,
) -> ListenOutcome {
    let mut last_logged_ocr: Option<String> = None;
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

        let res = {
            let mut ocr = params.ocr.lock().unwrap();
            ocr.recognize(&frame.bgra, frame.w, frame.h)
        };
        match res {
            Ok((text, ms)) => {
                if let Ok(mut s) = ui.lock() {
                    s.last_ocr_text = text.clone();
                    s.last_ocr_ms = ms;
                }
                if keyword::contains_normalized(&text, &params.norm_keyword) {
                    for i in 0..params.count {
                        if !running.load(Ordering::Relaxed) { break; }
                        win32::click_current();
                        if i < params.count - 1 {
                            std::thread::sleep(Duration::from_millis(params.interval_ms as u64));
                        }
                    }
                    return ListenOutcome::Triggered;
                }
                if last_logged_ocr.as_deref() != Some(text.as_str()) {
                    last_logged_ocr = Some(text.clone());
                    n.log(&format!("OCR 未命中：{}", shorten(&text, 90)));
                }
            }
            Err(e) => {
                n.log(&format!("OCR 失败：{}", e));
                if !params.ocr.lock().unwrap().is_ready() {
                    n.log(&format!("监听失败：{}", e));
                    return ListenOutcome::Failed(e);
                }
            }
        }
    }
    ListenOutcome::Stopped
}
