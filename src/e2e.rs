use std::fs;
use std::path::PathBuf;
use std::ptr;

use crate::keyword;
use crate::listen::{DELTA_FOR_TRIGGER, LUM_THRESHOLD};
use crate::ocr::OcrBridge;
use crate::screen::{count_bright_bgra, ScreenCapture, MemoryCanvas};
use crate::win32::*;

pub fn run() -> i32 {
    let mut sb = String::from("=== 攻防自动排队助手-OCR版 (Rust) 自检 ===\r\n");
    let mut fails = 0usize;
    let mut check = |cond: bool, what: &str, sb: &mut String| {
        sb.push_str(&format!("  [{}] {}\r\n", if cond { "PASS" } else { "FAIL" }, what));
        if !cond { fails += 1; }
    };

    sb.push_str("[1] 关键字匹配（忽略空格/标点）\r\n");
    check(keyword::contains("攻 防 排 队 即 将 开 始 ！", "攻防排队即将开始"),
        "空格分隔的 OCR 文本命中「攻防排队即将开始」", &mut sb);
    check(keyword::contains("※ [01：24：03] 大 富 大 贵 之 人 ！", "大富大贵"),
        "含时间/图标文本命中「大富大贵」", &mut sb);
    check(!keyword::contains("今 天 你 找 到 喜 欢 的 才 子 了 么 ？", "大富大贵"),
        "无关文本不命中", &mut sb);
    check(keyword::normalize("Abc，123！攻防") == "abc123攻防",
        "Normalize 去标点/小写", &mut sb);

    sb.push_str("[2] 亮度初筛\r\n");
    let empty = synth(600, 140, None);
    let full = synth(600, 140, Some("※ [12:00:01] 攻防排队即将开始，请侠士速速重新排队。"));
    let b0 = count_bright_bgra(&empty, LUM_THRESHOLD);
    let b1 = count_bright_bgra(&full, LUM_THRESHOLD);
    sb.push_str(&format!("  空背景亮像素 = {}\r\n  带黄字亮像素 = {}\r\n", b0, b1));
    check(b0 < 10 && b1 >= b0 + DELTA_FOR_TRIGGER,
        "空框不触发初筛，黄字出现后超过阈值", &mut sb);

    sb.push_str("[3] 系统 OCR 直连（Windows.Media.Ocr / WinRT）\r\n");
    let mut ocr = OcrBridge::new();
    match ocr.start() {
        Ok(lang) => {
            check(true, &format!("OCR 服务启动成功，语言 {}", lang), &mut sb);
            let big = synth(760, 150, Some("※ [12:00:01] 攻防排队即将开始，为公平起见，请侠士速速重新排队。"));
            match ocr.recognize(&big, 760, 150) {
                Ok((text, ms)) => {
                    sb.push_str(&format!("  OCR 结果 ok=true {}ms text=[{}]\r\n", ms, text));
                    check(keyword::contains(&text, "攻防排队即将开始"),
                        "识别合成公告并命中关键字", &mut sb);
                }
                Err(e) => check(false, &format!("识别合成公告失败：{}", e), &mut sb),
            }
            let blank = synth(600, 140, None);
            match ocr.recognize(&blank, 600, 140) {
                Ok((text, ms)) => {
                    sb.push_str(&format!("  空图 OCR ok=true {}ms text=[{}]\r\n", ms, text));
                    check(!keyword::contains(&text, "攻防排队即将开始"),
                        "空背景不命中关键字", &mut sb);
                }
                Err(e) => check(false, &format!("空图识别失败：{}", e), &mut sb),
            }
        }
        Err(e) => check(false, &format!("OCR 服务启动失败：{}", e), &mut sb),
    }
    drop(ocr);

    sb.push_str("[4] 复用截屏缓冲\r\n");
    let cap = ScreenCapture::new(64, 64);
    let ok = cap.as_ref().map(|c| {
        c.grab(0, 0);
        let _ = c.bright_count(LUM_THRESHOLD);
        c.grab(0, 0);
        let _ = c.bright_count(LUM_THRESHOLD);
        true
    }).unwrap_or(false);
    check(ok, "复用位图可反复截图并亮度扫描", &mut sb);

    sb.push_str(&if fails == 0 { "E2E: PASS\r\n".to_string() } else { format!("E2E: FAIL x{}\r\n", fails) });
    println!("{}", sb);
    let exe_dir = std::env::current_exe()
        .ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = fs::write(exe_dir.join("e2e.log"), sb);
    if fails == 0 { 0 } else { 1 }
}

fn synth(w: i32, h: i32, text: Option<&str>) -> Vec<u8> {
    let canvas = MemoryCanvas::new(w, h).unwrap();
    unsafe {
        let bg = CreateSolidBrush(rgb(28, 32, 26));
        FillRect(canvas.dc(), &make_rect(0, 0, w, h), bg);
        DeleteObject(bg);
        if let Some(t) = text {
            let px = -(22.0 * dpi_factor(ptr::null_mut()) / 96.0).round() as i32;
            let face = wide("Microsoft YaHei");
            let font = CreateFontW(px, 0, 0, 0, FW_BOLD, 0, 0, 0,
                DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY, DEFAULT_PITCH_FF_DONTCARE, face.as_ptr());
            let old = SelectObject(canvas.dc(), font);
            SetBkMode(canvas.dc(), OPAQUE);
            SetBkColor(canvas.dc(), rgb(28, 32, 26));
            SetTextColor(canvas.dc(), rgb(240, 238, 10));
            let mut rc = make_rect(0, 0, w, h);
            let ws = wide(t);
            DrawTextW(canvas.dc(), ws.as_ptr(), -1, &mut rc,
                DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX);
            SelectObject(canvas.dc(), old);
            DeleteObject(font);
        }
    }
    canvas.bgra().to_vec()
}
