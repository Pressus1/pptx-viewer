use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use ab_glyph::{Font as _, ScaleFont as _};
use zip::ZipArchive;

use crate::font_store::{fallback_glyph_5x7, FontPaths, RenderFonts};
use crate::ooxml::{
    Color, DeckIndex, Element, FontFamily, GeomKind, SlideScene, TextAlign, TextBody, VertAnchor,
};

pub struct OverlayOpts<'a> {
    pub slide_idx: usize,
    pub total_slides: usize,
    pub show_hud: bool,
    pub show_notes: bool,
    pub show_help: bool,
    pub edit_mode: bool,
    pub editing_text: bool,
    pub selected_id: Option<&'a str>,
    pub status_msg: Option<&'a str>,
    pub transition_label: Option<&'a str>,
    pub notes: &'a str,
}

/// Computes slide viewport (offset_x, offset_y, emu_to_px) inside window dimensions.
pub fn slide_viewport(deck: &DeckIndex, win_w: usize, win_h: usize) -> (f32, f32, f32) {
    let scale_x = win_w as f32 / deck.slide_w_emu;
    let scale_y = win_h as f32 / deck.slide_h_emu;
    let emu_to_px = scale_x.min(scale_y);
    let slide_px_w = deck.slide_w_emu * emu_to_px;
    let slide_px_h = deck.slide_h_emu * emu_to_px;
    let ox = (win_w as f32 - slide_px_w) * 0.5;
    let oy = (win_h as f32 - slide_px_h) * 0.5;
    (ox, oy, emu_to_px)
}

struct ScaledImage {
    x: i32,
    y: i32,
    w: usize,
    h: usize,
    rgba: Vec<u8>, // 4 bytes/px (R,G,B,A) already cropped & scaled to exact on-screen size
}

