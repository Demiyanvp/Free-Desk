//! Кодирование/декодирование кадров экрана в JPEG.

use image::codecs::jpeg::JpegEncoder;
use image::ImageError;

/// Закодировать RGBA-кадр в JPEG с заданным качеством (20..=90).
pub fn encode_jpeg(img: &image::RgbaImage, quality: u8) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(img)
        .map_err(std::io::Error::other)?;
    Ok(buf)
}

/// Декодировать JPEG в динамическое изображение.
pub fn decode_jpeg(data: &[u8]) -> Result<image::DynamicImage, ImageError> {
    image::load_from_memory(data)
}
