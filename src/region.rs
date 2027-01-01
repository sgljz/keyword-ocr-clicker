use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

use crate::config::Region;
use crate::screen::{grab_virtual_screen, MemBitmap};
use crate::win32::*;

thread_local! {
    static INIT_PARAM: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
}

struct RegionState {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    shot: MemBitmap,
    start: Option<(i32, i32)>,
    cur: Option<(i32, i32)>,
    dragging: bool,
    result: Option<Region>,
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: UINT, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        let p = INIT_PARAM.with(|c| c.get());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, p as isize);
        return 0;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RegionState;
    if ptr.is_null() { return DefWindowProcW(hwnd, msg, wp, lp); }
    let st = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT {
                hdc: ptr::null_mut(), fErase: FALSE, rcPaint: RECT::default(),
                fRestore: FALSE, fIncUpdate: FALSE, rgbReserved: [0; 32],
            };
            let dc = BeginPaint(hwnd, &mut ps);
            st.paint(dc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_LBUTTONDOWN => {
            let x = (lp as usize & 0xFFFF) as i16 as i32;
            let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
            st.start = Some((x, y));
            st.cur = Some((x, y));
            st.dragging = true;
            SetCapture(hwnd);
            InvalidateRect(hwnd, ptr::null(), FALSE);
            0
        }
        WM_MOUSEMOVE => {
            if st.dragging {
                let x = (lp as usize & 0xFFFF) as i16 as i32;
                let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
                st.cur = Some((x, y));
                InvalidateRect(hwnd, ptr::null(), FALSE);
            }
            0
        }
        WM_LBUTTONUP => {
            if st.dragging {
                st.dragging = false;
                ReleaseCapture();
                let x = (lp as usize & 0xFFFF) as i16 as i32;
                let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
                if let Some((sx, sy)) = st.start {
                    let mut r = RECT {
                        left: sx.min(x), top: sy.min(y),
                        right: sx.max(x), bottom: sy.max(y),
                    };
                    r.left = r.left.max(0);
                    r.top = r.top.max(0);
                    r.right = r.right.min(st.w);
                    r.bottom = r.bottom.min(st.h);
                    if r.width() >= 6 && r.height() >= 4 {
                        st.result = Some(Region {
                            x: st.x + r.left, y: st.y + r.top,
                            w: r.width(), h: r.height(),
                        });
                        DestroyWindow(hwnd);
                        return 0;
                    }
                }
                InvalidateRect(hwnd, ptr::null(), FALSE);
            }
            0
        }
        WM_KEYDOWN => {
            if wp == VK_ESCAPE {
                st.result = None;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

impl RegionState {
    fn selection(&self) -> Option<RECT> {
        match (self.start, self.cur) {
            (Some((sx, sy)), Some((cx, cy))) => {
                let mut r = RECT {
                    left: sx.min(cx), top: sy.min(cy),
                    right: sx.max(cx), bottom: sy.max(cy),
                };
                r.left = r.left.max(0);
                r.top = r.top.max(0);
                r.right = r.right.min(self.w);
                r.bottom = r.bottom.min(self.h);
                if r.width() > 0 && r.height() > 0 { Some(r) } else { None }
            }
            _ => None,
        }
    }

    fn paint(&self, dc: HDC) {
        unsafe {
            self.shot.draw_to(dc, 0, 0, self.w, self.h);

            // 半透明黑色遮罩（1x1 黑色 DIB 经 AlphaBlend 拉伸）
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, 1, 1);
            let old = SelectObject(mem, bmp);
            let br = CreateSolidBrush(0);
            FillRect(mem, &make_rect(0, 0, 1, 1), br);
            DeleteObject(br);
            let bf = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 130, AlphaFormat: 0 };
            AlphaBlend(dc, 0, 0, self.w, self.h, mem, 0, 0, 1, 1, bf);
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);

            if let Some(sel) = self.selection() {
                // 选区内恢复原图
                BitBlt(dc, sel.left, sel.top, sel.width(), sel.height(),
                    self.shot.dc(), sel.left, sel.top, SRCCOPY);
                let pen_br = CreateSolidBrush(rgb(255, 205, 60));
                FrameRect(dc, &sel, pen_br);
                FrameRect(dc, &make_rect(sel.left + 1, sel.top + 1, sel.width() - 2, sel.height() - 2), pen_br);
                DeleteObject(pen_br);
                if self.dragging && sel.width() > 0 {
                    draw_text(dc, &format!("{} x {}", sel.width(), sel.height()),
                        sel.right + 4, sel.bottom + 4, 160, 24, 10.0, FW_NORMAL,
                        false, rgb(255, 255, 0), DT_LEFT);
                }
            }

            let bar_br = CreateSolidBrush(rgb(0, 0, 0));
            FillRect(dc, &make_rect(0, 0, self.w, 36), bar_br);
            DeleteObject(bar_br);
            draw_text(dc, "拖动鼠标框选需要监听的文字区域（过滤后为空白的那块），松开确认；按 Esc 取消",
                14, 0, self.w - 28, 36, 10.0, FW_NORMAL, false, rgb(255, 255, 255), DT_LEFT | DT_VCENTER);
        }
    }
}

pub fn draw_text(
    dc: HDC, s: &str, x: i32, y: i32, w: i32, h: i32,
    pt: f32, weight: i32, mono: bool, color: COLORREF, format: UINT,
) {
    unsafe {
        let dpi = dpi_factor(ptr::null_mut());
        let px = -((pt * dpi / 72.0).round() as i32);
        let face = wide(if mono { "Consolas" } else { "Microsoft YaHei UI" });
        let font = CreateFontW(px, 0, 0, 0, weight, 0, 0, 0,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY, DEFAULT_PITCH_FF_DONTCARE, face.as_ptr());
        let old = SelectObject(dc, font);
        SetTextColor(dc, color);
        SetBkMode(dc, TRANSPARENT);
        let mut rc = make_rect(x, y, w, h);
        let ws = wide(s);
        DrawTextW(dc, ws.as_ptr(), -1, &mut rc,
            DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | format);
        SelectObject(dc, old);
        DeleteObject(font);
    }
}

pub fn select_region() -> Option<Region> {
    let vs = grab_virtual_screen()?;
    let shot = MemBitmap::from_bgra(&vs.bgra, vs.w, vs.h)?;
    let mut st = Box::new(RegionState {
        x: vs.x, y: vs.y, w: vs.w, h: vs.h, shot,
        start: None, cur: None, dragging: false, result: None,
    });
    unsafe {
        let hinst = GetModuleHandleW(ptr::null());
        let cls = wide("KeywordClickerRegion");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_CROSS),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(), lpszClassName: cls.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);
        INIT_PARAM.with(|c| c.set(&mut *st as *mut RegionState as *mut c_void));
        let hwnd = CreateWindowExW(WS_EX_TOPMOST, cls.as_ptr(), wide("框选文字区域").as_ptr(),
            WS_POPUP | WS_VISIBLE, vs.x, vs.y, vs.w, vs.h,
            ptr::null_mut(), ptr::null_mut(), hinst, ptr::null_mut());
        if hwnd.is_null() { return None; }
        SetForegroundWindow(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg = MSG {
            hwnd: ptr::null_mut(), message: 0, wParam: 0, lParam: 0, time: 0, pt: POINT::default(),
        };
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    st.result
}
