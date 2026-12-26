use crate::services::{Job, Services};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, Hsla, RenderImage, Task, Window};
use panorama_core::{
    images::{DecodedImage, ImageError, ImageRequest, ImageTarget, ImageUrl},
    net::Priority,
};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    hash::Hash,
    sync::Arc,
    time::{Duration, Instant},
};

/// Loads under way at once, beyond those another page asked for: more than a page draws, so
/// pictures waiting for a silent host leave those on disk alone. The loader itself limits how
/// many download and how many are in memory, and takes them in the order they were drawn.
const LOADING: usize = 128;
/// How often a page that keeps drawing gives back the textures it scrolled past.
const SWEEP: Duration = Duration::from_millis(250);
/// How long the window stays out of sight before its own textures go too, so a quick switch
/// between apps costs nothing.
const AWAY: Duration = Duration::from_secs(10);
/// The most kept while a film plays, whose own buffers need the memory more.
const PLAYING: usize = 48 << 20;

/// Round physical image bounds up to reusable 64-pixel steps.
pub fn bucket(logical: f32, scale: f32) -> u32 {
    if !logical.is_finite() || !scale.is_finite() || logical <= 0.0 || scale <= 0.0 {
        return 64;
    }
    ((logical * scale).ceil().min(4096.0) as u32).div_ceil(64) * 64
}

/// The height that gives a fading copy `width` across the shape of `bounds`, which rounding both
/// sides up would lose. In small steps, so a resize can still reuse one.
fn fading_height(width: u32, bounds: (f32, f32)) -> u32 {
    let height = width as f32 * bounds.1 / bounds.0.max(1.0);
    ((height / 8.0).round().clamp(1.0, 512.0) as u32) * 8
}

/// Convert straight RGBA8 to GPUI's straight BGRA8 image frames.
pub fn render_image(mut decoded: DecodedImage) -> Result<Arc<RenderImage>, ImageError> {
    if decoded.width == 0
        || decoded.height == 0
        || decoded.width > 4096
        || decoded.height > 4096
        || decoded.rgba.len() != decoded.width as usize * decoded.height as usize * 4
    {
        return Err(ImageError::Decode);
    }
    for pixel in decoded.rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let rgba = image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.rgba)
        .ok_or(ImageError::Decode)?;
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

/// Extend a still down to `width` by `height`'s shape with its own reflection, then blur ever
/// harder from just above where the two meet, the way a TV app lays copy under a still: the
/// whole picture on top, its colours running on beneath the words.
fn fade_down(decoded: DecodedImage, width: u32, height: u32) -> Result<DecodedImage, ImageError> {
    let mut rgba = image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.rgba)
        .ok_or(ImageError::Decode)?;
    let (w, h) = (rgba.width(), rgba.height());
    // A still of any other shape is cropped to 16:9 around its centre.
    let (cw, still) = if w * 9 > h * 16 {
        ((h * 16 / 9).max(1), h)
    } else {
        (w, (w * 9 / 16).max(1))
    };
    let top = image::imageops::crop(&mut rgba, (w - cw) / 2, (h - still) / 2, cw, still).to_image();
    let ch = (cw * height / width).max(1);
    let row = cw as usize * 4;
    let mut extended = Vec::with_capacity(row * ch as usize);
    for y in 0..ch {
        let from = if y < still {
            y
        } else {
            (2 * still - 1).saturating_sub(y)
        };
        extended.extend_from_slice(&top.as_raw()[from as usize * row..][..row]);
    }
    let rgba = image::RgbaImage::from_raw(cw, ch, extended).ok_or(ImageError::Decode)?;
    let seam = still as f32 / ch as f32;
    // Blurs of a small copy, mixed per row into one soft image there, then sampled back
    // up only where rows fade and blended over the sharp ones: no step to see, and the top
    // rows are never touched.
    let small = shrink(&rgba, FADE_SHRINK);
    let (sw, sh) = small.dimensions();
    let levels: Vec<_> = FADE_SIGMAS
        .iter()
        .map(|share| image::imageops::fast_blur(&small, share * sh as f32))
        .collect();
    // How far down the blur stack a row sits: 0 sharp, 1 the first blur, then on to the last.
    let depth = |y: f32| fade_at(y, seam, FADE_BLUR) * levels.len() as f32;
    let mut soft = vec![0u8; (sw * sh * 4) as usize];
    for (y, row) in soft.chunks_exact_mut(sw as usize * 4).enumerate() {
        let t = depth((y as f32 + 0.5) / sh as f32).max(1.0) - 1.0;
        let lower = (t.floor() as usize).min(levels.len() - 1);
        let upper = (lower + 1).min(levels.len() - 1);
        let mix = t - lower as f32;
        let span = y * sw as usize * 4..(y + 1) * sw as usize * 4;
        let (a, b) = (
            &levels[lower].as_raw()[span.clone()],
            &levels[upper].as_raw()[span],
        );
        for ((out, a), b) in row.iter_mut().zip(a).zip(b) {
            *out = (*a as f32 + (*b as f32 - *a as f32) * mix) as u8;
        }
    }
    // Where each output column samples the small image, with its right neighbour's weight in
    // 256ths.
    let scale = |at: u32, of: u32| {
        ((at as f32 + 0.5) / FADE_SHRINK as f32 - 0.5).clamp(0.0, (of - 1) as f32)
    };
    let columns: Vec<(usize, usize, u32)> = (0..cw)
        .map(|x| {
            let u = scale(x, sw);
            let left = u as usize;
            (
                left * 4,
                (left + 1).min(sw as usize - 1) * 4,
                ((u - left as f32) * 256.0) as u32,
            )
        })
        .collect();
    let mut out = rgba.into_raw();
    let stride = cw as usize * 4;
    let soft_stride = sw as usize * 4;
    let mut line = vec![0u32; soft_stride];
    for (y, sharp) in out.chunks_exact_mut(stride).enumerate() {
        // The sharp row's share, in 256ths, fading out over the first level.
        let keep = ((1.0 - depth(y as f32 / ch as f32)).max(0.0) * 256.0) as u32;
        if keep >= 256 {
            continue;
        }
        let dim =
            256 - (fade_at(y as f32 / ch as f32, seam, FADE_DARKEN) * FADE_DIM * 256.0) as u32;
        let v = scale(y as u32, sh);
        let top = v as usize;
        let down = ((v - top as f32) * 256.0) as u32;
        let above = &soft[top * soft_stride..][..soft_stride];
        let below = &soft[(top + 1).min(sh as usize - 1) * soft_stride..][..soft_stride];
        // The soft row at this height, still small, in 256ths.
        for ((line, &a), &b) in line.iter_mut().zip(above).zip(below) {
            *line = a as u32 * (256 - down) + b as u32 * down;
        }
        for (pixel, &(left, right, across)) in sharp.as_chunks_mut::<4>().0.iter_mut().zip(&columns)
        {
            for c in 0..4 {
                let blur = (line[left + c] * (256 - across) + line[right + c] * across) >> 16;
                let mixed = (pixel[c] as u32 * keep + blur * (256 - keep)) >> 8;
                pixel[c] = if c == 3 { mixed } else { (mixed * dim) >> 8 } as u8;
            }
        }
    }
    Ok(DecodedImage {
        width: cw,
        height: ch,
        rgba: out,
    })
}

