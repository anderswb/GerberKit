use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbaImage};

use super::{ExportBackground, HeadlessRenderError, PNG_SIGNATURE};

/// Convert an [`ExportBackground`] into a linear `wgpu::Color` clear value.
#[inline]
pub fn background_clear_color(background: ExportBackground) -> wgpu::Color {
    match background {
        ExportBackground::Solid([r, g, b]) => wgpu::Color {
            r: f64::from(r) / 255.0,
            g: f64::from(g) / 255.0,
            b: f64::from(b) / 255.0,
            a: 1.0,
        },
        ExportBackground::Transparent => wgpu::Color::TRANSPARENT,
    }
}

/// Convert premultiplied RGBA pixels (from `PREMULTIPLIED_ALPHA_BLENDING` readback)
/// into straight alpha in place.
pub fn unpremultiply_rgba_in_place(image: &mut RgbaImage) {
    for px in image.pixels_mut() {
        let a = px[3];
        if a > 0 && a < 255 {
            let a_f = f32::from(a) / 255.0;
            px[0] = (f32::from(px[0]) / a_f).round().clamp(0.0, 255.0) as u8;
            px[1] = (f32::from(px[1]) / a_f).round().clamp(0.0, 255.0) as u8;
            px[2] = (f32::from(px[2]) / a_f).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Encode an `RgbaImage` as PNG bytes with a standard `pHYs` DPI metadata chunk inserted after
/// `IHDR` when `dpi` is finite and positive.
pub fn encode_png_with_dpi(image: &RgbaImage, dpi: f64) -> Result<Vec<u8>, HeadlessRenderError> {
    let mut raw = Vec::new();
    let encoder = PngEncoder::new(&mut raw);
    encoder
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| HeadlessRenderError::Encode(e.to_string()))?;
    if dpi.is_finite() && dpi > 0.0 {
        inject_png_phys_chunk(&raw, dpi)
    } else {
        Ok(raw)
    }
}

/// Encode an `RgbaImage` as PNG with `pHYs` DPI metadata and write it to `path`.
pub fn save_png_with_dpi(
    path: &Path,
    image: &RgbaImage,
    dpi: f64,
) -> Result<(), HeadlessRenderError> {
    let bytes = encode_png_with_dpi(image, dpi)?;
    std::fs::write(path, bytes).map_err(|e| HeadlessRenderError::Encode(e.to_string()))
}

/// Insert or replace a standard PNG `pHYs` chunk (`unit = 1` meter) immediately after `IHDR`.
///
/// Any existing `pHYs` chunk between `IHDR` and `IEND` is removed so the output contains
/// exactly one `pHYs` chunk reflecting `dpi`.
pub fn inject_png_phys_chunk(png_bytes: &[u8], dpi: f64) -> Result<Vec<u8>, HeadlessRenderError> {
    if !dpi.is_finite() || dpi <= 0.0 {
        return Ok(png_bytes.to_vec());
    }
    if png_bytes.len() < 8 + 12 || &png_bytes[..8] != PNG_SIGNATURE {
        return Err(HeadlessRenderError::Encode(
            "invalid PNG header while inserting pHYs chunk".to_string(),
        ));
    }
    let ihdr_len = u32::from_be_bytes([png_bytes[8], png_bytes[9], png_bytes[10], png_bytes[11]]);
    let ihdr_type = &png_bytes[12..16];
    let ihdr_end = 8usize
        .checked_add(12)
        .and_then(|n| n.checked_add(ihdr_len as usize))
        .ok_or_else(|| HeadlessRenderError::Encode("IHDR length overflow".to_string()))?;
    if ihdr_type != b"IHDR" || ihdr_end > png_bytes.len() {
        return Err(HeadlessRenderError::Encode(
            "missing or truncated IHDR chunk while inserting pHYs chunk".to_string(),
        ));
    }

    let ppm = (dpi / 0.0254).round().clamp(1.0, f64::from(u32::MAX)) as u32;
    let ppm_bytes = ppm.to_be_bytes();

    // Chunk payload: type (4) + data (9: x_ppm, y_ppm, unit=1 meter)
    let mut type_and_data = [0u8; 13];
    type_and_data[0..4].copy_from_slice(b"pHYs");
    type_and_data[4..8].copy_from_slice(&ppm_bytes);
    type_and_data[8..12].copy_from_slice(&ppm_bytes);
    type_and_data[12] = 1; // meters
    let crc = crc32_ieee(&type_and_data);

    let mut out = Vec::with_capacity(png_bytes.len() + 21);
    out.extend_from_slice(&png_bytes[..ihdr_end]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(&type_and_data);
    out.extend_from_slice(&crc.to_be_bytes());

    let mut offset = ihdr_end;
    while offset < png_bytes.len() {
        let header_end = offset
            .checked_add(8)
            .ok_or_else(|| HeadlessRenderError::Encode("PNG chunk offset overflow".to_string()))?;
        if header_end > png_bytes.len() {
            return Err(HeadlessRenderError::Encode(
                "truncated PNG chunk header while updating pHYs chunk".to_string(),
            ));
        }
        let chunk_len = u32::from_be_bytes([
            png_bytes[offset],
            png_bytes[offset + 1],
            png_bytes[offset + 2],
            png_bytes[offset + 3],
        ]) as usize;
        let chunk_type = &png_bytes[offset + 4..offset + 8];
        let chunk_end = offset
            .checked_add(12)
            .and_then(|n| n.checked_add(chunk_len))
            .ok_or_else(|| HeadlessRenderError::Encode("PNG chunk length overflow".to_string()))?;
        if chunk_end > png_bytes.len() {
            return Err(HeadlessRenderError::Encode(
                "truncated PNG chunk body while updating pHYs chunk".to_string(),
            ));
        }
        if chunk_type != b"pHYs" {
            out.extend_from_slice(&png_bytes[offset..chunk_end]);
        }
        offset = chunk_end;
        if chunk_type == b"IEND" {
            if offset < png_bytes.len() {
                out.extend_from_slice(&png_bytes[offset..]);
            }
            break;
        }
    }
    Ok(out)
}

pub(super) fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