/// Decodes a single picture from the PPTX zip directly downscaled to exact screen (dst_w x dst_h),
/// keeping peak RAM tiny even for multi-megapixel JPEGs and PNGs!
fn decode_scaled_image(
    archive: &mut ZipArchive<File>,
    zip_path: &str,
    crop_l: f32,
    crop_r: f32,
    crop_t: f32,
    crop_b: f32,
    dst_x: i32,
    dst_y: i32,
    dst_w: usize,
    dst_h: usize,
) -> Option<ScaledImage> {
    if dst_w == 0 || dst_h == 0 {
        return None;
    }
    let mut entry = archive.by_name(zip_path).ok()?;
    let mut compressed = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut compressed).ok()?;

    let lower = zip_path.to_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        let mut dec = jpeg_decoder::Decoder::new(Cursor::new(&compressed));
        dec.read_info().ok()?;
        let info = dec.info()?;
        let crop_w_frac = (1.0 - crop_l - crop_r).max(0.05);
        let crop_h_frac = (1.0 - crop_t - crop_b).max(0.05);
        // Request IDCT downscale so we never allocate full 1800x1539 if screen box is 450x450!
        let req_w = ((dst_w as f32 / crop_w_frac).ceil() as u16).clamp(16, info.width);
        let req_h = ((dst_h as f32 / crop_h_frac).ceil() as u16).clamp(16, info.height);
        let (sw, sh) = dec.scale(req_w, req_h).unwrap_or((info.width, info.height));
        let pixels = dec.decode().ok()?;
        let fmt = dec.info()?.pixel_format;
        drop(dec);
        drop(compressed); // Free raw JPEG bytes immediately!
        let bpp = match fmt {
            jpeg_decoder::PixelFormat::L8 => 1,
            jpeg_decoder::PixelFormat::RGB24 => 3,
            jpeg_decoder::PixelFormat::CMYK32 => 4,
            _ => return None,
        };
        let sw = sw as usize;
        let sh = sh as usize;
        let sx0 = crop_l * sw as f32;
        let sy0 = crop_t * sh as f32;
        let scw = (1.0 - crop_l - crop_r).max(0.01) * sw as f32;
        let sch = (1.0 - crop_t - crop_b).max(0.01) * sh as f32;

        let mut rgba = vec![255u8; dst_w * dst_h * 4];
        for dy in 0..dst_h {
            let fy = sy0 + (dy as f32 + 0.5) * sch / dst_h as f32;
            let iy0 = (fy.floor() as isize).clamp(0, sh as isize - 1) as usize;
            let iy1 = (iy0 + 1).min(sh - 1);
            let wy = (fy - iy0 as f32).clamp(0.0, 1.0);
            for dx in 0..dst_w {
                let fx = sx0 + (dx as f32 + 0.5) * scw / dst_w as f32;
                let ix0 = (fx.floor() as isize).clamp(0, sw as isize - 1) as usize;
                let ix1 = (ix0 + 1).min(sw - 1);
                let wx = (fx - ix0 as f32).clamp(0.0, 1.0);

                let sample = |ix: usize, iy: usize| -> [f32; 3] {
                    let off = (iy * sw + ix) * bpp;
                    match fmt {
                        jpeg_decoder::PixelFormat::L8 => {
                            let v = pixels[off] as f32;
                            [v, v, v]
                        }
                        jpeg_decoder::PixelFormat::RGB24 => {
                            [pixels[off] as f32, pixels[off + 1] as f32, pixels[off + 2] as f32]
                        }
                        jpeg_decoder::PixelFormat::CMYK32 => {
                            let c = pixels[off] as f32 / 255.0;
                            let m = pixels[off + 1] as f32 / 255.0;
                            let y = pixels[off + 2] as f32 / 255.0;
                            let k = pixels[off + 3] as f32 / 255.0;
                            [255.0 * c * k, 255.0 * m * k, 255.0 * y * k]
                        }
                        _ => [0.0, 0.0, 0.0],
                    }
                };
                let c00 = sample(ix0, iy0);
                let c10 = sample(ix1, iy0);
                let c01 = sample(ix0, iy1);
                let c11 = sample(ix1, iy1);
                let doff = (dy * dst_w + dx) * 4;
                for ch in 0..3 {
                    let top = c00[ch] * (1.0 - wx) + c10[ch] * wx;
                    let bot = c01[ch] * (1.0 - wx) + c11[ch] * wx;
                    rgba[doff + ch] = (top * (1.0 - wy) + bot * wy).clamp(0.0, 255.0) as u8;
                }
                rgba[doff + 3] = 255;
            }
        }
        return Some(ScaledImage {
            x: dst_x,
            y: dst_y,
            w: dst_w,
            h: dst_h,
            rgba,
        });
    }

    if lower.ends_with(".png") {
        let mut dec = png::Decoder::new(Cursor::new(&compressed));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = dec.read_info().ok()?;
        let info = reader.info();
        let sw = info.width as usize;
        let sh = info.height as usize;
        let ct = info.color_type;
        if sw == 0 || sh == 0 {
            return None;
        }
        let sx0 = crop_l * sw as f32;
        let sy0 = crop_t * sh as f32;
        let scw = (1.0 - crop_l - crop_r).max(0.01) * sw as f32;
        let sch = (1.0 - crop_t - crop_b).max(0.01) * sh as f32;

        // Precompute which source row each destination row wants (monotonically non-decreasing!)
        let dst_src_rows: Vec<usize> = (0..dst_h)
            .map(|dy| {
                let fy = sy0 + (dy as f32 + 0.5) * sch / dst_h as f32;
                (fy.floor() as isize).clamp(0, sh as isize - 1) as usize
            })
            .collect();

        let mut rgba = vec![0u8; dst_w * dst_h * 4];
        let mut dy_cursor = 0usize;
        // Stream PNG ONE SCANLINE AT A TIME — zero full-res PNG buffer ever allocated!
        for sy in 0..sh {
            let Ok(Some(row)) = reader.next_row() else {
                break;
            };
            let data = row.data();
            while dy_cursor < dst_h && dst_src_rows[dy_cursor] == sy {
                let dy = dy_cursor;
                for dx in 0..dst_w {
                    let fx = sx0 + (dx as f32 + 0.5) * scw / dst_w as f32;
                    let ix = (fx.floor() as isize).clamp(0, sw as isize - 1) as usize;
                    let doff = (dy * dst_w + dx) * 4;
                    match ct {
                        png::ColorType::Rgba => {
                            let s = ix * 4;
                            rgba[doff..doff + 4].copy_from_slice(&data[s..s + 4]);
                        }
                        png::ColorType::Rgb => {
                            let s = ix * 3;
                            rgba[doff] = data[s];
                            rgba[doff + 1] = data[s + 1];
                            rgba[doff + 2] = data[s + 2];
                            rgba[doff + 3] = 255;
                        }
                        png::ColorType::GrayscaleAlpha => {
                            let s = ix * 2;
                            let v = data[s];
                            rgba[doff] = v;
                            rgba[doff + 1] = v;
                            rgba[doff + 2] = v;
                            rgba[doff + 3] = data[s + 1];
                        }
                        png::ColorType::Grayscale => {
                            let v = data[ix];
                            rgba[doff] = v;
                            rgba[doff + 1] = v;
                            rgba[doff + 2] = v;
                            rgba[doff + 3] = 255;
                        }
                        _ => {}
                    }
                }
                dy_cursor += 1;
            }
            if dy_cursor >= dst_h {
                break;
            }
        }
        return Some(ScaledImage {
            x: dst_x,
            y: dst_y,
            w: dst_w,
            h: dst_h,
            rgba,
        });
    }

    None
}

/// Band pixel buffer in BGRX (little-endian X11 24/32-bit ZPixmap format).
struct Band<'a> {
    w: usize,
    y0: i32,
    h: usize,
    buf: &'a mut [u8],
}

