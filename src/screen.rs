use std::ffi::c_void;
use std::ptr;

use crate::win32::*;

// GDI 对象由单个线程独占使用，允许随所有权转移到初筛线程。
unsafe impl Send for ScreenCapture {}

/// 截屏帧来源抽象：生产环境是 GDI 截屏，--e2e 用合成帧源走同一条监听流水线。
pub trait FrameSource: Send {
    fn grab(&self, x: i32, y: i32) -> bool;
    fn bgra(&self) -> &[u8];
    fn w(&self) -> usize;
    fn h(&self) -> usize;
}

impl FrameSource for ScreenCapture {
    fn grab(&self, x: i32, y: i32) -> bool { ScreenCapture::grab(self, x, y) }
    fn bgra(&self) -> &[u8] { ScreenCapture::bgra(self) }
    fn w(&self) -> usize { self.w }
    fn h(&self) -> usize { self.h }
}

pub struct ScreenCapture {
    desktop: HDC,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: usize,
    h: usize,
}

impl ScreenCapture {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let desktop = GetDC(ptr::null_mut());
            if desktop.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(desktop);
            if dc.is_null() {
                ReleaseDC(ptr::null_mut(), desktop);
                return None;
            }
            let mut bmi = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut pv: *mut c_void = ptr::null_mut();
            let bmp = CreateDIBSection(desktop, &mut bmi, DIB_RGB_COLORS, &mut pv, ptr::null_mut(), 0);
            if bmp.is_null() || pv.is_null() {
                DeleteDC(dc);
                ReleaseDC(ptr::null_mut(), desktop);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Self {
                desktop, dc, bmp, old,
                bits: pv as *mut u8,
                w: w as usize,
                h: h as usize,
            })
        }
    }

    pub fn grab(&self, x: i32, y: i32) -> bool {
        unsafe {
            BitBlt(self.dc, 0, 0, self.w as i32, self.h as i32,
                self.desktop, x, y, SRCCOPY | CAPTUREBLT) != FALSE
        }
    }

    pub fn bgra(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.w * self.h * 4) }
    }
}

pub fn count_bright_bgra(bgra: &[u8], lum_threshold: u32) -> usize {
    let mut count = 0usize;
    for px in bgra.chunks_exact(4) {
        let lum = (px[2] as u32 * 77 + px[1] as u32 * 150 + px[0] as u32 * 29) >> 8;
        if lum >= lum_threshold {
            count += 1;
        }
    }
    count
}

/// 一次扫描同时得到亮像素数与画面签名（亮像素位置哈希），用于「内容是否变化」判定。
pub fn bright_count_and_sig(bgra: &[u8], lum_threshold: u32) -> (usize, u64) {
    let mut count = 0usize;
    let mut sig = 0xcbf29ce484222325u64;
    for (i, px) in bgra.chunks_exact(4).enumerate() {
        let lum = (px[2] as u32 * 77 + px[1] as u32 * 150 + px[0] as u32 * 29) >> 8;
        if lum >= lum_threshold {
            count += 1;
            if i & 3 == 0 {
                sig ^= i as u64;
                sig = sig.wrapping_mul(0x100000001b3);
            }
        }
    }
    (count, sig)
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
            ReleaseDC(ptr::null_mut(), self.desktop);
        }
    }
}

pub struct VirtualScreen {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

pub fn grab_virtual_screen() -> Option<VirtualScreen> {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let cap = ScreenCapture::new(w, h)?;
        if !cap.grab(x, y) { return None; }
        Some(VirtualScreen { x, y, w, h, bgra: cap.bgra().to_vec() })
    }
}

unsafe fn make_dib(dc: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut u8)> {
    let mut bmi = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut pv: *mut c_void = ptr::null_mut();
    let bmp = CreateDIBSection(dc, &mut bmi, DIB_RGB_COLORS, &mut pv, ptr::null_mut(), 0);
    if bmp.is_null() || pv.is_null() {
        if !bmp.is_null() { DeleteObject(bmp); }
        return None;
    }
    Some((bmp, pv as *mut u8))
}

/// GDI 高质量缩放（小图放大 2 倍提升 OCR 识别率）。
pub fn resize_bgra(src: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || nw == 0 || nh == 0 || src.len() < w * h * 4 {
        return None;
    }
    unsafe {
        let desk = GetDC(ptr::null_mut());
        if desk.is_null() { return None; }
        let dc_src = CreateCompatibleDC(desk);
        let dc_dst = CreateCompatibleDC(desk);
        let res = (|| {
            let (bs, ps) = make_dib(dc_src, w as i32, h as i32)?;
            let (bd, pd) = make_dib(dc_dst, nw as i32, nh as i32)?;
            ptr::copy_nonoverlapping(src.as_ptr(), ps, w * h * 4);
            let old_s = SelectObject(dc_src, bs);
            let old_d = SelectObject(dc_dst, bd);
            SetStretchBltMode(dc_dst, 4); // HALFTONE
            StretchBlt(dc_dst, 0, 0, nw as i32, nh as i32,
                dc_src, 0, 0, w as i32, h as i32, SRCCOPY);
            let out = std::slice::from_raw_parts(pd, nw * nh * 4).to_vec();
            SelectObject(dc_src, old_s);
            SelectObject(dc_dst, old_d);
            DeleteObject(bs);
            DeleteObject(bd);
            Some(out)
        })();
        DeleteDC(dc_src);
        DeleteDC(dc_dst);
        ReleaseDC(ptr::null_mut(), desk);
        res
    }
}

/// 把 BGRA 像素画到指定 HDC（用于框选遮罩底图与 --smoke 截图）。
pub struct MemBitmap {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
}

impl MemBitmap {
    pub fn from_bgra(bgra: &[u8], w: i32, h: i32) -> Option<Self> {
        unsafe {
            let desk = GetDC(ptr::null_mut());
            if desk.is_null() { return None; }
            let dc = CreateCompatibleDC(desk);
            ReleaseDC(ptr::null_mut(), desk);
            if dc.is_null() { return None; }
            let (bmp, bits) = make_dib(dc, w, h)?;
            if bgra.len() >= (w as usize) * (h as usize) * 4 {
                ptr::copy_nonoverlapping(bgra.as_ptr(), bits, (w as usize) * (h as usize) * 4);
            }
            let old = SelectObject(dc, bmp);
            Some(Self { dc, bmp, old })
        }
    }

    pub fn draw_to(&self, dest: HDC, x: i32, y: i32, w: i32, h: i32) {
        unsafe { BitBlt(dest, x, y, w, h, self.dc, 0, 0, SRCCOPY); }
    }

    pub fn dc(&self) -> HDC { self.dc }
}

impl Drop for MemBitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// 可绘制的内存画布（top-down 32bpp），用于合成自检图与 --smoke 界面截图。
pub struct MemoryCanvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: usize,
    h: usize,
}

impl MemoryCanvas {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 { return None; }
        unsafe {
            let desk = GetDC(ptr::null_mut());
            if desk.is_null() { return None; }
            let dc = CreateCompatibleDC(desk);
            ReleaseDC(ptr::null_mut(), desk);
            if dc.is_null() { return None; }
            let (bmp, bits) = make_dib(dc, w, h)?;
            let old = SelectObject(dc, bmp);
            Some(Self { dc, bmp, old, bits, w: w as usize, h: h as usize })
        }
    }

    pub fn dc(&self) -> HDC { self.dc }
    pub fn size(&self) -> (usize, usize) { (self.w, self.h) }
    pub fn bgra(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.w * self.h * 4) }
    }
}

impl Drop for MemoryCanvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}
