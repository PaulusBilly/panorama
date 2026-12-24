//! Who draws a subtitle track, how cue text is sanitised, and how preferences map to either renderer.
use super::subtitle_prefs::{FontWeight, SubtitlePreferences};
use panorama_mpv::SubtitleStyle;

/// Longest cue text drawn; mpv hands over untrusted text.
pub const MAX_CUE_CHARS: usize = 500;
/// The size the preferences' 38 px default scales mpv's font from.
const REFERENCE_FONT_PX: f64 = 38.0;

/// Why mpv keeps drawing a track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Limitation {
    /// Image subtitles (PGS, VobSub, DVB).
    Bitmap,
    /// ASS/SSA or another format with its own styling.
    Authored,
}

impl Limitation {
    /// The note the Appearance column shows (`video-engine.ts`).
    pub fn message(self) -> &'static str {
        match self {
            Self::Bitmap => "Image subtitles keep their original appearance.",
            Self::Authored => "This track keeps its original appearance.",
        }
    }
}

/// The renderer of the selected track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Renderer {
    /// GPUI draws the cue text; mpv's `sub-visibility` is off.
    Gpui,
    /// mpv draws the track, with the preferences it supports.
    Mpv(Limitation),
}

impl Renderer {
    /// The limitation note, if mpv renders.
    pub fn limitation(self) -> Option<Limitation> {
        match self {
            Self::Gpui => None,
            Self::Mpv(limitation) => Some(limitation),
        }
    }
}

/// The codec to renderer table. No selected track counts as GPUI (nothing is drawn either way).
pub fn renderer_for(codec: Option<&str>, style_ass: bool) -> Renderer {
    let Some(codec) = codec else {
        return Renderer::Gpui;
    };
    match codec.trim().to_ascii_lowercase().as_str() {
        "subrip" | "srt" | "webvtt" | "mov_text" | "text" => Renderer::Gpui,
        "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "pgssub" | "dvdsub" => {
            Renderer::Mpv(Limitation::Bitmap)
        }
        "ass" | "ssa" if style_ass => Renderer::Gpui,
        _ => Renderer::Mpv(Limitation::Authored),
    }
}

/// Whether GPUI shows a cue: only while a text subtitle track is selected. `selected` is the
/// selected track's codec, `None` when no track is selected.
pub fn draws_cue(selected: Option<Option<&str>>, style_ass: bool) -> bool {
    selected
        .is_some_and(|codec| codec.is_some() && renderer_for(codec, style_ass) == Renderer::Gpui)
}

/// What to send mpv when the preferences or the selected track's renderer change: the new
/// state, or `None` while it equals what was last sent. A seek changes neither, so it sends
/// nothing; a new source clears the tracks, which flips a bitmap track back to GPUI.
pub fn plan(
    applied: Option<&(SubtitlePreferences, Renderer)>,
    prefs: &SubtitlePreferences,
    renderer: Renderer,
) -> Option<(SubtitlePreferences, Renderer)> {
    let next = (prefs.clone(), renderer);
    (applied != Some(&next)).then_some(next)
}

/// Windows-1252's 0x80–0x9F block; its gaps keep their Latin-1 control characters.
const WINDOWS_1252_HIGH: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

/// UTF-8 that was read as Windows-1252 or Latin-1 and encoded again (`Ã©` for `é`), as
/// Stremio's subtitle conversion does to some files that were already UTF-8. `None` unless every
/// character maps back to one byte, those bytes are valid UTF-8 beyond ASCII, and the result
/// reads as text. Real text such as `SÃO` or `café` is never valid UTF-8 that way; a capital
/// before a curly mark (`JOSÉ’S`) can be, but reads back as a symbol (`JOSɒS`).
fn undo_double_encoding(text: &str) -> Option<String> {
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| {
            u8::try_from(u32::from(c)).ok().or_else(|| {
                let index = WINDOWS_1252_HIGH.iter().position(|&high| high == c)?;
                u8::try_from(0x80 + index).ok()
            })
        })
        .collect::<Option<_>>()?;
    if bytes.is_ascii() {
        return None;
    }
    String::from_utf8(bytes)
        .ok()
        .filter(|text| reads_as_text(text))
}