impl<'a> Band<'a> {
    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) {
        if a == 0 || x < 0 || x >= self.w as i32 {
            return;
        }
        let ly = y - self.y0;
        if ly < 0 || ly >= self.h as i32 {
            return;
        }
        let off = (ly as usize * self.w + x as usize) * 4;
        if a == 255 {
            self.buf[off] = b;
            self.buf[off + 1] = g;
            self.buf[off + 2] = r;
            self.buf[off + 3] = 255;
        } else {
            let af = a as u32;
            let inv = 255 - af;
            self.buf[off] = ((b as u32 * af + self.buf[off] as u32 * inv + 127) / 255) as u8;
            self.buf[off + 1] =
                ((g as u32 * af + self.buf[off + 1] as u32 * inv + 127) / 255) as u8;
            self.buf[off + 2] =
                ((r as u32 * af + self.buf[off + 2] as u32 * inv + 127) / 255) as u8;
            self.buf[off + 3] = 255;
        }
    }

    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, col: Color) {
        if col[3] == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let x0 = (x.floor() as i32).max(0);
        let x1 = ((x + w).ceil() as i32).min(self.w as i32);
        let y0 = (y.floor() as i32).max(self.y0);
        let y1 = ((y + h).ceil() as i32).min(self.y0 + self.h as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_px(px, py, col[0], col[1], col[2], col[3]);
            }
        }
    }

    fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, col: Color) {
        if col[3] == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = rad.min(w * 0.5).min(h * 0.5);
        let x0 = (x.floor() as i32).max(0);
        let x1 = ((x + w).ceil() as i32).min(self.w as i32);
        let y0 = (y.floor() as i32).max(self.y0);
        let y1 = ((y + h).ceil() as i32).min(self.y0 + self.h as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let bx = w * 0.5 - r;
        let by = h * 0.5 - r;
        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs() - by;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - bx;
                let dist = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (col[3] as f32 * cov).round() as u8;
                    self.blend_px(px, py, col[0], col[1], col[2], a);
                }
            }
        }
    }

    fn fill_ellipse(&mut self, x: f32, y: f32, w: f32, h: f32, col: Color) {
        if col[3] == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let rx = w * 0.5;
        let ry = h * 0.5;
        let cx = x + rx;
        let cy = y + ry;
        let x0 = (x.floor() as i32 - 1).max(0);
        let x1 = ((x + w).ceil() as i32 + 1).min(self.w as i32);
        let y0 = (y.floor() as i32 - 1).max(self.y0);
        let y1 = ((y + h).ceil() as i32 + 1).min(self.y0 + self.h as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let rmin = rx.min(ry).max(1.0);
        for py in y0..y1 {
            let ny = (py as f32 + 0.5 - cy) / ry;
            for px in x0..x1 {
                let nx = (px as f32 + 0.5 - cx) / rx;
                let d = (nx * nx + ny * ny).sqrt();
                let dist_px = (d - 1.0) * rmin;
                let cov = (0.5 - dist_px).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (col[3] as f32 * cov).round() as u8;
                    self.blend_px(px, py, col[0], col[1], col[2], a);
                }
            }
        }
    }

    /// Antialiased SDF line segment (super crisp for architectural vector drawings!).
    fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, col: Color) {
        if col[3] == 0 {
            return;
        }
        let half = (thickness * 0.5).max(0.5);
        let pad = half + 1.2;
        let min_y = (y0.min(y1) - pad).floor() as i32;
        let max_y = (y0.max(y1) + pad).ceil() as i32;
        if max_y < self.y0 || min_y >= self.y0 + self.h as i32 {
            return;
        }
        let min_x = ((x0.min(x1) - pad).floor() as i32).max(0);
        let max_x = ((x0.max(x1) + pad).ceil() as i32).min(self.w as i32 - 1);
        let sy0 = min_y.max(self.y0);
        let sy1 = max_y.min(self.y0 + self.h as i32 - 1);

        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = dx * dx + dy * dy;

        for py in sy0..=sy1 {
            let fy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let t = if len2 > 1e-6 {
                    (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = x0 + t * dx;
                let cy = y0 + t * dy;
                let dist = (fx - cx).hypot(fy - cy);
                let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (col[3] as f32 * cov).round() as u8;
                    self.blend_px(px, py, col[0], col[1], col[2], a);
                }
            }
        }
    }

    fn blit_image(&mut self, img: &ScaledImage) {
        let y0 = img.y.max(self.y0);
        let y1 = (img.y + img.h as i32).min(self.y0 + self.h as i32);
        let x0 = img.x.max(0);
        let x1 = (img.x + img.w as i32).min(self.w as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            let sy = (py - img.y) as usize;
            let row_off = sy * img.w;
            for px in x0..x1 {
                let sx = (px - img.x) as usize;
                let soff = (row_off + sx) * 4;
                self.blend_px(
                    px,
                    py,
                    img.rgba[soff],
                    img.rgba[soff + 1],
                    img.rgba[soff + 2],
                    img.rgba[soff + 3],
                );
            }
        }
    }

    fn draw_fallback_char(&mut self, ch: char, x: f32, y_top: f32, px_size: f32, col: Color) -> f32 {
        let bmp = fallback_glyph_5x7(ch);
        let scale = (px_size / 8.5).max(1.0);
        for (row, &bits) in bmp.iter().enumerate() {
            for col_i in 0..5 {
                if (bits >> (4 - col_i)) & 1 != 0 {
                    self.fill_rect(
                        x + col_i as f32 * scale,
                        y_top + row as f32 * scale,
                        scale.ceil(),
                        scale.ceil(),
                        col,
                    );
                }
            }
        }
        6.0 * scale
    }
}

/// Pre-laid-out glyph line for fast band-clipped drawing.
struct PositionedSpan {
    text: String,
    x: f32,
    y_baseline: f32,
    y_top: f32,
    y_bottom: f32,
    px_size: f32,
    tracking_px: f32,
    family: FontFamily,
    bold: bool,
    underline: bool,
    color: Color,
}

fn measure_text(
    fonts: &mut RenderFonts<'_>,
    text: &str,
    family: FontFamily,
    bold: bool,
    px_size: f32,
    tracking_px: f32,
) -> f32 {
    if let Some(font) = fonts.get(family, bold) {
        let scaled = font.as_scaled(ab_glyph::PxScale::from(px_size));
        let mut w = 0.0_f32;
        let mut prev_id = None;
        let mut count = 0usize;
        for ch in text.chars() {
            let gid = font.glyph_id(ch);
            if let Some(pid) = prev_id {
                w += scaled.kern(pid, gid);
            }
            w += scaled.h_advance(gid);
            prev_id = Some(gid);
            count += 1;
        }
        if count > 1 {
            w += (count - 1) as f32 * tracking_px;
        }
        w
    } else {
        let scale = (px_size / 8.5).max(1.0);
        text.chars().count() as f32 * (6.0 * scale + tracking_px)
    }
}

