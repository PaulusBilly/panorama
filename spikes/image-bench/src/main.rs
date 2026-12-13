//! Decode and resize, side by side: time, peak heap and closeness to a floating-point reference.
//! `image-bench [out-dir]` also writes the resized pictures there for a look.
//! `image-bench --art <dir>` instead fills `<dir>/cards` with stills, and `<dir>/cache` with the
//! same stills laid out as the app's image cache, for the loader and app measurements.
mod art;
mod resizers;

use fast_image_resize::FilterType as Fir;
use image::{DynamicImage, ImageFormat, RgbaImage};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

/// Heap in use and its high-water mark.
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
// SAFETY: Every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(pointer, layout) }
    }
}
#[global_allocator]
static HEAP: Counting = Counting;

const RUNS: usize = 15;

/// Median and slowest milliseconds, and the heap the work added at its peak.
fn measure<T>(mut work: impl FnMut() -> T) -> (f64, f64, f64, T) {
    let mut out = work();
    let mut times = vec![];
    let mut peak = 0;
    for _ in 0..RUNS {
        drop(out);
        let before = LIVE.load(Relaxed);
        PEAK.store(before, Relaxed);
        let start = Instant::now();
        out = black_box(work());
        times.push(start.elapsed().as_secs_f64() * 1e3);
        peak = peak.max(PEAK.load(Relaxed) - before);
    }
    times.sort_by(f64::total_cmp);
    (
        times[RUNS / 2],
        times[RUNS - 1],
        peak as f64 / 1048576.0,
        out,
    )
}

/// Lanczos3 in floating point over premultiplied pixels: the yardstick, far too slow to ship.
fn reference(image: &DynamicImage, size: (u32, u32)) -> Vec<f32> {
    let mut float = image.to_rgba32f();
    for p in float.pixels_mut() {
        for c in 0..3 {
            p.0[c] *= p.0[3];
        }
    }
    let out = image::imageops::resize(
        &float,
        size.0,
        size.1,
        image::imageops::FilterType::Lanczos3,
    );
    out.pixels()
        .flat_map(|p| [p.0[0], p.0[1], p.0[2]])
        .map(|v| v.clamp(0.0, 1.0))
        .collect()
}

/// PSNR of what is seen over black, and the share of the reference's fine contrast that is kept.
fn quality(image: &RgbaImage, reference: &[f32]) -> (f64, f64) {
    let seen: Vec<f32> = image
        .pixels()
        .flat_map(|p| {
            let alpha = f32::from(p.0[3]) / 255.0;
            [0, 1, 2].map(|c| f32::from(p.0[c]) / 255.0 * alpha)
        })
        .collect();
    let error: f64 = seen
        .iter()
        .zip(reference)
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / seen.len() as f64;
    let row = image.width() as usize * 3;
    let detail = |v: &[f32]| -> f64 {
        v.chunks_exact(row)
            .flat_map(|row| row.iter().zip(&row[3..]))
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum()
    };
    (
        -10.0 * error.log10(),
        (detail(&seen) / detail(reference)).sqrt() * 100.0,
    )
}

/// Enough cards that their decoded pixels exceed the Balanced artwork budget.
const CARDS: u32 = 96;

fn write_art(dir: &std::path::Path) {
    use sha2::Digest;
    let (cards, cache) = (dir.join("cards"), dir.join("cache"));
    std::fs::create_dir_all(&cards).unwrap();
    for index in 0..CARDS {
        let bytes = art::encode(&art::still(1280, 720, index), ImageFormat::Jpeg);
        std::fs::write(cards.join(format!("{index}.jpg")), &bytes).unwrap();
        // The address the app's `PANORAMA_BENCH_ART` run gives card `index`.
        let url = format!("https://bench.invalid/{index}.jpg");
        let key = format!("{:x}", sha2::Sha256::digest(url.as_bytes()));
        std::fs::create_dir_all(cache.join(&key[..2])).unwrap();
        std::fs::write(cache.join(&key[..2]).join(&key), &bytes).unwrap();
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--art") {
        let dir = std::env::args_os().nth(2).expect("--art needs a directory");
        return write_art(dir.as_ref());
    }
    let out = std::env::args().nth(1).map(std::path::PathBuf::from);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).unwrap();
    }
    let cases: [(&str, DynamicImage, ImageFormat, (u32, u32)); 6] = [
        (
            "card 1280x720 to 896x504",
            art::still(1280, 720, 1),
            ImageFormat::Jpeg,
            (896, 512),
        ),
        (
            "poster 780x1170 to 341x512",
            art::still(780, 1170, 2),
            ImageFormat::Jpeg,
            (896, 512),
        ),
        (
            "banner 3840x2160 to 2880x1620",
            art::still(3840, 2160, 3),
            ImageFormat::Jpeg,
            (2880, 1856),
        ),
        (
            "banner 3840x2160 to 1920x1080",
            art::still(3840, 2160, 3),
            ImageFormat::Jpeg,
            (1920, 1088),
        ),
        (
            "WebP card 1280x720 to 896x504",
            art::still(1280, 720, 1),
            ImageFormat::WebP,
            (896, 512),
        ),
        (
            "logo 1500x600 PNG to 640x256",
            art::logo(1500, 600),
            ImageFormat::Png,
            (640, 256),
        ),
    ];
    for (name, image, format, bounds) in cases {
        let bytes = art::encode(&image, format);
        drop(image);
        let decode = || image::load_from_memory_with_format(&bytes, format).unwrap();
        let (time, worst, peak, decoded) = measure(decode);
        println!("\n### {name} ({} KiB encoded)\n", bytes.len() / 1024);
        println!("Decode alone: {time:.1} ms (slowest {worst:.1}), {peak:.1} MiB peak\n");
        println!("| Resizer | Median ms | Slowest ms | Peak MiB | PSNR dB | Detail % |");
        println!("|---|---:|---:|---:|---:|---:|");
        let size = resizers::fit((decoded.width(), decoded.height()), bounds);
        let target = reference(&decoded, size);
        let report = |label: &str, (time, worst, peak, image): (f64, f64, f64, RgbaImage)| {
            assert_eq!(image.dimensions(), size, "{label}");
            let (psnr, detail) = quality(&image, &target);
            println!("| {label} | {time:.2} | {worst:.2} | {peak:.1} | {psnr:.1} | {detail:.0} |");
            if let Some(out) = &out {
                let file = format!("{name}-{label}.png").replace([' ', '+', ','], "_");
                image.save(out.join(file)).unwrap();
            }
        };
        report(
            "image Triangle (before)",
            measure(|| resizers::before(&decoded, bounds)),
        );
        report(
            "image thumbnail",
            measure(|| resizers::thumbnail(&decoded, bounds)),
        );
        for (label, filter) in [
            ("fast bilinear", Fir::Bilinear),
            ("fast Hamming", Fir::Hamming),
            ("fast Mitchell", Fir::Mitchell),
            ("fast Catmull-Rom", Fir::CatmullRom),
            ("fast Lanczos3", Fir::Lanczos3),
        ] {
            report(label, measure(|| resizers::fast(&decoded, bounds, filter)));
        }
        drop(decoded);
        if format == ImageFormat::Jpeg {
            report(
                "jpeg-decoder scaled + fast bilinear, decode included",
                measure(|| resizers::scaled_jpeg(&bytes, bounds)),
            );
        }
    }
}
