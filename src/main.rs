#![windows_subsystem = "windows"]

mod config;
mod elevate;
mod e2e;
mod keyword;
mod listen;
mod ocr;
mod ocr_win;
mod png;
mod region;
mod screen;
mod ui;
mod win32;

use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;

use crate::win32::*;

fn ini_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("GfQueueHelperV2.exe"));
    exe.parent().unwrap_or_else(|| Path::new(".")).join("GfQueueHelperV2.ini")
}

fn main() {
    win32::set_dpi_awareness();
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("");
    if mode.eq_ignore_ascii_case("--e2e") {
        unsafe { AttachConsole(u32::MAX); }
        std::process::exit(e2e::run());
    }
    if mode.eq_ignore_ascii_case("--smoke") {
        unsafe { AttachConsole(u32::MAX); }
        std::process::exit(ui::run(ini_path(), true));
    }

    std::panic::set_hook(Box::new(|info| {
        let mut msg = format!("{}", info);
        if let Ok(dir) = std::env::var("LOCALAPPDATA") {
            let p = PathBuf::from(dir).join("GfQueueV2");
            let _ = fs::create_dir_all(&p);
            let _ = fs::write(p.join("crash.log"), format!("{}\r\n", msg));
        }
        unsafe {
            let t = wide(&msg);
            let c = wide(ui::APP_NAME);
            MessageBoxW(ptr::null_mut(), t.as_ptr(), c.as_ptr(), 0x0000_0010);
        }
        msg.clear();
    }));

    elevate::ensure_admin();
    std::process::exit(ui::run(ini_path(), false));
}