/// The blurs run on a copy this many times smaller; blur hides the lost detail.
const FADE_SHRINK: u32 = 4;

/// Average each `factor` by `factor` block into one pixel.
fn shrink(rgba: &image::RgbaImage, factor: u32) -> image::RgbaImage {
    let (w, h) = (
        (rgba.width() / factor).max(1),
        (rgba.height() / factor).max(1),
    );
    let raw = rgba.as_raw();
    let stride = rgba.width() as usize * 4;
    let (fx, fy) = (factor.min(rgba.width()), factor.min(rgba.height()));
    let count = fx * fy;
    let mut out = vec![0u8; (w * h * 4) as usize];
    for (y, row) in out.chunks_exact_mut(w as usize * 4).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let mut sum = [0u32; 4];
            for dy in 0..fy as usize {
                let start = (y * fy as usize + dy) * stride + x * fx as usize * 4;
                for source in raw[start..start + fx as usize * 4].as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += source[c] as u32;
                    }
                }
            }
            for c in 0..4 {
                pixel[c] = (sum[c] / count) as u8;
            }
        }
    }
    image::RgbaImage::from_raw(w, h, out).expect("sized to fit")
}
/// How much darker the reflection is than the still, so words hold on a white one.
const FADE_DIM: f32 = 0.55;
/// Blur radii as shares of the height, from the first softening to the bottom edge.
const FADE_SIGMAS: [f32; 4] = [0.004, 0.012, 0.03, 0.06];

/// Where the blur starts above the seam and is whole below it, as shares of the height. It
/// starts well up the still, so no line shows between sharp and soft.
const FADE_BLUR: (f32, f32) = (0.24, 0.16);
/// The same for the darkening, which starts later to keep the still bright.
const FADE_DARKEN: (f32, f32) = (0.18, 0.18);

