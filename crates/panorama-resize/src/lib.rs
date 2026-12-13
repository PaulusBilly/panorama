//! Artwork resizing, in a crate of its own so dev builds can optimize it: the resizer is
//! generic and compiles into whichever crate calls it, where it runs ten times slower
//! unoptimized.
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image, ImageRef},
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
    let kind = match layout {
        Layout::Rgb => PixelType::U8x3,
        Layout::Rgba => PixelType::U8x4,
    };
    let source = ImageRef::new(from.0, from.1, pixels, kind).ok()?;
    let mut resized = Image::new(to.0, to.1, kind);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
    Resizer::new()
        .resize(&source, &mut resized, &options)
        .ok()?;
    Some(resized.into_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_black_never_darkens_the_edge_of_a_white_shape() {
        // White on the left, transparent black on the right, the way a logo is stored.
        let row = [[255; 4].repeat(6), [0; 4].repeat(6)].concat();
        let resized = resize(&row.repeat(4), Layout::Rgba, (12, 4), (5, 2)).unwrap();
        let edge: Vec<_> = resized
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .collect();
        assert!(edge.iter().any(|pixel| pixel[3] < 255), "{edge:?}");
        for pixel in edge {
            assert!(
                pixel[..3].iter().all(|&channel| channel >= 250),
                "{pixel:?}"
            );
        }
    }

    #[test]
    fn bytes_that_do_not_fill_the_picture_are_refused() {
        assert_eq!(resize(&[0; 11], Layout::Rgb, (2, 2), (1, 1)), None);
        assert_eq!(
            resize(&[9; 12], Layout::Rgb, (2, 2), (1, 1)),
            Some(vec![9; 3])
        );
    }
}