/// Whether a repair gave letters of a script subtitles are written in, with no word mixing
/// Latin letters with Greek, Cyrillic, Hebrew or Arabic ones, the scripts a misread pair of
/// characters can turn into. Leaves real text that happens to be valid UTF-8 alone: it turns
/// into controls, phonetic symbols, combining marks, rare scripts or such a mixed word.
fn reads_as_text(text: &str) -> bool {
    let written = text.chars().all(|c| match u32::from(c) {
        // Latin with Romanian, Azerbaijani ə, the Ukrainian apostrophe and the accents of
        // decomposed Vietnamese, Greek, Cyrillic, Hebrew with its points and punctuation, and
        // the whole Arabic block, which Persian and Urdu letters and Arabic digits need.
        0..=0x7f | 0xa0..=0x1ff | 0x218..=0x21b | 0x259 | 0x2bc | 0x2c6 | 0x2dc => true,
        0x386..=0x3ce | 0x400..=0x4ff | 0x591..=0x5f4 | 0x600..=0x6ff => true,
        // Not the rest of the combining block: an accented capital before a curly quote,
        // an ellipsis or a no-break space reads back as one of those (`Ì’` is U+0312).
        code if ACCENTS.contains(&code) => true,
        // Three and four bytes: punctuation, symbols, CJK, emoji.
        code => code >= 0x800,
    });
    written
        && text
            // Marks of those scripts stay in their word, as they sit on its letters.
            .split(|c: char| !c.is_alphabetic() && !two_byte(c) && !combining(c))
            .all(|word| !word.chars().any(latin) || !word.chars().any(two_byte))
}

/// Combining accents a decomposed Latin subtitle uses: grave, acute, circumflex, tilde, breve,
/// diaeresis, hook above, ring, caron, horn and dot below.
const ACCENTS: [u32; 11] = [
    0x300, 0x301, 0x302, 0x303, 0x306, 0x308, 0x309, 0x30a, 0x30c, 0x31b, 0x323,
];

fn combining(c: char) -> bool {
    ACCENTS.contains(&u32::from(c))
}

fn two_byte(c: char) -> bool {
    (0x370..0x800).contains(&u32::from(c))
}

fn latin(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(u32::from(c), 0xc0..=0x24f | 0x1e00..=0x1eff)
}

/// The alignment an override block asks for (`{\\an8}`), as on a numeric keypad.
fn alignment(block: &str) -> Option<char> {
    let tags = || block.split('\\').map(str::trim);
    // Coordinates of the film's own picture: the alignment is only their anchor.
    if tags().any(|tag| tag.starts_with("pos(")) {
        return None;
    }
    tags().find_map(|tag| {
        let mut digits = tag.strip_prefix("an")?.chars();
        let digit = digits.next().filter(|digit| matches!(digit, '1'..='9'))?;
        digits.next().is_none().then_some(digit)
    })
}

/// Plain cue text: misencoded UTF-8 repaired, line breaks normalised, control characters dropped,
/// capped at [`MAX_CUE_CHARS`]. ASS override blocks go, but for the position a line asks for,
/// which is kept as `{\\an8}` in front of it for [`placed`]. `None` when nothing visible remains.
pub fn sanitize_cue(text: &str) -> Option<String> {
    let repaired = undo_double_encoding(text);
    let text = repaired.as_deref().unwrap_or(text);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    let mut count = 0;
    // Where this line starts in `out`, and whether its position is there already.
    let (mut line, mut positioned) = (0, false);
    while let Some(c) = chars.next() {
        if c == '{' && chars.peek() == Some(&'\\') {
            // An override block runs to the next closing brace; an unterminated one is dropped.
            let mut block = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '}' {
                    closed = true;
                    break;
                }
                block.push(next);
            }
            // The first counts, as in libass.
            if let Some(digit) = alignment(&block).filter(|_| closed && !positioned) {
                out.insert_str(line, &format!("{{\\an{digit}}}"));
                positioned = true;
            }
            continue;
        }
        let c = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    continue;
                }
                '\n'
            }
            '\n' | '\t' => c,
            c if c.is_control() => continue,
            c => c,
        };
        if count == MAX_CUE_CHARS {
            break;
        }
        out.push(c);
        count += 1;
        if c == '\n' {
            (line, positioned) = (out.len(), false);
        }
    }
    let out = out.trim_matches(|c: char| c.is_whitespace()).to_owned();
    (!placed(&out).is_empty()).then_some(out)
}

