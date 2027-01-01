use std::cell::Cell;
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::config::AppConfig;
use crate::keyword;
use crate::listen::{self, ListenHooks, ListenOutcome, ListenParams, Notifier, UiSnapshot};
use crate::ocr::OcrBridge;
use crate::png;
use crate::region;
use crate::screen::MemoryCanvas;
use crate::win32::*;

pub const APP_NAME: &str = "攻防自动排队-聊天窗口获取官方公告版-Rust";

const PROMPT_DEFAULT: &str = "开始监听后：框内出现含关键字的公告 → 立即点击【确定】→ 自动停止";

thread_local! {
    static MAIN_INIT_PARAM: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
}

static ESC_HWND: AtomicUsize = AtomicUsize::new(0);
static ESC_HOOK: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn esc_hook_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    if n_code >= HC_ACTION && w_param == WM_KEYDOWN as WPARAM {
        let info = &*(l_param as *const KBDLLHOOKSTRUCT);
        if info.vkCode == VK_ESCAPE as DWORD {
            let hwnd = ESC_HWND.load(Ordering::Relaxed) as HWND;
            if !hwnd.is_null() {
                PostMessageW(hwnd, WM_APP_ESC, 0, 0);
            }
        }
    }
    // 始终放行给游戏，ESC 由游戏自行处理
    CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
}

fn install_esc_hook(hwnd: HWND) -> bool {
    ESC_HWND.store(hwnd as usize, Ordering::Relaxed);
    let h = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(esc_hook_proc), ptr::null_mut(), 0) };
    if h.is_null() {
        ESC_HWND.store(0, Ordering::Relaxed);
        return false;
    }
    ESC_HOOK.store(h as usize, Ordering::Relaxed);
    true
}