fn layout_text_body(
    tb: &TextBody,
    bx: f32,
    by: f32,
    bw: f32,
    bh: f32,
    emu_to_px: f32,
    pt_to_px: f32,
    fonts: &mut RenderFonts<'_>,
    out: &mut Vec<PositionedSpan>,
) {
    let inner_x = bx + tb.pad_l_emu * emu_to_px;
    let inner_y = by + tb.pad_t_emu * emu_to_px;
    let inner_w = (bw - (tb.pad_l_emu + tb.pad_r_emu) * emu_to_px).max(8.0);
    let inner_h = (bh - (tb.pad_t_emu + tb.pad_b_emu) * emu_to_px).max(8.0);

    // Build visual lines first so we can apply horizontal alignment + vertical anchor cleanly.
    struct LineItem {
        text: String,
        px_size: f32,
        tracking_px: f32,
        family: FontFamily,
        bold: bool,
        underline: bool,
        color: Color,
        width: f32,
    }
    struct VisualLine {
        align: TextAlign,
        height: f32,
        ascent: f32,
        items: Vec<LineItem>,
    }

    let mut lines: Vec<VisualLine> = Vec::new();

    for para in &tb.paragraphs {
        let mut max_pt = 14.0_f32;
        for r in &para.runs {
            if r.size_pt > max_pt {
                max_pt = r.size_pt;
            }
        }
        let line_h = match para.line_spacing_pt {
            Some(pt) => pt * pt_to_px,
            None => max_pt * para.line_spacing_pct * pt_to_px,
        };
        let ascent = max_pt * pt_to_px * 0.82;

        if para.space_before_pt > 0.0 && !lines.is_empty() {
            lines.push(VisualLine {
                align: para.align,
                height: para.space_before_pt * pt_to_px,
                ascent: 0.0,
                items: Vec::new(),
            });
        }

        let mut cur_items: Vec<LineItem> = Vec::new();
        let mut cur_w = 0.0_f32;

        if let Some(bul) = &para.bullet {
            if let Some(first_run) = para.runs.first() {
                let px_sz = first_run.size_pt * pt_to_px;
                let w = measure_text(fonts, bul, first_run.family, first_run.bold, px_sz, 0.0);
                cur_items.push(LineItem {
                    text: bul.clone(),
                    px_size: px_sz,
                    tracking_px: 0.0,
                    family: first_run.family,
                    bold: first_run.bold,
                    underline: false,
                    color: first_run.color,
                    width: w,
                });
                cur_w += w;
            }
        }

        for run in &para.runs {
            let px_sz = (run.size_pt * pt_to_px).max(6.0);
            let track_px = run.tracking_pt * pt_to_px;
            for (seg_idx, seg) in run.text.split('\n').enumerate() {
                if seg_idx > 0 {
                    lines.push(VisualLine {
                        align: para.align,
                        height: line_h,
                        ascent,
                        items: std::mem::take(&mut cur_items),
                    });
                    cur_w = 0.0;
                }
                if seg.is_empty() {
                    continue;
                }
                if !tb.wrap {
                    let w = measure_text(fonts, seg, run.family, run.bold, px_sz, track_px);
                    cur_items.push(LineItem {
                        text: seg.to_string(),
                        px_size: px_sz,
                        tracking_px: track_px,
                        family: run.family,
                        bold: run.bold,
                        underline: run.underline,
                        color: run.color,
                        width: w,
                    });
                    cur_w += w;
                } else {
                    // Word-wrap respecting non-breaking spaces (\u{00a0})
                    let mut word_buf = String::new();
                    for ch in seg.chars() {
                        word_buf.push(ch);
                        if ch == ' ' {
                            let w = measure_text(fonts, &word_buf, run.family, run.bold, px_sz, track_px);
                            if cur_w > 0.0 && cur_w + w > inner_w + 1.5 {
                                lines.push(VisualLine {
                                    align: para.align,
                                    height: line_h,
                                    ascent,
                                    items: std::mem::take(&mut cur_items),
                                });
                                cur_w = 0.0;
                            }
                            cur_items.push(LineItem {
                                text: std::mem::take(&mut word_buf),
                                px_size: px_sz,
                                tracking_px: track_px,
                                family: run.family,
                                bold: run.bold,
                                underline: run.underline,
                                color: run.color,
                                width: w,
                            });
                            cur_w += w;
                        }
                    }
                    if !word_buf.is_empty() {
                        let w = measure_text(fonts, &word_buf, run.family, run.bold, px_sz, track_px);
                        if cur_w > 0.0 && cur_w + w > inner_w + 1.5 {
                            lines.push(VisualLine {
                                align: para.align,
                                height: line_h,
                                ascent,
                                items: std::mem::take(&mut cur_items),
                            });
                            cur_w = 0.0;
                        }
                        cur_items.push(LineItem {
                            text: word_buf,
                            px_size: px_sz,
                            tracking_px: track_px,
                            family: run.family,
                            bold: run.bold,
                            underline: run.underline,
                            color: run.color,
                            width: w,
                        });
                        cur_w += w;
                    }
                }
            }
        }

        lines.push(VisualLine {
            align: para.align,
            height: line_h,
            ascent,
            items: cur_items,
        });

        if para.space_after_pt > 0.0 {
            lines.push(VisualLine {
                align: para.align,
                height: para.space_after_pt * pt_to_px,
                ascent: 0.0,
                items: Vec::new(),
            });
        }
    }

    let total_h: f32 = lines.iter().map(|l| l.height).sum();
    let start_y = match tb.anchor {
        VertAnchor::Top => inner_y,
        VertAnchor::Middle => inner_y + ((inner_h - total_h) * 0.5).max(0.0),
        VertAnchor::Bottom => inner_y + (inner_h - total_h).max(0.0),
    };

    let mut cy = start_y;
    for line in lines {
        let total_w: f32 = line.items.iter().map(|i| i.width).sum();
        let mut cx = match line.align {
            TextAlign::Left => inner_x,
            TextAlign::Center => inner_x + (inner_w - total_w) * 0.5,
            TextAlign::Right => inner_x + (inner_w - total_w),
        };
        let baseline = cy + line.ascent;
        for item in line.items {
            out.push(PositionedSpan {
                text: item.text,
                x: cx,
                y_baseline: baseline,
                y_top: cy - item.px_size * 0.25,
                y_bottom: cy + line.height + item.px_size * 0.35,
                px_size: item.px_size,
                tracking_px: item.tracking_px,
                family: item.family,
                bold: item.bold,
                underline: item.underline,
                color: item.color,
            });
            cx += item.width;
        }
        cy += line.height;
    }
}

