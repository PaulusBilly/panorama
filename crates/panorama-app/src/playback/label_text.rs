//! Addon labels as plain words. Addons lay their text out with pictographs, padding and
//! superscripts that Panorama's type has no place for.
use crate::addons_screen::model::display_text;

/// Emoji and the drawn symbols addons use as bullets, but not the letters a flag is made of.
pub fn is_pictograph(c: char) -> bool {
    matches!(
        u32::from(c),
        0x203C | 0x2049 | 0x2139
            | 0x2190..=0x21FF
            | 0x2300..=0x23FF
            | 0x2500..=0x27BF
            | 0x2B00..=0x2BFF
            | 0xFE00..=0xFE0F
            | 0x1F000..=0x1F1E5
            | 0x1F200..=0x1FAFF
    )
}

/// Small raised or lowered letters and digits, which some addons spell units with.
fn is_small(c: char) -> bool {
    matches!(
        u32::from(c),
        0xB2 | 0xB3 | 0xB9 | 0x02B0..=0x02FF | 0x1D2C..=0x1D6A | 0x1D78 | 0x1D9B..=0x1DBF
            | 0x2070..=0x209F | 0x2C7C..=0x2C7D | 0xA69C..=0xA69D
    )
}

/// `text` on one line without its decoration, at most `cap` characters. Flags become their
/// country codes, and brackets that held only decoration go with it.
pub fn plain(text: &str, cap: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let letter = |c: char| {
            let at = u32::from(c).checked_sub(0x1F1E6).filter(|at| *at < 26)?;
            char::from_u32(u32::from('A') + at)
        };
        if let Some(first) = letter(c) {
            if let Some(second) = chars.peek().copied().and_then(letter) {
                chars.next();
                out.extend([' ', first, second, ' ']);
            }
        } else if is_pictograph(c) || is_small(c) {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    // Hidden and reordering characters go first, or they would hold an empty bracket open.
    // Bound input and passes so hostile nested brackets cannot cause quadratic work.
    let mut out = display_text(&out, cap.saturating_mul(8).max(512));
    for _ in 0..4 {
        let words = out.split_whitespace().collect::<Vec<_>>().join(" ");
        let next =
            [('[', ']'), ('(', ')'), ('〈', '〉')]
                .iter()
                .fold(words, |text, (open, close)| {
                    text.replace(&format!("{open} "), &open.to_string())
                        .replace(&format!(" {close}"), &close.to_string())
                        .replace(&format!("{open}{close}"), " ")
                });
        if next == out {
            break;
        }
        out = next;
    }
    display_text(&out, cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoration_goes_and_words_stay() {
        for (label, expected) in [
            ("[❌] AIOStreams", "AIOStreams"),
            ("[TB⚡] Torrentio 2160p", "[TB] Torrentio 2160p"),
            ("🎬 Aftersun (2022)\n🌱 12", "Aftersun (2022) 12"),
            ("🇬🇧 / 🇮🇹", "GB / IT"),
            ("18.4 ᴹᵇᵖˢ ⁽ᵖ²ᵖ⁾", "18.4"),
            ("a\u{202E}b\u{200B}c", "abc"),
            ("Amélie 天使", "Amélie 天使"),
            ("⚡", ""),
        ] {
            assert_eq!(plain(label, 100), expected, "{label}");
        }
        assert_eq!(plain("abcdef", 3), "abc");
        let hostile = format!("{}{}Film", "[".repeat(4_000), "]".repeat(4_000));
        assert!(plain(&hostile, 64).len() <= 64);
    }
}
