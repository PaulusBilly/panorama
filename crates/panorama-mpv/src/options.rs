pub(crate) const OPTIONS: &[(&str, &str, bool)] = &[
    ("terminal", "no", false),
    ("msg-level", "all=warn", false),
    ("keep-open", "yes", false),
    ("hr-seek", "default", false),
    ("cache", "yes", false),
    // 60 s ahead (~100 MB at 13 Mbps). Sources already sit in the on-disk media/torrent cache,
    // so 256 MiB (~30 s of an 80 Mbps remux) is plenty in RAM.
    ("cache-secs", "60", false),
    ("demuxer-max-bytes", "256MiB", false),
    ("demuxer-max-back-bytes", "32MiB", false),
    ("cache-pause", "yes", false),
    ("cache-pause-wait", "2", false),
    ("cache-on-disk", "no", false),
    ("demuxer-cache-wait", "no", false),
    ("cache-pause-initial", "yes", true),
    ("network-timeout", "60", true),
    ("audio-client-name", "Panorama", false),
    // A computer without a working audio device still shows the picture, as Stremio does.
    ("audio-fallback-to-null", "yes", false),
    // Dither to the swapchain's depth, or 8 bits where it doesn't say, as for SDR on macOS.
    // On in every tier: it costs next to nothing, and without it a 10-bit sky bands.
    ("dither-depth", "auto", false),
    // Broadcast and DVD sources comb without it. Only frames marked interlaced are touched.
    ("deinterlace", "auto", false),
    // Panorama answers the media keys and the system's media overlay itself, through the watch
    // party; mpv's own would pause it behind the party's back. Older libmpv lacks both.
    ("media-controls", "no", true),
    ("input-media-keys", "no", true),
];

/// The label the audio chain goes by, to replace or remove it.
pub(crate) const AUDIO_LABEL: &str = "@panorama-audio";
/// The film folded into the layout named after it, as mpv would do after every filter, where
/// nothing could catch the peaks. Five channels in two can add up to 2.4 times full scale; this
/// turns them down until they reach 1.4 at most, and the limiter takes the rest.
const FOLD: &str = "aresample=rematrix_maxval=1.414,aformat=sample_fmts=fltp:channel_layouts=";
/// Night mode: quiet dialogue comes up and loud scenes come down, so one low volume does for a
/// whole film.
const NIGHT: &str = "acompressor=threshold=0.05:ratio=4:attack=20:release=250:makeup=3";
/// Volume boost, twice the amplitude. A gain here rather than mpv's own volume, which comes
/// after the limiter and would clip.
const BOOST: &str = "volume=6dB";
/// Always last, so nothing before it can clip. Adds no more than a few milliseconds of delay.
const LIMIT: &str = "alimiter=limit=0.95:level=0";

/// FFmpeg's name for the usual layout of this many channels.
fn layout(channels: i64) -> Option<&'static str> {
    Some(match channels {
        1 => "mono",
        2 => "stereo",
        3 => "2.1",
        4 => "quad",
        5 => "5.0",
        6 => "5.1",
        7 => "6.1",
        8 => "7.1",
        _ => return None,
    })
}

/// Everything Panorama does to the sound as one `af` entry, in order; `None` leaves it alone.
/// `fold` is how many channels the film is folded into, if any.
pub(crate) fn audio_filter(fold: Option<i64>, night: bool, boost: bool) -> Option<String> {
    let fold = fold
        .and_then(layout)
        .map(|layout| format!("{FOLD}{layout}"));
    let stages: Vec<_> = (fold.into_iter())
        .chain(night.then(|| NIGHT.to_owned()))
        .chain(boost.then(|| BOOST.to_owned()))
        .collect();
    (!stages.is_empty()).then(|| format!("{AUDIO_LABEL}:lavfi=[{},{LIMIT}]", stages.join(",")))
}

#[cfg(not(target_os = "macos"))]
pub(crate) const PLATFORM_OPTIONS: &[(&str, &str, bool)] = &[
    ("vo", "gpu-next", false),
    // mpv's window lives as long as the player and is black while there is no picture. Without
    // it mpv has no window before the first frame or between files, and the surface shows
    // stale pixels there: the film page, or whatever window last covered it.
    ("force-window", "immediate", false),
    ("gpu-api", "d3d11", false),
    ("gpu-context", "d3d11", false),
    ("target-colorspace-hint", "auto", false),
    ("hwdec", "d3d11va,auto-safe", false),
    ("osc", "no", false),
    ("input-default-bindings", "no", false),
    ("input-vo-keyboard", "no", false),
];

/// macOS options: VideoToolbox decoding, rendered by `gpu-next`
/// through MoltenVK into the `panorama-macvk` Metal surface.
#[cfg(target_os = "macos")]
pub(crate) const PLATFORM_OPTIONS: &[(&str, &str, bool)] = &[
    ("hwdec", "auto-safe", false),
    ("gpu-hwdec-interop", "auto", false),
    ("vo", "gpu-next", false),
    ("gpu-api", "vulkan", false),
    ("gpu-context", "panorama-macvk", false),
    ("target-colorspace-hint", "auto", false),
    // HDR goes to the layer as PQ so macOS tone-maps it to the screen's EDR headroom, as
    // AVFoundation does for Apple TV and QuickTime. The default (`target`) tone-mapped in
    // libplacebo against a headroom read before any EDR content was on screen, and came
    // out visibly darker than QuickTime from the mid-tones up. SDR is unaffected.
    // `-dynamic` hands macOS each scene's peak from Dolby Vision or HDR10+ metadata, so a
    // dark scene is mapped for its own range rather than the film's brightest frame, as
    // Apple TV does with Dolby Vision; plain HDR10 falls back to MaxCLL.
    ("target-colorspace-hint-mode", "source-dynamic", false),
    // Per-frame HDR peak measurement is a compute pass on every 4K frame; HDR10/HDR10+
    // metadata already carries the peak, and skipping it keeps fanless Macs cooler.
    ("hdr-compute-peak", "no", false),
];

