//! Every way under test from decoded pixels to the RGBA a texture is made from.
use fast_image_resize as fir;
use fir::images::{Image, ImageRef};
use image::{DynamicImage, RgbaImage, imageops::FilterType};

/// Aspect-preserving size inside `bounds`, rounded as the `image` crate rounds it.
pub fn fit((w, h): (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let ratio = (bounds.0 as f64 / w as f64).min(bounds.1 as f64 / h as f64);
    (
        ((w as f64 * ratio).round() as u32).max(1),
        ((h as f64 * ratio).round() as u32).max(1),
    )
}

/// What the app did before phase 4.
pub fn before(image: &DynamicImage, bounds: (u32, u32)) -> RgbaImage {
    if image.width() <= bounds.0 && image.height() <= bounds.1 {
        return image.to_rgba8();
    }
    image
        .resize(bounds.0, bounds.1, FilterType::Triangle)
        .into_rgba8()
}

pub fn thumbnail(image: &DynamicImage, bounds: (u32, u32)) -> RgbaImage {
    image.thumbnail(bounds.0, bounds.1).into_rgba8()
}

pub fn fast(image: &DynamicImage, bounds: (u32, u32), filter: fir::FilterType) -> RgbaImage {
    if image.width() <= bounds.0 && image.height() <= bounds.1 {
        return image.to_rgba8();
    }
    let (w, h) = fit((image.width(), image.height()), bounds);
    let options = fir::ResizeOptions::new().resize_alg(fir::ResizeAlg::Convolution(filter));
    let mut resizer = fir::Resizer::new();
    let mut run = |bytes: &[u8], kind| {
        let source = ImageRef::new(image.width(), image.height(), bytes, kind).unwrap();
        let mut out = Image::new(w, h, kind);
        resizer.resize(&source, &mut out, &options).unwrap();
        out.into_vec()
    };
    if let DynamicImage::ImageRgb8(rgb) = image {
        let small = run(rgb.as_raw(), fir::PixelType::U8x3);
        return DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, small).unwrap())
            .into_rgba8();
    }
    let rgba = image.to_rgba8();
    RgbaImage::from_raw(w, h, run(rgba.as_raw(), fir::PixelType::U8x4)).unwrap()
}

/// JPEG decoded at the nearest eighth that still covers the target, then resized.
pub fn scaled_jpeg(bytes: &[u8], bounds: (u32, u32)) -> RgbaImage {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.read_info().unwrap();
    let info = decoder.info().unwrap();
    let (w, h) = fit((info.width.into(), info.height.into()), bounds);
    let (dw, dh) = decoder.scale(w as u16, h as u16).unwrap();
    let pixels = decoder.decode().unwrap();
    let image = image::RgbImage::from_raw(dw.into(), dh.into(), pixels).unwrap();
    fast(
        &DynamicImage::ImageRgb8(image),
        bounds,
        fir::FilterType::Bilinear,
    )
}
