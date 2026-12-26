//! What a source's labels say about its video. What they leave out stays unknown.
use panorama_core::addons::StreamSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Vp9,
    Av1,
}

/// What a label calls the picture's range. Dolby Vision and HDR10+ are never folded into HDR:
/// someone with a screen for one picks a file by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DynamicRange {
    Sdr,
    Hdr,
    Hdr10Plus,
    DolbyVision,
}

impl DynamicRange {
    /// Its badge; standard range is not worth one.
    pub fn badge(self) -> Option<&'static str> {
        match self {
            Self::Sdr => None,
            Self::Hdr => Some("HDR"),
            Self::Hdr10Plus => Some("HDR10+"),
            Self::DolbyVision => Some("Dolby Vision"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traits {
    pub codec: Option<Codec>,
    pub ten_bit: Option<bool>,
    pub range: Option<DynamicRange>,
    /// Dolby Vision with no word of HDR10 underneath, so only a renderer that reads it can show
    /// its colours.
    pub dv_only: bool,
    pub height: Option<u16>,
    /// It names Dolby Atmos sound.
    pub atmos: bool,
}

/// How much of each label is read; a description can hold thousands of characters.
const SCAN: usize = 1000;

/// Everything `source` prints about its file: its labels, the file's own name, then the release
/// group and other hints. The film page, the lists and the ranking all read this one text, so
/// they never disagree about a source.
pub fn printed(source: &StreamSource) -> String {
    let hints = &source.stream.behavior_hints;
    // The protocol calls a title and a description the same field.
    let title = (source.title.as_ref()).filter(|title| source.description.as_ref() != Some(title));
    [
        source.name.as_ref(),
        title,
        source.description.as_ref(),
        hints.filename.as_ref(),
        hints.binge_group.as_ref(),
    ]
    .into_iter()
    .flatten()
    .map(String::as_str)
    .chain(hints.other.values().filter_map(|value| value.as_str()))
    .map(|text| text.chars().take(SCAN).collect::<String>())
    .collect::<Vec<_>>()
    .join("\n")
}

#[cfg(test)]
thread_local! {
    /// How many sources this test has read.
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Traits {
    pub fn of(source: &StreamSource) -> Self {
        #[cfg(test)]
        READS.set(READS.get() + 1);
        Self::parse(&printed(source))
    }

    pub fn parse(label: &str) -> Self {
        let label = label.to_uppercase();
        let words: Vec<&str> = label
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let has = |names: &[&str]| words.iter().any(|word| names.contains(word));
        // "H.264" and "10 bit" split in two.
        let pair = |first: &str, second: &str| words.windows(2).any(|pair| pair == [first, second]);
        let codecs = [
            (
                Codec::H264,
                has(&["H264", "X264", "AVC"]) || pair("H", "264"),
            ),
            (
                Codec::Hevc,
                has(&["H265", "X265", "HEVC"]) || pair("H", "265"),
            ),
            (Codec::Vp9, has(&["VP9"])),
            (Codec::Av1, has(&["AV1"])),
        ];
        let mut named = codecs.iter().filter(|(_, named)| *named);
        let codec = match (named.next(), named.next()) {
            (Some((codec, _)), None) => Some(*codec),
            // Two codecs in one label say nothing about which the file uses.
            _ => None,
        };
        // A hybrid file names several; the first here is the one a buyer of a screen looks for.
        let range = if has(&["DV", "DOVI", "DOLBYVISION"]) || pair("DOLBY", "VISION") {
            Some(DynamicRange::DolbyVision)
        } else if label.contains("HDR10+") || has(&["HDR10PLUS", "HDR10P"]) {
            Some(DynamicRange::Hdr10Plus)
        } else if has(&["HDR", "HDR10", "HLG"]) {
            Some(DynamicRange::Hdr)
        } else {
            has(&["SDR"]).then_some(DynamicRange::Sdr)
        };
        // Profiles 7 and 8 have HDR10 underneath, whether or not the label says so. A remux is a
        // disc's own video, and discs only come in Profile 7.
        let layered = has(&["HDR", "HDR10", "HDR10PLUS", "HDR10P", "HLG"])
            || has(&["P7", "P8", "P81", "DVP7", "DVP8", "DVP81"])
            || has(&["REMUX", "BDREMUX"])
            || pair("PROFILE", "7")
            || pair("PROFILE", "8");
        let hdr = range.is_some_and(|range| range != DynamicRange::Sdr);
        let ten_bit = if hdr || has(&["10BIT", "HI10P", "HI10"]) || pair("10", "BIT") {
            Some(true)
        } else {
            (has(&["8BIT"]) || pair("8", "BIT")).then_some(false)
        };
        Self {
            codec,
            ten_bit,
            range,
            dv_only: range == Some(DynamicRange::DolbyVision) && !layered,
            height: height(&words),
            // Channel counts can run on from the name, but "Atmosphere" is a title.
            atmos: words.iter().any(|word| {
                word.strip_prefix("ATMOS")
                    .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
            }),
        }
    }

    /// Whether the label says the picture is HDR of any kind; `None` when it doesn't say.
    pub fn hdr(&self) -> Option<bool> {
        self.range.map(|range| range != DynamicRange::Sdr)
    }

    /// The resolution as a list shows it.
    pub fn quality(&self) -> Option<&'static str> {
        Some(match self.height? {
            2160.. => "4K",
            1440.. => "1440p",
            1080.. => "1080p",
            720.. => "720p",
            _ => "SD",
        })
    }

    pub fn is_4k(&self) -> bool {
        self.height.is_some_and(|height| height >= 2160)
    }

    /// At least as hard to play as `other`, which fell behind here.
    pub fn as_heavy_as(&self, other: &Self) -> bool {
        self.codec == other.codec && other.height.is_some() && self.height >= other.height
    }
}

/// A language sources can be asked for in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Indonesian,
    Japanese,
    Spanish,
    French,
    German,
    Italian,
    Portuguese,
    Korean,
    Chinese,
    Hindi,
    Arabic,
}

impl Language {
    pub const ALL: [Self; 12] = [
        Self::English,
        Self::Indonesian,
        Self::Japanese,
        Self::Spanish,
        Self::French,
        Self::German,
        Self::Italian,
        Self::Portuguese,
        Self::Korean,
        Self::Chinese,
        Self::Hindi,
        Self::Arabic,
    ];

    pub fn label(self) -> &'static str {
        self.names().1
    }

    /// Its ISO 639-1 code, which settings keep.
    pub fn code(self) -> &'static str {
        self.names().0
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|it| it.code() == code)
    }

    /// Its code, its name, the words releases tag it with, and the countries whose flag stands
    /// for it. Two-letter tags are left out: "ES", "IT" and "DE" are words in titles.
    fn names(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static [&'static str],
        &'static [&'static str],
    ) {
        match self {
            Self::English => ("en", "English", &["ENGLISH", "ENG"], &["GB", "US"]),
            Self::Indonesian => (
                "id",
                "Indonesian",
                &["INDONESIAN", "INDONESIA", "INDO", "IND"],
                &["ID"],
            ),
            Self::Japanese => ("ja", "Japanese", &["JAPANESE", "JPN", "JAP"], &["JP"]),
            Self::Spanish => (
                "es",
                "Spanish",
                &[
                    "SPANISH",
                    "ESP",
                    "SPA",
                    "LAT",
                    "LATINO",
                    "CASTELLANO",
                    "ESPAÑOL",
                    "ESPANOL",
                ],
                &["ES", "MX"],
            ),
            Self::French => (
                "fr",
                "French",
                &[
                    "FRENCH",
                    "TRUEFRENCH",
                    "FRE",
                    "FRA",
                    "VF",
                    "VFF",
                    "VFQ",
                    "VFI",
                    "VF2",
                ],
                &["FR"],
            ),
            Self::German => (
                "de",
                "German",
                &["GERMAN", "GER", "DEU", "DEUTSCH"],
                &["DE"],
            ),
            Self::Italian => ("it", "Italian", &["ITALIAN", "ITALIANO", "ITA"], &["IT"]),
            Self::Portuguese => (
                "pt",
                "Portuguese",
                &[
                    "PORTUGUESE",
                    "PORTUGUÊS",
                    "PORTUGUES",
                    "POR",
                    "PTBR",
                    "DUBLADO",
                ],
                &["PT", "BR"],
            ),
            Self::Korean => ("ko", "Korean", &["KOREAN", "KOR"], &["KR"]),
            Self::Chinese => (
                "zh",
                "Chinese",
                &["CHINESE", "CHI", "ZHO", "CHN", "MANDARIN", "CANTONESE"],
                &["CN", "TW", "HK"],
            ),
            Self::Hindi => ("hi", "Hindi", &["HINDI", "HIN"], &["IN"]),
            Self::Arabic => ("ar", "Arabic", &["ARABIC", "ARA"], &["SA"]),
        }
    }

    /// Every language `source` says it has sound in. One that names none isn't known to lack any.
    pub fn all_in(source: &StreamSource) -> Vec<Self> {
        Self::named_in(&printed(source))
    }

    fn named_in(label: &str) -> Vec<Self> {
        let mut named = named_languages(label);
        // Anime's "Dual Audio" is Japanese beside English; elsewhere the label says which two.
        let dual = named
            .iter()
            .all(|it| matches!(it, Self::English | Self::Japanese))
            && label.lines().any(|line| {
                let line = line.to_uppercase();
                let words: Vec<&str> = words(&line).collect();
                words.contains(&"DUALAUDIO")
                    || words.windows(2).any(|pair| pair == ["DUAL", "AUDIO"])
            });
        if dual {
            named.extend([Self::English, Self::Japanese]);
        }
        named
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

/// The languages `label` names for its sound. Those it lists for subtitles don't count.
fn named_languages(label: &str) -> Vec<Language> {
    let mut found = vec![];
    for line in label.lines() {
        let line = line.to_uppercase();
        let spoken = ["📝", "💬", "SUBTITLES:", "SUBS:"]
            .iter()
            .filter_map(|mark| line.find(mark))
            .min()
            .map_or(line.as_str(), |at| &line[..at]);
        let flags = sound_flags(spoken);
        let words: Vec<&str> = words(spoken).collect();
        let spoken_word = |at: usize| {
            !words
                .get(at + 1)
                .is_some_and(|next| SUB_WORDS.contains(next))
        };
        for language in Language::ALL {
            let (_, _, tags, countries) = language.names();
            let tagged = (0..words.len()).any(|at| tags.contains(&words[at]) && spoken_word(at));
            let flagged = flags.iter().any(|flag| countries.contains(&flag.as_str()));
            if tagged || flagged {
                found.push(language);
            }
        }
    }
    found
}

const SUB_WORDS: [&str; 5] = ["SUB", "SUBS", "SUBBED", "SUBTITLE", "SUBTITLES"];

/// The flags in an upper-case `line` that stand for sound: all but a row written right beside a
/// word for subtitles, as in "🇰🇷 Korean Subs". A "/" or "|" between them parts the two.
fn sound_flags(line: &str) -> Vec<String> {
    let regional = |c: char| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c);
    let bare = |word: &str| word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
    let language = |word: &str| {
        word == "MULTI" || (Language::ALL.iter()).any(|it| it.names().2.contains(&word))
    };
    let mut found = vec![];
    let mut rest = line;
    while let Some(start) = rest.find(regional) {
        let (before, from) = rest.split_at(start);
        let end = from
            .find(|c: char| !regional(c) && !c.is_whitespace())
            .unwrap_or(from.len());
        let (row, after) = from.split_at(end);
        let led =
            (before.split_whitespace().next_back()).is_some_and(|word| SUB_WORDS.contains(&word));
        let followed = (after.split_whitespace().map(bare))
            .find(|word| !language(word))
            .is_some_and(|word| SUB_WORDS.contains(&word.as_str()));
        if !led && !followed {
            found.extend(flags(row));
        }
        rest = after;
    }
    found
}

