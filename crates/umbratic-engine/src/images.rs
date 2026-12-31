//! Fast image header inspection and thumbnail downscaling for kept screenshots and pictures.

use std::io::Cursor;

use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Filter, Limits, Transformations};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::JpegDecoder;

const MIN_RESIZE_BYTES: usize = 48 * 1024;
const MAX_DECODE_PIXELS: u64 = 64_000_000;
const MAX_DECODE_MEMORY: usize = 128 << 20;
const MAX_DIMENSION: u32 = 65_535;
const BUCKETS: [u32; 5] = [128, 256, 512, 1280, 2048];

pub fn bucket_max_px(max_px: u32) -> u32 {
    BUCKETS.into_iter().find(|&b| max_px <= b).unwrap_or(BUCKETS[BUCKETS.len() - 1])
}

/// Reads `(width, height)` in pixels from an image's header (PNG, JPEG, GIF, WebP) without decoding pixels.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        (u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]), u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]))
    } else if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        (u32::from(u16::from_le_bytes([bytes[6], bytes[7]])), u32::from(u16::from_le_bytes([bytes[8], bytes[9]])))
    } else if bytes.len() >= 25 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        webp_dimensions(bytes)?
    } else if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        jpeg_dimensions(bytes)?
    } else {
        return None;
    };
    (w > 0 && h > 0 && w <= MAX_DIMENSION && h <= MAX_DIMENSION).then_some((w, h))
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match &bytes[12..16] {
        b"VP8 " if bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] => {
            Some((u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff), u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff)))
        }
        b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" if bytes.len() >= 30 => {
            Some((u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1, u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1))
        }
        _ => None,
    }
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != 0xff {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        let &marker = bytes.get(i)?;
        i += 1;
        if marker == 0x00 || marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            continue;
        }
        if matches!(marker, 0xd9 | 0xda) || i + 2 > bytes.len() {
            return None;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if seg_len < 7 {
                return None;
            }
            return Some((u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]])), u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]))));
        }
        i += seg_len;
    }
    None
}

pub fn thumbnail(bytes: &[u8], media_type: &str, max_px: u32) -> Option<(Vec<u8>, &'static str)> {
    if max_px == 0 || bytes.len() <= MIN_RESIZE_BYTES || !matches!(media_type, "image/png" | "image/jpeg") {
        return None;
    }
    let (src_w, src_h) = dimensions(bytes)?;
    if src_w.max(src_h) <= max_px || u64::from(src_w) * u64::from(src_h) > MAX_DECODE_PIXELS {
        return None;
    }
    let (pixels, w, h, ch) = if media_type == "image/png" { decode_png(bytes)? } else { decode_jpeg(bytes)? };
    if w == 0 || h == 0 || w.max(h) <= max_px {
        return None;
    }
    let (dst_w, dst_h) = if w >= h {
        let dw = max_px.min(w).max(1);
        (dw, ((u64::from(h) * u64::from(dw) + u64::from(w) / 2) / u64::from(w)).max(1) as u32)
    } else {
        let dh = max_px.min(h).max(1);
        (((u64::from(w) * u64::from(dh) + u64::from(h) / 2) / u64::from(h)).max(1) as u32, dh)
    };
    let encoded = encode_fast_png(&box_downscale(&pixels, (w, h), (dst_w, dst_h), ch), dst_w, dst_h, ch)?;
    (encoded.len() < bytes.len()).then_some((encoded, "image/png"))
}

pub fn scale_png(bytes: &[u8], dst_w: u32, dst_h: u32, crop_top_to_aspect: bool) -> Option<Vec<u8>> {
    if dst_w == 0 || dst_h == 0 {
        return None;
    }
    let (mut pixels, mut w, mut h, ch) = decode_png(bytes)?;
    if w == 0 || h == 0 {
        return None;
    }
    if crop_top_to_aspect {
        let target_h = (u64::from(w) * u64::from(dst_h) / u64::from(dst_w)).max(1) as u32;
        if target_h < h {
            h = target_h;
            pixels.truncate((w as usize) * (h as usize) * ch);
        } else {
            let target_w = (u64::from(h) * u64::from(dst_w) / u64::from(dst_h)).max(1) as u32;
            if target_w < w {
                let (row_in, row_out, x_off) = ((w as usize) * ch, (target_w as usize) * ch, ((w - target_w) as usize / 2) * ch);
                let mut cropped = Vec::with_capacity(row_out * (h as usize));
                for y in 0..h as usize {
                    cropped.extend_from_slice(&pixels[y * row_in + x_off..y * row_in + x_off + row_out]);
                }
                (pixels, w) = (cropped, target_w);
            }
        }
    }
    let resized = if w == dst_w && h == dst_h { pixels } else { box_downscale(&pixels, (w, h), (dst_w, dst_h), ch) };
    encode_fast_png(&resized, dst_w, dst_h, ch)
}

fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, usize)> {
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: MAX_DECODE_MEMORY });
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS {
        return None;
    }
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let out = reader.next_frame(&mut buf).ok()?;
    buf.truncate(out.buffer_size());
    match out.color_type {
        ColorType::Rgb => Some((buf, out.width, out.height, 3)),
        ColorType::Rgba => Some((buf, out.width, out.height, 4)),
        ColorType::Grayscale => Some((buf.iter().flat_map(|&g| [g, g, g]).collect(), out.width, out.height, 3)),
        ColorType::GrayscaleAlpha => Some((buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(), out.width, out.height, 4)),
        ColorType::Indexed => None,
    }
}

