# Repairing a subtitle's timing

Can `crates/panorama-core/src/subtitle_sync` mend a downloaded subtitle that is late, early or drifting, and leave the rest alone? Measured 23 December 2026 on an Apple M2 with 8 GB, release build, generated films only.

## Conclusion

**It meets its three targets on generated films.** Nothing here says how it does on real ones. The films, translations and speech are all made up, and the engine and the films were written together. Real subtitles are the next test, before any repair happens without the viewer asking.

| Target, set before tuning | Held-out seeds | Tuning seeds |
|---|---:|---:|
| Another film's subtitle moved: 0 | 0 of 480 | 0 of 480 |
| Right subtitles left alone: 99% | 280 of 280 | 280 of 280 |
| One offset and rate, 95th percentile error: under 250 ms | 16 ms | 17 ms |

**It can harm what it hasn't seen.** Nine of the 1,480 held-out trials ended worse in some part of the film. In all nine the reference stopped a third of the way in and the film was cut later on. A shift that is right so far is then applied to the rest, which was wrong before and is still wrong. The evidence says how far it reaches, so the app should look again as more of the film is read.

**It can harm a few lines at a cut.** On the tuning seeds, one repair moved a six-line cold open that was right, and one misplaced five lines at a cut. Neither happened on the held-out seeds.

## Results

Held-out seeds. A trial is repaired when at least half the lines are within 250 ms in every run of 20, and harmful when any such run got worse by 250 ms. Left alone counts both "already right" and "unsure". The error is the 95th percentile over lines after a repair, in the worst third of the film.

| Case | Trials | Repaired | Left alone | Harmful | Error, ms |
|---|---:|---:|---:|---:|---:|
| already right | 80 | · | 80 | · | · |
| already right, loose translation | 80 | · | 80 | · | · |
| already right, 12 min read | 40 | · | 40 | · | · |
| 0.3 s off | 20 | 20 | · | · | 15 |
| 3 s off | 20 | 20 | · | · | 15 |
| 12 s off | 20 | 20 | · | · | 25 |
| 23.976 to 24 fps | 20 | 20 | · | · | 17 |
| 24 to 23.976 fps | 20 | 20 | · | · | 13 |
| 24 to 25 fps | 20 | 20 | · | · | 9 |
| 25 to 24 fps | 20 | 20 | · | · | 15 |
| 23.976 to 25 fps | 20 | 20 | · | · | 13 |
| 25 to 23.976 fps | 20 | 20 | · | · | 27 |
| 0.1% drift | 20 | 20 | · | · | 25 |
| 0.04% drift | 20 | 20 | · | · | 28 |
| intro added | 20 | 16 | 4 | · | 50 |
| scene missing | 20 | 19 | 1 | · | 25 |
| two to four cuts | 20 | 20 | · | · | 42 |
| cuts of one to three seconds | 20 | 20 | · | · | 35 |
| scene missing, 24 to 25 fps | 20 | 20 | · | · | 32 |
| late cut, first third read | 20 | · | · | 9 | 30015 |
| another film | 80 | · | 80 | · | · |
| another film, 10 min read | 40 | · | 40 | · | · |
| another episode, same recap | 80 | · | 80 | · | · |
| another episode, recap moved | 80 | · | 80 | · | · |
| another episode, 12 min read | 40 | · | 40 | · | · |
| signs only, 3 s off | 20 | · | 20 | · | · |
| film has signs only, 3 s off | 20 | · | 20 | · | · |
| film's cues describe sounds, 3 s off | 20 | 20 | · | · | 20 |
| subtitle describes sounds, 3 s off | 20 | 20 | · | · | 20 |
| loose translation, 3 s off | 20 | 20 | · | · | 30 |
| loose translation, 24 to 25 fps | 20 | 19 | 1 | · | 40 |
| half the lines left out, 3 s off | 20 | 19 | 1 | · | 50 |
| long silences, 3 s off | 20 | 20 | · | · | 25 |
| evenly spaced lines, 6 s off | 20 | · | 20 | · | · |
| 5 min read, 3 s off | 20 | · | 20 | · | · |
| 12 min read, 3 s off | 20 | 20 | · | · | 45 |
| 25 min read, 3 s off | 20 | 20 | · | · | 20 |
| 12 min read, 24 to 25 fps | 20 | 19 | 1 | · | 36 |
| 12 min read, 23.976 to 24 fps | 20 | 20 | · | · | 45 |
| speech, already right | 80 | · | 80 | · | · |
| speech, 3 s off | 20 | 20 | · | · | 70 |
| speech, 24 to 25 fps | 20 | 20 | · | · | 52 |
| speech, half of it heard, 3 s off | 20 | 20 | · | · | 65 |
| speech, 15 min heard, 3 s off | 20 | 20 | · | · | 95 |
| speech, scene missing | 20 | 20 | · | · | 60 |
| speech, another film | 80 | · | 80 | · | · |
| speech, another episode | 80 | · | 80 | · | · |

The other 11 late cuts were moved, neither mended nor made worse by that much. Every line past the cut was half a minute out before and after.

| Time, median of 25 runs, one core | Lines | ms |
|---|---:|---:|
| Two hours, shifted | 1,995 | 20 |
| The same with a scene missing | 1,958 | 42 |
| Two hours against speech | 1,981 | 20 |
| Twelve hours, near the largest file allowed | 18,321 | 316 |

Another build was running and the slowest runs took two to four times as long. Most of the time goes on trying every offset within five minutes, both to find the best one and to see how close the next best comes.

The full tables, with both sets of seeds and each third of the film, are in [results](results).

## Method

- `src/film.rs` makes scenes of talk with quiet between them, 5 to 16 lines a minute, for episodes of 22 to 60 minutes and films of 85 to 140. The film's own cues and the translation each follow the speech with their own jitter, and merge, split and leave out lines on their own.
- `src/cases.rs` breaks the subtitle in a known way, so the right time of every line is known. The list was fixed before tuning. Thresholds were set by looking at the tuning seeds only, and the engine hasn't changed since the held-out seeds were first run.
- One mistake in the list was fixed after that. A scene removed from a film at another speed ran back over itself by up to five seconds. The scorer's test with the true map found it.
- `src/score.rs` applies each repair to the file, reads it back and compares every line with where it belongs. Its tests check that the true map scores perfectly, that leaving a broken subtitle alone is never a repair, and that moving another film's subtitle is harmful even where lines coincide.
- The engine is the app's own source, included by path. Its tests run here too.

## Limits

- Lines in a real translation don't start with even, independent jitter. Real ones lead or lag by scene, and credits and song lyrics come and go.
- The speech is a made-up probability with noise, some music and one line in twenty missed. No voice detector has been tried.
- A subtitle more than five minutes out isn't found. Neither is a stretch between cuts shorter than about a minute, or drift more than 0.15% from a common speed.
- It wants six minutes of dialogue in common before it says anything. Another episode that shares nearly everything read so far would pass.
- A film whose lines come at a nearly even pace is left alone, right or wrong.

## Run it again

Nothing to install or download. It takes about half a minute.

```sh
cd spikes/subtitle-sync-bench
cargo test -j2 -- --test-threads=2
cargo run --release -j2                                   # both sets, 20 seeds a case
cargo run --release -j2 -- 20 "intro added" tuning        # one case, with every verdict
```