/// How far into a fade a row sits, `y` running 0 at the top to 1 at the bottom: 0 until
/// `above` the `seam` where the reflection starts, 1 from `below` it, eased at both ends.
fn fade_at(y: f32, seam: f32, (above, below): (f32, f32)) -> f32 {
    let t = ((y - seam + above) / (above + below)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Drop the empty columns at both sides of a logo, which its file carries to centre it, so its
/// lettering starts where the copy under it does. The height stays: it sets the logo's size.
fn trim_sides(decoded: DecodedImage) -> DecodedImage {
    let stride = decoded.width as usize * 4;
    let inked = |pixel: &[u8; 4]| pixel[3] >= LOGO_INK;
    let (mut first, mut last) = (decoded.width as usize, 0);
    for row in decoded.rgba.chunks_exact(stride.max(4)) {
        let pixels = row.as_chunks::<4>().0;
        if let Some(x) = pixels.iter().position(inked) {
            first = first.min(x);
        }
        if let Some(x) = pixels.iter().rposition(inked) {
            last = last.max(x + 1);
        }
    }
    if first >= last || last - first == decoded.width as usize {
        return decoded;
    }
    let rgba = (decoded.rgba.chunks_exact(stride))
        .flat_map(|row| &row[first * 4..last * 4])
        .copied()
        .collect();
    DecodedImage {
        width: (last - first) as u32,
        height: decoded.height,
        rgba,
    }
}

/// The least alpha that counts as part of a logo. Under a tenth is the end of a soft shadow.
const LOGO_INK: u8 = 26;

/// What a load does to the decoded pixels.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    Sharp,
    /// Extended to the key's bounds by its reflection, blurred toward the bottom.
    Fading,
    /// Without the empty space at a logo's sides.
    Trimmed,
}

/// Everything a finished load needs, computed before the pixels reach GPUI.
fn prepare(
    decoded: DecodedImage,
    look: Look,
    bounds: (u32, u32),
) -> Result<(Arc<RenderImage>, Option<Hsla>), ImageError> {
    let tint = crate::tint::dominant(&decoded.rgba);
    let decoded = match look {
        Look::Sharp => decoded,
        Look::Fading => fade_down(decoded, bounds.0, bounds.1)?,
        Look::Trimmed => trim_sides(decoded),
    };
    Ok((render_image(decoded)?, tint))
}

/// Byte-bounded least-recently-used cache with explicit disposal on removal.
pub struct ByteLru<K, V> {
    entries: VecDeque<(K, V, usize)>,
    /// Current retained pixel bytes.
    pub bytes: usize,
    capacity: usize,
}

impl<K: Eq, V> ByteLru<K, V> {
    /// Create a byte budget.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            capacity,
        }
    }
    /// Touch an existing entry and make it most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let index = self.entries.iter().position(|entry| &entry.0 == key)?;
        let entry = self.entries.remove(index)?;
        self.entries.push_back(entry);
        self.entries.back().map(|entry| &entry.1)
    }
    /// Every entry, oldest first, without changing eviction order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|entry| &entry.1)
    }
    /// Newest entry matching `matches`, read without changing eviction order.
    pub fn latest(&self, matches: impl Fn(&K) -> bool) -> Option<&V> {
        self.entries
            .iter()
            .rev()
            .find(|entry| matches(&entry.0))
            .map(|entry| &entry.1)
    }
    /// Insert while disposing replacements, oversized values and every eviction.
    /// What `keep` names goes last, and may take the cache to twice its budget.
    /// Returns whether it fit: one larger than the whole budget is disposed of at once.
    pub fn insert(
        &mut self,
        key: K,
        value: V,
        bytes: usize,
        keep: impl Fn(&K) -> bool,
        mut drop_image: impl FnMut(V),
    ) -> bool {
        if let Some(index) = self.entries.iter().position(|entry| entry.0 == key)
            && let Some((_, old, count)) = self.entries.remove(index)
        {
            self.bytes -= count;
            drop_image(old);
        }
        if bytes > self.capacity {
            drop_image(value);
            return false;
        }
        self.bytes += bytes;
        self.trim(&keep, &mut drop_image);
        self.entries.push_back((key, value, bytes));
        true
    }
    /// Change the budget, releasing at once what no longer fits.
    pub fn resize(
        &mut self,
        capacity: usize,
        keep: impl Fn(&K) -> bool,
        mut drop_image: impl FnMut(V),
    ) {
        self.capacity = capacity;
        self.trim(&keep, &mut drop_image);
    }
    /// Oldest first: down to the budget without `keep`'s entries, then to twice it with them.
    fn trim(&mut self, keep: &impl Fn(&K) -> bool, drop_image: &mut impl FnMut(V)) {
        let mut index = 0;
        while self.bytes > self.capacity && index < self.entries.len() {
            if keep(&self.entries[index].0) {
                index += 1;
            } else if let Some((_, old, count)) = self.entries.remove(index) {
                self.bytes -= count;
                drop_image(old);
            }
        }
        while self.bytes > self.capacity.saturating_mul(2) {
            let Some((_, old, count)) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= count;
            drop_image(old);
        }
    }
    /// Release all renderer resources when the owning route disappears.
    pub fn clear(&mut self, mut drop_image: impl FnMut(V)) {
        for (_, value, _) in self.entries.drain(..) {
            drop_image(value);
        }
        self.bytes = 0;
    }
}

/// Where an image comes from. Fixture stills are matched here, before `ImageUrl::parse`, so
/// the core's https-only rule stays as it is.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    Remote(ImageUrl),
    Fixture(&'static str),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    url: Source,
    width: u32,
    height: u32,
    look: Look,
}

/// Cached renderer handle and its fade-in origin.
#[derive(Clone)]
pub struct CachedImage {
    /// GPUI upload handle, bypassing GPUI's unbounded asset cache.
    pub image: Arc<RenderImage>,
    /// Completion time for image opacity.
    pub loaded: Instant,
    /// The color this image reads as, for placeholders of its larger siblings.
    pub tint: Option<Hsla>,
}

/// A decoded picture and the last frame that drew it. GPUI copies a picture into a texture when
/// it is drawn and keeps both until told otherwise, so a picture scrolled past costs twice.
struct Held {
    entry: CachedImage,
    /// `None` while it has no texture.
    drawn: Cell<Option<u64>>,
}

impl Held {
    fn draw(&self, frame: u64) -> CachedImage {
        self.drawn.set(Some(frame));
        self.entry.clone()
    }
}

/// Byte-bounded pixel LRU and up to 128 cancellable visible image loads.
pub struct ImageCache {
    lru: ByteLru<Key, Held>,
    /// What the computer allows, in bytes, while nothing plays.
    budget: usize,
    /// Players open now.
    playing: usize,
    /// Counts the frames that asked for pictures.
    frame: u64,
    swept: Instant,
    hidden: Option<Instant>,
    /// A visible picture found every loading slot taken this frame.
    waiting: bool,
    pending: HashMap<Key, Task<()>>,
    visible: HashSet<Key>,
    failed: HashSet<Key>,
    /// Loads a page about to open will ask for, kept alive until they finish.
    prefetched: HashSet<Key>,
    fading: bool,
    /// Pictures drawn from outside the cache, like a zooming card's, which may have left the
    /// cache while still drawn. GPUI gives each a texture that only the cache can give back, once
    /// the picture has gone undrawn since the last sweep (`false`).
    borrowed: Vec<(Arc<RenderImage>, bool)>,
    /// Bundled `fixture://` stills resolve only in fixture runs, never from addon data.
    fixtures: bool,
    _release: Option<gpui::Subscription>,
}

