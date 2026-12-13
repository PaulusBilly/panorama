//! Synthetic artwork: soft light, film grain, hard edges and hairlines, so a resizer's aliasing
//! and softness both show. Nothing here comes from a real film.
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77) ^ seed;
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    ((h ^ (h >> 15)) & 0xffff) as f32 / 65535.0
}

fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (ix, iy) = (x.floor(), y.floor());
    let (fx, fy) = (x - ix, y - iy);
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let at = |dx, dy| hash(ix as i32 + dx, iy as i32 + dy, seed);
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * ease(fx);
    let low = at(0, 1) + (at(1, 1) - at(0, 1)) * ease(fx);
    top + (low - top) * ease(fy)
}

/// A still or poster `width` by `height`.
pub fn still(width: u32, height: u32, seed: u32) -> DynamicImage {
    let unit = height as f32;
    let mut out = image::RgbImage::new(width, height);
    for (x, y, pixel) in out.enumerate_pixels_mut() {
        let (u, v) = (x as f32 / unit, y as f32 / unit);
        let mut light = 0.0;
        for (octave, share) in [(3.0, 0.5), (11.0, 0.25), (47.0, 0.15), (190.0, 0.1)] {
            light += noise(u * octave, v * octave, seed) * share;
        }
        // A ring chart and slanted hairlines: the detail that aliases first.
        let (cu, cv) = (u - 0.5, v - 0.45);
        let distance = (cu * cu + cv * cv).sqrt();
        if distance < 0.22 {
            light = 0.5 + 0.45 * (distance * distance * 1500.0).sin();
        }
        if ((u * 0.97 + v * 0.24) * 60.0).fract() < 0.06 && u > 0.9 {
            light = 0.95;
        }
        if (0.78..0.9).contains(&v) && hash((u * 80.0) as i32, (v * 60.0) as i32, 7) > 0.5 {
            light = 0.9;
        }
        let grain = (hash(x as i32, y as i32, seed ^ 99) - 0.5) * 0.05;
        let channel = |tint: f32| ((light * tint + grain).clamp(0.0, 1.0) * 255.0) as u8;
        pixel.0 = [channel(1.0), channel(0.82), channel(0.62)];
    }
    DynamicImage::ImageRgb8(out)
}

/// A title logo: white strokes on transparent black, as artwork sites serve them.
pub fn logo(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
        let (u, v) = (x as f32 / height as f32, y as f32 / height as f32);
        let wave = ((u * 9.0).sin() * 0.25 + 0.5 - v).abs();
        let alpha = ((0.09 - wave) * height as f32 * 0.5).clamp(0.0, 1.0);
        if alpha == 0.0 {
            Rgba([0, 0, 0, 0])
        } else {
            Rgba([255, 250, 240, (alpha * 255.0) as u8])
        }
    }))
}

pub fn encode(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    if format == ImageFormat::Jpeg {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
            .encode_image(image)
            .unwrap();
    } else {
        image.write_to(&mut bytes, format).unwrap();
    }
    bytes.into_inner()
}
