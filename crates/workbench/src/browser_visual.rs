use serde::{Deserialize, Serialize};
use std::io::Cursor;

pub const ROI_TILE_PX: u32 = 32;
const MAX_ROIS: usize = 12;
const MAX_PIXELS: u64 = 40_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualError {
    InvalidBase64,
    InvalidPng(String),
    ImageTooLarge,
    RoiOutOfBounds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoiRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualDiff {
    pub size_changed: bool,
    pub changed_pixels: u64,
    pub total_pixels: u64,
    pub changed_ratio: f64,
    pub rois: Vec<RoiRect>,
    pub rois_omitted: usize,
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len().div_ceil(3) * 4);
    for chunk in raw.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, VisualError> {
    let bytes = text.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(VisualError::InvalidBase64);
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for &c in chunk {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err(VisualError::InvalidBase64),
            };
            n = (n << 6) | u32::from(v);
        }
        n <<= 6 * (4 - chunk.len());
        out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
    }
    Ok(out)
}

pub fn decode_png(raw: &[u8]) -> Result<RgbaImage, VisualError> {
    let invalid = |e: png::DecodingError| VisualError::InvalidPng(e.to_string());
    let mut decoder = png::Decoder::new(Cursor::new(raw));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(invalid)?;
    let (width, height) = reader.info().size();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(VisualError::ImageTooLarge);
    }
    let size = reader
        .output_buffer_size()
        .ok_or(VisualError::ImageTooLarge)?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(invalid)?;
    buf.truncate(info.buffer_size());
    let pixels = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => {
            return Err(VisualError::InvalidPng("palette_not_expanded".to_string()))
        }
    };
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, VisualError> {
    let invalid = |e: png::EncodingError| VisualError::InvalidPng(e.to_string());
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(invalid)?;
    writer.write_image_data(&image.pixels).map_err(invalid)?;
    writer.finish().map_err(invalid)?;
    Ok(out)
}

fn row(image: &RgbaImage, y: u32) -> &[u8] {
    let stride = image.width as usize * 4;
    &image.pixels[y as usize * stride..][..stride]
}

fn group_tiles(mut tiles: Vec<bool>, cols: u32, rows: u32) -> Vec<(u32, u32, u32, u32)> {
    let mut groups = Vec::new();
    for start in 0..tiles.len() {
        if !tiles[start] {
            continue;
        }
        tiles[start] = false;
        let mut stack = vec![start as u32];
        let (mut x0, mut y0, mut x1, mut y1) = (cols, rows, 0, 0);
        while let Some(t) = stack.pop() {
            let (x, y) = (t % cols, t / cols);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            for ny in y.saturating_sub(1)..=(y + 1).min(rows - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(cols - 1) {
                    let n = ny * cols + nx;
                    if std::mem::take(&mut tiles[n as usize]) {
                        stack.push(n);
                    }
                }
            }
        }
        groups.push((x0, y0, x1, y1));
    }
    groups
}

pub fn diff_rgba(before: &RgbaImage, after: &RgbaImage, channel_tolerance: u8) -> VisualDiff {
    let width = before.width.max(after.width);
    let height = before.height.max(after.height);
    let cols = width.div_ceil(ROI_TILE_PX);
    let rows = height.div_ceil(ROI_TILE_PX);
    let mut tiles = vec![false; (cols * rows) as usize];
    let mut changed_pixels = 0u64;
    for y in 0..height {
        let a = if y < before.height {
            row(before, y)
        } else {
            &[]
        };
        let b = if y < after.height { row(after, y) } else { &[] };
        // RATIONALE: identical rows dominate a real page, and a slice comparison skips them cheaply.
        if a == b {
            continue;
        }
        for x in 0..width {
            let i = x as usize * 4;
            let changed = match (a.get(i..i + 4), b.get(i..i + 4)) {
                (Some(p), Some(q)) => p
                    .iter()
                    .zip(q)
                    .any(|(p, q)| p.abs_diff(*q) > channel_tolerance),
                (None, None) => false,
                _ => true,
            };
            if changed {
                changed_pixels += 1;
                tiles[(y / ROI_TILE_PX * cols + x / ROI_TILE_PX) as usize] = true;
            }
        }
    }
    let mut rois: Vec<RoiRect> = group_tiles(tiles, cols, rows)
        .into_iter()
        .map(|(x0, y0, x1, y1)| RoiRect {
            x: x0 * ROI_TILE_PX,
            y: y0 * ROI_TILE_PX,
            width: ((x1 + 1) * ROI_TILE_PX).min(width) - x0 * ROI_TILE_PX,
            height: ((y1 + 1) * ROI_TILE_PX).min(height) - y0 * ROI_TILE_PX,
        })
        .collect();
    rois.sort_by_key(|r| std::cmp::Reverse(u64::from(r.width) * u64::from(r.height)));
    let rois_omitted = rois.len().saturating_sub(MAX_ROIS);
    rois.truncate(MAX_ROIS);
    let total_pixels = u64::from(width) * u64::from(height);
    VisualDiff {
        size_changed: (before.width, before.height) != (after.width, after.height),
        changed_pixels,
        total_pixels,
        changed_ratio: if total_pixels == 0 {
            0.0
        } else {
            changed_pixels as f64 / total_pixels as f64
        },
        rois,
        rois_omitted,
    }
}

pub fn crop(image: &RgbaImage, roi: RoiRect) -> Result<RgbaImage, VisualError> {
    if roi.x >= image.width || roi.y >= image.height || roi.width == 0 || roi.height == 0 {
        return Err(VisualError::RoiOutOfBounds);
    }
    let width = roi.width.min(image.width - roi.x);
    let height = roi.height.min(image.height - roi.y);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in roi.y..roi.y + height {
        pixels.extend_from_slice(&row(image, y)[roi.x as usize * 4..][..width as usize * 4]);
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

pub fn is_ui_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    matches!(
        ext,
        "tsx"
            | "jsx"
            | "ts"
            | "js"
            | "mjs"
            | "css"
            | "scss"
            | "less"
            | "html"
            | "vue"
            | "svelte"
            | "astro"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "woff2"
    )
}