/// Applied over `OPTIONS` while the window's screen has little HDR headroom, like a MacBook
/// Air's (2x). Handing PQ to such a screen lets macOS show diffuse white well below SDR white,
/// so HDR films look darker than their SDR release. Here libplacebo maps HDR to plain SDR
/// instead. `bt.2390` rolls highlights off smoothly, keeping 203 to 1000 nits apart, and
/// treating SDR white as 150 nits lifts the mid-tones to where an SDR grade has them.
#[cfg(target_os = "macos")]
pub(crate) const LOW_HEADROOM_OPTIONS: &[(&str, &str)] = &[
    ("target-colorspace-hint", "no"),
    ("tone-mapping", "bt.2390"),
    ("hdr-reference-white", "150"),
];

/// What `LOW_HEADROOM_OPTIONS` replaces besides the hint, for a window that moves to a screen
/// with headroom: mpv's own defaults.
#[cfg(target_os = "macos")]
pub(crate) const HEADROOM_OPTIONS: &[(&str, &str)] =
    &[("tone-mapping", "auto"), ("hdr-reference-white", "auto")];

/// The lightest way to draw a frame: mpv's own `fast` profile, though still dithered. Spelled
/// out because `profile` itself could rewrite options callers must not reach.
pub const FAST_RENDER_OPTIONS: &[(&str, &str)] = &[
    ("scale", "bilinear"),
    ("dscale", "bilinear"),
    ("correct-downscaling", "no"),
    ("linear-downscaling", "no"),
    ("sigmoid-upscaling", "no"),
    ("hdr-compute-peak", "no"),
    ("allow-delayed-peak-detect", "yes"),
];

/// For an integrated GPU: sharp scaling in both directions, without the extra passes that a GPU
/// sharing the computer's memory pays most for.
pub const INTEGRATED_RENDER_OPTIONS: &[(&str, &str)] = &[
    ("scale", "spline36"),
    ("dscale", "hermite"),
    ("correct-downscaling", "yes"),
    ("linear-downscaling", "no"),
    ("sigmoid-upscaling", "no"),
    ("hdr-compute-peak", "no"),
];

/// Finer drawing for a computer with power to spare. Debanding smooths the steps in dark
/// gradients that compressed streams carry. Scaling stays mpv's own `lanczos` and `hermite`,
/// which are sharper than the filters of its old `gpu-hq` profile.
pub const FINE_RENDER_OPTIONS: &[(&str, &str)] = &[("deband", "yes")];

/// Upscaling from mpv's `high-quality` profile, over `FINE_RENDER_OPTIONS`: the sharpest, and
/// several times the work, so for a GPU with memory of its own.
pub const SHARP_SCALE: (&str, &str) = ("scale", "ewa_lanczossharp");

/// Options for a player reading the loopback proxy. While the source is down the proxy
/// keeps a read open and silent, asking again until it answers, and that can take many
/// minutes. mpv's 60 second `network-timeout` would end the file there. 0 leaves FFmpeg's
/// own default, which has no timeout; the proxy has timeouts of its own against the source.
pub const LOOPBACK_HTTP_OPTIONS: &[(&str, &str)] = &[("network-timeout", "0")];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audio_chain_folds_first_and_limits_last() {
        assert_eq!(audio_filter(None, false, false), None);
        let position = |filter: &str, stage: &str| filter.find(stage).unwrap();
        let all = audio_filter(Some(2), true, true).unwrap();
        assert!(all.starts_with("@panorama-audio:lavfi=["));
        let order = [FOLD, NIGHT, BOOST, LIMIT].map(|stage| position(&all, stage));
        assert!(order.is_sorted(), "{all}");
        for (fold, night, boost) in [
            (Some(6), false, false),
            (None, true, false),
            (None, false, true),
        ] {
            let filter = audio_filter(fold, night, boost).unwrap();
            assert!(filter.ends_with(&format!("{LIMIT}]")), "{filter}");
            assert_eq!(
                filter.contains(&format!("{FOLD}5.1,")),
                fold.is_some(),
                "{filter}"
            );
            assert_eq!(filter.contains(NIGHT), night);
            assert_eq!(filter.contains(BOOST), boost);
        }
    }

    #[test]
    fn every_tier_dithers_and_mpv_never_amplifies() {
        for options in [
            FAST_RENDER_OPTIONS,
            INTEGRATED_RENDER_OPTIONS,
            FINE_RENDER_OPTIONS,
        ] {
            assert!(!options.iter().any(|(name, _)| name.starts_with("dither")));
        }
        assert!(OPTIONS.contains(&("dither-depth", "auto", false)));
        assert!(!OPTIONS.iter().any(|(name, ..)| *name == "volume-max"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn every_low_headroom_option_has_a_way_back() {
        for (name, _) in LOW_HEADROOM_OPTIONS {
            assert!(
                *name == "target-colorspace-hint"
                    || HEADROOM_OPTIONS.iter().any(|(other, _)| other == name),
                "{name}"
            );
        }
    }
}
