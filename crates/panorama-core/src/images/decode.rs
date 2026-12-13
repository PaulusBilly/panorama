use std::{borrow::Cow, io::Cursor};

use image::{DynamicImage, ImageFormat, ImageReader, RgbImage, RgbaImage};
use panorama_resize::Layout;

use super::{DecodedImage, ImageError, ImageTarget};

pub(super) fn decode(bytes: &[u8]) -> Result<DynamicImage, ImageError> {
    let format = image::guess_format(bytes).map_err(|_| ImageError::Unsupported)?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
    ) {
        return Err(ImageError::Unsupported);
    }
    super::headers::check(bytes, format)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|error| match error {
        image::ImageError::Limits(_) => ImageError::TooLarge,
        _ => ImageError::Decode,
    })
}

/// Scales down to fit `target`, never up. Opaque pictures only gain their alpha channel once
/// they are small.
pub(super) fn resize(
    image: &DynamicImage,
    target: ImageTarget,
) -> Result<DecodedImage, ImageError> {
    let from = (image.width(), image.height());
    let rgba = if from.0 <= target.max_width && from.1 <= target.max_height {
        image.to_rgba8()
    } else {
        let to = fit(from, target);
        let resize = |pixels: &[u8], layout| {
            panorama_resize::resize(pixels, layout, from, to).ok_or(ImageError::Decode)
        };
        if let DynamicImage::ImageRgb8(rgb) = image {
            let pixels = resize(rgb.as_raw(), Layout::Rgb)?;
            let rgb = RgbImage::from_raw(to.0, to.1, pixels).ok_or(ImageError::Decode)?;
            DynamicImage::ImageRgb8(rgb).into_rgba8()
        } else {
            let rgba = match image {
                DynamicImage::ImageRgba8(rgba) => Cow::Borrowed(rgba),
                _ => Cow::Owned(image.to_rgba8()),
            };
            let pixels = resize(rgba.as_raw(), Layout::Rgba)?;
            RgbaImage::from_raw(to.0, to.1, pixels).ok_or(ImageError::Decode)?
        }
    };
    Ok(DecodedImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// The largest size inside `target` with the picture's shape.
fn fit((width, height): (u32, u32), target: ImageTarget) -> (u32, u32) {
    let ratio = (f64::from(target.max_width) / f64::from(width))
        .min(f64::from(target.max_height) / f64::from(height));
    let side = |length: u32| ((f64::from(length) * ratio).round() as u32).max(1);
    (side(width), side(height))
}
