//! What a source's labels say about its video. What they leave out stays unknown.
use panorama_core::addons::StreamSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Vp9,
    Av1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traits {
    pub codec: Option<Codec>,
    pub ten_bit: Option<bool>,
    pub hdr: Option<bool>,
    pub height: Option<u16>,
}

impl Traits {
    pub fn of(source: &StreamSource) -> Self {
        let text = [&source.name, &source.title, &source.description]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        Self::parse(&text)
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
        let hdr = if has(&["HDR", "HDR10", "HDR10PLUS", "HLG", "DV", "DOVI"])
            || pair("DOLBY", "VISION")
        {
            Some(true)
        } else {
            has(&["SDR"]).then_some(false)
        };
        let ten_bit = if hdr == Some(true) || has(&["10BIT", "HI10P", "HI10"]) || pair("10", "BIT")
        {
            Some(true)
        } else {
            (has(&["8BIT"]) || pair("8", "BIT")).then_some(false)
        };
        let height = [
            (2160, ["2160P", "4K", "UHD"].as_slice()),
            (1440, &["1440P", "2K"]),
            (1080, &["1080P", "1080I", "FHD"]),
            (720, &["720P"]),
            (480, &["576P", "480P", "360P"]),
        ]
        .into_iter()
        .find_map(|(height, names)| has(names).then_some(height));
        Self {
            codec,
            ten_bit,
            hdr,
            height,
        }
    }

    pub fn is_4k(&self) -> bool {
        self.height.is_some_and(|height| height >= 2160)
    }

    /// At least as hard to play as `other`, which fell behind here.
    pub fn as_heavy_as(&self, other: &Self) -> bool {
        self.codec == other.codec && other.height.is_some() && self.height >= other.height
    }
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
                hdr: Some(true),
                height: Some(2160)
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
        assert_eq!(of("Film 720p HDRip").hdr, None);
        assert_eq!(of("Film AV1 and HEVC").codec, None);
        assert_eq!(of("Film"), Traits::default());
        assert_eq!(of("Film 4K SDR 8-bit").hdr, Some(false));
        assert_eq!(of("Film 4K SDR 8-bit").ten_bit, Some(false));
    }
}