fn decode_jpeg(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, usize)> {
    let mut decoder = JpegDecoder::new(Cursor::new(bytes));
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS {
        return None;
    }
    let decoded = decoder.decode().ok()?;
    let space = decoder.output_colorspace().unwrap_or(ColorSpace::RGB);
    if space == ColorSpace::Luma {
        return Some((decoded.iter().flat_map(|&g| [g, g, g]).collect(), w, h, 3));
    }
    matches!(space, ColorSpace::RGB | ColorSpace::RGBA).then_some((decoded, w, h, space.num_components()))
}

fn avg_box(src: &[u8], row_stride: usize, xs: (usize, usize), ys: (usize, usize), dst: &mut [u8]) {
    let ch = dst.len();
    let count = ((xs.1 - xs.0) * (ys.1 - ys.0)) as u32;
    let mut sum = [count / 2; 4];
    for sy in ys.0..ys.1 {
        let row = &src[sy * row_stride..];
        for sx in xs.0..xs.1 {
            for c in 0..ch {
                sum[c] += u32::from(row[sx * ch + c]);
            }
        }
    }
    for c in 0..ch {
        dst[c] = (sum[c] / count) as u8;
    }
}

fn box_downscale(src: &[u8], (src_w, src_h): (u32, u32), (dst_w, dst_h): (u32, u32), ch: usize) -> Vec<u8> {
    let (sw, sh, dw, dh) = (src_w as usize, src_h as usize, dst_w as usize, dst_h as usize);
    let (mut out, row_stride) = (vec![0u8; dw * dh * ch], sw * ch);
    let x_spans: Vec<(usize, usize)> = (0..dw).map(|dx| (dx * sw / dw, ((dx + 1) * sw / dw).max(dx * sw / dw + 1).min(sw))).collect();
    for dy in 0..dh {
        let ys = (dy * sh / dh, ((dy + 1) * sh / dh).max(dy * sh / dh + 1).min(sh));
        let dst_row = &mut out[dy * dw * ch..(dy + 1) * dw * ch];
        for (dx, &xs) in x_spans.iter().enumerate() {
            avg_box(src, row_stride, xs, ys, &mut dst_row[dx * ch..(dx + 1) * ch]);
        }
    }
    out
}

fn encode_fast_png(pixels: &[u8], w: u32, h: u32, ch: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((pixels.len() / 6).max(4096));
    {
        let mut enc = Encoder::new(&mut out, w, h);
        enc.set_color(if ch == 4 { ColorType::Rgba } else { ColorType::Rgb });
        enc.set_depth(BitDepth::Eight);
        enc.set_compression(Compression::Fast);
        enc.set_filter(Filter::Sub);
        enc.write_header().ok()?.write_image_data(pixels).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_png(w: u32, h: u32, rgba: bool) -> Vec<u8> {
        let ch = if rgba { 4 } else { 3 };
        let mut pixels = vec![0u8; (w * h) as usize * ch];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) as usize) * ch;
                let v = ((x.wrapping_mul(37) ^ y.wrapping_mul(17) ^ (x.wrapping_add(y) >> 2)) & 0xff) as u8;
                pixels[i] = v;
                pixels[i + 1] = v.wrapping_add(64);
                pixels[i + 2] = v.wrapping_add(128);
                if rgba {
                    pixels[i + 3] = 255;
                }
            }
        }
        let mut out = Vec::new();
        {
            let mut enc = Encoder::new(&mut out, w, h);
            enc.set_color(if rgba { ColorType::Rgba } else { ColorType::Rgb });
            enc.set_depth(BitDepth::Eight);
            enc.set_compression(Compression::Fast);
            enc.write_header().unwrap().write_image_data(&pixels).unwrap();
        }
        out
    }

    #[test]
    fn parses_png_gif_jpeg_and_webp_dimensions_from_headers() {
        assert_eq!(dimensions(&make_png(640, 360, false)), Some((640, 360)));
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&200u16.to_le_bytes());
        assert_eq!(dimensions(&gif), Some((320, 200)));
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x04, 0x38, 0x07, 0x80, 0x03, 0x01, 0x11, 0x00, 0xff, 0xd9];
        assert_eq!(dimensions(&jpeg), Some((1920, 1080)));
        let mut webp = b"RIFF\x1e\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x00\x00\x00\x00".to_vec();
        let (w, h) = (1280u32 - 1, 720u32 - 1);
        webp.extend_from_slice(&[w as u8, (w >> 8) as u8, (w >> 16) as u8, h as u8, (h >> 8) as u8, (h >> 16) as u8]);
        assert_eq!(dimensions(&webp), Some((1280, 720)));
        assert_eq!(dimensions(b"not an image"), None);
    }

    #[test]
    fn buckets_sizes_for_cache_reuse() {
        for (input, expected) in [(64, 128), (128, 128), (200, 256), (400, 512), (1040, 1280), (1920, 2048), (9999, 2048)] {
            assert_eq!(bucket_max_px(input), expected);
        }
    }

    #[test]
    fn downscales_large_png_and_skips_small_ones() {
        assert!(thumbnail(&make_png(200, 120, false), "image/png", 512).is_none());
        let large = make_png(2000, 1200, true);
        assert!(large.len() > MIN_RESIZE_BYTES);
        let (thumb, media_type) = thumbnail(&large, "image/png", 512).expect("downscaled thumbnail");
        assert_eq!(media_type, "image/png");
        assert_eq!(dimensions(&thumb), Some((512, 307)));
        assert!(thumb.len() < large.len() / 4);
    }
}
