//! An "Open with" program's own icon, read from the installed program, never bundled.
//!
//! - **Windows:** the program's PE resources ([`pe`]): the first icon group (the one Explorer
//!   shows), the entry closest to the size asked for, PNG or DIB. Parsed in safe Rust; no Win32.
//! - **Linux:** the `.desktop` file whose `Exec=` runs the program, then its `Icon=` as a PNG in
//!   the hicolor theme or `pixmaps` ([`xdg`]). SVG-only icons give none.
//! - **macOS:** none yet (the entry runs `/usr/bin/open -a <bundle>`, so the bundle is in the
//!   arguments, not the program).
//!
//! The file is untrusted bytes: every read is bounds-checked and capped, and anything odd gives
//! `None` (the caller draws its own glyph). [`load`] reads files: call it from a worker thread.

use std::io::{Cursor, Read, Seek};
use std::path::Path;

pub mod pe;
pub mod xdg;

/// Icons wider or taller than this are refused.
pub const MAX_SIDE: u32 = 256;
/// One icon image's bytes (a PNG or a DIB) over this are refused.
pub const MAX_ENTRY_BYTES: usize = 1024 * 1024;

/// Straight (not premultiplied) RGBA pixels, row-major from the top-left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl IconImage {
    fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<IconImage> {
        let ok = (1..=MAX_SIDE).contains(&width)
            && (1..=MAX_SIDE).contains(&height)
            && usize::try_from(u64::from(width) * u64::from(height) * 4).ok() == Some(rgba.len());
        ok.then_some(IconImage { width, height, rgba })
    }
}

/// The icon of the program at `path`, about `px` pixels square (the nearest size it has at or
/// above `px`, else its largest). Reads the file: call from a worker thread.
pub fn load(path: &Path, px: u32) -> Option<IconImage> {
    if let Some(i) = pe::from_file(path, px) {
        return Some(i);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        xdg::load(path, px)
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        None
    }
}

/// The icon of a PE file (`.exe`, `.dll`) given as bytes.
pub fn from_pe_bytes(bytes: &[u8], px: u32) -> Option<IconImage> {
    pe::from_reader(&mut Cursor::new(bytes), px)
}

/// The icon of a PE file read through `r` (only its headers and resource section are read).
pub fn from_pe_reader<R: Read + Seek>(r: &mut R, px: u32) -> Option<IconImage> {
    pe::from_reader(r, px)
}

const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// One icon image: a PNG (Vista and later) or a DIB (`BITMAPINFOHEADER`, XOR then AND mask).
pub fn decode_entry(b: &[u8]) -> Option<IconImage> {
    if b.len() > MAX_ENTRY_BYTES {
        return None;
    }
    if b.starts_with(PNG_SIG) { decode_png(b) } else { decode_dib(b) }
}

/// A PNG file's pixels, any colour type, as RGBA8.
pub fn decode_png(b: &[u8]) -> Option<IconImage> {
    if b.len() > MAX_ENTRY_BYTES {
        return None;
    }
    let mut d = png::Decoder::new_with_limits(Cursor::new(b), png::Limits { bytes: 4 * 1024 * 1024 });
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let (w, h) = (r.info().width, r.info().height);
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return None;
    }
    let mut buf = vec![0; r.output_buffer_size()?];
    let out = r.next_frame(&mut buf).ok()?;
    let ch = match out.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    let (w_us, h_us) = (usize::try_from(out.width).ok()?, usize::try_from(out.height).ok()?);
    let mut rgba = Vec::with_capacity(w_us * h_us * 4);
    for y in 0..h_us {
        let row = buf.get(y.checked_mul(out.line_size)?..)?.get(..w_us.checked_mul(ch)?)?;
        for px in row.chunks_exact(ch) {
            match *px {
                [g] => rgba.extend_from_slice(&[g, g, g, 255]),
                [g, a] => rgba.extend_from_slice(&[g, g, g, a]),
                [r, g, b] => rgba.extend_from_slice(&[r, g, b, 255]),
                [r, g, b, a] => rgba.extend_from_slice(&[r, g, b, a]),
                _ => return None,
            }
        }
    }
    IconImage::new(out.width, out.height, rgba)
}