/// The countries of the flags in `text`. A flag is a pair of letters, so a row of them is read
/// two by two: "🇬🇧🇮🇹" holds no "BI".
fn flags(text: &str) -> Vec<String> {
    let mut flags = vec![];
    let mut half = None;
    for c in text.chars() {
        let letter = (u32::from(c).checked_sub(0x1F1E6))
            .filter(|at| *at < 26)
            .and_then(|at| char::from_u32(u32::from('A') + at));
        half = match (half, letter) {
            (Some(first), Some(second)) => {
                flags.push(String::from_iter([first, second]));
                None
            }
            (None, letter) => letter,
            (Some(_), None) => None,
        };
    }
    flags
}

/// Lines of picture. A number decides before a word: a 1080p encode of a UHD disc prints both.
fn height(words: &[&str]) -> Option<u16> {
    const NUMBERS: [(u16, &[&str]); 5] = [
        (2160, &["2160P"]),
        (1440, &["1440P"]),
        (1080, &["1080P", "1080I"]),
        (720, &["720P"]),
        (480, &["576P", "480P", "360P"]),
    ];
    const NAMES: [(u16, &[&str]); 3] = [
        (2160, &["4K", "UHD"]),
        (1440, &["2K", "QHD"]),
        (1080, &["FHD", "FULLHD"]),
    ];
    // "1080p60" and "1920x1080p" are one word each.
    let number = |names: &[&str]| {
        words
            .iter()
            .any(|word| names.iter().any(|name| word.contains(name)))
    };
    // Two words each, whose second alone reads as 720p.
    const PAIRS: [(u16, [&str; 2]); 3] = [
        (2160, ["ULTRA", "HD"]),
        (1440, ["QUAD", "HD"]),
        (1080, ["FULL", "HD"]),
    ];
    let paired = || {
        (PAIRS.iter())
            .find(|(_, name)| words.windows(2).any(|pair| pair == name))
            .map(|(height, _)| *height)
    };
    let plain_hd = |at: usize| {
        words[at] == "HD"
            && !(at > 0 && words[at - 1] == "DTS")
            && !words
                .get(at + 1)
                .is_some_and(|next| ["MA", "HRA", "RIP", "TS", "TC", "CAM"].contains(next))
    };
    (NUMBERS.iter().find(|(_, names)| number(names)))
        .or_else(|| (NAMES.iter()).find(|(_, names)| words.iter().any(|word| names.contains(word))))
        .map(|(height, _)| *height)
        .or_else(paired)
        .or_else(|| (0..words.len()).any(plain_hd).then_some(720))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_state_only_what_they_print() {
        let of = Traits::parse;
        assert_eq!(
            of("Film.2160p.UHD.BluRay.x265.10bit.HDR10.DV"),
            Traits {
                codec: Some(Codec::Hevc),
                ten_bit: Some(true),
                range: Some(DynamicRange::DolbyVision),
                dv_only: false,
                height: Some(2160),
                atmos: false,
            }
        );
        assert_eq!(
            of("Film 1080p WEB-DL DDP5.1 H.264"),
            Traits {
                codec: Some(Codec::H264),
                height: Some(1080),
                ..Default::default()
            }
        );
        // "HDRip" is a source, not a colour format.
        assert_eq!(of("Film 720p HDRip").range, None);
        assert_eq!(of("Film AV1 and HEVC").codec, None);
        assert_eq!(of("Film"), Traits::default());
        assert_eq!(of("Film 4K SDR 8-bit").hdr(), Some(false));
        assert_eq!(of("Film 4K SDR 8-bit").ten_bit, Some(false));
    }

    #[test]
    fn atmos_is_a_format_and_not_the_start_of_a_title() {
        for (label, atmos) in [
            ("Film 2160p TrueHD Atmos 7.1", true),
            ("Film.2160p.DDP.Atmos7.1.mkv", true),
            ("Atmosphere.1080p.AAC2.0.mkv", false),
        ] {
            assert_eq!(Traits::parse(label).atmos, atmos, "{label}");
        }
    }

    #[test]
    fn a_resolution_spelled_in_two_words_is_not_720p() {
        for (label, height) in [
            ("Film Ultra HD BluRay", 2160),
            ("Film.Quad.HD.WEB-DL", 1440),
            ("Film Full-HD", 1080),
            ("Film HD", 720),
            // A number still decides before a word.
            ("Film 1080p Ultra HD BluRay", 1080),
        ] {
            assert_eq!(Traits::parse(label).height, Some(height), "{label}");
        }
    }

    #[test]
    fn ranges_keep_the_name_the_release_gives_them() {
        for (label, badge) in [
            ("Film 2160p DV", Some("Dolby Vision")),
            ("Film 2160p DoVi HDR10", Some("Dolby Vision")),
            ("Film 2160p Dolby Vision", Some("Dolby Vision")),
            ("📺 HDR10+ | DV", Some("Dolby Vision")),
            ("Film.2160p.HDR10+.HEVC", Some("HDR10+")),
            ("Film.2160p.HDR10Plus.HEVC", Some("HDR10+")),
            ("Film 2160p HDR10", Some("HDR")),
            ("Film 2160p HLG", Some("HDR")),
            ("Film 2160p SDR", None),
            ("Film 2160p", None),
        ] {
            let range = Traits::parse(label).range;
            assert_eq!(range.and_then(DynamicRange::badge), badge, "{label}");
        }
    }

    #[test]
    fn dolby_vision_stands_alone_unless_a_label_names_what_is_under_it() {
        for (label, alone) in [
            ("Film 2160p WEB-DL DV H.265", true),
            ("Film 2160p Dolby Vision", true),
            ("Film 2160p DV P5", true),
            ("Film 2160p DV HDR10", false),
            ("Film 2160p DV HDR10+", false),
            ("Film 2160p DoVi HLG", false),
            ("Film 2160p DV P8.1", false),
            ("Film 2160p Dolby Vision Profile 7", false),
            ("Film.2160p.UHD.BluRay.REMUX.DV.HEVC.TrueHD", false),
            ("Film 2160p BDRemux DoVi", false),
            ("Film 2160p HDR10", false),
            ("Film 2160p", false),
        ] {
            assert_eq!(Traits::parse(label).dv_only, alone, "{label}");
        }
    }

    #[test]
    fn resolutions_are_read_as_addons_name_them() {
        for (label, quality) in [
            // AIOStreams' prism, minimalistic and tamtaro names.
            ("🔥4K UHD", Some("4K")),
            ("✨ QHD", Some("1440p")),
            ("🚀 FHD", Some("1080p")),
            ("💿 HD", Some("720p")),
            ("📀 2K 🎫", Some("1440p")),
            ("🧿1080p 🎟️", Some("1080p")),
            ("1080P\u{200D}\u{200D} ⚡", Some("1080p")),
            ("Film UHD", Some("4K")),
            ("Film 1080p60", Some("1080p")),
            ("Film 576p", Some("SD")),
            // The encode's own number, not the disc it came from or the site it's on.
            ("Film.1080p.UHD.BluRay.4KHDHub", Some("1080p")),
            // Sound and rips are not resolutions.
            ("Film DTS-HD MA 5.1", None),
            ("Film HD-Rip", None),
        ] {
            assert_eq!(Traits::parse(label).quality(), quality, "{label}");
        }
    }

    #[test]
    fn languages_are_read_from_tags_names_and_flags() {
        use Language::*;
        for (label, spoken) in [
            ("Film 1080p ENG", vec![English]),
            ("Film.2022.iTA-ENG.1080p", vec![English, Italian]),
            ("Film 1080p JPN", vec![Japanese]),
            ("[Group] Show - 01 [Dual Audio]", vec![English, Japanese]),
            ("Film Dual-Audio Hindi English", vec![English, Hindi]),
            ("Film INDONESIAN", vec![Indonesian]),
            ("Film 720p IND", vec![Indonesian]),
            ("Film ESP", vec![Spanish]),
            ("Film.LAT.1080p", vec![Spanish]),
            ("Film.TRUEFRENCH.1080p", vec![French]),
            ("Film VFF 1080p", vec![French]),
            ("Film GERMAN DL", vec![German]),
            ("Film Dublado", vec![Portuguese]),
            ("Film KOR", vec![Korean]),
            ("Film Mandarin", vec![Chinese]),
            ("Film HIN", vec![Hindi]),
            ("Film ARABIC", vec![Arabic]),
            ("🎧 5.1 🇬🇧 / 🇫🇷", vec![English, French]),
            ("🇬🇧🇮🇹", vec![English, Italian]),
            ("Film 🇧🇷", vec![Portuguese]),
            // What the subtitles are in is not what is spoken.
            ("🌎 English 📝 French", vec![English]),
            ("Languages: English | Subtitles: German", vec![English]),
            ("Film 1080p Korean Subs", vec![]),
            ("Film 1080p 🇰🇷 Korean Subs", vec![]),
            ("Film 1080p Subs 🇰🇷", vec![]),
            ("🎧 🇬🇧 / 🇫🇷", vec![English, French]),
            ("🎧 🇬🇧 / 🇰🇷 Subs", vec![English]),
            ("Multi Subs / 🇬🇧 / 🇫🇷", vec![English, French]),
            ("Film.VOSTFR.1080p", vec![]),
            // Words that only contain a tag, and two letters that may be one.
            ("England Indiana Spartan es it de", vec![]),
            ("Film 1080p MULTi", vec![]),
            ("Film 1080p", vec![]),
        ] {
            let found: Vec<_> = Language::ALL
                .into_iter()
                .filter(|language| Language::named_in(label).contains(language))
                .collect();
            assert_eq!(found, spoken, "{label}");
        }
        for language in Language::ALL {
            assert_eq!(Language::from_code(language.code()), Some(language));
        }
    }

    #[test]
    fn the_file_name_speaks_for_labels_that_say_nothing() {
        let source = StreamSource {
            stream: serde_json::from_value(serde_json::json!({
                "url": "https://cdn.test/a",
                "behaviorHints": {"filename": "Film.2022.2160p.WEB-DL.DV.H.265.mkv"},
            }))
            .unwrap(),
            name: Some("AIOStreams".into()),
            title: Some("Film".into()),
            description: Some("Film".into()),
        };
        let traits = Traits::of(&source);
        assert_eq!(traits.quality(), Some("4K"));
        assert_eq!(traits.range, Some(DynamicRange::DolbyVision));
        assert_eq!(traits.codec, Some(Codec::Hevc));
    }
}