fn draw_span(band: &mut Band<'_>, span: &PositionedSpan, fonts: &mut RenderFonts<'_>) {
    let band_top = band.y0 as f32;
    let band_bot = (band.y0 + band.h as i32) as f32;
    if span.y_bottom < band_top || span.y_top > band_bot {
        return;
    }

    let start_x = span.x;
    let mut cx = span.x;
    if let Some(font) = fonts.get(span.family, span.bold) {
        let scale = ab_glyph::PxScale::from(span.px_size);
        let scaled = font.as_scaled(scale);
        let mut prev_id = None;
        for ch in span.text.chars() {
            let gid = font.glyph_id(ch);
            if let Some(pid) = prev_id {
                cx += scaled.kern(pid, gid);
            }
            let glyph = gid.with_scale_and_position(scale, ab_glyph::point(cx, span.y_baseline));
            if let Some(og) = font.outline_glyph(glyph) {
                let bb = og.px_bounds();
                if bb.max.y >= band_top && bb.min.y <= band_bot {
                    let bx0 = bb.min.x.floor() as i32;
                    let by0 = bb.min.y.floor() as i32;
                    og.draw(|gx, gy, cov| {
                        let a = ((cov * span.color[3] as f32).round() as i32).clamp(0, 255) as u8;
                        if a > 0 {
                            band.blend_px(
                                bx0 + gx as i32,
                                by0 + gy as i32,
                                span.color[0],
                                span.color[1],
                                span.color[2],
                                a,
                            );
                        }
                    });
                }
            }
            cx += scaled.h_advance(gid) + span.tracking_px;
            prev_id = Some(gid);
        }
    } else {
        for ch in span.text.chars() {
            let adv = band.draw_fallback_char(
                ch,
                cx,
                span.y_baseline - span.px_size * 0.78,
                span.px_size,
                span.color,
            );
            cx += adv + span.tracking_px;
        }
    }

    if span.underline && cx > start_x {
        let uy = span.y_baseline + (span.px_size * 0.12).max(1.0);
        let uh = (span.px_size * 0.06).max(1.0);
        band.fill_rect(start_x, uy, cx - start_x, uh, span.color);
    }
}

