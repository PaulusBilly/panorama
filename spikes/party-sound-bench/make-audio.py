"""Makes pairs of film-like soundtracks and what each matcher hears of them.

Usage: python3 make-audio.py OUT [films] [themes]. With `themes`, only the sweep of how long a
theme two films share. Needs numpy, ffmpeg, and macOS `say` for speech.
Nothing is downloaded and no film is used. The same arguments make the same audio, on one
version of the system voices and ffmpeg.
"""
import json, pathlib, random, subprocess, sys, wave
import numpy as np

OUT = pathlib.Path(sys.argv[1])
FILMS = int(sys.argv[2]) if len(sys.argv) > 2 else 5
THEMES_ONLY = "themes" in sys.argv[3:]
RATE, SECONDS = 22_050, 300
OUT.mkdir(parents=True, exist_ok=True)
WORDS = [w for w in pathlib.Path("/usr/share/dict/words").read_text().split() if 3 < len(w) < 10 and w.islower()]
# The app's own chain, from crates/panorama-mpv/src/sound.rs, printing to a file.
BANDS = (
    "aresample=8000,aformat=sample_fmts=fltp:channel_layouts=mono,"
    "acrossover=split='250 420 650 950 1350 1900 2650':order=4th[a][b][c][d][e][f][g][h];"
    "[a][b][c][d][e][f][g][h]amerge=inputs=8,asetnsamples=n=400:p=0,"
    "astats=metadata=1:reset=1:measure_overall=none:measure_perchannel=RMS_level,"
    "ametadata=mode=print:file={}"
)


def ffmpeg(*args, data=None):
    subprocess.run(["ffmpeg", "-v", "error", "-y", *map(str, args)], input=data, check=True)


def speech(seed, voice):
    """Sentences with pauses, as dialogue leaves them."""
    draw, text, path = random.Random(f"{seed}{voice}"), [], OUT / "say.wav"
    for _ in range(130):
        text.append(" ".join(draw.choices(WORDS, k=draw.randint(2, 11))))
        text.append(f"[[slnc {draw.randint(150, 2600)}]]")
    subprocess.run(["say", "-v", voice, "-o", path, f"--data-format=LEI16@{RATE}", ". ".join(text)], check=True)
    with wave.open(str(path)) as file:
        audio = np.frombuffer(file.readframes(file.getnframes()), np.int16) / 32_768
    path.unlink()
    return np.resize(audio, SECONDS * RATE) * 0.8


def music(seed, seconds):
    """Chords, a tune and drums, new in every bar."""
    draw = np.random.default_rng(seed)
    beat = draw.uniform(0.38, 0.65)
    root = draw.integers(40, 52)
    out = np.zeros(int(seconds * RATE) + RATE * 4)
    scale = np.array([0, 2, 3, 5, 7, 8, 10] if draw.random() < 0.5 else [0, 2, 4, 5, 7, 9, 11])

    def note(at, pitch, length, level, fall):
        start, t = int(at * RATE), np.arange(int(length * RATE)) / RATE
        pitch = 440 * 2 ** ((pitch - 69) / 12)
        tone = sum(np.sin(2 * np.pi * pitch * n * t + n) / n ** 1.3 for n in range(1, 7))
        out[start : start + len(t)] += level * tone * np.exp(-t * fall) * np.minimum(1, t * 60)

    for index in range(int(seconds / beat)):
        at = index * beat
        if index % 4 == 0:
            degree = draw.integers(0, 7)
            for third in (0, 2, 4):
                note(at, root + 12 + scale[(degree + third) % 7], beat * 4, 0.07, 0.8)
            note(at, root - 12 + scale[degree], beat * 4, 0.12, 0.6)
        if draw.random() < 0.7:
            note(at + beat / 2 * draw.integers(0, 2), root + 24 + scale[draw.integers(0, 7)], beat * 2, 0.07, 3)
        if draw.random() < 0.6:
            t = np.arange(int(0.12 * RATE)) / RATE
            hit = draw.normal(0, 0.14, len(t)) * np.exp(-t * 40)
            out[int(at * RATE) : int(at * RATE) + len(t)] += hit
    return out[: int(seconds * RATE)]


def effects(seed):
    """Room tone that swells, and things that happen in it."""
    draw = np.random.default_rng(seed + 7_000)
    out = np.cumsum(draw.normal(0, 1, SECONDS * RATE))
    out = np.diff(out - np.convolve(out, np.ones(200) / 200, "same"), prepend=0) * 0.006
    out *= np.interp(np.arange(len(out)), np.linspace(0, len(out), 60), draw.uniform(0.2, 1.5, 60))
    for at in np.sort(draw.uniform(0, SECONDS - 3, 120)):
        t = np.arange(int(draw.uniform(0.1, 1.5) * RATE)) / RATE
        kind = draw.normal(0, 1, len(t)) if draw.random() < 0.6 else np.sin(2 * np.pi * draw.uniform(150, 2500) * t)
        out[int(at * RATE) : int(at * RATE) + len(t)] += 0.15 * kind * np.exp(-t * draw.uniform(2, 15))
    return out


