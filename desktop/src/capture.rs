//! Захват экрана через `scrap` + кодирование в JPEG.

use image::RgbaImage;
use scrap::{Capturer, Display};
use std::io::ErrorKind;
use std::time::Duration;

pub struct Capture {
    capturer: Capturer,
    width: usize,
    height: usize,
}

impl Capture {
    pub fn new() -> Result<Self, String> {
        let display = Display::primary().map_err(|e| format!("не удалось найти экран: {e}"))?;
        let capturer =
            Capturer::new(display).map_err(|e| format!("не удалось начать захват экрана: {e}"))?;
        let width = capturer.width();
        let height = capturer.height();
        Ok(Self {
            capturer,
            width,
            height,
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Получить следующий кадр в формате RGBA.
    pub fn next_frame(&mut self) -> Result<RgbaImage, String> {
        let (w, h) = (self.width, self.height);
        for _ in 0..200 {
            match self.capturer.frame() {
                Ok(frame) => {
                    let stride = if h > 0 { frame.len() / h } else { w * 4 };
                    if stride < w * 4 {
                        return Err("некорректный размер кадра экрана".to_string());
                    }
                    let mut buf = Vec::with_capacity(w * h * 4);
                    for y in 0..h {
                        let row = &frame[y * stride..y * stride + w * 4];
                        for px in row.chunks_exact(4) {
                            // BGRA -> RGBA
                            buf.push(px[2]);
                            buf.push(px[1]);
                            buf.push(px[0]);
                            buf.push(255);
                        }
                    }
                    return RgbaImage::from_raw(w as u32, h as u32, buf)
                        .ok_or_else(|| "не удалось собрать кадр".to_string());
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(8));
                }
                Err(e) => return Err(format!("ошибка захвата экрана: {e}")),
            }
        }
        Err("экран не отдал кадр за отведённое время".to_string())
    }
}

/// Размер основного экрана без запуска постоянного захвата.
pub fn screen_size() -> (u32, u32) {
    match Display::primary() {
        Ok(d) => (d.width() as u32, d.height() as u32),
        Err(_) => (1920, 1080),
    }
}