/// Renders an entire slide band-by-band (each band <= 200 KB!), invoking `on_band(y0, band_h, bgrx_bytes)`.
/// All fonts, scaled pictures, layout spans, and strip buffers are dropped right when this function returns!
pub fn render_slide_banded<F>(
    deck: &DeckIndex,
    scene: &SlideScene,
    font_paths: &FontPaths,
    win_w: usize,
    win_h: usize,
    overlay: &OverlayOpts<'_>,
    mut on_band: F,
) where
    F: FnMut(u16, u16, &[u8]),
{
    if win_w == 0 || win_h == 0 {
        return;
    }

    // Fit slide aspect ratio cleanly inside window with dark letterbox bars
    let (ox, oy, emu_to_px) = slide_viewport(deck, win_w, win_h);
    let slide_px_w = deck.slide_w_emu * emu_to_px;
    let slide_px_h = deck.slide_h_emu * emu_to_px;
    // 1 pt = 12700 EMU
    let pt_to_px = 12700.0 * emu_to_px;

    // Decode ONLY visible pictures on this slide directly to exact on-screen pixel dimensions!
    let mut pictures: Vec<(usize, ScaledImage)> = Vec::new();
    if let Ok(file) = File::open(&deck.path) {
        if let Ok(mut archive) = ZipArchive::new(file) {
            for (idx, el) in scene.elements.iter().enumerate() {
                if let Element::Picture {
                    x,
                    y,
                    w,
                    h,
                    zip_path,
                    crop_l,
                    crop_r,
                    crop_t,
                    crop_b,
                    ..
                } = el
                {
                    let px = (ox + x * emu_to_px).round() as i32;
                    let py = (oy + y * emu_to_px).round() as i32;
                    let pw = (w * emu_to_px).round().max(1.0) as usize;
                    let ph = (h * emu_to_px).round().max(1.0) as usize;
                    if let Some(img) = decode_scaled_image(
                        &mut archive,
                        zip_path,
                        *crop_l,
                        *crop_r,
                        *crop_t,
                        *crop_b,
                        px,
                        py,
                        pw,
                        ph,
                    ) {
                        pictures.push((idx, img));
                    }
                }
            }
        }
    }

    let mut fonts = RenderFonts::new(font_paths);

    // Pre-layout text spans for all shapes
    let mut shape_spans: Vec<(usize, Vec<PositionedSpan>)> = Vec::new();
    for (idx, el) in scene.elements.iter().enumerate() {
        if let Element::Shape {
            x,
            y,
            w,
            h,
            text: Some(tb),
            ..
        } = el
        {
            let mut spans = Vec::new();
            layout_text_body(
                tb,
                ox + x * emu_to_px,
                oy + y * emu_to_px,
                w * emu_to_px,
                h * emu_to_px,
                emu_to_px,
                pt_to_px,
                &mut fonts,
                &mut spans,
            );
            shape_spans.push((idx, spans));
        }
    }

    // Prepare optional overlay text spans (HUD, Notes, Help)
    let mut overlay_spans: Vec<PositionedSpan> = Vec::new();
    let notes_h = if overlay.show_notes {
        (win_h as f32 * 0.30).clamp(110.0, 260.0)
    } else {
        0.0
    };
    if overlay.show_notes {
        let header = format!(
            "Заметки докладчика — слайд {:02} / {:02}   (N — скрыть)",
            overlay.slide_idx + 1,
            overlay.total_slides
        );
        let body = if overlay.notes.is_empty() {
            "Для этого слайда заметок нет."
        } else {
            overlay.notes
        };
        let ny = win_h as f32 - notes_h;
        overlay_spans.push(PositionedSpan {
            text: header,
            x: 20.0,
            y_baseline: ny + 22.0,
            y_top: ny + 6.0,
            y_bottom: ny + 30.0,
            px_size: 13.0,
            tracking_px: 0.0,
            family: FontFamily::Sans,
            bold: true,
            underline: false,
            color: [224, 146, 120, 255],
        });
        let max_w = (win_w as f32 - 40.0).max(100.0);
        let mut cy = ny + 44.0;
        let line_h = 19.0_f32;
        for para in body.lines() {
            if cy > win_h as f32 - 10.0 {
                break;
            }
            let mut cur = String::new();
            for word in para.split(' ') {
                let cand = if cur.is_empty() {
                    word.to_string()
                } else {
                    format!("{cur} {word}")
                };
                if !cur.is_empty()
                    && measure_text(&mut fonts, &cand, FontFamily::Sans, false, 13.5, 0.0) > max_w
                {
                    overlay_spans.push(PositionedSpan {
                        text: cur,
                        x: 20.0,
                        y_baseline: cy,
                        y_top: cy - 14.0,
                        y_bottom: cy + 6.0,
                        px_size: 13.5,
                        tracking_px: 0.0,
                        family: FontFamily::Sans,
                        bold: false,
                        underline: false,
                        color: [238, 238, 235, 255],
                    });
                    cy += line_h;
                    cur = word.to_string();
                } else {
                    cur = cand;
                }
                if cy > win_h as f32 - 10.0 {
                    break;
                }
            }
            if !cur.is_empty() && cy <= win_h as f32 - 10.0 {
                overlay_spans.push(PositionedSpan {
                    text: cur,
                    x: 20.0,
                    y_baseline: cy,
                    y_top: cy - 14.0,
                    y_bottom: cy + 6.0,
                    px_size: 13.5,
                    tracking_px: 0.0,
                    family: FontFamily::Sans,
                    bold: false,
                    underline: false,
                    color: [238, 238, 235, 255],
                });
                cy += line_h + 4.0;
            }
        }
    }

    let hud_text = if overlay.edit_mode {
        let mut s = if overlay.editing_text {
            "✎ ВВОД ТЕКСТА · Enter: перенос · Esc: готово".to_string()
        } else {
            format!(
                "✎ РЕДАКТОР {:02}/{:02} · перетащить: двигать · Enter: текст · Del: удалить · Ctrl+S: сохранить · E: выход",
                overlay.slide_idx + 1,
                overlay.total_slides
            )
        };
        if let Some(msg) = overlay.status_msg {
            s.push_str("  [");
            s.push_str(msg);
            s.push(']');
        }
        Some(s)
    } else if overlay.show_hud && !overlay.show_notes {
        let mut s = format!("{:02} / {:02}", overlay.slide_idx + 1, overlay.total_slides);
        if let Some(tr) = overlay.transition_label {
            s.push_str("  ·  ");
            s.push_str(tr);
        }
        if let Some(msg) = overlay.status_msg {
            s.push_str("  ·  ");
            s.push_str(msg);
        }
        s.push_str("  ·  E: правка · H: помощь");
        Some(s)
    } else {
        None
    };
    let hud_w = hud_text
        .as_ref()
        .map(|s| measure_text(&mut fonts, s, FontFamily::Sans, false, 12.5, 0.0) + 22.0)
        .unwrap_or(0.0);

    // Keep each band strictly <= 200 KB so PutImage NEVER overflows X11 max request size
    // and our strip buffer stays tiny even on 4K monitors!
    let band_h = (200_000 / (win_w * 4).max(4)).clamp(1, 64);
    let mut band_buf = vec![0u8; win_w * band_h * 4];

    let mut y0 = 0usize;
    while y0 < win_h {
        let bh = (win_h - y0).min(band_h);
        let slice = &mut band_buf[..win_w * bh * 4];

        // Fill letterbox background (#121316)
        for px in slice.chunks_exact_mut(4) {
            px[0] = 22;
            px[1] = 19;
            px[2] = 18;
            px[3] = 255;
        }

        let mut band = Band {
            w: win_w,
            y0: y0 as i32,
            h: bh,
            buf: slice,
        };

        // Slide canvas background
        band.fill_rect(
            ox,
            oy,
            slide_px_w,
            slide_px_h,
            [scene.bg_color[0], scene.bg_color[1], scene.bg_color[2], 255],
        );

        let mut pic_ptr = 0usize;
        let mut span_ptr = 0usize;

        for (idx, el) in scene.elements.iter().enumerate() {
            match el {
                Element::Picture { .. } => {
                    while pic_ptr < pictures.len() && pictures[pic_ptr].0 < idx {
                        pic_ptr += 1;
                    }
                    if let Some((_, img)) = pictures.get(pic_ptr).filter(|(i, _)| *i == idx) {
                        band.blit_image(img);
                    }
                }
                Element::Shape {
                    x,
                    y,
                    w,
                    h,
                    geom,
                    fill,
                    stroke,
                    ..
                } => {
                    let sx = ox + x * emu_to_px;
                    let sy = oy + y * emu_to_px;
                    let sw = w * emu_to_px;
                    let sh = h * emu_to_px;

                    if let Some(col) = *fill {
                        match geom {
                            GeomKind::Rect => band.fill_rect(sx, sy, sw, sh, col),
                            GeomKind::RoundRect(frac) => {
                                band.fill_round_rect(sx, sy, sw, sh, sw.min(sh) * frac, col)
                            }
                            GeomKind::Ellipse => band.fill_ellipse(sx, sy, sw, sh, col),
                            GeomKind::Line | GeomKind::Custom { .. } => {}
                        }
                    }

                    if let Some((scol, sw_emu)) = *stroke {
                        let thick = (sw_emu * emu_to_px).max(1.0);
                        match geom {
                            GeomKind::Rect | GeomKind::RoundRect(_) => {
                                band.draw_line(sx, sy, sx + sw, sy, thick, scol);
                                band.draw_line(sx + sw, sy, sx + sw, sy + sh, thick, scol);
                                band.draw_line(sx + sw, sy + sh, sx, sy + sh, thick, scol);
                                band.draw_line(sx, sy + sh, sx, sy, thick, scol);
                            }
                            GeomKind::Line => {
                                band.draw_line(sx, sy, sx + sw, sy + sh, thick, scol);
                            }
                            GeomKind::Ellipse => {
                                let rx = sw * 0.5;
                                let ry = sh * 0.5;
                                let cx = sx + rx;
                                let cy = sy + ry;
                                let steps = 48;
                                for i in 0..steps {
                                    let a0 = (i as f32) * std::f32::consts::TAU / steps as f32;
                                    let a1 = ((i + 1) as f32) * std::f32::consts::TAU / steps as f32;
                                    band.draw_line(
                                        cx + rx * a0.cos(),
                                        cy + ry * a0.sin(),
                                        cx + rx * a1.cos(),
                                        cy + ry * a1.sin(),
                                        thick,
                                        scol,
                                    );
                                }
                            }
                            GeomKind::Custom {
                                path_w,
                                path_h,
                                polylines,
                            } => {
                                let px_scale_x = if *path_w > 0.0 { sw / *path_w } else { 1.0 };
                                let px_scale_y = if *path_h > 0.0 { sh / *path_h } else { 1.0 };
                                for (pts, closed) in polylines {
                                    for win in pts.windows(2) {
                                        band.draw_line(
                                            sx + win[0].0 * px_scale_x,
                                            sy + win[0].1 * px_scale_y,
                                            sx + win[1].0 * px_scale_x,
                                            sy + win[1].1 * px_scale_y,
                                            thick,
                                            scol,
                                        );
                                    }
                                    if *closed && pts.len() >= 3 {
                                        let first = pts[0];
                                        let last = pts[pts.len() - 1];
                                        band.draw_line(
                                            sx + last.0 * px_scale_x,
                                            sy + last.1 * px_scale_y,
                                            sx + first.0 * px_scale_x,
                                            sy + first.1 * px_scale_y,
                                            thick,
                                            scol,
                                        );
                                    }
                                }
                            }
                        }
                    }

                    while span_ptr < shape_spans.len() && shape_spans[span_ptr].0 < idx {
                        span_ptr += 1;
                    }
                    if let Some((_, spans)) = shape_spans.get(span_ptr).filter(|(i, _)| *i == idx) {
                        for sp in spans {
                            draw_span(&mut band, sp, &mut fonts);
                        }
                    }
                }
            }
        }

        // Draw selection highlight frame in Edit Mode
        if overlay.edit_mode {
            if let Some(sel_id) = overlay.selected_id {
                if let Some(el) = scene.elements.iter().find(|e| e.id() == sel_id) {
                    let (ex, ey, ew, eh) = el.rect();
                    let sx = ox + ex * emu_to_px;
                    let sy = oy + ey * emu_to_px;
                    let sw = (ew * emu_to_px).max(12.0);
                    let sh = (eh * emu_to_px).max(12.0);
                    let border_col = if overlay.editing_text {
                        [46, 160, 67, 255]
                    } else {
                        [224, 96, 56, 255]
                    };
                    band.draw_line(sx, sy, sx + sw, sy, 2.0, border_col);
                    band.draw_line(sx + sw, sy, sx + sw, sy + sh, 2.0, border_col);
                    band.draw_line(sx + sw, sy + sh, sx, sy + sh, 2.0, border_col);
                    band.draw_line(sx, sy + sh, sx, sy, 2.0, border_col);
                    for (cx, cy) in [
                        (sx, sy),
                        (sx + sw, sy),
                        (sx, sy + sh),
                        (sx + sw, sy + sh),
                    ] {
                        band.fill_rect(cx - 3.5, cy - 3.5, 7.0, 7.0, border_col);
                    }
                }
            }
        }

        // Optional translucent Speaker Notes drawer
        if overlay.show_notes {
            let ny = win_h as f32 - notes_h;
            band.fill_rect(0.0, ny, win_w as f32, notes_h, [18, 20, 24, 232]);
            band.fill_rect(0.0, ny, win_w as f32, 2.0, [155, 67, 47, 255]);
            for sp in &overlay_spans {
                draw_span(&mut band, sp, &mut fonts);
            }
        }

        // Optional discreet HUD pill (bottom-right)
        if let Some(ht) = &hud_text {
            let hx = (win_w as f32 - hud_w - 14.0).max(8.0);
            let hy = (win_h as f32 - 34.0).max(8.0);
            band.fill_round_rect(hx, hy, hud_w, 24.0, 6.0, [20, 22, 26, 205]);
            let sp = PositionedSpan {
                text: ht.clone(),
                x: hx + 11.0,
                y_baseline: hy + 16.5,
                y_top: hy + 2.0,
                y_bottom: hy + 24.0,
                px_size: 12.5,
                tracking_px: 0.0,
                family: FontFamily::Sans,
                bold: false,
                underline: false,
                color: [235, 232, 224, 255],
            };
            draw_span(&mut band, &sp, &mut fonts);
        }

        // Optional Help overlay (H key)
        if overlay.show_help {
            let bw = 440.0_f32.min(win_w as f32 - 32.0);
            let bh_box = 280.0_f32;
            let bx = (win_w as f32 - bw) * 0.5;
            let by = (win_h as f32 - bh_box) * 0.5;
            band.fill_round_rect(bx, by, bw, bh_box, 10.0, [18, 20, 25, 240]);
            let lines = [
                ("PPTX Viewer — управление", true, [224, 146, 120, 255]),
                ("← / → / Пробел / клик — слайды", false, [238, 238, 235, 255]),
                ("Home / End / 1–9 — переход к слайду", false, [238, 238, 235, 255]),
                ("F / F11 — полноэкранный показ", false, [238, 238, 235, 255]),
                ("N — заметки докладчика · I — скрыть HUD", false, [238, 238, 235, 255]),
                ("E — режим правки (двигать / текст / удалить)", false, [238, 238, 235, 255]),
                ("  ↳ перетащить: двигать фото/текст/фигуру", false, [195, 210, 195, 255]),
                ("  ↳ Enter: править текст · Del: удалить", false, [195, 210, 195, 255]),
                ("  ↳ Ctrl+S (или W): сохранить в .pptx", false, [195, 210, 195, 255]),
                ("R — перечитать · H — помощь · Q/Esc — выход", false, [185, 185, 180, 255]),
            ];
            for (i, (txt, bold, col)) in lines.iter().enumerate() {
                let ly = by + 32.0 + i as f32 * 24.5;
                let sp = PositionedSpan {
                    text: (*txt).to_string(),
                    x: bx + 22.0,
                    y_baseline: ly,
                    y_top: ly - 15.0,
                    y_bottom: ly + 6.0,
                    px_size: if *bold { 15.0 } else { 13.5 },
                    tracking_px: 0.0,
                    family: FontFamily::Sans,
                    bold: *bold,
                    underline: false,
                    color: *col,
                };
                draw_span(&mut band, &sp, &mut fonts);
            }
        }

        on_band(y0 as u16, bh as u16, band.buf);
        y0 += bh;
    }
}