/// Where a cue's lines go on the picture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Place {
    /// Left, centre or right.
    pub across: Side,
    /// Top, middle or bottom.
    pub down: Side,
}

/// The near edge (left or top), the middle, or the far edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Start,
    Middle,
    End,
}

/// A [`sanitize_cue`] text by where its lines go: a sign translated at the top and what is said
/// at the bottom can show at once.
pub fn placed(cue: &str) -> Vec<(Place, String)> {
    let mut parts: Vec<(Place, String)> = vec![];
    for line in cue.split('\n') {
        let tagged = line.strip_prefix("{\\an").and_then(|rest| {
            let (digit, text) = rest.split_once('}')?;
            let digit = digit.parse::<u8>().ok()?;
            (1..=9).contains(&digit).then_some((digit, text))
        });
        let (digit, text) = tagged.unwrap_or((2, line));
        let place = Place {
            across: [Side::Start, Side::Middle, Side::End][usize::from((digit - 1) % 3)],
            down: [Side::End, Side::Middle, Side::Start][usize::from((digit - 1) / 3)],
        };
        match parts.iter_mut().find(|(at, _)| *at == place) {
            Some((_, lines)) => {
                lines.push('\n');
                lines.push_str(text);
            }
            None => parts.push((place, text.to_owned())),
        }
    }
    for (_, text) in &mut parts {
        *text = text.trim().to_owned();
    }
    parts.retain(|(_, text)| !text.is_empty());
    parts
}

/// The preferences as the DOM renderer styles them (`subtitleAppearanceCss`), in plain numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Appearance {
    /// Font size in pixels.
    pub font_px: f32,
    /// Width of the glyph outline.
    pub outline: f32,
    /// Glyph outline colour.
    pub outline_color: [u8; 3],
    /// Cue background colour.
    pub box_color: [u8; 3],
    /// CSS font weight.
    pub weight: f32,
    /// Unitless line height.
    pub line_height: f32,
    /// Horizontal padding in pixels.
    pub padding_x: f32,
    /// Vertical padding in pixels.
    pub padding_y: f32,
    /// Text colour and its alpha (text opacity).
    pub text: ([u8; 3], f32),
    /// Box colour alpha.
    pub background_alpha: f32,
    /// Corner radius in pixels.
    pub radius: f32,
}

impl Appearance {
    /// Derive the look from the preferences.
    pub fn from(prefs: &SubtitlePreferences) -> Self {
        Self {
            font_px: prefs.font_size as f32,
            outline: prefs.outline as f32,
            outline_color: prefs.outline_color,
            box_color: prefs.box_color,
            weight: prefs.font_weight.css(),
            line_height: prefs.line_height as f32,
            padding_x: prefs.padding_x as f32,
            padding_y: prefs.padding_y as f32,
            text: (prefs.text_color, (prefs.text_opacity / 100.0) as f32),
            background_alpha: (prefs.box_opacity / 100.0) as f32,
            radius: prefs.box_rounding as f32,
        }
    }
}

/// Distance of the cue box's bottom edge from the video bottom (`position()` in the renderer):
/// at least 16 px, the preferred percentage of the height, never pushing the box off the top.
pub fn bottom_inset(height: f32, box_height: f32, vertical_position: f32) -> f32 {
    let inset = (height * vertical_position / 100.0).max(16.0);
    inset.min((height - box_height - 16.0).max(16.0)).max(16.0)
}