def music_and_effects(seed):
    draw = np.random.default_rng(seed + 9_000)
    swell = np.repeat(draw.choice([0, 0.4, 1.0], 20), SECONDS * RATE // 20)
    return 0.6 * music(seed, SECONDS) * np.convolve(swell, np.ones(RATE) / RATE, "same") + effects(seed)


def shifted(audio, offset, seed=0):
    """The copy that plays `offset` behind: a studio's card first, or its start missing."""
    if offset < 0:
        return audio[int(-offset * RATE) :]
    return np.concatenate([0.5 * music(50_000 + seed, offset), audio])


def without(audio, cuts):
    kept, at = [], 0
    for start, length in cuts:
        kept.append(audio[int(at * RATE) : int(start * RATE)])
        at = start + length
    return np.concatenate([*kept, audio[int(at * RATE) :]])


CODECS = {
    "ac3": ("ac3", "ac3", "448k", "anull"),
    "aac": ("aac", "m4a", "96k", "volume=-9dB"),
    "opus": ("libopus", "ogg", "48k", "equalizer=f=3000:t=q:w=1:g=6,volume=-4dB"),
    "mp3": ("libmp3lame", "mp3", "64k", "acompressor=threshold=-24dB:ratio=6:makeup=4"),
    "eac3": ("eac3", "eac3", "192k", "bass=g=7,treble=g=-5"),
}


def save(name, audio, codec="ac3", extra="anull"):
    """Through a real encoder and back, then what each matcher takes from it."""
    encoder, suffix, bits, tone = CODECS[codec]
    coded = OUT / f"coded.{suffix}"
    pcm = (np.clip(audio, -1, 1) * 32_767).astype("<i2").tobytes()
    ffmpeg("-f", "s16le", "-ar", RATE, "-ac", 1, "-i", "-", "-af", f"{extra},{tone},aresample=48000",
           "-ac", 2, "-c:a", encoder, "-b:a", bits, coded, data=pcm)
    ffmpeg("-i", coded, "-af", BANDS.format(OUT / f"{name}.levels"), "-f", "null", "-")
    ffmpeg("-i", coded, "-ac", 1, "-ar", 11_025, "-f", "s16le", OUT / f"{name}.s16")
    coded.unlink()


cases = []


def case(scenario, host, guest, offset):
    cases.append(dict(scenario=scenario, host=host, guest=guest, offset=offset))


for s in range(FILMS):
    print("film", s, flush=True)
    english, backing = speech(s, "Samantha"), music_and_effects(s)
    german = speech(s + 500, "Anna")
    film = english + backing
    other = speech(s + 900, "Daniel") + music_and_effects(s + 100)
    save(f"film{s}", film)

    def pair(scenario, audio, offset, codec="aac", host=f"film{s}", extra="anull"):
        name = f"{scenario.replace(' ', '-').replace(',', '')}{s}-{len(cases)}"
        save(name, audio, codec, extra)
        case(scenario, host, name, offset)

    for length in (15, 22, 30, 45, 90) if THEMES_ONLY else (22,):
        theme, ours, theirs = music(80_000 + s, length), film.copy(), other.copy()
        for at, there in [(30, 41), (110, 121), (200, 211)] if length < 90 else [(30, 41), (195, 206)]:
            for track, start in [(ours, at), (theirs, there)]:
                track[start * RATE : start * RATE + len(theme)] = theme
        save(f"themed{length}-{s}", ours)
        pair(f"a {length} s theme in two films", theirs, None, host=f"themed{length}-{s}")
    if THEMES_ONLY:
        continue
    for codec, offset in zip(["aac", "opus", "mp3", "eac3"], np.roll([1.337, -0.42, 23.08, -7.5], s)):
        pair("another encode", shifted(film, float(offset), s), float(offset), codec)
    pair("dub, same music and effects", shifted(german + backing, 0.8, s), 0.8, "opus")
    pair("dub, mixed afresh", german + music_and_effects(s + 300), None, "opus")
    pair("unrelated film", other, None)

    loop = np.resize(music(81_000 + s, 8), SECONDS * RATE)
    save(f"loop{s}", loop)
    pair("one 8 s loop throughout", shifted(loop, 0.9, s), 0.9, host=f"loop{s}")
    save(f"looped{s}", 0.5 * english + loop)
    pair("dialogue over an 8 s loop", shifted(0.5 * english + loop, 0.9, s), 0.9, host=f"looped{s}")

    hiss = lambda seed: np.random.default_rng(seed).normal(0, 1e-4, SECONDS * RATE)
    save(f"silent{s}", hiss(s))
    pair("silence", hiss(s + 1), None, host=f"silent{s}")
    gate = np.repeat(np.random.default_rng(s).random(15) < 0.5, 20 * RATE)
    gate[: 20 * RATE] = True
    save(f"quiet{s}", film * gate)
    pair("half of it silent", shifted(film * gate, 0.5, s), 0.5, host=f"quiet{s}")

    pair("one scene cut at 2 min", without(film, [(120, 5)]), 0.0)
    draw = random.Random(s)
    pair("trimmed every 15 s", without(film, [(12 + 15 * n, draw.uniform(0.8, 2.5)) for n in range(18)]), None)
    pair("25 fps speed", film, None, extra="atempo=25/24")

(OUT / "cases.json").write_text(json.dumps(cases))
print(len(cases), "pairs")