/// Utility for offline visual verification (writes raw PPM P6 — 0 extra dependencies).
pub fn dump_slide_ppm(
    deck: &DeckIndex,
    slide_idx: usize,
    font_paths: &FontPaths,
    w: usize,
    h: usize,
    out_path: &Path,
) -> Result<(), String> {
    use std::io::Write;
    let scene = deck.load_slide(slide_idx, false)?;
    let mut f = File::create(out_path).map_err(|e| e.to_string())?;
    write!(f, "P6\n{w} {h}\n255\n").map_err(|e| e.to_string())?;
    let mut rgb_row = Vec::with_capacity(w * 3);
    let overlay = OverlayOpts {
        slide_idx,
        total_slides: deck.slide_paths.len(),
        show_hud: false,
        show_notes: false,
        show_help: false,
        edit_mode: false,
        editing_text: false,
        selected_id: None,
        status_msg: None,
        transition_label: scene.transition_label.as_deref(),
        notes: &scene.notes,
    };
    render_slide_banded(deck, &scene, font_paths, w, h, &overlay, |_y0, _bh, bgrx| {
        rgb_row.clear();
        for px in bgrx.chunks_exact(4) {
            rgb_row.push(px[2]);
            rgb_row.push(px[1]);
            rgb_row.push(px[0]);
        }
        let _ = f.write_all(&rgb_row);
    });
    Ok(())
}