impl Default for ImageCache {
    fn default() -> Self {
        let budget = crate::performance::Current::default().decision().artwork();
        Self {
            lru: ByteLru::new(budget),
            budget,
            playing: 0,
            frame: 0,
            swept: Instant::now(),
            hidden: None,
            waiting: false,
            pending: HashMap::new(),
            visible: HashSet::new(),
            failed: HashSet::new(),
            prefetched: HashSet::new(),
            fading: false,
            borrowed: Vec::new(),
            fixtures: false,
            _release: None,
        }
    }
}

impl ImageCache {
    /// Allocate the single app-wide cache and release every atlas entry on teardown.
    pub fn new(fixtures: bool, cx: &mut Context<Self>) -> Self {
        let mut cache = Self {
            fixtures,
            ..Self::default()
        };
        cache._release = Some(cx.on_release(|cache, cx| cache.clear(cx)));
        cache
    }
    /// Hold at most `bytes` of pictures that are off screen.
    pub fn set_budget(&mut self, bytes: usize, cx: &mut gpui::App) {
        self.budget = bytes;
        self.fit(|held| cx.drop_image(held.entry.image, None));
    }
    /// A player opened. Every call is matched by one to [`Self::stopped`].
    pub fn started(&mut self, cx: &mut gpui::App) {
        self.playing += 1;
        self.fit(|held| cx.drop_image(held.entry.image, None));
    }
    /// A player closed.
    pub fn stopped(&mut self, cx: &mut gpui::App) {
        self.playing = self.playing.saturating_sub(1);
        self.fit(|held| cx.drop_image(held.entry.image, None));
    }
    fn ceiling(&self) -> usize {
        match self.playing {
            0 => self.budget,
            _ => self.budget.min(PLAYING),
        }
    }
    fn fit(&mut self, drop_image: impl FnMut(Held)) {
        let bytes = self.ceiling();
        if self.lru.capacity == bytes {
            return;
        }
        let visible = &self.visible;
        self.lru
            .resize(bytes, |key| visible.contains(key), drop_image);
    }
    /// Whether visible images are fading in. One that is still loading needs no frames: it
    /// notifies when it is there.
    pub fn moving(&self) -> bool {
        self.fading
    }
    /// Whether a picture is still on its way.
    pub fn loading(&self) -> bool {
        !self.pending.is_empty()
    }
    /// The window went out of sight, or came back.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden.then(|| self.hidden.unwrap_or_else(Instant::now));
    }
    /// Whether the window has been out of sight long enough to give memory back.
    pub fn away(&self) -> bool {
        self.hidden.is_some_and(|since| since.elapsed() >= AWAY)
    }
    /// Give back the textures of pictures the last frame did not draw, or of all of them while
    /// the window is away. The decoded pictures stay, so drawing one again only copies it.
    pub fn release_textures(&mut self, cx: &mut gpui::App) {
        let unused = self.unused_textures();
        if !unused.is_empty() {
            for image in unused {
                cx.drop_image(image, None);
            }
            // Whatever still shows one of them draws it afresh.
            cx.refresh_windows();
        }
    }
    /// `image`, which the cache may no longer hold, is being drawn.
    pub fn drawing(&mut self, image: &Arc<RenderImage>) {
        match self
            .borrowed
            .iter_mut()
            .find(|(held, _)| Arc::ptr_eq(held, image))
        {
            Some((_, drawn)) => *drawn = true,
            None => self.borrowed.push((image.clone(), true)),
        }
    }
    fn unused_textures(&mut self) -> Vec<Arc<RenderImage>> {
        self.swept = Instant::now();
        let away = self.away();
        let mut unused: Vec<_> = self
            .lru
            .values()
            .filter(|held| held.drawn.get().is_some_and(|at| away || at != self.frame))
            .map(|held| {
                held.drawn.set(None);
                held.entry.image.clone()
            })
            .collect();
        let lru = &self.lru;
        self.borrowed.retain_mut(|(image, drawn)| {
            if std::mem::take(drawn) && !away {
                return true;
            }
            // One the cache still holds is the cache's to give back.
            if !lru
                .values()
                .any(|held| Arc::ptr_eq(&held.entry.image, image))
            {
                unused.push(image.clone());
            }
            false
        });
        unused
    }
    /// Decoded bytes held, and the bytes of those that also have a texture.
    pub fn residency(&self) -> (usize, usize) {
        let textures = (self.lru.values())
            .filter(|held| held.drawn.get().is_some())
            .filter_map(|held| held.entry.image.as_bytes(0))
            .map(<[u8]>::len)
            .sum();
        (self.lru.bytes, textures)
    }
    /// The page that asked for pictures is gone, and the next one may ask for none.
    pub fn leave(&mut self) {
        self.begin_frame();
        self.cancel();
    }
    /// Cancel visible loads after leaving Home; prefetches for the next page keep going.
    pub fn cancel(&mut self) {
        self.pending.retain(|key, _| self.prefetched.contains(key));
    }

    /// Begin collecting this frame's image interests.
    pub fn begin_frame(&mut self) {
        self.visible.clear();
        self.fading = false;
        self.waiting = false;
        self.frame += 1;
    }
    /// Cancel loads for cards that have left the virtualized visible range, and give their
    /// textures back from time to time.
    pub fn finish_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let retry = self.drop_stale_loads();
        crate::debug::frames::note("images", &[("retry", retry)]);
        if retry {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        if self.swept.elapsed() >= SWEEP {
            for image in self.unused_textures() {
                // The window being drawn isn't among the app's windows, so it has to be named.
                cx.drop_image(image, Some(window));
            }
        }
    }
    /// Whether that freed a slot for a visible picture that found none, which has to ask again.
    fn drop_stale_loads(&mut self) -> bool {
        self.pending
            .retain(|key, _| self.visible.contains(key) || self.prefetched.contains(key));
        self.failed.retain(|key| self.visible.contains(key));
        self.waiting && self.pending.len() < LOADING
    }
    /// Whether this image failed and its next fallback should be selected.
    pub fn failed(&mut self, url: &str, bounds: (f32, f32), scale: f32) -> bool {
        self.key(url, bounds, scale).is_none_or(|key| {
            self.visible.insert(key.clone());
            self.failed.contains(&key)
        })
    }
    fn key(&self, url: &str, bounds: (f32, f32), scale: f32) -> Option<Key> {
        let url = match url.strip_prefix("fixture://") {
            Some(_) if !self.fixtures => return None,
            Some(name) => Source::Fixture(crate::fixtures::STILLS.iter().find(|s| s.0 == name)?.0),
            None => Source::Remote(ImageUrl::parse(url).ok()?),
        };
        Some(Key {
            url,
            width: bucket(bounds.0, scale),
            height: bucket(bounds.1, scale),
            look: Look::Sharp,
        })
    }
    /// Read a cached offscreen tile without keeping a load alive.
    pub fn cached(&mut self, url: &str, bounds: (f32, f32), scale: f32) -> Option<CachedImage> {
        let key = self.key(url, bounds, scale)?;
        let frame = self.frame;
        self.lru.get(&key).map(|held| held.draw(frame))
    }
    /// The color of `url` at whatever size it was last decoded, without touching eviction order.
    pub fn tint(&self, url: &str) -> Option<Hsla> {
        let key = self.key(url, (0.0, 0.0), 1.0)?;
        let found = self.lru.latest(|cached| cached.url == key.url)?;
        found.entry.tint
    }
    /// The sharp copy of `url` last on screen, at whatever size.
    pub fn newest(&self, url: &str) -> Option<Arc<RenderImage>> {
        let key = self.key(url, (0.0, 0.0), 1.0)?;
        let found = self
            .lru
            .latest(|cached| cached.url == key.url && cached.look == Look::Sharp)?;
        Some(found.draw(self.frame).image)
    }
    /// Request only images used by this frame; conversion also stays off GPUI.
    pub fn request(
        &mut self,
        url: &str,
        bounds: (f32, f32),
        services: &Arc<Services>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<CachedImage> {
        let key = self.key(url, bounds, window.scale_factor())?;
        self.fetch(key, services, window, cx)
    }
    /// Start loading an image the next page will ask for, such as the film page's backdrop while
    /// its card zooms open. Frames that do not show it, and Home's cancel, leave it loading.
    pub fn prefetch(
        &mut self,
        url: &str,
        bounds: (f32, f32),
        services: &Arc<Services>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.key(url, bounds, window.scale_factor()) else {
            return;
        };
        if self.lru.get(&key).is_some() || self.pending.contains_key(&key) {
            return;
        }
        self.prefetched.insert(key.clone());
        self.fetch(key.clone(), services, window, cx);
        if !self.pending.contains_key(&key) {
            self.prefetched.remove(&key);
        }
    }
    /// The whole still across the top of `bounds`, its blurred reflection filling the rest.
    pub fn request_fading(
        &mut self,
        url: &str,
        bounds: (f32, f32),
        services: &Arc<Services>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<CachedImage> {
        let key = self.key(url, bounds, window.scale_factor())?;
        let key = Key {
            look: Look::Fading,
            height: fading_height(key.width, bounds),
            ..key
        };
        self.fetch(key, services, window, cx)
    }
    /// A logo that stands over left-aligned copy, without the empty space at its sides, and
    /// whether it failed.
    pub fn request_logo(
        &mut self,
        url: &str,
        bounds: (f32, f32),
        services: Option<&Arc<Services>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Option<CachedImage>, bool) {
        let Some(key) = self.key(url, bounds, window.scale_factor()) else {
            return (None, true);
        };
        let key = Key {
            look: Look::Trimmed,
            ..key
        };
        self.visible.insert(key.clone());
        if self.failed.contains(&key) {
            return (None, true);
        }
        let image = services.and_then(|services| self.fetch(key, services, window, cx));
        (image, false)
    }
    fn fetch(
        &mut self,
        key: Key,
        services: &Arc<Services>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<CachedImage> {
        self.visible.insert(key.clone());
        let frame = self.frame;
        if let Some(held) = self.lru.get(&key) {
            self.fading |= held.entry.loaded.elapsed() < crate::theme::DURATION_STANDARD;
            return Some(held.draw(frame));
        }
        // A resize changes the size bucket every few pixels; show the same image at its last
        // size until this one decodes, otherwise the artwork blanks for the whole drag.
        let stale = self
            .lru
            .latest(|cached| cached.url == key.url && cached.look == key.look)
            .map(|held| held.draw(frame));
        if self.failed.contains(&key) || self.pending.contains_key(&key) {
            return stale;
        }
        let opened = self.prefetched.contains(&key);
        if self.pending.len() >= LOADING && !opened {
            self.waiting = true;
            return stale;
        }
        let look = key.look;
        let bounds = (key.width, key.height);
        let (sender, mut receiver) = mpsc::unbounded();
        let job = match &key.url {
            Source::Remote(url) => {
                let loader = services.images.clone()?;
                // A fading copy spans its width; a still taller than 16:9 is cropped after.
                let max_height = match look {
                    Look::Fading => key.width,
                    Look::Sharp | Look::Trimmed => key.height,
                };
                let request = ImageRequest {
                    url: url.sized_for(key.width),
                    target: ImageTarget {
                        max_width: key.width,
                        max_height,
                    },
                };
                // The page about to open goes before the rest of the one it opens from.
                let priority = if opened {
                    Priority::Selected
                } else {
                    Priority::Visible
                };
                Job(services.runtime.spawn(async move {
                    let result = match loader.load_as(request, priority).await {
                        Ok(decoded) => {
                            tokio::task::spawn_blocking(move || prepare(decoded, look, bounds))
                                .await
                                .unwrap_or(Err(ImageError::Decode))
                        }
                        Err(error) => Err(error),
                    };
                    let _ = sender.unbounded_send(result);
                }))
            }
            Source::Fixture(name) => {
                let bytes = crate::fixtures::STILLS.iter().find(|s| s.0 == *name)?.1;
                Job(services.runtime.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        let rgba = image::load_from_memory(bytes)
                            .map_err(|_| ImageError::Decode)?
                            .into_rgba8();
                        prepare(
                            DecodedImage {
                                width: rgba.width(),
                                height: rgba.height(),
                                rgba: rgba.into_raw(),
                            },
                            look,
                            bounds,
                        )
                    })
                    .await
                    .unwrap_or(Err(ImageError::Decode));
                    let _ = sender.unbounded_send(result);
                }))
            }
        };
        let completed = key.clone();
        let task = cx.spawn_in(window, async move |entity, cx| {
            let _job = job;
            // A load that ended without answering, such as one that panicked, fails like any
            // other, so it gives its slot back.
            let result = (receiver.next().await).unwrap_or(Err(ImageError::Decode));
            let _ = cx.update(|window, cx| {
                entity.update(cx, |cache, cx| {
                    cache.pending.remove(&completed);
                    cache.prefetched.remove(&completed);
                    match result {
                        Ok((image, tint)) => {
                            let bytes = image.as_bytes(0).map_or(0, |b| b.len());
                            // A resized copy of an image already shown must not fade in again.
                            let loaded = cache
                                .lru
                                .latest(|cached| {
                                    cached.url == completed.url && cached.look == completed.look
                                })
                                .map_or_else(Instant::now, |held| held.entry.loaded);
                            let visible = &cache.visible;
                            let fit = cache.lru.insert(
                                completed.clone(),
                                Held {
                                    entry: CachedImage {
                                        image,
                                        loaded,
                                        tint,
                                    },
                                    drawn: Cell::new(None),
                                },
                                bytes,
                                |key| visible.contains(key),
                                |held| {
                                    cx.drop_image(held.entry.image, Some(window));
                                },
                            );
                            // Too large to keep: loading it again would only repeat this.
                            if !fit {
                                cache.failed.insert(completed);
                            }
                        }
                        Err(_) => {
                            cache.failed.insert(completed);
                        }
                    }
                    cx.notify();
                })
            });
        });
        self.pending.insert(key, task);
        stale
    }
    /// Explicitly remove renderer atlas entries when a route is released.
    pub fn clear(&mut self, cx: &mut gpui::App) {
        self.pending.clear();
        for (image, _) in self.borrowed.drain(..) {
            cx.drop_image(image, None);
        }
        self.lru.clear(|held| {
            cx.drop_image(held.entry.image, None);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fading_copy_has_its_cards_shape() {
        for (bounds, scale) in [((360.0, 307.0), 1.25), ((360.0, 307.0), 2.0)] {
            let width = bucket(bounds.0, scale);
            let shape = fading_height(width, bounds) as f32 / width as f32;
            assert!((shape - bounds.1 / bounds.0).abs() < 0.01, "{shape}");
        }
    }

    #[test]
    fn a_fading_copy_keeps_the_whole_still_over_its_soft_reflection() {
        // Stripes one pixel wide: any blur averages them toward grey.
        let (width, height) = (320, 180);
        let rgba = (0..width * height)
            .flat_map(|i| {
                let v = if i % 2 == 0 { 255 } else { 0 };
                [v, v, v, 255]
            })
            .collect();
        let faded = fade_down(
            DecodedImage {
                width,
                height,
                rgba,
            },
            100,
            100,
        )
        .unwrap();
        assert_eq!((faded.width, faded.height), (320, 320));
        let contrast = |y: u32| {
            let row = &faded.rgba[(y * faded.width * 4) as usize..][..8];
            row[0].abs_diff(row[4])
        };
        assert_eq!((contrast(0), contrast(90)), (255, 255));
        assert!(contrast(300) < 40, "{}", contrast(300));
        assert_eq!(
            (fade_at(0.3, 0.6, FADE_BLUR), fade_at(0.8, 0.6, FADE_BLUR)),
            (0.0, 1.0)
        );

        // Bands across it: the reflection starts on the still's last colour and runs back up.
        let rgba = (0..height)
            .flat_map(|y| {
                let v = if y < 100 { 0 } else { 255 };
                [v, v, v, 255].repeat(width as usize)
            })
            .collect();
        let still = DecodedImage {
            width,
            height,
            rgba,
        };
        let faded = fade_down(still, 100, 100).unwrap();
        let at = |y: u32| faded.rgba[(y * faded.width * 4) as usize];
        assert!(at(50) == 0 && at(185) > 120 && at(319) < 30);
    }
    #[test]
    fn a_logo_loses_the_empty_space_at_its_sides_only() {
        // Six by three, inked from the second column to the fourth, with a faint edge at the
        // fifth and an empty first row.
        let logo = |ink: &dyn Fn(u32, u32) -> u8| DecodedImage {
            width: 6,
            height: 3,
            rgba: (0..18)
                .flat_map(|i| [i as u8, 0, 0, ink(i % 6, i / 6)])
                .collect(),
        };
        let trimmed = trim_sides(logo(&|x, y| match (x, y) {
            (1, 2) | (3, 1) => 255,
            (4, _) => 10,
            _ => 0,
        }));
        assert_eq!((trimmed.width, trimmed.height), (3, 3));
        let columns: Vec<u8> = trimmed.rgba.chunks(4).map(|pixel| pixel[0]).collect();
        assert_eq!(columns, [1, 2, 3, 7, 8, 9, 13, 14, 15]);
        assert_eq!(trim_sides(logo(&|_, _| 0)).width, 6, "nothing to align");
        assert_eq!(trim_sides(logo(&|_, _| 255)).width, 6, "an opaque logo");
    }
    #[test]
    fn physical_size_buckets() {
        for (logical, scale, expected) in [
            (1.0, 1.0, 64),
            (64.0, 1.0, 64),
            (64.01, 1.0, 128),
            (372.0, 1.0, 384),
            (372.0, 1.5, 576),
            (372.0, 2.0, 768),
            (0.0, 1.0, 64),
            (f32::NAN, 1.0, 64),
            (10000.0, 2.0, 4096),
        ] {
            assert_eq!(bucket(logical, scale), expected);
        }
    }
    #[test]
    fn latest_returns_newest_match_without_touching_order() {
        let mut cache = ByteLru::new(100);
        cache.insert(("a", 64), "a-small", 1, |_| false, |_| {});
        cache.insert(("b", 64), "b", 1, |_| false, |_| {});
        cache.insert(("a", 128), "a-large", 1, |_| false, |_| {});
        assert_eq!(cache.latest(|key| key.0 == "a"), Some(&"a-large"));
        assert_eq!(cache.latest(|key| key.0 == "c"), None);
    }
    #[test]
    fn eviction_calls_disposer_and_accounts_every_byte() {
        let mut cache = ByteLru::new(10);
        let mut dropped = vec![];
        cache.insert(1, "one", 4, |_| false, |v| dropped.push(v));
        cache.insert(2, "two", 4, |_| false, |v| dropped.push(v));
        assert_eq!(cache.get(&1), Some(&"one"));
        cache.insert(3, "three", 6, |_| false, |v| dropped.push(v));
        assert_eq!(dropped, ["two"]);
        assert_eq!(cache.bytes, 10);
        cache.insert(1, "replacement", 3, |_| false, |v| dropped.push(v));
        assert_eq!(cache.bytes, 9);
        assert!(!cache.insert(4, "oversized", 11, |_| false, |v| dropped.push(v)));
        assert_eq!(cache.bytes, 9);
        cache.clear(|v| dropped.push(v));
        assert_eq!(cache.bytes, 0);
        assert_eq!(dropped, ["two", "one", "oversized", "three", "replacement"]);
    }
    #[test]
    fn a_smaller_budget_releases_old_pictures_before_visible_ones() {
        let mut cache = ByteLru::new(12);
        let mut dropped = vec![];
        for key in 1..=3 {
            cache.insert(key, key, 4, |_| false, |v| dropped.push(v));
        }
        // 1 is the oldest, but on screen.
        cache.resize(8, |key| *key == 1, |v| dropped.push(v));
        assert_eq!((cache.bytes, dropped.as_slice()), (8, [2].as_slice()));
        // Everything on screen may exceed the budget, though never twice over.
        cache.resize(4, |_| true, |v| dropped.push(v));
        assert_eq!(cache.bytes, 8);
        cache.insert(4, 4, 4, |_| true, |v| dropped.push(v));
        assert_eq!((cache.bytes, dropped.as_slice()), (8, [2, 1].as_slice()));
        cache.resize(4, |_| false, |v| dropped.push(v));
        assert_eq!((cache.bytes, dropped.as_slice()), (4, [2, 1, 3].as_slice()));
    }
    #[test]
    fn fixture_urls_resolve_only_in_fixture_runs() {
        let fixtures = ImageCache {
            fixtures: true,
            ..ImageCache::default()
        };
        let live = ImageCache::default();
        let key = |cache: &ImageCache, url| cache.key(url, (100.0, 100.0), 1.0);
        assert!(key(&fixtures, "fixture://dusk.jpg").is_some());
        assert!(key(&fixtures, "fixture://missing.jpg").is_none());
        assert!(key(&fixtures, "http://dusk.jpg").is_none());
        assert!(key(&live, "fixture://dusk.jpg").is_none());
    }
    #[test]
    fn tint_is_found_from_any_decoded_size() {
        let mut cache = ImageCache::default();
        let url = "https://example.com/still.jpg";
        let image = render_image(DecodedImage {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        })
        .unwrap();
        let tint = gpui::red();
        let key = cache.key(url, (372.0, 186.0), 2.0).unwrap();
        let held = Held {
            entry: CachedImage {
                image,
                loaded: Instant::now(),
                tint: Some(tint),
            },
            drawn: Cell::new(None),
        };
        cache.lru.insert(key, held, 1, |_| false, |_| {});
        assert_eq!(cache.tint(url), Some(tint));
        assert_eq!(cache.tint("https://example.com/other.jpg"), None);
    }
    /// `count` one-megabyte pictures, the first the oldest.
    fn holding(count: u32) -> (ImageCache, Vec<Key>) {
        let mut cache = ImageCache::default();
        let keys: Vec<_> = (0..count)
            .map(|index| {
                let url = format!("https://example.com/{index}.jpg");
                cache.key(&url, (512.0, 512.0), 1.0).unwrap()
            })
            .collect();
        for key in &keys {
            let image = render_image(DecodedImage {
                width: 512,
                height: 512,
                rgba: vec![0; 1 << 20],
            });
            let held = Held {
                entry: CachedImage {
                    image: image.unwrap(),
                    loaded: Instant::now() - Duration::from_secs(5),
                    tint: None,
                },
                drawn: Cell::new(None),
            };
            (cache.lru).insert(key.clone(), held, 1 << 20, |_| false, |_| {});
        }
        (cache, keys)
    }
    fn draw(cache: &mut ImageCache, range: std::ops::Range<u32>) {
        cache.begin_frame();
        for index in range {
            let url = format!("https://example.com/{index}.jpg");
            assert!(cache.cached(&url, (512.0, 512.0), 1.0).is_some());
        }
    }
    #[test]
    fn pictures_scrolled_past_keep_their_pixels_but_not_their_textures() {
        const MIB: usize = 1 << 20;
        let (mut cache, _) = holding(8);
        assert_eq!(cache.residency(), (8 * MIB, 0));
        draw(&mut cache, 0..5);
        draw(&mut cache, 3..8);
        assert_eq!(cache.residency(), (8 * MIB, 8 * MIB));
        assert_eq!(cache.unused_textures().len(), 3);
        assert_eq!(cache.residency(), (8 * MIB, 5 * MIB));
        assert!(cache.unused_textures().is_empty());
        // Another page without pictures, such as the player, leaves none on screen.
        cache.leave();
        assert_eq!(cache.unused_textures().len(), 5);
        assert_eq!(cache.residency(), (8 * MIB, 0));
    }
    #[test]
    fn a_player_holds_artwork_to_48_mib_until_it_closes() {
        const MIB: usize = 1 << 20;
        let (mut cache, _) = holding(100);
        let mut dropped = 0;
        let mut fits = |cache: &mut ImageCache, budget, playing| {
            (cache.budget, cache.playing) = (budget, playing);
            cache.fit(|_| dropped += 1);
            cache.lru.capacity
        };
        assert_eq!(fits(&mut cache, 128 * MIB, 0), 128 * MIB);
        assert_eq!(cache.residency().0, 100 * MIB);
        assert_eq!(fits(&mut cache, 128 * MIB, 1), 48 * MIB);
        assert_eq!(cache.residency().0, 48 * MIB);
        // The regular look at the computer's memory doesn't raise it meanwhile, nor does the
        // last film's player closing after the next one opened.
        assert_eq!(fits(&mut cache, 256 * MIB, 2), 48 * MIB);
        assert_eq!(fits(&mut cache, 256 * MIB, 1), 48 * MIB);
        assert_eq!(fits(&mut cache, 256 * MIB, 0), 256 * MIB);
        assert_eq!(dropped, 52);
    }
    #[test]
    fn a_window_gives_its_textures_back_only_once_it_has_been_away() {
        let (mut cache, _) = holding(2);
        draw(&mut cache, 0..2);
        cache.set_hidden(true);
        assert!(!cache.away() && cache.unused_textures().is_empty());
        cache.hidden = Some(Instant::now() - AWAY);
        // Hidden again without having been seen: still the same absence.
        cache.set_hidden(true);
        assert!(cache.away());
        assert_eq!(cache.unused_textures().len(), 2);
        cache.set_hidden(false);
        assert!(!cache.away());
        draw(&mut cache, 0..2);
        assert!(cache.unused_textures().is_empty());
    }
    #[test]
    fn a_zooming_picture_the_cache_let_go_gives_its_texture_back_once_undrawn() {
        let (mut cache, keys) = holding(2);
        let kept = cache.lru.get(&keys[0]).unwrap().entry.image.clone();
        let evicted = render_image(DecodedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        })
        .unwrap();
        cache.drawing(&kept);
        cache.drawing(&evicted);
        assert!(cache.unused_textures().is_empty());
        // Still drawn since the last sweep: kept.
        cache.drawing(&evicted);
        assert!(cache.unused_textures().is_empty());
        // The zoom has gone; only the picture the cache no longer holds is given back here.
        let unused = cache.unused_textures();
        assert_eq!(unused.len(), 1);
        assert!(Arc::ptr_eq(&unused[0], &evicted));
        assert!(cache.borrowed.is_empty());
    }
    /// Else pictures of a host that never answers could keep one on disk from loading.
    #[test]
    fn a_4k_window_full_of_cards_loads_at_once() {
        let grid = crate::home_layout::Grid::fit(crate::theme::Column::at(3840.0));
        // Rows cut off at the top and bottom.
        let rows = (2160.0 / grid.stride()).ceil() as usize + 1;
        assert!(rows * grid.columns < LOADING);
    }
    #[test]
    fn a_loading_picture_asks_for_no_frames_until_a_slot_frees_for_another() {
        let mut cache = ImageCache::default();
        let keys: Vec<_> = (0..LOADING)
            .map(|index| {
                let url = format!("https://example.com/{index}.jpg");
                cache.key(&url, (512.0, 512.0), 1.0).unwrap()
            })
            .collect();
        cache.begin_frame();
        for key in &keys {
            cache.pending.insert(key.clone(), Task::ready(()));
            cache.visible.insert(key.clone());
        }
        cache.waiting = true;
        assert!(!cache.drop_stale_loads());
        assert!(!cache.moving());
        // One of the loading pictures scrolls away.
        cache.visible.remove(&keys[0]);
        assert!(cache.drop_stale_loads());
        assert_eq!(cache.pending.len(), LOADING - 1);
        cache.waiting = false;
        assert!(!cache.drop_stale_loads());
    }
    #[test]
    fn alpha_is_straight_and_channels_are_bgra() {
        let image = render_image(DecodedImage {
            width: 1,
            height: 1,
            rgba: vec![200, 100, 50, 128],
        })
        .unwrap();
        assert_eq!(image.as_bytes(0).unwrap(), &[50, 100, 200, 128]);
    }
}
