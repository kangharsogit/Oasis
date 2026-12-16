//! Decoder cover Linux: `image` menggantikan WIC (Windows Imaging
//! Component). Hasil RGBA netral-platform siap dipakai GTK/Cairo.
//!
//! Ukuran mengikuti permukaan tampil (baris 96, kartu/Now Playing 384)
//! seperti aturan bertingkat desktop; jangan upscale gambar kecil.

use crate::platform::{CoverDecoder, DecodedCover};
use image::imageops::FilterType;

pub struct ImageCoverDecoder;

impl CoverDecoder for ImageCoverDecoder {
    fn decode(&self, bytes: &[u8], max_w: u32, max_h: u32) -> Option<DecodedCover> {
        let img = image::load_from_memory(bytes).ok()?;
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 || max_w == 0 || max_h == 0 {
            return None;
        }
        // Tidak upscale: gambar yang sudah muat dibiarkan apa adanya.
        let img = if w <= max_w && h <= max_h {
            img
        } else {
            img.resize(max_w, max_h, FilterType::Triangle)
        };
        let rgba_img = img.to_rgba8();
        let (rw, rh) = (rgba_img.width(), rgba_img.height());
        let rgba = rgba_img.into_raw();
        let dominant = dominant_rgba(&rgba, rw, rh);
        Some(DecodedCover {
            width: rw,
            height: rh,
            rgba,
            dominant,
        })
    }
}

/// Warna dominan (0..1) ala CoverColor: rata-rata berbobot saturasi,
/// supaya panel tidak ditarik ke abu-abu. Port dari app/cover.rs.
fn dominant_rgba(rgba: &[u8], w: u32, h: u32) -> (f32, f32, f32) {
    let (mut r, mut g, mut b, mut n) = (0f64, 0f64, 0f64, 0f64);
    let step = ((w.min(h) as usize) / 24).max(1);
    for y in (0..h as usize).step_by(step) {
        for x in (0..w as usize).step_by(step) {
            let i = (y * w as usize + x) * 4;
            if i + 2 >= rgba.len() {
                continue;
            }
            let (rr, gg, bb) = (rgba[i] as f64, rgba[i + 1] as f64, rgba[i + 2] as f64);
            let mx = rr.max(gg).max(bb);
            let mn = rr.min(gg).min(bb);
            let weight = 0.35 + (mx - mn) / 255.0;
            r += rr * weight;
            g += gg * weight;
            b += bb * weight;
            n += weight;
        }
    }
    if n == 0.0 {
        return (0.04, 0.14, 0.17);
    }
    (
        (r / n / 255.0) as f32,
        (g / n / 255.0) as f32,
        (b / n / 255.0) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

    fn png_of(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba(px));
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn decode_png_merah_ukuran_dan_dominan() {
        let bytes = png_of(8, 8, [255, 0, 0, 255]);
        let c = ImageCoverDecoder.decode(&bytes, 16, 16).unwrap();
        assert_eq!((c.width, c.height), (8, 8));
        assert_eq!(c.rgba.len(), 8 * 8 * 4);
        assert!(c.dominant.0 > 0.8, "merah harus dominan: {:?}", c.dominant);
        assert!(c.dominant.1 < 0.1 && c.dominant.2 < 0.1);
    }

    #[test]
    fn decode_downscale_menjaga_rasio() {
        let bytes = png_of(100, 50, [0, 0, 255, 255]);
        let c = ImageCoverDecoder.decode(&bytes, 20, 20).unwrap();
        assert!(c.width <= 20 && c.height <= 20);
        assert_eq!(c.width, 20, "lebar jadi batas");
        assert_eq!(c.height, 10, "rasio 2:1 dipertahankan");
        assert_eq!(c.rgba.len() as u32, c.width * c.height * 4);
    }

    #[test]
    fn bytes_bukan_gambar_none_bukan_panic() {
        assert!(ImageCoverDecoder.decode(b"bukan gambar", 96, 96).is_none());
        assert!(ImageCoverDecoder.decode(&[], 96, 96).is_none());
    }
}