/// Distance of a cue at the top from the video's top. The viewer's own position is for the
/// lines at the bottom.
pub fn top_inset(height: f32) -> f32 {
    (height * 0.05).max(16.0)
}

/// What the host applies to mpv for the subtitle preferences and the selected track's renderer.
#[derive(Clone, Debug)]
pub struct SubtitleSetup {
    /// `sub-visibility`: yes only when mpv renders the track.
    pub mpv_visible: bool,
    /// Properties mpv supports: scale, position, delay, colours, weight.
    pub style: SubtitleStyle,
    /// The viewer just moved the delay, rather than it giving way to a corrected track.
    pub delay_moved: bool,
}

impl SubtitleSetup {
    /// Build the setup for these preferences and renderer.
    pub fn new(prefs: &SubtitlePreferences, renderer: Renderer) -> Self {
        Self {
            mpv_visible: matches!(renderer, Renderer::Mpv(_)),
            style: mpv_style(prefs, renderer),
            delay_moved: false,
        }
    }
}

fn argb(color: [u8; 3], alpha: f64) -> String {
    format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
        color[0],
        color[1],
        color[2]
    )
}

/// The mpv subset of the preferences. `sub-pos` counts from the top, so the bottom inset flips.
/// What mpv draws keeps its own size and place: both properties would move and scale image and
/// ASS tracks too, off the signs they were made to cover.
pub fn mpv_style(prefs: &SubtitlePreferences, renderer: Renderer) -> SubtitleStyle {
    let (scale, position) = match renderer {
        Renderer::Mpv(_) => (1.0, 100.0),
        Renderer::Gpui => (
            (prefs.font_size / REFERENCE_FONT_PX).max(0.1),
            (100.0 - prefs.vertical_position).clamp(0.0, 100.0),
        ),
    };
    SubtitleStyle {
        font: if prefs.font_weight == FontWeight::Medium {
            "Aspekta 500"
        } else {
            "Aspekta 400"
        }
        .into(),
        scale,
        position,
        delay: prefs.delay,
        color: argb(prefs.text_color, prefs.text_opacity / 100.0),
        background_color: argb(prefs.box_color, prefs.box_opacity / 100.0),
        bold: prefs.font_weight == FontWeight::Bold,
        ..SubtitleStyle::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_codec_table_splits_text_bitmap_and_authored() {
        for codec in ["subrip", "webvtt", "mov_text", "text", "SubRip"] {
            assert_eq!(renderer_for(Some(codec), false), Renderer::Gpui, "{codec}");
        }
        for codec in ["hdmv_pgs_subtitle", "dvd_subtitle", "dvb_subtitle"] {
            assert_eq!(
                renderer_for(Some(codec), false),
                Renderer::Mpv(Limitation::Bitmap),
                "{codec}"
            );
        }
        for codec in ["ass", "ssa", "microdvd", "unheard_of"] {
            assert_eq!(
                renderer_for(Some(codec), false),
                Renderer::Mpv(Limitation::Authored),
                "{codec}"
            );
        }
        assert_eq!(renderer_for(None, false), Renderer::Gpui);
        assert_eq!(Renderer::Gpui.limitation(), None);
        assert_eq!(
            Renderer::Mpv(Limitation::Bitmap)
                .limitation()
                .map(Limitation::message),
            Some("Image subtitles keep their original appearance.")
        );
        assert_eq!(
            Limitation::Authored.message(),
            "This track keeps its original appearance."
        );
    }

    #[test]
    fn override_tags_are_stripped_and_text_stays_plain() {
        assert_eq!(
            sanitize_cue("{\\b1}Hello {\\i1}there{\\i0}").as_deref(),
            Some("Hello there")
        );
        assert_eq!(sanitize_cue("{\\pos(1,2)\\b1}").as_deref(), None);
        assert_eq!(sanitize_cue("a {note} b").as_deref(), Some("a {note} b"));
        assert_eq!(sanitize_cue("broken {\\i1 text").as_deref(), Some("broken"));
        assert_eq!(
            sanitize_cue("one\r\ntwo\rthree").as_deref(),
            Some("one\ntwo\nthree")
        );
        assert_eq!(sanitize_cue("nul\0l\u{7}ed").as_deref(), Some("nulled"));
        assert_eq!(sanitize_cue("  \n ").as_deref(), None);
        assert_eq!(sanitize_cue("<b>kept</b>").as_deref(), Some("<b>kept</b>"));
    }

    #[test]
    fn the_position_a_line_asks_for_is_kept() {
        for (from, to) in [
            ("{\\an8}Hello {\\i1}there{\\i0}", Some("{\\an8}Hello there")),
            ("{\\i1\\an7}Up", Some("{\\an7}Up")),
            ("Up {\\an9}here{\\an1}", Some("{\\an9}Up here")),
            ("{\\an8}SIGN\nSpoken", Some("{\\an8}SIGN\nSpoken")),
            ("One\n{\\an8}two", Some("One\n{\\an8}two")),
            ("{\\an0}No {\\an12}such", Some("No such")),
            ("{\\an8\\pos(1,2)}Placed", Some("Placed")),
            ("{\\an8", None),
            ("{\\an8} ", None),
        ] {
            assert_eq!(sanitize_cue(from).as_deref(), to, "{from}");
        }
        let long = format!("{{\\an8}}{}", "x".repeat(600));
        let cue = sanitize_cue(&long).expect("cue");
        assert_eq!(placed(&cue)[0].1.len(), MAX_CUE_CHARS);
    }

    #[test]
    fn lines_are_grouped_by_where_they_go() {
        use Side::{End, Middle, Start};
        let at = |across, down| Place { across, down };
        let parts = |cue: &str| placed(&sanitize_cue(cue).expect("cue"));
        assert_eq!(
            parts("{\\an8}EXIT\nWho is\n{\\an8}ONLY\nthere?"),
            [
                (at(Middle, Start), "EXIT\nONLY".to_owned()),
                (at(Middle, End), "Who is\nthere?".to_owned()),
            ]
        );
        for (digit, place) in [
            (1, at(Start, End)),
            (2, at(Middle, End)),
            (3, at(End, End)),
            (4, at(Start, Middle)),
            (5, at(Middle, Middle)),
            (6, at(End, Middle)),
            (7, at(Start, Start)),
            (8, at(Middle, Start)),
            (9, at(End, Start)),
        ] {
            assert_eq!(
                parts(&format!("{{\\an{digit}}}Here")),
                [(place, "Here".to_owned())]
            );
        }
        assert_eq!(top_inset(800.0), 40.0);
        assert_eq!(top_inset(100.0), 16.0);
    }

    #[test]
    fn misread_persian_urdu_hebrew_and_vietnamese_are_repaired() {
        for text in [
            // Persian and Urdu letters and Arabic-Indic and Persian digits.
            "این یک فیلم است ۱۳۹۹",
            "پچگژک",
            "یہ ٹھیک ہے",
            "الساعة ٣:٣٠",
            // Hebrew with gershayim and maqaf, and with points.
            "צה״ל בתל־אביב",
            "שָׁלוֹם",
            // Vietnamese decomposed, as Windows-1258 gives it.
            "Vie\u{0302}\u{0323}t Nam",
            // Ukrainian apostrophe and Azerbaijani schwa.
            "Мʼята",
            "Gəncə",
        ] {
            for windows in [true, false] {
                assert_eq!(
                    sanitize_cue(&misread(text, windows)).as_deref(),
                    Some(text),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn utf8_read_as_windows_1252_is_repaired() {
        // The Story of a Cheat (tt0028201), OpenSubtitles file 1953488172 as Stremio converts it.
        assert_eq!(
            sanitize_cue("The sets are by Henri MÃ©nessier,\nand Mailleray furnished them.")
                .as_deref(),
            Some("The sets are by Henri Ménessier,\nand Mailleray furnished them.")
        );
        assert_eq!(sanitize_cue("Itâ€™s Â£5").as_deref(), Some("It’s £5"));
        assert_eq!(
            sanitize_cue("{\\i1}FranÃ§ois{\\i0}").as_deref(),
            Some("François")
        );
    }

    #[test]
    fn text_that_only_looks_misencoded_is_kept() {
        for text in ["SÃO PAULO", "café", "It’s fine", "Ã©t’é", "plain"] {
            assert_eq!(sanitize_cue(text).as_deref(), Some(text), "{text}");
        }
    }

    #[test]
    fn a_cue_shows_only_for_a_selected_text_track() {
        for codec in ["ass", "SSA"] {
            assert!(draws_cue(Some(Some(codec)), true));
            assert!(!draws_cue(Some(Some(codec)), false));
        }
        assert!(!draws_cue(Some(Some("dvd_subtitle")), true));
        assert!(!draws_cue(None, false), "no track selected");
        assert!(draws_cue(Some(Some("subrip")), false));
        assert!(draws_cue(Some(Some("webvtt")), false));
        assert!(!draws_cue(Some(Some("hdmv_pgs_subtitle")), false));
        assert!(!draws_cue(Some(Some("ass")), false));
        assert!(
            !draws_cue(Some(None), false),
            "an unknown codec is left to mpv"
        );
    }

    #[test]
    fn visibility_follows_track_source_and_seek_changes() {
        let prefs = SubtitlePreferences::default();
        let visible = |state: &Option<(SubtitlePreferences, Renderer)>| {
            state
                .as_ref()
                .map(|(prefs, renderer)| SubtitleSetup::new(prefs, *renderer).mpv_visible)
        };
        // First sync with nothing selected: GPUI draws, mpv hidden.
        let mut applied = plan(None, &prefs, renderer_for(None, false));
        assert_eq!(visible(&applied), Some(false));
        // A text track is selected: renderer unchanged, nothing to send.
        assert_eq!(
            plan(
                applied.as_ref(),
                &prefs,
                renderer_for(Some("subrip"), false)
            ),
            None
        );
        // Switching to a PGS track turns mpv rendering on.
        let pgs = plan(
            applied.as_ref(),
            &prefs,
            renderer_for(Some("hdmv_pgs_subtitle"), false),
        );
        assert_eq!(visible(&pgs), Some(true));
        applied = pgs;
        // A seek changes neither the preferences nor the track.
        assert_eq!(
            plan(
                applied.as_ref(),
                &prefs,
                renderer_for(Some("hdmv_pgs_subtitle"), false)
            ),
            None
        );
        // A new source clears the tracks: back to GPUI, mpv hidden again.
        let cleared = plan(applied.as_ref(), &prefs, renderer_for(None, false));
        assert_eq!(visible(&cleared), Some(false));
        applied = cleared;
        // Delay edits resend; the renderer stays.
        let delayed = SubtitlePreferences {
            delay: 1.5,
            ..prefs
        };
        assert!(plan(applied.as_ref(), &delayed, Renderer::Gpui).is_some());
    }

    #[test]
    fn cues_are_capped_at_500_characters() {
        let long = "é".repeat(2000);
        let cue = sanitize_cue(&long).expect("cue");
        assert_eq!(cue.chars().count(), MAX_CUE_CHARS);
        let tagged = format!("{{\\i1}}{}", "x".repeat(600));
        assert_eq!(
            sanitize_cue(&tagged).map(|cue| cue.len()),
            Some(MAX_CUE_CHARS)
        );
    }

    #[test]
    fn appearance_follows_the_preferences() {
        let prefs = SubtitlePreferences {
            text_opacity: 50.0,
            outline_color: [4, 5, 6],
            box_color: [9, 8, 7],
            box_opacity: 0.0,
            font_weight: FontWeight::Bold,
            ..Default::default()
        };
        let look = Appearance::from(&prefs);
        assert_eq!(
            (look.font_px, look.weight, look.padding_x),
            (38.0, 700.0, 20.0)
        );
        assert_eq!(look.outline_color, [4, 5, 6]);
        assert_eq!(look.box_color, [9, 8, 7]);
        assert_eq!((look.text.1, look.background_alpha), (0.5, 0.0));
        assert!((look.line_height - 1.24).abs() < 1e-6);
    }

    #[test]
    fn the_cue_sits_at_the_preferred_height_but_stays_inside_the_video() {
        assert_eq!(bottom_inset(800.0, 50.0, 15.0), 120.0);
        assert_eq!(bottom_inset(800.0, 50.0, 0.0), 16.0);
        assert_eq!(bottom_inset(800.0, 50.0, 100.0), 734.0);
        assert_eq!(bottom_inset(100.0, 200.0, 50.0), 16.0);
    }

    #[test]
    fn mpv_receives_the_supported_subset() {
        let mut prefs = SubtitlePreferences {
            text_color: [0xff, 0xe0, 0x66],
            font_weight: FontWeight::Bold,
            ..Default::default()
        };
        prefs.font_size = 76.0;
        prefs.box_opacity = 0.0;
        prefs.vertical_position = 20.0;
        prefs.delay = -1.5;
        prefs.text_opacity = 50.0;
        let style = mpv_style(&prefs, Renderer::Gpui);
        assert_eq!(style.scale, 2.0);
        assert_eq!(style.position, 80.0);
        assert_eq!(style.delay, -1.5);
        assert_eq!(style.color, "#80FFE066");
        assert_eq!(style.background_color, "#00000000");
        assert!(style.bold);
        assert_eq!(
            mpv_style(&SubtitlePreferences::default(), Renderer::Gpui).background_color,
            "#AD000000"
        );
        // Image and styled tracks stay where and as large as they were made.
        for limitation in [Limitation::Bitmap, Limitation::Authored] {
            let style = SubtitleSetup::new(&prefs, Renderer::Mpv(limitation)).style;
            assert_eq!((style.scale, style.position), (1.0, 100.0));
            assert_eq!(style.delay, -1.5);
        }
        assert!(!SubtitleSetup::new(&prefs, Renderer::Gpui).mpv_visible);
        assert!(SubtitleSetup::new(&prefs, Renderer::Mpv(Limitation::Bitmap)).mpv_visible);
    }

    /// Windows-1252's 0x80–0x9F block, written out again so the properties don't lean on the
    /// table they test.
    const HIGH: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8D}Ž\u{8F}\u{90}‘’“”•–—˜™š›œ\u{9D}žŸ";

    /// `text`'s UTF-8 bytes read as Windows-1252, or as Latin-1.
    fn misread(text: &str, windows: bool) -> String {
        text.bytes()
            .map(|byte| match byte {
                0x80..=0x9F if windows => HIGH.chars().nth(usize::from(byte - 0x80)).unwrap(),
                _ => char::from(byte),
            })
            .collect()
    }

    /// Whether `text` could itself be a misreading, which no decoder can tell from the real
    /// thing.
    fn looks_misread(text: &str) -> bool {
        let bytes: Option<Vec<u8>> = text
            .chars()
            .map(|c| {
                HIGH.chars()
                    .position(|high| high == c)
                    .map(|at| 0x80 + at as u8)
                    .or_else(|| u8::try_from(u32::from(c)).ok())
            })
            .collect();
        bytes.is_some_and(|bytes| !bytes.is_ascii() && std::str::from_utf8(&bytes).is_ok())
    }

    /// Letters and punctuation that subtitles print, from one to four bytes each.
    fn written() -> impl Strategy<Value = String> {
        let one = prop_oneof![
            4 => "[ -z]",
            3 => "[À-ÿ]",
            2 => "[€’‘“”…—–•™ŠšŒœŽžŸƒˆ˜\u{a0}«»¿¡°£]",
            // Spaced, as no subtitle word mixes these with Latin letters.
            1 => "[\u{391}-\u{3c9}А-яא-ת]".prop_map(|letter| format!(" {letter} ")),
            1 => "[一-龥ぁ-ん🎵😀]",
            1 => Just("\n".to_owned()),
        ];
        proptest::collection::vec(one, 1..40).prop_map(|parts| parts.concat())
    }

    /// Anything a file might hold: controls, ASS braces, misreadings and cues past the cap.
    fn messy() -> impl Strategy<Value = String> {
        let part = prop_oneof![
            4 => written(),
            2 => any::<char>().prop_map(String::from),
            2 => "[\u{0}-\u{1f}\u{7f}-\u{9f}]",
            2 => proptest::sample::select(vec!["{", "\\", "}", "{\\i1}", "\r\n", " "])
                .prop_map(str::to_owned),
            1 => written().prop_map(|text| misread(&text, true)),
            1 => "[a-zé ]{100,400}",
        ];
        proptest::collection::vec(part, 0..12).prop_map(|parts| parts.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 512,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Subtitles encoded to UTF-8 twice showed "Henri MÃ©nessier" (3f46a010e).
        #[test]
        fn text_read_as_windows_1252_or_latin_1_reads_as_the_original(
            text in written(),
            windows in any::<bool>(),
        ) {
            prop_assume!(!text.is_ascii() && !text.contains("{\\") && !looks_misread(&text));
            prop_assert_eq!(sanitize_cue(&misread(&text, windows)), sanitize_cue(&text));
        }

        /// The repair must not leave a cue that a second look would change (3f46a010e). A file
        /// encoded three times, or braces that only meet once a tag is gone, do change again;
        /// a cue is cleaned only once.
        #[test]
        fn a_cleaned_cue_stays_as_it_is(text in messy()) {
            if let Some(clean) = sanitize_cue(&text) {
                prop_assume!(!clean.contains("{\\") && !looks_misread(&clean));
                prop_assert_eq!(sanitize_cue(&clean), Some(clean.clone()));
            }
        }

        /// A repaired cue must still be capped and free of controls (3f46a010e).
        #[test]
        fn a_cue_is_capped_and_holds_no_control_characters(text in messy()) {
            if let Some(clean) = sanitize_cue(&text) {
                prop_assert!(clean.chars().count() <= MAX_CUE_CHARS);
                prop_assert!(clean.chars().all(|c| !c.is_control() || c == '\n' || c == '\t'));
                prop_assert_eq!(clean.trim(), clean.as_str());
            }
        }

        /// The repair could eat real accented text (3f46a010e). An accented letter before a
        /// plain one is never valid UTF-8 when read back as bytes, whatever surrounds it.
        #[test]
        fn text_with_an_accented_letter_before_a_plain_one_is_unchanged(
            before in written(),
            accented in "[À-ÿ]",
            plain in "[ a-zA-Z.]",
            after in written(),
        ) {
            let text = format!("x{before}{accented}{plain}{after}x");
            prop_assume!(!text.contains("{\\"));
            prop_assert_eq!(sanitize_cue(&text), Some(text.clone()));
        }

        /// Real capitals before a curly apostrophe, ellipsis or closing quote happen to be
        /// valid UTF-8 when read back as bytes, and were rewritten (3f46a010e). `Â` to `Ç`
        /// are left out: before these marks they are exactly how `à`, `Ò` or `Œ` misread, and
        /// no decoder can tell those apart.
        #[test]
        fn an_accented_capital_before_a_curly_mark_is_unchanged(
            name in "[A-Z]{1,6}",
            accented in "[È-Þ]",
            mark in "[’”…\u{a0}]",
        ) {
            let text = format!("{name}{accented}{mark}S");
            prop_assert_eq!(sanitize_cue(&text), Some(text.clone()));
        }
    }

    #[test]
    fn a_name_in_capitals_with_a_curly_apostrophe_is_kept() {
        assert_eq!(sanitize_cue("JOSÉ’S").as_deref(), Some("JOSÉ’S"));
    }
}