pub(crate) fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o.checked_add(2)?)?.try_into().ok()?))
}

pub(crate) fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

fn i32_at(b: &[u8], o: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

/// An icon DIB: a `BITMAPINFOHEADER` whose height counts the XOR image and the AND mask, a
/// palette for 1, 4 and 8 bits per pixel, the XOR rows (bottom-up unless the height is
/// negative), then the 1-bit AND mask (1 = transparent). 32-bit images use their alpha unless
/// it is all zero (old icons), when the mask decides.
pub fn decode_dib(b: &[u8]) -> Option<IconImage> {
    let hs = usize::try_from(u32_at(b, 0)?).ok()?;
    if !(40..=1024).contains(&hs) {
        return None;
    }
    let width = i32_at(b, 4)?;
    let height = i32_at(b, 8)?;
    let bpp = u16_at(b, 14)?;
    let compression = u32_at(b, 16)?;
    let clr_used = u32_at(b, 32)?;
    let w = u32::try_from(width).ok()?;
    let bottom_up = height > 0;
    let h = height.unsigned_abs() / 2;
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return None;
    }
    // BI_RGB, or BI_BITFIELDS for 32 bits (assumed to be the usual BGRA masks).
    let masks = match (compression, bpp) {
        (0, _) => 0,
        (3, 32) if hs == 40 => 12,
        (3, 32) => 0,
        _ => return None,
    };
    let (wu, hu) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let palette_n = match bpp {
        1 | 4 | 8 => {
            let max = 1usize << bpp;
            match usize::try_from(clr_used).ok()? {
                0 => max,
                n => n.min(max),
            }
        }
        24 | 32 => 0,
        _ => return None,
    };
    let pal_at = hs.checked_add(masks)?;
    let palette = b.get(pal_at..pal_at.checked_add(palette_n * 4)?)?;
    let xor_at = pal_at + palette_n * 4;
    let stride = (wu * usize::from(bpp)).div_ceil(32) * 4;
    let xor = b.get(xor_at..xor_at.checked_add(stride.checked_mul(hu)?)?)?;
    let and_stride = wu.div_ceil(32) * 4;
    let and_at = xor_at + stride * hu;
    // A 32-bit image may come without a mask; the others need one.
    let and = b.get(and_at..and_at.checked_add(and_stride * hu)?);
    if and.is_none() && bpp != 32 {
        return None;
    }
    let mut rgba = vec![0u8; wu * hu * 4];
    for y in 0..hu {
        let src_y = if bottom_up { hu - 1 - y } else { y };
        let row = xor.get(src_y * stride..(src_y + 1) * stride)?;
        for x in 0..wu {
            let px: [u8; 4] = match bpp {
                32 => {
                    let p = row.get(x * 4..x * 4 + 4)?;
                    [*p.get(2)?, *p.get(1)?, *p.first()?, *p.get(3)?]
                }
                24 => {
                    let p = row.get(x * 3..x * 3 + 3)?;
                    [*p.get(2)?, *p.get(1)?, *p.first()?, 255]
                }
                _ => {
                    let bits = usize::from(bpp);
                    let bit = x * bits;
                    let byte = *row.get(bit / 8)?;
                    let shift = 8 - bits - (bit % 8);
                    let idx = usize::from((byte >> shift) & ((1u16 << bits) - 1) as u8);
                    // An index past a short palette is black.
                    match palette.get(idx * 4..idx * 4 + 4) {
                        Some(p) => [*p.get(2)?, *p.get(1)?, *p.first()?, 255],
                        None => [0, 0, 0, 255],
                    }
                }
            };
            rgba.get_mut((y * wu + x) * 4..(y * wu + x) * 4 + 4)?.copy_from_slice(&px);
        }
    }
    let use_alpha = bpp == 32 && rgba.chunks_exact(4).any(|p| p.get(3).is_some_and(|a| *a != 0));
    if !use_alpha {
        if let Some(and) = and {
            for y in 0..hu {
                let src_y = if bottom_up { hu - 1 - y } else { y };
                let row = and.get(src_y * and_stride..(src_y + 1) * and_stride)?;
                for x in 0..wu {
                    let transparent = (*row.get(x / 8)? >> (7 - x % 8)) & 1 == 1;
                    *rgba.get_mut((y * wu + x) * 4 + 3)? = if transparent { 0 } else { 255 };
                }
            }
        } else {
            for p in rgba.chunks_exact_mut(4) {
                if let Some(a) = p.get_mut(3) {
                    *a = 255;
                }
            }
        }
    }
    IconImage::new(w, h, rgba)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PNG of `w`×`h` pixels, all `rgba`.
    pub fn png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut e = png::Encoder::new(&mut out, w, h);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            let mut wr = e.write_header().unwrap();
            let data: Vec<u8> = (0..w * h).flat_map(|_| rgba).collect();
            wr.write_image_data(&data).unwrap();
        }
        out
    }

    /// A 32-bit icon DIB of `w`×`w`, all `bgra`, with an all-opaque mask.
    pub fn dib32(w: u32, bgra: [u8; 4]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(2 * w as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for _ in 0..w * w {
            b.extend_from_slice(&bgra);
        }
        let and_stride = w.div_ceil(32) * 4;
        b.extend(std::iter::repeat_n(0u8, (and_stride * w) as usize));
        b
    }

    #[test]
    fn png_entries_decode_to_rgba() {
        let i = decode_entry(&png_bytes(16, 16, [10, 20, 30, 200])).unwrap();
        assert_eq!((i.width, i.height), (16, 16));
        assert_eq!(&i.rgba[..4], &[10, 20, 30, 200]);
    }

    #[test]
    fn dib32_uses_its_alpha() {
        let i = decode_entry(&dib32(4, [1, 2, 3, 128])).unwrap();
        assert_eq!((i.width, i.height), (4, 4));
        assert!(i.rgba.chunks(4).all(|p| p == [3, 2, 1, 128]));
    }

    #[test]
    fn dib32_with_zero_alpha_falls_back_to_the_mask() {
        let mut b = dib32(8, [9, 9, 9, 0]);
        // Mark the top row transparent: the mask is bottom-up, so it is the last mask row.
        let len = b.len();
        b[len - 4] = 0xFF;
        let i = decode_entry(&b).unwrap();
        assert!(i.rgba[..8 * 4].chunks(4).all(|p| p[3] == 0));
        assert!(i.rgba[8 * 4..].chunks(4).all(|p| p[3] == 255));
    }

    #[test]
    fn dib4_uses_its_palette_and_mask() {
        // 2×2, 4 bpp, two palette colours: red (index 0) and green (index 1).
        let mut b = Vec::new();
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&2i32.to_le_bytes());
        b.extend_from_slice(&4i32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        b.extend_from_slice(&[0; 12]);
        b.extend_from_slice(&2u32.to_le_bytes()); // clrUsed
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0]); // BGRA palette
        b.extend_from_slice(&[0x01, 0, 0, 0]); // bottom row: red, green
        b.extend_from_slice(&[0x10, 0, 0, 0]); // top row: green, red
        b.extend_from_slice(&[0x40, 0, 0, 0]); // bottom mask: second pixel transparent
        b.extend_from_slice(&[0x00, 0, 0, 0]);
        let i = decode_entry(&b).unwrap();
        assert_eq!(&i.rgba, &[0, 255, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 0]);
    }

    #[test]
    fn garbage_and_truncated_entries_give_none() {
        assert!(decode_entry(&[]).is_none());
        assert!(decode_entry(b"\x89PNG\r\n\x1a\nnope").is_none());
        let good = dib32(16, [1, 2, 3, 4]);
        for cut in [3, 20, 40, 100, good.len() - 70] {
            assert!(decode_entry(&good[..cut]).is_none(), "cut at {cut}");
        }
        let png = png_bytes(8, 8, [0; 4]);
        for cut in [10, 30, png.len() - 5] {
            assert!(decode_entry(&png[..cut]).is_none(), "png cut at {cut}");
        }
        // Too big a side.
        assert!(decode_entry(&png_bytes(300, 1, [0; 4])).is_none());
        let mut huge = dib32(1, [0; 4]);
        huge[4..8].copy_from_slice(&100_000i32.to_le_bytes());
        assert!(decode_entry(&huge).is_none());
    }
}
