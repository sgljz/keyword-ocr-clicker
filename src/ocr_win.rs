//! 旧版 Windows.Media.Ocr 直连桥：仅保留给 --e2e 作基线对照，运行期监听链路不再使用。
#![allow(dead_code)]
//! 内存 BGRA 经 DataWriter -> IBuffer -> SoftwareBitmap 直接送入 WinRT OCR。

use std::time::{Duration, Instant};

use windows::Foundation::AsyncStatus;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::screen::resize_bgra;

const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

pub struct WinOcrBridge {
    engine: Option<OcrEngine>,
    com_initialized: bool,
    pub language: String,
}

impl WinOcrBridge {
    pub fn new() -> Self {
        Self { engine: None, com_initialized: false, language: String::new() }
    }

    pub fn is_ready(&self) -> bool {
        self.engine.is_some()
    }

    pub fn start(&mut self) -> Result<String, String> {
        if self.engine.is_some() {
            return Ok(self.language.clone());
        }
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            self.com_initialized = true;
        } else if hr.0 != RPC_E_CHANGED_MODE {
            return Err(format!("OCR 服务启动异常：COM 初始化失败 {:?}", hr));
        }
        let engine = match OcrEngine::TryCreateFromUserProfileLanguages() {
            Ok(e) => e,
            Err(_) => {
                let langs = OcrEngine::AvailableRecognizerLanguages()
                    .map_err(|e| format!("OCR 服务启动失败：无可用识别语言 {:?}", e))?;
                let first = langs.First()
                    .map_err(|e| format!("OCR 服务启动失败：{:?}", e))?;
                let lang = first.Current()
                    .map_err(|e| format!("OCR 服务启动失败：{:?}", e))?;
                OcrEngine::TryCreateFromLanguage(&lang)
                    .map_err(|e| format!("OCR 服务启动失败：{:?}", e))?
            }
        };
        let tag = engine.RecognizerLanguage()
            .and_then(|l| l.LanguageTag())
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        self.language = tag.clone();
        self.engine = Some(engine);
        Ok(tag)
    }

    pub fn recognize(&mut self, bgra: &[u8], w: usize, h: usize) -> Result<(String, i64), String> {
        let engine = self.engine.as_ref().ok_or_else(|| "OCR 服务未启动".to_string())?;
        if w == 0 || h == 0 || bgra.len() < w * h * 4 {
            return Err("OCR 调用异常：图像尺寸无效".to_string());
        }

        let max_dim = w.max(h) as f64;
        let mut f = 1.0f64;
        if h < 180 { f = 2.0; }
        if max_dim * f > 2400.0 { f = (2400.0 / max_dim).max(1.0); }
        let (send_bgra, sw, sh) = if f > 1.05 {
            let nw = (w as f64 * f).round() as usize;
            let nh = (h as f64 * f).round() as usize;
            match resize_bgra(bgra, w, h, nw, nh) {
                Some(buf) => (buf, nw, nh),
                None => (bgra.to_vec(), w, h),
            }
        } else {
            (bgra.to_vec(), w, h)
        };
        // GDI 32bpp DIB 的 alpha 字节恒为 0，WinRT 识别前统一置为不透明
        let mut opaque = send_bgra;
        for px in opaque.chunks_exact_mut(4) {
            px[3] = 255;
        }

        let t0 = Instant::now();
        let writer = DataWriter::new()
            .map_err(|e| format!("OCR 调用异常：DataWriter {:?}", e))?;
        writer.WriteBytes(&opaque)
            .map_err(|e| format!("OCR 调用异常：WriteBytes {:?}", e))?;
        let buffer = writer.DetachBuffer()
            .map_err(|e| format!("OCR 调用异常：DetachBuffer {:?}", e))?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer, BitmapPixelFormat::Bgra8, sw as i32, sh as i32,
        ).map_err(|e| format!("OCR 调用异常：SoftwareBitmap {:?}", e))?;

        let op = engine.RecognizeAsync(&bitmap)
            .map_err(|e| format!("OCR 调用异常：RecognizeAsync {:?}", e))?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match op.Status().map_err(|e| format!("OCR 调用异常：Status {:?}", e))? {
                AsyncStatus::Completed => break,
                AsyncStatus::Started => {
                    if Instant::now() >= deadline {
                        return Err("OCR 响应超时".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                st => return Err(format!("OCR 异步状态异常：{:?}", st)),
            }
        }
        let result = op.GetResults()
            .map_err(|e| format!("OCR 调用异常：GetResults {:?}", e))?;
        let text = result.Text()
            .map_err(|e| format!("OCR 调用异常：Text {:?}", e))?
            .to_string_lossy();
        let ms = t0.elapsed().as_millis() as i64;
        Ok((text, ms))
    }

    pub fn stop(&mut self) {
        self.engine = None;
        self.language.clear();
        if self.com_initialized {
            unsafe { CoUninitialize(); }
            self.com_initialized = false;
        }
    }
}

impl Drop for WinOcrBridge {
    fn drop(&mut self) {
        self.stop();
    }
}
