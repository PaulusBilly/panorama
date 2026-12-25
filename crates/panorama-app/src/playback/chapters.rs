//! Chapters a file marks as an intro, a recap or the credits, and where skipping one lands.
//! Releases from groups that chapter their files (most anime, many series) name these parts;
//! for the others, viewers have timed them online.
use panorama_core::skip::{SkipKind, SkipSegment};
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

/// A part viewers of the title timed, for a file that doesn't chapter it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timed {
    pub part: Part,
    pub start: f64,
    pub end: f64,
}

impl From<SkipSegment> for Timed {
    fn from(segment: SkipSegment) -> Self {
        Self {
            part: match segment.kind {
                SkipKind::Intro => Part::Intro,
                SkipKind::Recap => Part::Recap,
                SkipKind::Credits => Part::Credits,
            },
            start: segment.start,
            end: segment.end,
        }
    }
}

impl Timed {
    /// The part the chapter at `index` marks, unless it is mislabelled.
    fn chapter(chapters: &[Chapter], index: usize, duration: Option<f64>) -> Option<Self> {
        let chapter = chapters.get(index)?;
        let part = Part::of(chapter.title.as_deref()?)?;
        let end = chapters.get(index + 1).map(|next| next.time).or(duration)?;
        let marked = Self {
            part,
            start: chapter.time,
            end,
        };
        marked.plausible().then_some(marked)
    }

    fn plausible(&self) -> bool {
        self.end - self.start <= self.part.longest()
    }

    fn skip(self, time: f64) -> Option<(Part, f64)> {
        (self.start <= time && self.end - time > NEAR_END).then_some((self.part, self.end))
    }
}

/// The part playing at `time` that can be skipped, and the second it ends. The file's own
/// chapters decide about every part they mark; `online` only fills in the others.
pub fn skippable(
    chapters: &[Chapter],
    online: &[Timed],
    time: f64,
    duration: Option<f64>,
) -> Option<(Part, f64)> {
    let playing = chapters.iter().rposition(|chapter| chapter.time <= time);
    let marked = playing
        .and_then(|index| Timed::chapter(chapters, index, duration))
        .and_then(|marked| marked.skip(time));
    let in_file = |part| {
        (0..chapters.len())
            .filter_map(|index| Timed::chapter(chapters, index, duration))
            .any(|marked| marked.part == part)
    };
    marked.or_else(|| {
        online.iter().find_map(|timed| {
            // Another release may run a little longer than this file.
            let end = duration.map_or(timed.end, |duration| timed.end.min(duration));
            let timed = Timed { end, ..*timed };
            timed
                .skip(time)
                .filter(|(part, _)| timed.plausible() && !in_file(*part))
        })
    })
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
        assert_eq!(skippable(&list, &[], 50.0, Some(1400.0)), None);
        assert_eq!(
            skippable(&list, &[], 100.0, Some(1400.0)),
            Some((Part::Intro, 185.0))
        );
        // Not in the last seconds before it ends anyway.
        assert_eq!(skippable(&list, &[], 184.0, Some(1400.0)), None);
        assert_eq!(skippable(&list, &[], 190.0, Some(1400.0)), None);
    }

    #[test]
    fn the_last_chapter_ends_with_the_file_and_long_ones_are_mislabelled() {
        let credits = chapters(&[(0.0, "Episode"), (1300.0, "Credits")]);
        assert_eq!(
            skippable(&credits, &[], 1310.0, Some(1400.0)),
            Some((Part::Credits, 1400.0))
        );
        assert_eq!(skippable(&credits, &[], 1310.0, None), None);
        let whole = chapters(&[(0.0, "Intro"), (1200.0, "Credits")]);
        assert_eq!(skippable(&whole, &[], 10.0, Some(1400.0)), None);
        assert_eq!(skippable(&[], &[], 10.0, Some(1400.0)), None);
    }

    fn timed(part: Part, start: f64, end: f64) -> Timed {
        Timed { part, start, end }
    }

    #[test]
    fn online_timings_fill_in_only_what_the_file_does_not_mark() {
        let online = [
            timed(Part::Intro, 200.0, 290.0),
            timed(Part::Recap, 0.0, 60.0),
            timed(Part::Credits, 1300.0, 1380.0),
        ];
        let at = |chapters: &[Chapter], time| skippable(chapters, &online, time, Some(1400.0));
        // Nothing marked: all three come from online.
        for list in [
            vec![],
            chapters(&[(0.0, "Chapter 1"), (700.0, "Chapter 2")]),
        ] {
            assert_eq!(at(&list, 10.0), Some((Part::Recap, 60.0)));
            assert_eq!(at(&list, 100.0), None);
            assert_eq!(at(&list, 210.0), Some((Part::Intro, 290.0)));
            assert_eq!(at(&list, 1310.0), Some((Part::Credits, 1380.0)));
        }
        // The file's own opening is elsewhere, so the online one is another cut's.
        let own = chapters(&[(0.0, "Prologue"), (95.0, "Opening"), (185.0, "Part A")]);
        assert_eq!(at(&own, 100.0), Some((Part::Intro, 185.0)));
        assert_eq!(at(&own, 210.0), None);
        assert_eq!(at(&own, 10.0), Some((Part::Recap, 60.0)));
        assert_eq!(at(&own, 1310.0), Some((Part::Credits, 1380.0)));
        // A chapter too long to be an opening marks none.
        let mislabelled = chapters(&[(0.0, "Intro"), (1200.0, "Part B")]);
        assert_eq!(at(&mislabelled, 210.0), Some((Part::Intro, 290.0)));
    }

    #[test]
    fn online_timings_pass_the_same_checks_as_chapters() {
        let at = |timed, time| skippable(&[], &[timed], time, Some(1400.0));
        let intro = timed(Part::Intro, 10.0, 100.0);
        assert_eq!(at(intro, 9.0), None);
        assert_eq!(at(intro, 10.0), Some((Part::Intro, 100.0)));
        assert_eq!(at(intro, 98.5), None);
        assert_eq!(at(timed(Part::Intro, 10.0, 300.0), 20.0), None);
        assert_eq!(at(timed(Part::Credits, 700.0, 1390.0), 800.0), None);
        // Never past the end of the file, nor in one that ends before it.
        let late = timed(Part::Credits, 1300.0, 1450.0);
        assert_eq!(at(late, 1310.0), Some((Part::Credits, 1400.0)));
        assert_eq!(at(timed(Part::Credits, 1500.0, 1550.0), 1399.0), None);
    }

    #[test]
    fn each_online_kind_has_its_button() {
        for (kind, part) in [
            (SkipKind::Intro, Part::Intro),
            (SkipKind::Recap, Part::Recap),
            (SkipKind::Credits, Part::Credits),
        ] {
            let segment = SkipSegment {
                kind,
                start: 1.0,
                end: 9.0,
            };
            assert_eq!(Timed::from(segment), timed(part, 1.0, 9.0));
        }
    }
}
