//! Canonical DIBV5 uses top-down 32-bit BGRA, sRGB and explicit channel masks.
use crate::clipboard::LIMIT;
use std::io::Cursor;

const HEADER: usize = 124;
// A compressed 4K screenshot fits on the wire while its native BGRA surface needs 32 MiB.
pub const DIB_LIMIT: usize = 64 * 1024 * 1024 + HEADER;
const MASKS: [u32; 4] = [0x00ff0000, 0x0000ff00, 0x000000ff, 0xff000000];
fn pixel_bytes(w: u32, h: u32) -> Result<usize, &'static str> {
    w.checked_mul(h)
        .and_then(|p| p.checked_mul(4))
        .filter(|&n| n > 0 && n as usize <= DIB_LIMIT - HEADER)
        .map(|n| n as usize)
        .ok_or("image dimensions exceed limit")
}
fn rgba(png: &[u8]) -> Result<(u32, u32, Vec<u8>), &'static str> {
    if png.len() > LIMIT {
        return Err("oversized PNG");
    }
    let mut decoder =
        png::Decoder::new_with_limits(Cursor::new(png), png::Limits { bytes: DIB_LIMIT });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| "invalid PNG")?;
    let (w, h) = (reader.info().width, reader.info().height);
    let n = pixel_bytes(w, h)?;
    if reader.info().animation_control.is_some() || reader.output_buffer_size() > n {
        return Err("unsupported PNG");
    }
    let mut raw = vec![0; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut raw)
        .map_err(|_| "invalid PNG data")?;
    reader.finish().map_err(|_| "incomplete PNG")?;
    if info.color_type == png::ColorType::Rgba {
        return Ok((w, h, raw));
    }
    let mut out = Vec::with_capacity(n);
    for pixel in raw[..info.buffer_size()].chunks_exact(info.color_type.samples()) {
        let value = match pixel {
            [g] => [*g, *g, *g, 255],
            [g, a] => [*g, *g, *g, *a],
            [r, g, b] => [*r, *g, *b, 255],
            _ => return Err("unsupported PNG color"),
        };
        out.extend_from_slice(&value);
    }
    Ok((w, h, out))
}
/// GlobalSize may include allocator padding. Only bytes through IEND belong to the item.
pub fn png_file_length(bytes: &[u8]) -> Result<usize, &'static str> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("invalid PNG signature");
    }
    let mut offset = 8usize;
    while let Some(chunk) = bytes.get(offset..).filter(|b| b.len() >= 12) {
        let size = u32::from_be_bytes(chunk[..4].try_into().unwrap()) as usize;
        let end = offset
            .checked_add(12)
            .and_then(|n| n.checked_add(size))
            .filter(|&n| n <= bytes.len() && n <= LIMIT)
            .ok_or("invalid PNG chunk length")?;
        if &chunk[4..8] == b"IEND" {
            return if size == 0 {
                Ok(end)
            } else {
                Err("invalid IEND")
            };
        }
        offset = end;
    }
    Err("incomplete PNG")
}
pub fn validate_png(png: &[u8]) -> Result<(), &'static str> {
    rgba(png).map(|_| ())
}
pub fn png_to_dib(png: &[u8]) -> Result<Vec<u8>, &'static str> {
    let (w, h, mut pixels) = rgba(png)?;
    for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let mut out = vec![0; HEADER];
    for (offset, value) in [
        (0, 124),
        (4, w),
        (8, (-(h as i32)) as u32),
        (12, 0x0020_0001),
        (16, 3),
        (20, pixels.len() as u32),
        (40, MASKS[0]),
        (44, MASKS[1]),
        (48, MASKS[2]),
        (52, MASKS[3]),
        (56, 0x73524742),
        (108, 4),
    ] {
        out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    out.extend(pixels);
    Ok(out)
}
pub fn dib_to_png(dib: &[u8]) -> Result<Vec<u8>, &'static str> {
    if !(40..=DIB_LIMIT).contains(&dib.len()) {
        return Err("invalid DIB size");
    }
    let u = |i: usize| u32::from_le_bytes(dib[i..i + 4].try_into().unwrap());
    let header = u(0) as usize;
    if !matches!(header, 40 | 108 | 124) || dib.len() < header {
        return Err("unsupported DIB header");
    }
    let w = u(4);
    let signed = u(8) as i32;
    let h = signed.unsigned_abs();
    let n = pixel_bytes(w, h)?;
    let bits = u(12) >> 16;
    let compression = u(16);
    if u(12) as u16 != 1
        || !matches!((bits, compression), (24 | 32, 0) | (32, 3))
        || u(32) != 0
        || (header == 124 && (u(112) != 0 || u(116) != 0))
    {
        return Err("unsupported DIB pixel format");
    }
    let start = if header == 40 && compression == 3 {
        52
    } else {
        header
    };
    if dib.len() < start {
        return Err("truncated DIB channel masks");
    }
    let alpha = compression == 3 && header >= 108 && u(52) == MASKS[3];
    if compression == 3
        && ((0..3).any(|i| u(40 + i * 4) != MASKS[i])
            || (header >= 108 && !matches!(u(52), 0 | 0xff000000)))
    {
        return Err("unsupported DIB masks");
    }
    let channels = (bits / 8) as usize;
    let row_bytes = w as usize * channels;
    let stride = row_bytes.next_multiple_of(4);
    let rows = dib
        .get(start..)
        .and_then(|b| b.get(..stride.checked_mul(h as usize)?))
        .ok_or("truncated DIB pixels")?;
    let mut pixels = Vec::with_capacity(n);
    for y in 0..h as usize {
        let row = if signed < 0 { y } else { h as usize - 1 - y };
        for p in rows[row * stride..row * stride + row_bytes].chunks_exact(channels) {
            pixels.extend_from_slice(&[p[2], p[1], p[0], if alpha { p[3] } else { 255 }]);
        }
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|_| "PNG encoder failed")?;
        writer
            .write_image_data(&pixels)
            .map_err(|_| "PNG encoding failed")?;
    }
    if out.len() > LIMIT {
        return Err("oversized PNG");
    }
    Ok(out)
}
