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
    // Dither to the screen's own depth, not a fixed 8 bits; `FAST_RENDER_OPTIONS` turns it off.
    ("dither-depth", "auto", false),
    // Volume boost reaches 150%; mpv's own ceiling is 130.
    ("volume-max", "150", false),
    // Panorama answers the media keys and the system's media overlay itself, through the watch
    // party; mpv's own would pause it behind the party's back. Older libmpv lacks both.
    ("media-controls", "no", true),
    ("input-media-keys", "no", true),
    // Newer libmpv (the pinned Windows build) opens HTTP through its own curl backend, which
    // ignores `stream-lavf-o`, so `DIRECT_HTTP_OPTIONS` would neither retry nor drop the
    // proxy there. FFmpeg's HTTP is what both platforms are built and tested against.
    ("curl-enabled", "no", true),
];

/// Night mode: quiet dialogue comes up and loud scenes come down, so one low volume does for
/// a whole film. A compressor with gentle settings, then a limiter so the makeup gain can't
/// clip; both add no more than a few milliseconds of delay.
pub(crate) const NIGHT_FILTER: &str = "@panorama-night:lavfi=[acompressor=threshold=0.05:ratio=4:attack=20:release=250:makeup=3,alimiter=limit=0.9:level=0]";
/// The label `NIGHT_FILTER` goes by, to remove it.
pub(crate) const NIGHT_LABEL: &str = "@panorama-night";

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

/// Applied over `OPTIONS` when the window's screen has little HDR headroom, like a MacBook
/// Air's (2x). Handing PQ to such a screen lets macOS show diffuse white well below SDR
/// white, so HDR films look darker than their SDR release; Stremio and Nuvio come out
/// brighter. Here libplacebo maps HDR to plain SDR instead: 120 nits, near where SDR grades
/// sit, becomes white, and `mobius` keeps tones linear below 60% of white and rolls the
/// rest off. On an HDR10 test ramp on an M2 MacBook Air this lifts 100 nits from 150 to
/// 225 and 203 nits from 185 to 244, while 400 and 1000 nits stay apart (251, 253).
#[cfg(target_os = "macos")]
pub(crate) const LOW_HEADROOM_OPTIONS: &[(&str, &str)] = &[
    ("target-colorspace-hint", "no"),
    ("tone-mapping", "mobius"),
    ("tone-mapping-param", "0.6"),
    ("hdr-reference-white", "120"),
];

/// The lightest way to draw a frame: mpv's own `fast` profile, spelled out because `profile`
/// itself could rewrite options callers must not reach.
pub const FAST_RENDER_OPTIONS: &[(&str, &str)] = &[
    ("scale", "bilinear"),
    ("dscale", "bilinear"),
    ("dither", "no"),
    ("correct-downscaling", "no"),
    ("linear-downscaling", "no"),
    ("sigmoid-upscaling", "no"),
    ("hdr-compute-peak", "no"),
    ("allow-delayed-peak-detect", "yes"),
];

/// The finest drawing, for a GPU with memory of its own and power to spare: what Stremio and
/// Nuvio use on such GPUs (mpv's old `gpu-hq`). Debanding smooths the steps in dark
/// gradients that compressed streams carry.
pub const FINE_RENDER_OPTIONS: &[(&str, &str)] = &[
    ("scale", "spline36"),
    ("cscale", "spline36"),
    ("dscale", "mitchell"),
    ("deband", "yes"),
];

/// Options for a player that fetches a remote HTTP(S) source itself instead of reading
/// the loopback proxy. mpv already resumes a dropped transfer from its byte offset; these
/// also retry an open or seek refused with a 5xx or a network error, and cap every retry
/// series at three, backing off 0, 1 and 3 seconds, before the file fails. A source
/// without byte ranges is never reconnected, since that would restart it from byte zero.
/// Certificates are verified (mpv's default is not to), the environment's HTTP proxy is
/// ignored as the loopback proxy's client ignores it, and a silent connection is dropped
/// after 10 seconds rather than the 60 the proxy path allows.
pub const DIRECT_HTTP_OPTIONS: &[(&str, &str)] = &[
    ("tls-verify", "yes"),
    ("network-timeout", "10"),
    (
        "stream-lavf-o",
        "reconnect=1,reconnect_streamed=0,reconnect_on_network_error=1,\
         reconnect_on_http_error=5xx,reconnect_max_retries=3,reconnect_delay_max=3,\
         http_proxy=",
    ),
];

/// Options for a player reading the loopback proxy. While the source is down the proxy
/// keeps a read open and silent, asking again until it answers, and that can take many
/// minutes. mpv's 60 second `network-timeout` would end the file there. 0 leaves FFmpeg's
/// own default, which has no timeout; the proxy has timeouts of its own against the source.
pub const LOOPBACK_HTTP_OPTIONS: &[(&str, &str)] = &[("network-timeout", "0")];
