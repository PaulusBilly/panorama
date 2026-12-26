//! Time labels, ported from `formatTime` in `PlayerDialog.tsx`.

/// `m:ss` or `h:mm:ss`; non-finite and negative values read as `0:00`.
pub fn format_time(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "0:00".into();
    }
    let seconds = (value % 60.0).floor() as u64;
    let minutes = ((value / 60.0).floor() as u64) % 60;
    let hours = (value / 3600.0).floor() as u64;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The right-hand label: time left, or a placeholder while the duration is unknown.
pub fn remaining(duration: Option<f64>, shown: f64) -> String {
    match duration {
        Some(duration) => format!("-{}", format_time((duration - shown).max(0.0))),
        None => "--:--".into(),
    }
}

/// A time in words, for a screen reader: "1 hour 2 minutes 5 seconds".
pub fn spoken(value: f64) -> String {
    let total = if value.is_finite() {
        value.max(0.0) as u64
    } else {
        0
    };
    let parts = [
        (total / 3600, "hour"),
        (total / 60 % 60, "minute"),
        (total % 60, "second"),
    ];
    let words: Vec<_> = parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count} {unit}{}", if count == 1 { "" } else { "s" }))
        .collect();
    if words.is_empty() {
        "0 seconds".into()
    } else {
        words.join(" ")
    }
}

/// Where the film is, for a screen reader.
pub fn spoken_position(shown: f64, duration: Option<f64>) -> String {
    match duration {
        Some(duration) => format!("{} of {}", spoken(shown), spoken(duration)),
        None => spoken(shown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_is_read_in_words() {
        assert_eq!(spoken(0.4), "0 seconds");
        assert_eq!(spoken(61.9), "1 minute 1 second");
        assert_eq!(spoken(3725.0), "1 hour 2 minutes 5 seconds");
        assert_eq!(spoken(f64::NAN), "0 seconds");
        assert_eq!(
            spoken_position(754.0, Some(6060.0)),
            "12 minutes 34 seconds of 1 hour 41 minutes"
        );
        assert_eq!(spoken_position(5.0, None), "5 seconds");
    }

    #[test]
    fn formats_playback_time() {
        for (value, expected) in [
            (0.0, "0:00"),
            (5.9, "0:05"),
            (59.99, "0:59"),
            (60.0, "1:00"),
            (754.0, "12:34"),
            (3600.0, "1:00:00"),
            (3725.4, "1:02:05"),
            (36_000.0, "10:00:00"),
            (-1.0, "0:00"),
            (f64::NAN, "0:00"),
            (f64::INFINITY, "0:00"),
        ] {
            assert_eq!(format_time(value), expected, "{value}");
        }
    }

    #[test]
    fn remaining_clamps_and_marks_unknown_durations() {
        assert_eq!(remaining(Some(6100.0), 1200.0), "-1:21:40");
        assert_eq!(remaining(Some(10.0), 20.0), "-0:00");
        assert_eq!(remaining(None, 20.0), "--:--");
    }
}