fn uninstall_esc_hook() {
    let h = ESC_HOOK.swap(0, Ordering::Relaxed) as HHOOK;
    if !h.is_null() {
        unsafe { UnhookWindowsHookEx(h); }
    }
    ESC_HWND.store(0, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Select,
    Grab,
    Start,
    Stop,
}

struct Fonts {
    title: HFONT,
    sub: HFONT,
    cap: HFONT,
    state: HFONT,
    normal: HFONT,
    small: HFONT,
    mono: HFONT,
    mono_fixed: HFONT,
    btn: HFONT,
    btn_bold: HFONT,
}

impl Fonts {
    fn make(pt: f32, weight: i32, mono: bool, f: f32) -> HFONT {
        unsafe {
            let px = -((pt * 96.0 / 72.0 * f).round() as i32);
            let face = wide(if mono { "Consolas" } else { "Microsoft YaHei UI" });
            CreateFontW(px, 0, 0, 0, weight, 0, 0, 0,
                DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY, DEFAULT_PITCH_FF_DONTCARE, face.as_ptr())
        }
    }
    /// f：界面随窗口缩放后的系数；log_f：仅随系统 DPI 的日志字体系数（不随窗口缩放）。
    fn new(f: f32, log_f: f32) -> Self {
        Self {
            title: Self::make(16.0, FW_BOLD, false, f),
            sub: Self::make(9.5, FW_NORMAL, false, f),
            cap: Self::make(8.5, FW_NORMAL, false, f),
            state: Self::make(20.0, FW_BOLD, false, f),
            normal: Self::make(9.5, FW_NORMAL, false, f),
            small: Self::make(8.5, FW_NORMAL, false, f),
            mono: Self::make(9.0, FW_NORMAL, true, f),
            mono_fixed: Self::make(9.0, FW_NORMAL, true, log_f),
            btn: Self::make(9.5, FW_NORMAL, false, f),
            btn_bold: Self::make(11.0, FW_BOLD, false, f),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [self.title, self.sub, self.cap, self.state, self.normal,
                self.small, self.mono, self.mono_fixed, self.btn, self.btn_bold] {
                DeleteObject(f);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    title: RECT, sub: RECT,
    card1: RECT, state_cap: RECT, state: RECT, ocr_text: RECT, ocr_ms: RECT, prompt: RECT,
    card2: RECT, kw_label: RECT, kw_edit: RECT, kw_hint: RECT,
    count_label: RECT, count_edit: RECT, interval_label: RECT, interval_edit: RECT,
    click_hint: RECT, note: RECT,
    btn_select: RECT, btn_grab: RECT, grab_hint: RECT, btn_start: RECT, btn_stop: RECT,
    lbl_region: RECT, lbl_click: RECT,
    log_box: RECT, footer: RECT,
}

impl Layout {
    fn build(f: f32) -> Self {
        let r = |x: i32, y: i32, w: i32, h: i32| scale_rect(make_rect(x, y, w, h), f);
        let c1 = (24, 64);
        let c2 = (24, 188);
        let in1 = |x, y, w, h| r(c1.0 + x, c1.1 + y, w, h);
        let in2 = |x, y, w, h| r(c2.0 + x, c2.1 + y, w, h);
        Self {
            title: r(22, 8, 700, 30), sub: r(24, 40, 690, 20),
            card1: r(c1.0, c1.1, 692, 116),
            state_cap: in1(14, 8, 200, 18),
            state: in1(14, 26, 320, 44),
            ocr_text: in1(350, 20, 328, 24),
            ocr_ms: in1(350, 48, 328, 20),
            prompt: in1(14, 84, 664, 22),
            card2: r(c2.0, c2.1, 692, 114),
            kw_label: in2(14, 16, 60, 22),
            kw_edit: in2(80, 12, 240, 26),
            kw_hint: in2(332, 17, 340, 20),
            count_label: in2(14, 56, 60, 22),
            count_edit: in2(80, 52, 52, 26),
            interval_label: in2(152, 56, 100, 22),
            interval_edit: in2(256, 52, 56, 26),
            click_hint: in2(326, 57, 350, 20),
            note: in2(14, 88, 664, 20),
            btn_select: r(24, 316, 150, 36),
            btn_grab: r(182, 316, 146, 36),
            grab_hint: r(336, 326, 140, 20),
            btn_start: r(482, 314, 130, 40),
            btn_stop: r(620, 314, 96, 40),
            lbl_region: r(24, 364, 692, 20),
            lbl_click: r(24, 386, 692, 20),
            log_box: r(24, 416, 692, 150),
            footer: r(24, 574, 692, 26),
        }
    }
}

struct MainForm {
    hwnd: HWND,
    ini_path: PathBuf,
    cfg: AppConfig,
    f: f32,
    dpi_f: f32,
    window_scale: f32,
    base_client_w: i32,
    base_client_h: i32,
    base_outer_w: i32,
    base_outer_h: i32,
    layout: Layout,
    fonts: Fonts,
    keyword_text: String,
    count_text: String,
    interval_text: String,
    edits: [HWND; 3],
    log_edit: HWND,
    hover: Option<Button>,
    pressed: Option<Button>,
    grab_deadline: Option<Instant>,
    running: bool,
    triggered: bool,
    listen_start: Instant,
    ui_state: Arc<Mutex<UiSnapshot>>,
    ocr: Arc<Mutex<OcrBridge>>,
    running_flag: Arc<AtomicBool>,
    log_tx: mpsc::Sender<String>,
    log_rx: mpsc::Receiver<String>,
    listen_handle: Option<JoinHandle<ListenOutcome>>,
    active_desc: Option<(String, i32, i32, i32)>,
    logs: Vec<String>,
    cached_state: String,
    cached_prompt: String,
    cached_ocr: String,
}

impl MainForm {
    fn new(hwnd: HWND, ini_path: PathBuf) -> Self {
        let cfg = AppConfig::load(&ini_path);
        let f = dpi_factor(hwnd);
        let (tx, rx) = mpsc::channel();
        let keyword_text = cfg.keyword.clone();
        let count_text = cfg.count.to_string();
        let interval_text = cfg.interval.to_string();
        let mut form = Self {
            hwnd, ini_path, cfg, f, dpi_f: f, window_scale: 1.0,
            base_client_w: (740.0 * f).round() as i32,
            base_client_h: (604.0 * f).round() as i32,
            base_outer_w: 0, base_outer_h: 0,
            layout: Layout::build(f), fonts: Fonts::new(f, f),
            keyword_text, count_text, interval_text,
            edits: [ptr::null_mut(); 3], log_edit: ptr::null_mut(),
            hover: None, pressed: None,
            grab_deadline: None, running: false, triggered: false,
            listen_start: Instant::now(),
            ui_state: Arc::new(Mutex::new(UiSnapshot::default())),
            ocr: Arc::new(Mutex::new(OcrBridge::new())),
            running_flag: Arc::new(AtomicBool::new(false)),
            log_tx: tx, log_rx: rx, listen_handle: None, active_desc: None,
            logs: Vec::new(),
            cached_state: String::new(), cached_prompt: String::new(), cached_ocr: String::new(),
        };
        form.log("就绪。步骤：① 框选喊话区域（过滤后为空白的那块聊天框） → ② 抓取确定键（5 秒倒计时） → 填关键字 → ③ 开始监听。");
        form.log("监听开始时会自动加载内置 OCR 引擎（PP-OCR，离线运行，首次约 0.3 秒）；监听期间保持游戏画面可见、不遮挡框选区域。");
        form.sync_labels();
        form
    }

    fn log(&mut self, msg: &str) {
        let line = format!("[{}] {}\r\n", chrono_time(), msg);
        let total: usize = self.logs.iter().map(|l| l.len()).sum::<usize>() + line.len();
        if total > 14000 {
            self.logs.clear();
            if !self.log_edit.is_null() {
                unsafe { SendMessageW(self.log_edit, WM_SETTEXT, 0, 0); }
            }
        }
        self.logs.push(line.trim_end_matches(['\r', '\n']).to_string());
        if !self.log_edit.is_null() {
            unsafe {
                SendMessageW(self.log_edit, EM_SETSEL, usize::MAX, -1isize);
                let ws = wide(&line);
                SendMessageW(self.log_edit, EM_REPLACESEL, 0, ws.as_ptr() as LPARAM);
            }
        }
    }

    fn drain_logs(&mut self) {
        while let Ok(msg) = self.log_rx.try_recv() {
            self.log(&msg);
        }
    }

    fn sync_fields_to_cfg(&mut self) {
        self.cfg.keyword = self.keyword_text.trim().to_string();
        self.cfg.count = self.count_text.parse::<i32>().unwrap_or(3).clamp(1, 20);
        self.cfg.interval = self.interval_text.parse::<i32>().unwrap_or(60).clamp(10, 1000);
        self.count_text = self.cfg.count.to_string();
        self.interval_text = self.cfg.interval.to_string();
    }

    fn save_config(&mut self) {
        self.sync_fields_to_cfg();
        self.cfg.save(&self.ini_path);
    }

    fn button_at(&self, x: i32, y: i32) -> Option<Button> {
        let l = &self.layout;
        if point_in(&l.btn_select, x, y) { Some(Button::Select) }
        else if point_in(&l.btn_grab, x, y) { Some(Button::Grab) }
        else if point_in(&l.btn_start, x, y) { Some(Button::Start) }
        else if point_in(&l.btn_stop, x, y) { Some(Button::Stop) }
        else { None }
    }

    fn sync_from_edits(&mut self) {
        let mut buf = [0u16; 128];
        for i in 0..3usize {
            let hwnd = self.edits[i];
            if hwnd.is_null() { continue; }
            let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) } as usize;
            let s = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
            match i {
                0 => self.keyword_text = s.chars().take(60).collect(),
                1 => self.count_text = s.chars().filter(|c| c.is_ascii_digit()).take(2).collect(),
                _ => self.interval_text = s.chars().filter(|c| c.is_ascii_digit()).take(4).collect(),
            }
        }
        self.sync_fields_to_cfg();
        self.cfg.save(&self.ini_path);
    }

    fn set_edits_enabled(&self, enabled: bool) {
        for &h in &self.edits {
            if !h.is_null() {
                unsafe { EnableWindow(h, if enabled { TRUE } else { FALSE }); }
            }
        }
    }

    fn invalidate_rect(&self, rc: &RECT) {
        unsafe { InvalidateRect(self.hwnd, rc, FALSE); }
    }

    fn button_rect(&self, b: Button) -> RECT {
        let l = &self.layout;
        match b {
            Button::Select => l.btn_select,
            Button::Grab => l.btn_grab,
            Button::Start => l.btn_start,
            Button::Stop => l.btn_stop,
        }
    }

    /// 只失效不含 EDIT 输入框的区域，避免任何状态刷新波及子控件。
    fn invalidate_non_edit(&self) {
        let r = |x, y, w, h| scale_rect(make_rect(x, y, w, h), self.f);
        self.invalidate_rect(&r(0, 60, 740, 124));
        self.invalidate_rect(&r(0, 308, 740, 104));
        // 日志区为原生只读 EDIT，自行绘制，父窗口不再覆盖
    }

    /// 窗口拖拽等比缩放：布局、字体与原生 EDIT 子控件同步放大/缩小。
    fn apply_scale(&mut self, scale: f32) {
        let scale = scale.clamp(0.6, 3.0);
        if (scale - self.window_scale).abs() < 0.002 { return; }
        self.window_scale = scale;
        self.f = (self.dpi_f * scale).max(0.6);
        self.layout = Layout::build(self.f);
        self.fonts = Fonts::new(self.f, self.dpi_f);
        let rects = [self.layout.kw_edit, self.layout.count_edit,
            self.layout.interval_edit, self.layout.log_box];
        let fonts = [self.fonts.normal, self.fonts.normal,
            self.fonts.normal, self.fonts.mono_fixed];
        for i in 0..4 {
            let h = if i < 3 { self.edits[i] } else { self.log_edit };
            if h.is_null() { continue; }
            let r = rects[i];
            unsafe {
                MoveWindow(h, r.left, r.top, r.width(), r.height(), FALSE);
                SendMessageW(h, WM_SETFONT, fonts[i] as WPARAM, 1);
            }
        }
        unsafe { InvalidateRect(self.hwnd, ptr::null(), FALSE); }
    }

    fn button_enabled(&self, b: Button) -> bool {
        match b {
            Button::Stop => self.running,
            _ => !self.running && self.grab_deadline.is_none(),
        }
    }

    fn on_mouse_down(&mut self, x: i32, y: i32) {
        let b = self.button_at(x, y);
        self.pressed = b.filter(|b| self.button_enabled(*b));
    }

    fn on_mouse_up(&mut self, x: i32, y: i32) {
        let pressed = self.pressed.take();
        if let Some(b) = pressed {
            self.invalidate_rect(&self.button_rect(b));
            if self.button_at(x, y) == Some(b) && self.button_enabled(b) {
                self.on_button(b);
            }
        }
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        let h = self.button_at(x, y);
        if h != self.hover {
            let old = self.hover;
            self.hover = h;
            if let Some(b) = old { self.invalidate_rect(&self.button_rect(b)); }
            if let Some(b) = h { self.invalidate_rect(&self.button_rect(b)); }
        }
    }

    fn on_button(&mut self, b: Button) {
        match b {
            Button::Select => {
                unsafe { ShowWindow(self.hwnd, SW_HIDE); }
                std::thread::sleep(Duration::from_millis(140));
                if let Some(r) = region::select_region() {
                    self.cfg.region = r;
                    self.save_config();
                    self.log(&format!("已框选喊话区域：x={}, y={}, {}×{}。开始监听时请保持框内为空。",
                        r.x, r.y, r.w, r.h));
                }
                unsafe {
                    ShowWindow(self.hwnd, SW_SHOW);
                    SetForegroundWindow(self.hwnd);
                }
                self.invalidate_non_edit();
            }
            Button::Grab => {
                if self.running || self.grab_deadline.is_some() { return; }
                self.grab_deadline = Some(Instant::now() + Duration::from_secs(5));
                self.set_edits_enabled(false);
                self.log("5 秒后记录鼠标位置：请把鼠标移到游戏内【确定】按钮上并保持不动。");
                self.invalidate_non_edit();
            }
            Button::Start => self.start_listen(),
            Button::Stop => {
                self.running_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                self.log("收到停止请求…");
            }
        }
    }

    fn start_listen(&mut self) {
        if self.running { return; }
        self.save_config();
        if !self.cfg.has_region() {
            self.warn("请先点击“① 框选喊话区域”，框住系统频道聊天区域（过滤后为空白的那块）。");
            return;
        }
        if !self.cfg.has_click_point() {
            self.warn("请先点击“② 抓取确定键”：点按钮后 5 秒内把鼠标移到游戏内【确定】按钮上并保持不动，倒计时结束自动记录坐标。");
            return;
        }
        let kw = self.keyword_text.trim().to_string();
        if kw.is_empty() || keyword::normalize(&kw).is_empty() {
            self.warn("请先填写关键字（例如：攻防排队即将开始，或 大富大贵）。\n关键字至少包含 1 个汉字、字母或数字，比较时忽略空格和标点。");
            return;
        }
        let norm_kw = keyword::normalize(&kw);
        let rect = self.cfg.region;
        let x = self.cfg.click_x;
        let y = self.cfg.click_y;
        let count = self.cfg.count;
        let interval = self.cfg.interval;
        self.running_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        self.running = true;
        self.set_edits_enabled(false);
        self.triggered = false;
        self.listen_start = Instant::now();
        {
            let mut s = self.ui_state.lock().unwrap();
            s.last_ocr_text.clear();
            s.last_ocr_ms = -1;
            s.ocr_starting = false;
        }
        self.active_desc = Some((kw.clone(), count, x, y));
        self.log(&format!("开始监听：关键字「{}」，点击 {} 次 / 间隔 {} ms，坐标 ({},{})",
            kw, count, interval, x, y));
        self.invalidate_non_edit();

        let params = ListenParams {
            rect, norm_keyword: norm_kw, click_x: x, click_y: y,
            count, interval_ms: interval as u32,
            ocr: Arc::clone(&self.ocr),
            hooks: ListenHooks::real(),
        };
        let flag = Arc::clone(&self.running_flag);
        let ui = Arc::clone(&self.ui_state);
        let notifier = Notifier::new(self.log_tx.clone(), self.hwnd);
        if !install_esc_hook(self.hwnd) {
            self.log("警告：全局 ESC 监听钩子安装失败，仍可点界面【停止】按钮停止监听。");
        }
        self.listen_handle = Some(std::thread::spawn(move || {
            listen::run_listen(params, flag, ui, notifier)
        }));
    }

    fn warn(&self, msg: &str) {
        unsafe {
            let t = wide(msg);
            let c = wide(APP_NAME);
            MessageBoxW(self.hwnd, t.as_ptr(), c.as_ptr(), 0x0000_0040);
        }
    }

    fn state_text(&self) -> (String, COLORREF) {
        if self.running {
            let s = self.ui_state.lock().unwrap();
            if s.ocr_starting {
                ("启动 OCR 服务…".to_string(), rgb(255, 140, 0))
            } else {
                let secs = (Instant::now() - self.listen_start).as_secs();
                (format!("监听中 · {} 秒", secs), rgb(0, 120, 70))
            }
        } else if self.triggered {
            ("已触发".to_string(), rgb(178, 34, 34))
        } else {
            ("未开始".to_string(), rgb(90, 98, 110))
        }
    }

    fn prompt_text(&self) -> (String, COLORREF) {
        if let Some(deadline) = self.grab_deadline {
            let rem = (deadline - Instant::now()).as_secs_f64();
            (format!("抓取确定键：{:.1} 秒后记录鼠标位置…", rem.max(0.0)), rgb(255, 140, 0))
        } else {
            (PROMPT_DEFAULT.to_string(), rgb(120, 126, 138))
        }
    }

    fn sync_labels(&mut self) -> bool {
        let (st, _) = self.state_text();
        let (pr, _) = self.prompt_text();
        let ui = self.ui_state.lock().unwrap();
        let ocr = format!("最近 OCR：{}", if ui.last_ocr_text.is_empty() {
            "--".to_string()
        } else {
            listen::shorten(&ui.last_ocr_text, 40)
        });
        let changed = st != self.cached_state || pr != self.cached_prompt || ocr != self.cached_ocr;
        self.cached_state = st;
        self.cached_prompt = pr;
        self.cached_ocr = ocr;
        changed
    }

    fn tick(&mut self) {
        self.drain_logs();
        if let Some(deadline) = self.grab_deadline {
            if Instant::now() >= deadline {
                self.grab_deadline = None;
                self.set_edits_enabled(true);
                let mut pt = POINT::default();
                unsafe {
                    if GetCursorPos(&mut pt) != FALSE {
                        self.cfg.click_x = pt.x;
                        self.cfg.click_y = pt.y;
                        self.save_config();
                        self.log(&format!("已记录确定键坐标：({}, {})（按钮 5 秒倒计时抓取）", pt.x, pt.y));
                    } else {
                        self.log("抓点失败：无法获取鼠标当前位置");
                    }
                }
                self.invalidate_non_edit();
            }
        }
        let finished = self.listen_handle.as_ref().map(|h| h.is_finished()).unwrap_or(false);
        if finished {
            uninstall_esc_hook();
            let outcome = self.listen_handle.take().unwrap().join();
            let elapsed = (Instant::now() - self.listen_start).as_secs_f64();
            let desc = self.active_desc.take();
            self.running = false;
            self.triggered = false;
            self.set_edits_enabled(true);
            match outcome {
                Ok(ListenOutcome::Triggered) => {
                    self.triggered = true;
                    let (kw, count, x, y) = desc.unwrap_or_default();
                    let text = self.ui_state.lock().unwrap().last_ocr_text.clone();
                    self.log(&format!("已触发：命中关键字「{}」，监听用时 {:.3} 秒；OCR 文本「{}」；已点击 {} 次，坐标 ({},{})",
                        kw, elapsed, listen::shorten(&text, 90), count, x, y));
                }
                Ok(ListenOutcome::Failed(e)) | Ok(ListenOutcome::Error(e)) => {
                    self.log(&format!("监听失败：{}", e));
                    self.warn(&format!("监听失败：\n{}\n\n请确认：① 关键字/框选区域正常；② 程序文件未被安全软件拦截（内置 OCR 引擎在临时目录解包运行库）。", e));
                }
                Ok(ListenOutcome::Stopped) => self.log("监听已停止，未触发。"),
                Err(_) => self.log("监听线程异常退出。"),
            }
            self.invalidate_non_edit();
        }
        if self.sync_labels() {
            self.invalidate_rect(&self.layout.card1);
        }
    }

    fn paint(&self, dc: HDC, cw: i32, ch: i32, draw_edits: bool) {
        let l = &self.layout;
        let f = self.f;
        unsafe {
            let bg = CreateSolidBrush(rgb(243, 245, 248));
            FillRect(dc, &make_rect(0, 0, cw, ch), bg);
            DeleteObject(bg);

            draw(dc, self.fonts.title, APP_NAME, &l.title, rgb(30, 36, 46), DT_LEFT);
            draw(dc, self.fonts.sub, "剑网三 · 攻防排队 · 系统喊话关键字触发（OCR 识别）→ 自动点击游戏内【确定】",
                &l.sub, rgb(110, 118, 130), DT_LEFT);

            self.card(dc, &l.card1);
            draw(dc, self.fonts.cap, "监听状态", &l.state_cap, rgb(120, 126, 138), DT_LEFT);
            let (st, st_color) = self.state_text();
            draw(dc, self.fonts.state, &st, &l.state, st_color, DT_LEFT);
            {
                let ui = self.ui_state.lock().unwrap();
                let ocr = format!("最近 OCR：{}", if ui.last_ocr_text.is_empty() {
                    "--".to_string()
                } else { listen::shorten(&ui.last_ocr_text, 40) });
                draw(dc, self.fonts.normal, &ocr, &l.ocr_text, rgb(40, 46, 56), DT_LEFT);
                let ms = if ui.last_ocr_ms >= 0 {
                    format!("OCR 耗时：{} ms", ui.last_ocr_ms)
                } else { "OCR 耗时：--".to_string() };
                draw(dc, self.fonts.normal, &ms, &l.ocr_ms, rgb(110, 118, 130), DT_LEFT);
            }
            let (pr, pr_color) = self.prompt_text();
            draw(dc, self.fonts.cap, &pr, &l.prompt, pr_color, DT_LEFT);

            self.card(dc, &l.card2);
            draw(dc, self.fonts.normal, "关键字", &l.kw_label, rgb(30, 36, 46), DT_LEFT);
            if draw_edits { self.edit(dc, &l.kw_edit, &self.keyword_text, false); }
            draw(dc, self.fonts.cap, "例：大富大贵 / 攻防排队即将开始", &l.kw_hint, rgb(120, 126, 138), DT_LEFT);
            draw(dc, self.fonts.normal, "点击次数", &l.count_label, rgb(30, 36, 46), DT_LEFT);
            if draw_edits { self.edit(dc, &l.count_edit, &self.count_text, false); }
            draw(dc, self.fonts.normal, "点击间隔(ms)", &l.interval_label, rgb(30, 36, 46), DT_LEFT);
            if draw_edits { self.edit(dc, &l.interval_edit, &self.interval_text, false); }
            draw(dc, self.fonts.cap, "命中后连点 N 次，间隔为两次点击起点的间隔", &l.click_hint, rgb(120, 126, 138), DT_LEFT);
            draw(dc, self.fonts.cap, "关键字与 OCR 文本比较时忽略空格、标点；内置 PP-OCR 离线识别（快路径 + 复核双引擎），命中即点。",
                &l.note, rgb(120, 126, 138), DT_LEFT);

            self.button(dc, &l.btn_select, "① 框选喊话区域", Button::Select, false);
            self.button(dc, &l.btn_grab, "② 抓取确定键", Button::Grab, false);
            draw(dc, self.fonts.cap, "点击后 5 秒倒计时抓取", &l.grab_hint, rgb(120, 126, 138), DT_LEFT);
            self.button(dc, &l.btn_start, "③ 开始监听", Button::Start, true);
            self.button(dc, &l.btn_stop, "停止", Button::Stop, false);

            let reg = if self.cfg.has_region() {
                format!("喊话区域：x={}, y={}, {}×{}",
                    self.cfg.region.x, self.cfg.region.y, self.cfg.region.w, self.cfg.region.h)
            } else { "喊话区域：未框选".to_string() };
            draw(dc, self.fonts.normal, &reg, &l.lbl_region, rgb(30, 36, 46), DT_LEFT);
            let pt = if self.cfg.has_click_point() {
                format!("确定键坐标：({}, {})（可重新抓取覆盖）", self.cfg.click_x, self.cfg.click_y)
            } else {
                "确定键坐标：未设置 —— 点“② 抓取确定键”，5 秒内把鼠标移到游戏【确定】按钮上保持不动".to_string()
            };
            draw(dc, self.fonts.normal, &pt, &l.lbl_click, rgb(30, 36, 46), DT_LEFT);

            if draw_edits {
                // 仅 --smoke 离屏截图预览：按真实字宽自动换行；实际窗口由原生多行 EDIT 显示
                let logbg = CreateSolidBrush(rgb(252, 252, 253));
                FillRect(dc, &l.log_box, logbg);
                DeleteObject(logbg);
                let border = CreateSolidBrush(rgb(205, 210, 218));
                FrameRect(dc, &l.log_box, border);
                DeleteObject(border);
                let line_h = ((16.0 * f).round() as i32).max(14);
                let avail = l.log_box.width() - 12;
                let mut wrapped: Vec<String> = Vec::new();
                for line in &self.logs {
                    wrapped.extend(wrap_line(dc, self.fonts.mono_fixed, line, avail));
                }
                let rows = ((l.log_box.height() - 6) / line_h).max(1) as usize;
                let start = wrapped.len().saturating_sub(rows);
                let mut y = l.log_box.top + 4;
                for line in &wrapped[start..] {
                    draw(dc, self.fonts.mono_fixed, line,
                        &make_rect(l.log_box.left + 6, y, avail, line_h),
                        rgb(45, 52, 62), DT_LEFT);
                    y += line_h;
                }
            }

            draw(dc, self.fonts.cap,
                "需管理员权限运行；监听时游戏保持前台、窗口化 / 窗口化全屏；关键字选公告中固定且清晰的短语；OCR 非 100% 准确，先看“最近 OCR”核对。",
                &l.footer, rgb(130, 136, 148), DT_LEFT);
        }
    }

    fn card(&self, dc: HDC, rc: &RECT) {
        unsafe {
            let w = CreateSolidBrush(rgb(255, 255, 255));
            FillRect(dc, rc, w);
            DeleteObject(w);
            let b = CreateSolidBrush(rgb(200, 206, 215));
            FrameRect(dc, rc, b);
            DeleteObject(b);
        }
    }

    fn edit(&self, dc: HDC, rc: &RECT, text: &str, focused: bool) {
        unsafe {
            let w = CreateSolidBrush(rgb(255, 255, 255));
            FillRect(dc, rc, w);
            DeleteObject(w);
            let b = CreateSolidBrush(if focused { rgb(0, 120, 215) } else { rgb(182, 192, 206) });
            FrameRect(dc, rc, b);
            DeleteObject(b);
            let inner = make_rect(rc.left + 5, rc.top, rc.width() - 10, rc.height());
            draw(dc, self.fonts.normal, text, &inner, rgb(28, 34, 44), DT_LEFT);
            if focused {
                let mut sz = POINT::default();
                let ws = wide(text);
                let old = SelectObject(dc, self.fonts.normal);
                GetTextExtentPoint32W(dc, ws.as_ptr(), ws.len() as i32 - 1, &mut sz);
                SelectObject(dc, old);
                let cx = (inner.left + sz.x + 2).min(rc.right - 3);
                let caret = CreateSolidBrush(rgb(30, 36, 46));
                FillRect(dc, &make_rect(cx, rc.top + 4, 1, rc.height() - 8), caret);
                DeleteObject(caret);
            }
        }
    }

    fn button(&self, dc: HDC, rc: &RECT, text: &str, id: Button, primary: bool) {
        let en = self.button_enabled(id);
        let hover = self.hover == Some(id) && en;
        let pressed = self.pressed == Some(id) && en;
        let bg = if !en { rgb(232, 235, 240) }
            else if primary { if pressed { rgb(0, 120, 72) } else if hover { rgb(0, 168, 100) } else { rgb(0, 150, 90) } }
            else if pressed { rgb(208, 216, 228) }
            else if hover { rgb(225, 233, 244) }
            else { rgb(245, 247, 250) };
        let fg = if !en { rgb(150, 155, 165) }
            else if primary { rgb(255, 255, 255) }
            else { rgb(30, 36, 46) };
        unsafe {
            let br = CreateSolidBrush(bg);
            FillRect(dc, rc, br);
            if !primary { FrameRect(dc, rc, br); }
            DeleteObject(br);
        }
        draw(dc, if primary { self.fonts.btn_bold } else { self.fonts.btn },
            text, rc, fg, DT_CENTER);
    }
}

fn wrap_line(dc: HDC, font: HFONT, s: &str, max_w: i32) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    unsafe {
        let old = SelectObject(dc, font);
        for ch in s.chars() {
            let test = format!("{}{}", cur, ch);
            let ws = wide(&test);
            let mut sz = POINT::default();
            GetTextExtentPoint32W(dc, ws.as_ptr(), ws.len() as i32 - 1, &mut sz);
            if sz.x > max_w && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
                cur = ch.to_string();
            } else {
                cur = test;
            }
        }
        SelectObject(dc, old);
    }
    if !cur.is_empty() { out.push(cur); }
    out
}

