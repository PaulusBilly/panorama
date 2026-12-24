//! The languages subtitles come in: one code for each, and its name.
use panorama_core::subtitle_sync;
use std::borrow::Cow;

/// A subtitle language, by its lowercase code: ISO 639-1, or 639-2 where there is no shorter
/// one, with the region or script for the variants viewers choose between (`pt-br`, `zh-hant`).
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct Lang([u8; 8]);

impl std::fmt::Debug for Lang {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lang({})", self.code())
    }
}

/// The names of the languages subtitles are usually in, by code.
const NAMES: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("az", "Azerbaijani"),
    ("be", "Belarusian"),
    ("bg", "Bulgarian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("eo", "Esperanto"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fil", "Filipino"),
    ("fr", "French"),
    ("ga", "Irish"),
    ("gl", "Galician"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("hy", "Armenian"),
    ("id", "Indonesian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("jv", "Javanese"),
    ("ka", "Georgian"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("ku", "Kurdish"),
    ("la", "Latin"),
    ("lo", "Lao"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("mk", "Macedonian"),
    ("ml", "Malayalam"),
    ("mn", "Mongolian"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("my", "Burmese"),
    ("ne", "Nepali"),
    ("nl", "Dutch"),
    ("nn", "Norwegian Nynorsk"),
    ("no", "Norwegian"),
    ("pa", "Punjabi"),
    ("pl", "Polish"),
    ("ps", "Pashto"),
    ("pt", "Portuguese"),
    ("pt-br", "Brazilian Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("so", "Somali"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("und", "Unknown"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("yue", "Cantonese"),
    ("zh", "Chinese"),
    ("zh-hans", "Chinese (Simplified)"),
    ("zh-hant", "Chinese (Traditional)"),
    ("zu", "Zulu"),
];

/// Other words a label names a language by. The first match counts.
const WORDS: &[(&str, &str)] = &[
    ("bahasa melayu", "ms"),
    ("bahasa malaysia", "ms"),
    ("bahasa", "id"),
    ("tagalog", "fil"),
    ("castilian", "es"),
    ("farsi", "fa"),
];

/// The codes Settings offers as a default, in the order of their names.
const COMMON: [&str; 39] = [
    "ar", "pt-br", "bg", "zh", "zh-hans", "zh-hant", "hr", "cs", "da", "nl", "en", "et", "fil",
    "fi", "fr", "de", "el", "he", "hi", "hu", "id", "it", "ja", "ko", "lv", "lt", "ms", "no", "fa",
    "pl", "pt", "ro", "ru", "es", "sv", "th", "tr", "uk", "vi",
];

impl Lang {
    /// English.
    pub const EN: Self = Self::of("en");
    /// Indonesian.
    pub const ID: Self = Self::of("id");
    /// A track that doesn't say.
    pub const UNKNOWN: Self = Self::of("und");

    /// `code` is at most eight bytes of ASCII, as every code here is.
    const fn of(code: &str) -> Self {
        let (from, mut to, mut at) = (code.as_bytes(), [0; 8], 0);
        while at < from.len() {
            to[at] = from[at];
            at += 1;
        }
        Self(to)
    }

    /// The stored code.
    pub fn code(&self) -> &str {
        let len = self.0.iter().position(|byte| *byte == 0).unwrap_or(8);
        std::str::from_utf8(&self.0[..len]).unwrap_or_default()
    }

    /// The language a stored code or an addon's tag names.
    pub fn parse(code: &str) -> Option<Self> {
        language_id(Some(code), None)
    }

    fn known(&self) -> Option<&'static str> {
        let found = NAMES.iter().find(|(code, _)| *code == self.code());
        found.map(|(_, name)| *name)
    }

    /// Its English name, or the code in capitals for a language without one here.
    pub fn name(&self) -> Cow<'static, str> {
        match self.known() {
            Some(name) => name.into(),
            None => self.code().to_uppercase().into(),
        }
    }

    /// The code without a region or script.
    fn base(&self) -> &str {
        self.code().split('-').next().unwrap_or_default()
    }

    /// Which of `present` serve someone who wants this language: itself, or when it isn't there
    /// its variants, the one that names no region or script first.
    pub fn matching(self, present: impl IntoIterator<Item = Self>) -> Vec<Self> {
        let mut found: Vec<Self> = vec![];
        for lang in present {
            if lang == self {
                return vec![self];
            }
            if lang.base() == self.base() && !found.contains(&lang) {
                found.push(lang);
            }
        }
        found.sort_by_key(|lang| lang.code() != lang.base());
        found
    }

    /// The languages Settings offers, by name.
    pub fn common() -> impl Iterator<Item = Self> {
        COMMON.into_iter().map(Self::of)
    }
}

fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let after = text[start + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// The language a tag's code stands for, with those OpenSubtitles made up for itself.
fn by_code(tag: &str) -> Option<Lang> {
    match tag {
        "zht" | "cht" | "zhs" | "chs" | "zhe" | "ze" => return Some(Lang::of("zh")),
        "spl" | "spn" | "ea" => return Some(Lang::of("es")),
        _ => {}
    }
    let code = subtitle_sync::language(tag)?;
    Some(Lang::of(match code.as_str() {
        "tl" => "fil",
        "nb" => "no",
        code => code,
    }))
}

/// The language `text` names in words; the longest name counts, as some hold others.
fn by_name(text: &str) -> Option<Lang> {
    let other = WORDS.iter().find(|(word, _)| has_word(text, word));
    if let Some((_, code)) = other {
        return Some(Lang::of(code));
    }
    NAMES
        .iter()
        .filter(|(code, name)| *code != "und" && has_word(text, &name.to_lowercase()))
        .max_by_key(|(_, name)| name.len())
        .map(|(code, _)| Lang::of(code))
}

/// Normalized language identity of a subtitle track, from its tag and its label. A code nobody
/// has named here stays as it is; `None` when neither says.
pub fn language_id(language: Option<&str>, label: Option<&str>) -> Option<Lang> {
    let tag = language.unwrap_or("").trim().to_lowercase();
    let label = label.unwrap_or("").to_lowercase();
    let lang = by_code(&tag)
        .or_else(|| by_name(&tag))
        .or_else(|| by_name(&label))?;
    // The region or script is in the tag, or only in the label (`por`, "Brazilian Portuguese").
    let says = |tags: &[&str], words: &[&str]| {
        tags.iter().any(|word| has_word(&tag, word))
            || (words.iter()).any(|word| has_word(&tag, word) || has_word(&label, word))
    };
    Some(match lang.code() {
        "pt" if says(&["br", "pob", "pb"], &["brazil", "brazilian", "brasil"]) => Lang::of("pt-br"),
        "zh" if says(&["tw", "hk", "hant", "zht", "cht"], &["traditional"]) => Lang::of("zh-hant"),
        "zh" if says(&["cn", "sg", "hans", "zhs", "chs"], &["simplified"]) => Lang::of("zh-hans"),
        _ => lang,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_the_same_however_it_is_written() {
        for (code, name, tags) in [
            ("en", "English", &["en", "eng", "EN-us", "English"][..]),
            ("id", "Indonesian", &["id", "ind", "in", "Indonesian"]),
            ("es", "Spanish", &["spa", "es-419", "spl"]),
            ("fil", "Filipino", &["fil", "tl", "tgl", "Tagalog"]),
            ("no", "Norwegian", &["nor", "nob", "no"]),
            ("pt", "Portuguese", &["por", "pt-PT"]),
            (
                "pt-br",
                "Brazilian Portuguese",
                &[
                    "pob",
                    "pb",
                    "pt-BR",
                    "pt_BR",
                    "Portuguese (BR)",
                    "Portuguese (Brazil)",
                ],
            ),
            ("zh", "Chinese", &["zh", "chi", "zho", "ze"]),
            (
                "zh-hans",
                "Chinese (Simplified)",
                &["zh-Hans", "zh-CN", "chs"],
            ),
            (
                "zh-hant",
                "Chinese (Traditional)",
                &["zht", "zh-TW", "zh-Hant-HK", "Chinese (traditional)"],
            ),
        ] {
            for tag in tags {
                let lang = Lang::parse(tag).unwrap_or_else(|| panic!("{tag}"));
                assert_eq!((lang.code(), &*lang.name()), (code, name), "{tag}");
            }
        }
        assert_eq!(Lang::parse("tlh").unwrap().name(), "TLH", "no name here");
        for none in ["", "und", "xx", "klingon", "Englishman"] {
            assert_eq!(Lang::parse(none), None, "{none}");
        }
    }

    #[test]
    fn a_variant_stands_in_only_where_the_language_itself_is_missing() {
        let matching = |wanted: &str, present: &[&str]| -> Vec<String> {
            let present = present.iter().map(|code| Lang::of(code));
            let found = Lang::of(wanted).matching(present);
            found.iter().map(|lang| lang.code().to_owned()).collect()
        };
        assert_eq!(matching("zh-hans", &["en", "zh"]), ["zh"]);
        assert_eq!(matching("pt", &["pt-br", "es"]), ["pt-br"]);
        assert_eq!(matching("pt-br", &["pt", "pt-br"]), ["pt-br"]);
        assert_eq!(matching("zh-hans", &["zh-hant", "zh"]), ["zh", "zh-hant"]);
        assert!(matching("no", &["nn", "en"]).is_empty());
    }

    #[test]
    fn a_label_tells_what_the_tag_leaves_out() {
        let id = |tag, label| language_id(tag, Some(label)).map(|lang| lang.code().to_owned());
        assert_eq!(id(None, "Bahasa Indonesia").as_deref(), Some("id"));
        assert_eq!(id(None, "Bahasa Melayu").as_deref(), Some("ms"));
        assert_eq!(id(None, "English (CC)").as_deref(), Some("en"));
        assert_eq!(id(Some("und"), "French SDH").as_deref(), Some("fr"));
        assert_eq!(id(Some("por"), "Brazilian").as_deref(), Some("pt-br"));
        assert_eq!(id(Some("chi"), "Traditional").as_deref(), Some("zh-hant"));
        assert_eq!(id(Some("fra"), "English signs").as_deref(), Some("fr"));
        // A code without a name here still beats the label.
        assert_eq!(id(Some("bod"), "French signs").as_deref(), Some("bo"));
        assert_eq!(id(None, "French signs").as_deref(), Some("fr"));
        assert_eq!(id(None, "Commentary"), None);
        assert_eq!(language_id(None, None), None);
    }

    #[test]
    fn every_language_offered_has_a_name_and_reads_back() {
        for (code, _) in NAMES.iter().filter(|(code, _)| *code != "und") {
            assert_eq!(Lang::parse(code), Some(Lang::of(code)), "{code}");
        }
        let names: Vec<_> = Lang::common().map(|lang| lang.known().unwrap()).collect();
        assert!(names.is_sorted(), "{names:?}");
        assert!(names.len() > 30);
    }
}
