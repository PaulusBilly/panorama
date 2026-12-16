//! Chapters a file marks as an intro, a recap or the credits, and where skipping one lands.
//! Releases from groups that chapter their files (most anime, many series) name these parts.
use panorama_mpv::Chapter;

/// An intro or recap longer than this is a mislabelled chapter, not something to skip.
const LONGEST_INTRO: f64 = 4.0 * 60.0;
/// Credits can run long, but not this long.
const LONGEST_CREDITS: f64 = 10.0 * 60.0;
/// Too close to the chapter's end to be worth a button.
const NEAR_END: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Intro,
    Recap,
    Credits,
}

impl Part {
    pub fn label(self) -> &'static str {
        match self {
            Self::Intro => "Skip intro",
            Self::Recap => "Skip recap",
            Self::Credits => "Skip credits",
        }
    }

    /// What a chapter title names, in English as release groups write it.
    fn of(title: &str) -> Option<Self> {
        let title = title.to_lowercase();
        let words: Vec<&str> = title
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        // "OP", "OP1", "ED2": the anime way to number openings and endings.
        let numbered = |prefix: &str| {
            words.iter().any(|word| {
                word.strip_prefix(prefix)
                    .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
            })
        };
        let has = |names: &[&str]| words.iter().any(|word| names.contains(word));
        // "Opening credits" is the intro, so the intro is asked first.
        if has(&["intro", "opening"]) || numbered("op") {
            Some(Self::Intro)
        } else if has(&["recap", "previously"]) {
            Some(Self::Recap)
        } else if has(&["credits", "ending", "outro"]) || numbered("ed") {
            Some(Self::Credits)
        } else {
            None
        }
    }

    fn longest(self) -> f64 {
        match self {
            Self::Intro | Self::Recap => LONGEST_INTRO,
            Self::Credits => LONGEST_CREDITS,
        }
    }
}

/// The part playing at `time` that can be skipped, and the second it ends.
pub fn skippable(chapters: &[Chapter], time: f64, duration: Option<f64>) -> Option<(Part, f64)> {
    let index = chapters.iter().rposition(|chapter| chapter.time <= time)?;
    let chapter = &chapters[index];
    let part = Part::of(chapter.title.as_deref()?)?;
    let end = chapters.get(index + 1).map(|next| next.time).or(duration)?;
    (end - chapter.time <= part.longest() && end - time > NEAR_END).then_some((part, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapters(list: &[(f64, &str)]) -> Vec<Chapter> {
        list.iter()
            .map(|&(time, title)| Chapter {
                time,
                title: Some(title.into()),
            })
            .collect()
    }

    #[test]
    fn release_group_titles_name_the_part() {
        for (title, part) in [
            ("Intro", Some(Part::Intro)),
            ("Opening Credits", Some(Part::Intro)),
            ("OP", Some(Part::Intro)),
            ("OP2", Some(Part::Intro)),
            ("Recap", Some(Part::Recap)),
            ("Previously On", Some(Part::Recap)),
            ("End Credits", Some(Part::Credits)),
            ("ED", Some(Part::Credits)),
            ("Ending", Some(Part::Credits)),
            ("Chapter 2", None),
            ("Opposition", None),
            ("Edward", None),
            ("Episode", None),
        ] {
            assert_eq!(Part::of(title), part, "{title}");
        }
    }

    #[test]
    fn a_skip_lands_where_the_next_chapter_starts() {
        let list = chapters(&[(0.0, "Prologue"), (95.0, "Opening"), (185.0, "Part A")]);
        assert_eq!(skippable(&list, 50.0, Some(1400.0)), None);
        assert_eq!(
            skippable(&list, 100.0, Some(1400.0)),
            Some((Part::Intro, 185.0))
        );
        // Not in the last seconds before it ends anyway.
        assert_eq!(skippable(&list, 184.0, Some(1400.0)), None);
        assert_eq!(skippable(&list, 190.0, Some(1400.0)), None);
    }

    #[test]
    fn the_last_chapter_ends_with_the_file_and_long_ones_are_mislabelled() {
        let credits = chapters(&[(0.0, "Episode"), (1300.0, "Credits")]);
        assert_eq!(
            skippable(&credits, 1310.0, Some(1400.0)),
            Some((Part::Credits, 1400.0))
        );
        assert_eq!(skippable(&credits, 1310.0, None), None);
        let whole = chapters(&[(0.0, "Intro"), (1200.0, "Credits")]);
        assert_eq!(skippable(&whole, 10.0, Some(1400.0)), None);
        assert_eq!(skippable(&[], 10.0, Some(1400.0)), None);
    }
}