fn draw(dc: HDC, font: HFONT, text: &str, rc: &RECT, color: COLORREF, fmt: UINT) {
    unsafe {
        let old = SelectObject(dc, font);
        SetTextColor(dc, color);
        SetBkMode(dc, TRANSPARENT);
        let mut r = *rc;
        let ws = wide(text);
        DrawTextW(dc, ws.as_ptr(), -1, &mut r, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | fmt);
        SelectObject(dc, old);
    }
}

fn chrono_time() -> String {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st); }
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: UINT, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        let p = MAIN_INIT_PARAM.with(|c| c.get());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, p as isize);
        return 0;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MainForm;
    if ptr.is_null() { return DefWindowProcW(hwnd, msg, wp, lp); }
    let form = &mut *ptr;
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = lp as *mut MINMAXINFO;
            if form.base_outer_w > 0 {
                (*mmi).ptMinTrackSize.x = (form.base_outer_w as f32 * 0.6).round() as i32;
                (*mmi).ptMinTrackSize.y = (form.base_outer_h as f32 * 0.6).round() as i32;
            }
            0
        }
        WM_SIZING => {
            // 约束窗口保持基准外框纵横比，拖右下角即整体等比缩放
            let rc = lp as *mut RECT;
            if form.base_outer_w > 0 && form.base_outer_h > 0 {
                let ratio = form.base_outer_w as f32 / form.base_outer_h as f32;
                let min_w = (form.base_outer_w as f32 * 0.6).round() as i32;
                let w = (*rc).width().max(min_w);
                let h = (w as f32 / ratio).round() as i32;
                let left_side = (wp & 0x7) == 1 || (wp & 0x7) == 4 || (wp & 0x7) == 6;
                let top_side = (wp & 0x7) == 4 || (wp & 0x7) == 5 || (wp & 0x7) == 7;
                if left_side { (*rc).left = (*rc).right - w; } else { (*rc).right = (*rc).left + w; }
                if top_side { (*rc).top = (*rc).bottom - h; } else { (*rc).bottom = (*rc).top + h; }
            }
            1
        }
        WM_SIZE => {
            let cw = (lp as usize & 0xFFFF) as i32;
            let ch = ((lp as usize >> 16) & 0xFFFF) as i32;
            if cw > 0 && ch > 0 && form.base_client_w > 0 && form.base_client_h > 0 {
                let s = (cw as f32 / form.base_client_w as f32)
                    .min(ch as f32 / form.base_client_h as f32);
                form.apply_scale(s);
            }
            0
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT {
                hdc: ptr::null_mut(), fErase: FALSE, rcPaint: RECT::default(),
                fRestore: FALSE, fIncUpdate: FALSE, rgbReserved: [0; 32],
            };
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc);
            form.paint(dc, rc.width(), rc.height(), false);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_APP_LOG => { form.drain_logs(); 0 }
        WM_APP_ESC => {
            if form.running {
                form.running_flag.store(false, Ordering::Relaxed);
                form.log("收到 ESC，停止监听…");
                form.invalidate_non_edit();
            }
            0
        }
        WM_TIMER => { form.tick(); 0 }
        WM_MOUSEMOVE => {
            let x = (lp as usize & 0xFFFF) as i16 as i32;
            let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
            form.on_mouse_move(x, y);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lp as usize & 0xFFFF) as i16 as i32;
            let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
            form.on_mouse_down(x, y);
            0
        }
        WM_LBUTTONUP => {
            let x = (lp as usize & 0xFFFF) as i16 as i32;
            let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
            form.on_mouse_up(x, y);
            0
        }
        WM_COMMAND => {
            let id = (wp as u32) & 0xFFFF;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if code == EN_CHANGE && (1..=3).contains(&id) {
                form.sync_from_edits(); // EDIT 子控件自行绘制，父窗口无需重绘
            }
            0
        }
        WM_SETFOCUS => {
            if !form.edits[0].is_null() {
                unsafe { SetFocus(form.edits[0]); }
            }
            0
        }
        WM_CLOSE => {
            form.running_flag.store(false, Ordering::Relaxed);
            uninstall_esc_hook();
            form.save_config();
            unsafe { KillTimer(hwnd, 1); }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn run(ini_path: PathBuf, smoke: bool) -> i32 {
    unsafe {
        let hinst = GetModuleHandleW(ptr::null());
        let cls = wide("GfQueueV2Main");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(), lpszClassName: cls.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let mut form = Box::new(MainForm::new(ptr::null_mut(), ini_path));
        MAIN_INIT_PARAM.with(|c| c.set(&mut *form as *mut MainForm as *mut c_void));
        let w = (740.0 * form.f).round() as i32;
        let h = (604.0 * form.f).round() as i32;
        let hwnd = CreateWindowExW(0, cls.as_ptr(), wide(APP_NAME).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, 100, 100, w, h,
            ptr::null_mut(), ptr::null_mut(), hinst, ptr::null_mut());
        if hwnd.is_null() { return 1; }
        form.hwnd = hwnd;
        form.f = dpi_factor(hwnd);
        form.dpi_f = form.f;
        form.window_scale = 1.0;
        form.base_client_w = (740.0 * form.f).round() as i32;
        form.base_client_h = (604.0 * form.f).round() as i32;
        form.layout = Layout::build(form.f);
        form.fonts = Fonts::new(form.f, form.dpi_f);
        // 按客户区 740x604 * DPI 调整外框，保证与 C# 版 ClientSize 一致
        let mut outer = make_rect(0, 0, (740.0 * form.f).round() as i32, (604.0 * form.f).round() as i32);
        AdjustWindowRectEx(&mut outer, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, FALSE, 0);
        SetWindowPos(hwnd, ptr::null_mut(), 100, 100, outer.width(), outer.height(), 0x0002 | 0x0004);
        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr);
        form.base_outer_w = wr.width();
        form.base_outer_h = wr.height();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *form as *mut MainForm as isize);
        // 原生 EDIT 子控件：由系统托管焦点、中文 IME、退格、光标与粘贴
        let mk_edit = |id: usize, rect: RECT, extra: u32, text: &str, font: HFONT| -> HWND {
            let ws = wide(text);
            let e = CreateWindowExW(0, wide("EDIT").as_ptr(), ws.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | ES_AUTOHSCROLL | ES_LEFT | WS_TABSTOP | extra,
                rect.left, rect.top, rect.width(), rect.height(),
                hwnd, id as HMENU, hinst, ptr::null_mut());
            if !e.is_null() { SendMessageW(e, WM_SETFONT, font as WPARAM, 1); }
            e
        };
        form.edits[0] = mk_edit(1, form.layout.kw_edit, 0, &form.keyword_text, form.fonts.normal);
        form.edits[1] = mk_edit(2, form.layout.count_edit, ES_NUMBER, &form.count_text, form.fonts.normal);
        form.edits[2] = mk_edit(3, form.layout.interval_edit, ES_NUMBER, &form.interval_text, form.fonts.normal);
        // 原生只读多行 EDIT：自动换行 + 垂直滚动 + 可选中复制，长日志不再被截断
        let lb = form.layout.log_box;
        let log_edit = CreateWindowExW(0, wide("EDIT").as_ptr(), ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL,
            lb.left, lb.top, lb.width(), lb.height(),
            hwnd, 4 as HMENU, hinst, ptr::null_mut());
        if !log_edit.is_null() {
            SendMessageW(log_edit, WM_SETFONT, form.fonts.mono_fixed as WPARAM, 1);
            let seed = form.logs.join("\r\n") + "\r\n";
            let ws = wide(&seed);
            SendMessageW(log_edit, WM_SETTEXT, 0, ws.as_ptr() as LPARAM);
        }
        form.log_edit = log_edit;
        SetTimer(hwnd, 1, 100, None);

        if smoke {
            ShowWindow(hwnd, SW_HIDE);
            let end = Instant::now() + Duration::from_millis(900);
            let mut msg = MSG {
                hwnd: ptr::null_mut(), message: 0, wParam: 0, lParam: 0, time: 0, pt: POINT::default(),
            };
            while Instant::now() < end {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let sys_dpi = (form.f * 96.0).round() as i32;
            // 验证原生 EDIT 控件：真实 SetFocus + GetFocus + 中英文文本读写回同步
            let ed0 = form.edits[0];
            let orig_keyword = form.keyword_text.clone();
            SetFocus(ed0);
            let focus_ok = GetFocus() == ed0;
            {
                let ws = wide("测A");
                SendMessageW(ed0, WM_SETTEXT, 0, ws.as_ptr() as LPARAM);
            }
            let mut buf = [0u16; 32];
            let n = GetWindowTextW(ed0, buf.as_mut_ptr(), 32) as usize;
            let text_ok = String::from_utf16_lossy(&buf[..n]) == "测A";
            {
                let restore = wide(&orig_keyword);
                SendMessageW(ed0, WM_SETTEXT, 0, restore.as_ptr() as LPARAM);
            }
            form.sync_from_edits();
            let input_ok = focus_ok && text_ok && form.cfg.keyword == orig_keyword;
            let style = GetWindowLongPtrW(hwnd, -16) as u32; // GWL_STYLE
            let clip_ok = style & WS_CLIPCHILDREN != 0;
            let hook_ok = install_esc_hook(hwnd);
            uninstall_esc_hook();
            // 模拟窗口放大 1.25 倍，验证布局/字号/子控件等比缩放生效
            let bw = form.base_client_w;
            let bh = form.base_client_h;
            let kw_w0 = form.layout.kw_edit.width();
            let font_height = |h: HFONT| -> i32 {
                let mut lf = LOGFONTW::default();
                GetObjectW(h as HGDIOBJ, std::mem::size_of::<LOGFONTW>() as i32,
                    &mut lf as *mut LOGFONTW as *mut c_void);
                lf.lfHeight
            };
            let log_h0 = font_height(SendMessageW(form.log_edit, WM_GETFONT, 0, 0) as HFONT);
            let kw_h0 = font_height(SendMessageW(ed0, WM_GETFONT, 0, 0) as HFONT);
            let lp_size = |w: i32, h: i32| (((h as isize) << 16) | (w as isize & 0xFFFF)) as LPARAM;
            SendMessageW(hwnd, WM_SIZE, 0,
                lp_size((bw as f32 * 1.25).round() as i32, (bh as f32 * 1.25).round() as i32));
            let resize_ok = (form.window_scale - 1.25).abs() < 0.02
                && (form.layout.kw_edit.width() - (kw_w0 as f32 * 1.25).round() as i32).abs() <= 2;
            let logfont_ok = log_h0 < 0
                && font_height(SendMessageW(form.log_edit, WM_GETFONT, 0, 0) as HFONT) == log_h0
                && font_height(SendMessageW(ed0, WM_GETFONT, 0, 0) as HFONT) != kw_h0;
            SendMessageW(hwnd, WM_SIZE, 0, lp_size(bw, bh));

            // 冒烟截图固定按 96 DPI 基准 740×604 输出，便于跨机器比对布局
            form.f = 1.0;
            form.layout = Layout::build(1.0);
            form.fonts = Fonts::new(1.0, 1.0);
            let mut ok = false;
            if let Some(canvas) = MemoryCanvas::new(740, 604) {
                form.paint(canvas.dc(), 740, 604, true);
                let (cw, ch) = canvas.size();
                if let Some(png) = png::encode_bgra(cw, ch, canvas.bgra()) {
                    let exe_dir = std::env::current_exe()
                        .ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
                        .unwrap_or_else(|| PathBuf::from("."));
                    ok = fs::write(exe_dir.join("smoke.png"), png).is_ok();
                }
            }
            let dpi = sys_dpi;
            let exe_dir = std::env::current_exe()
                .ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_else(|| PathBuf::from("."));
            let line = if ok {
                format!("SMOKE OK DPI={} INPUT={} CLIP={} RESIZE={} LOGFONT={} HOOK={}\r\n", dpi,
                    if input_ok { "OK" } else { "FAIL" },
                    if clip_ok { "OK" } else { "FAIL" },
                    if resize_ok { "OK" } else { "FAIL" },
                    if logfont_ok { "OK" } else { "FAIL" },
                    if hook_ok { "OK" } else { "FAIL" })
            } else {
                "SMOKE FAIL\r\n".to_string()
            };
            let _ = fs::write(exe_dir.join("smoke.log"), line);
            DestroyWindow(hwnd);
            return if ok { 0 } else { 1 };
        }

        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        UpdateWindow(hwnd);
        let mut msg = MSG {
            hwnd: ptr::null_mut(), message: 0, wParam: 0, lParam: 0, time: 0, pt: POINT::default(),
        };
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        0
    }
}
