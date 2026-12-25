//! Artwork resizing, in a crate of its own so dev builds can optimize it: the resizer is
//! generic and compiles into whichever crate calls it, where it runs ten times slower
//! unoptimized.
use fast_image_resize::{
    FilterType, PixelTrait, ResizeAlg, ResizeOptions, Resizer,
    images::{TypedImage, TypedImageRef},
    pixels::{U8x3, U8x4},
};

/// How a picture's bytes are laid out, one byte per channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    Rgb,
    /// Straight alpha. Colors are weighted by it, so edges don't pick up the color of the
    /// transparent pixels beside them.
    Rgba,
}

/// Resizes `pixels` from one width and height to another, in the same layout. `None` when the
/// bytes don't hold a picture of that size.
pub fn resize(pixels: &[u8], layout: Layout, from: (u32, u32), to: (u32, u32)) -> Option<Vec<u8>> {
    match layout {
        Layout::Rgb => resize_as::<U8x3>(pixels, from, to),
        Layout::Rgba => resize_as::<U8x4>(pixels, from, to),
    }
}

/// Naming the pixel type compiles the resizer for these two alone. `Resizer::resize` picks the type
/// at run time, so it compiles all of them, which took this crate five times as long.
fn resize_as<P: PixelTrait>(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Option<Vec<u8>> {
    let source = TypedImageRef::<P>::from_buffer(from.0, from.1, pixels).ok()?;
    let mut resized = vec![0; to.0 as usize * to.1 as usize * P::size()];
    let mut target = TypedImage::<P>::from_buffer(to.0, to.1, &mut resized).ok()?;
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
    Resizer::new()
        .resize_typed(&source, &mut target, &options)
        .ok()?;
    Some(resized)
}
