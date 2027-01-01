use std::mem;
use std::ptr;

use crate::win32::*;

/// 模拟键鼠需管理员权限才能作用于以管理员运行的目标窗口；非提权时用 runas 重启自身。
pub fn ensure_admin() {
    unsafe {
        if IsUserAnAdmin() != FALSE { return; }
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(_) => return,
        };
        let args: Vec<String> = std::env::args().skip(1).collect();
        let params = args.join(" ");
        let file = wide(&exe.to_string_lossy());
        let verb = wide("runas");
        let par = wide(&params);
        let mut sei: SHELLEXECUTEINFOW = mem::zeroed();
        sei.cbSize = mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = par.as_ptr();
        sei.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut sei) == FALSE {
            let msg = wide("本程序需要管理员权限运行（用于向目标窗口发送点击）。请在 UAC 提示中点击“是”。");
            let cap = wide(crate::ui::APP_NAME);
            MessageBoxW(ptr::null_mut(), msg.as_ptr(), cap.as_ptr(), 0x0000_0040);
        }
        std::process::exit(0);
    }
}
