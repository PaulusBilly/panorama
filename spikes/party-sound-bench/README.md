# Chromaprint against the party's sound matcher

Would [Chromaprint](https://github.com/acoustid/chromaprint) align two copies of a film better than the matcher in `crates/panorama-core/src/party/align.rs`? Measured 13 December 2026 on an Apple M2 with 8 GB, release build, generated audio only.

## Conclusion

**Keep the current matcher.** With one fix to its evidence rule, the two made the same number of false matches. The current one matched about 10 s sooner and sent about half the bytes. Chromaprint's offsets were no better by any amount a person could notice.

**The fix matters more than the choice.** Before it, the current matcher called two unrelated films the same when they shared a theme of 22 s (2 of 4) or 30 s (4 of 4). A twelve-second stretch that was well over half theme still counted as evidence. Now every third of a stretch has to match.

**A long shared theme fooled both.** Two unrelated films sharing 45 s of the same music at the same spacing still matched, 4 of 4, with either fingerprint. Two episodes of a series with a long title sequence are the likely real case.

**The app now guards the opening against that.** In a film's first ten minutes an agreed offset is only likely. It moves nobody until a stretch 90 s or more from the first agrees too, with nothing in between that disagrees. See [the opening](#the-opening).

## Results

Fifteen pairs for each of four generated films, five minutes each. A match more than 250 ms from the right offset, or any match where no offset is right, is false. Chromaprint x1 compares one fingerprint per copy. x4 has the guest take four, each 31 ms later, to place the host's between them.

| | Current, before | Current, now | Chromaprint x1 | Chromaprint x4 |
|---|---:|---:|---:|---:|
| False matches, of 60 pairs | 2 | 0 | 0 | 0 |
| Right matches, of the 36 pairs that have a right offset | 28 | 28 | 28 | 28 |
| Offset error, another encode, median / worst | 0 / 10 ms | 0 / 10 ms | 10 / 20 ms | 4 / 8 ms |
| Time to match, another encode, median / worst | 44 / 60 s | 44 / 60 s | 54 / 68 s | 54 / 68 s |
| Bytes a minute, each listening guest | 2,640 | 2,640 | 4,931 | 4,931 |

| A theme shared by two unrelated films, false of 4 | Current, before | Current, now | Chromaprint, both |
|---|---:|---:|---:|
| 15 s | 0 | 0 | 0 |
| 22 s | 2 | 0 | 0 |
| 30 s | 4 | 0 | 0 |
| 45 s | 4 | 4 | 4 |

Both matched copies with half their length silent, and dialogue over an 8 s loop. Both refused silence, a bare loop, both kinds of dub, unrelated films, a 25 fps copy and one trimmed every 15 s. Both reported a different cut after one 5 s scene went missing. A dub over the same music and effects does have a right offset, and neither found it. That is a miss, not a false match. Those four and the four bare loops are the eight of 36 that neither matched.

CPU for one minute of audio, one core:

| | Current | Chromaprint x1 | Chromaprint x4 |
|---|---:|---:|---:|
| Taking the sound from the film (ffmpeg filters, one copy) | 480 ms | 60 ms | 60 ms |
| Fingerprints, host and guest | in the next row | 28 ms | 71 ms |
| Matching | 18 to 29 ms | 3 ms | 14 ms |

The current matcher costs more CPU, nearly all of it in the eight-band filter. At under 1% of one core on this machine it isn't a reason to switch. It is worth measuring on the slow Windows PC.

The full tables are in [results](results). `before` is the matcher before the fix. They call the 22 s theme "the same theme in two films".

## The opening

Measured 23 December 2026, current matcher only, on the same four generated films. Each clip counts as the first five minutes of a film.

| | Before | With the guard |
|---|---:|---:|
| False matches, a 45 s theme in two films, of 4 | 4 | 0 |
| False matches, a 90 s theme in two films, of 4 | 4 | 0 |
| Right matches, another encode, of 16 | 16 | 16 |
| Worst offset error | 10 ms | 10 ms |
| Time to match, median / worst | 44 / 61 s | 116 / 133 s |

The guard costs 72 s, and only in the opening. The guest sees the likely offset after the shorter time and can take it at once. With the same clips placed 20 minutes in, nothing changes: matches come as soon as before, and the shared themes still fool it. A jump to another part of the film confirms a likely offset within one more stretch.

## Method

- `make-audio.py` writes speech with the system voices, music with a new chord or tune in every bar, and effects. It mixes them, then puts each copy through a real encoder: AC-3 448k, AAC 96k, Opus 48k, MP3 64k or E-AC-3 192k, with a different level, equalizer or compressor. No film is used.
- The current matcher gets its levels from the same ffmpeg filters the app gives mpv, and runs from the app's own source files. Chromaprint is its own 1.6.0 C++ library with its default algorithm, fed mono 11,025 Hz.
- Chromaprint has no continuous aligner, so `src/chroma.rs` gives it the same evidence rules: twelve-second stretches, nothing else nearly as close, three apart to agree, two to say the copies differ. Its limit is 25% of bits apart. A run at 31% gave the same results.
- Both copies play from the same time, a quarter of a second at a go. Bytes are the whole JSON line.

Limits: four films is a small sample, generated speech and music are simpler than a real mix, and the only edits tried are one missing scene and regular trims. Real films on two machines are in [the live test](../../docs/party-live-test.md).

## Run it again

Needs macOS for `say`, plus ffmpeg, cmake, Python 3 with numpy, and about 1 GB free. Nothing is installed. Making the audio takes about 25 minutes.

```sh
work=$(mktemp -d)
curl -sSL -o "$work/c.tar.gz" https://github.com/acoustid/chromaprint/releases/download/v1.6.0/chromaprint-1.6.0.tar.gz
echo "9d33482e56a1389a37a0d6742c376139fa43e3b8a63d29003222b93db2cb40da  $work/c.tar.gz" | shasum -a 256 -c
tar xzf "$work/c.tar.gz" -C "$work"
cmake -S "$work/chromaprint-1.6.0" -B "$work/build" -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_SHARED_LIBS=OFF -DBUILD_TOOLS=OFF -DBUILD_TESTS=OFF -DFFT_LIB=kissfft
cmake --build "$work/build" -j2

cd spikes/party-sound-bench
CHROMAPRINT_LIB="$work/build/src" cargo build --release -j2
python3 make-audio.py "$work/audio" 4 && ./target/release/party-sound-bench "$work/audio"
python3 make-audio.py "$work/themes" 4 themes && ./target/release/party-sound-bench "$work/themes"
```
