# Can the player hear when someone speaks, well enough to time a subtitle?

The app already measures the loudness of eight speech bands for watch parties, from audio the player decodes anyway (`crates/panorama-mpv/src/sound.rs`). Could that replace a voice detector for `align_speech`? Measured 23 December 2026 on an Apple M2 with 8 GB, generated audio only.

## Conclusion

**It works on ordinary scenes, too slowly to be the main way.** Plain loudness over those bands repaired 55 of 60 broken subtitles under a normal score, and never moved a correct one or another film's. But it needs about ten minutes of film. The goal was two.

**Don't add a voice detector yet.** Silero is clearly better under songs, 55 of 60 against 32. Under loud music both nearly always give up, and Silero sometimes moved a subtitle that was right. It would add ONNX Runtime and a 2.3 MB model to both platforms.

**Use the film's own subtitle times first.** They need no listening and are exact. Listening is worth wiring up for films without any, once real films confirm these numbers.

## Results

Ten subtitles for each of three films. Each is tried as it is, 3 s off, and at 25 fps, and once against another film. "Moved" counts the correct ones that were changed.

| All 20 minutes heard | Repaired, quiet room | Normal score | Songs too | Music as loud as the talk | Correct ones moved | Another film's moved |
|---|---:|---:|---:|---:|---:|---:|
| Speech known exactly | 60 of 60 | · | · | · | 0 | 0 |
| Loudness | 59 | 55 | 32 | 0 | 0 of 120 | 0 of 120 |
| Four middle bands | 60 | 41 | 19 | 0 | 0 | 0 |
| Bands that also flutter like syllables | 51 | 35 | 9 | 0 | 0 | 0 |
| Silero v5, delay taken off | 60 | 60 | 55 | 7 | 3 of 120, all under loud music | 0 |
| Silero v5 as it comes | 60 | 60 | 55 | 4 | 20 of 120 | 0 |

- After 10 minutes loudness had repaired 40 of 60 under a normal score, after 15 minutes 50. After 6 minutes nothing works, not even knowing the speech exactly, because `align_speech` asks for about six minutes of dialogue.
- Silero answers 30 to 100 ms late. Left in, that delay alone moved about one correct subtitle in seven. Anything used here needs its delay measured first.
- Lines ended up within 90 ms for loudness and 95 ms for Silero under a normal score, 95th percentile.

## Method

- `plan` writes when people speak, with the scenes of `../subtitle-sync-bench`. `make-audio.py` speaks the lines with eight system voices at uneven loudness, then adds room noise, effects, music, and songs sung by three novelty voices. It encodes to AC-3 and runs the app's own filter over it.
- `judge` turns the levels into a chance of speech, writes a subtitle with a translator's jitter, breaks it in a known way and scores the engine's answer with `../subtitle-sync-bench`.
- `src/hearing.rs` has the three estimates. Their constants were set once by hand and not tuned on these films. Silero's delay was read off these same films, so its row is a best case.

## Limits

- System voices are clearer than actors, and nobody whispers, shouts over an explosion or talks at once. Three films is a small sample.
- Everything is mixed to mono, as the app does. A film with a separate center channel should do better.
- Not measured: real films, CPU in the player, Windows. A film sent undecoded to a receiver can't be heard at all.

## Run it again

Needs macOS for `say`, plus ffmpeg and uv, and 200 MB. Three films take about eight minutes to make and 25 s to judge.

```sh
work=$(mktemp -d)
curl -sSL -o "$work/silero.onnx" https://raw.githubusercontent.com/snakers4/silero-vad/v5.1.2/src/silero_vad/data/silero_vad.onnx
echo "2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f  $work/silero.onnx" | shasum -a 256 -c
cd spikes/speech-timing-bench
mkdir "$work/films" && cargo run --release -- plan "$work/films" 3 20
uv run --with numpy --with onnxruntime python make-audio.py "$work/films" "$work/silero.onnx"
cargo run --release -- judge "$work/films"
```
