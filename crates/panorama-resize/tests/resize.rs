use panorama_resize::{Layout, resize};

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
