"""Speaks a plan of films aloud and writes what the app, and a real voice detector, hear of them.

Usage: uv run --with numpy --with onnxruntime python make-audio.py OUT MODEL
OUT holds plan-N.tsv from `speech-timing-bench plan`. MODEL is Silero's silero_vad.onnx.
Needs ffmpeg and macOS `say`. No film is used.
"""
import pathlib, random, subprocess, sys, wave
from concurrent.futures import ThreadPoolExecutor
import numpy as np
import onnxruntime

OUT, MODEL = pathlib.Path(sys.argv[1]), sys.argv[2]
RATE = 16_000
VOICES = ["Samantha", "Karen", "Daniel", "Moira", "Rishi", "Tessa", "Mónica", "Kathy"]
SINGERS = ["Cellos", "Good News", "Organ"]
WORDS = [w for w in pathlib.Path("/usr/share/dict/words").read_text().split() if 3 < len(w) < 10 and w.islower()]
# The app's own chain, from crates/panorama-mpv/src/sound.rs, printing to a file.
BANDS = (
    "aresample=8000,aformat=sample_fmts=fltp:channel_layouts=mono,"
    "acrossover=split='250 420 650 950 1350 1900 2650':order=4th[a][b][c][d][e][f][g][h];"
    "[a][b][c][d][e][f][g][h]amerge=inputs=8,asetnsamples=n=400:p=0,"
    "astats=metadata=1:reset=1:measure_overall=none:measure_perchannel=RMS_level,"
    "ametadata=mode=print:file={}"
)


def say(voice, lines):
    """Each of `lines`, spoken in one go and split at the pauses, all equally loud."""
    draw, path = random.Random(voice), OUT / f"say-{voice}.wav".replace(" ", "")
    text = " [[slnc 900]] ".join(" ".join(draw.choices(WORDS, k=words)) + "." for words in lines)
    subprocess.run(["say", "-v", voice, "-o", path, f"--data-format=LEI16@{RATE}", text], check=True)
    with wave.open(str(path)) as file:
        audio = np.frombuffer(file.readframes(file.getnframes()), np.int16) / 32_768
    path.unlink()
    loud = np.flatnonzero(np.abs(audio) > 0.01)
    breaks = np.flatnonzero(np.diff(loud) > 0.6 * RATE)
    starts, ends = np.append(loud[0], loud[breaks + 1]), np.append(loud[breaks], loud[-1])
    parts = [audio[start:end] for start, end in zip(starts, ends) if end - start > RATE / 4]
    return [part / np.sqrt(np.mean(part**2)) * 0.08 for part in parts]


def music(seed, seconds):
    draw = np.random.default_rng(seed)
    beat, root = draw.uniform(0.38, 0.65), draw.integers(40, 52)
    out = np.zeros(int((seconds + 5) * RATE))
    scale = np.array([0, 2, 3, 5, 7, 8, 10] if draw.random() < 0.5 else [0, 2, 4, 5, 7, 9, 11])

    def note(at, pitch, length, level, fall):
        start, t = int(at * RATE), np.arange(int(length * RATE)) / RATE
        pitch = 440 * 2 ** ((pitch - 69) / 12)
        tone = sum(np.sin(2 * np.pi * pitch * n * t + n) / n**1.3 for n in range(1, 5))
        out[start : start + len(t)] += level * tone * np.exp(-t * fall) * np.minimum(1, t * 60)

    for index in range(int(seconds / beat)):
        at = index * beat
        if index % 4 == 0:
            degree = draw.integers(0, 7)
            for third in (0, 2, 4):
                note(at, root + 12 + scale[(degree + third) % 7], beat * 4, 0.07, 0.8)
        if draw.random() < 0.7:
            note(at + beat / 2 * draw.integers(0, 2), root + 24 + scale[draw.integers(0, 7)], beat * 2, 0.07, 3)
        if draw.random() < 0.6:
            t = np.arange(int(0.12 * RATE)) / RATE
            out[int(at * RATE) : int(at * RATE) + len(t)] += draw.normal(0, 0.14, len(t)) * np.exp(-t * 40)
    out = out[: int(seconds * RATE)]
    return out / np.sqrt(np.mean(out**2)) * 0.08


def effects(seed, seconds):
    """Room tone that swells, and things that happen in it."""
    draw = np.random.default_rng(seed + 7_000)
    count = int(seconds * RATE)
    out = np.diff(np.cumsum(draw.normal(0, 1, count)) * 0.02, prepend=0) * 0.15
    out *= np.interp(np.arange(count), np.linspace(0, count, int(seconds / 5)), draw.uniform(0.2, 1.5, int(seconds / 5)))
    for at in draw.uniform(0, seconds - 3, int(seconds * 0.4)):
        t = np.arange(int(draw.uniform(0.1, 1.5) * RATE)) / RATE
        kind = draw.normal(0, 1, len(t)) if draw.random() < 0.6 else np.sin(2 * np.pi * draw.uniform(150, 2500) * t)
        out[int(at * RATE) : int(at * RATE) + len(t)] += 0.15 * kind * np.exp(-t * draw.uniform(2, 15))
    return out


def silero(audio, path):
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = options.inter_op_num_threads = 1
    model = onnxruntime.InferenceSession(MODEL, options, providers=["CPUExecutionProvider"])
    state, context, heard = np.zeros((2, 1, 128), np.float32), np.zeros((1, 64), np.float32), []
    for at in range(0, len(audio) - 512, 512):
        part = np.concatenate([context, audio[None, at : at + 512].astype(np.float32)], 1)
        chance, state = model.run(None, {"input": part, "state": state, "sr": np.array(RATE)})
        context = part[:, -64:]
        heard.append(chance[0, 0])
    path.write_text("\n".join(f"{chance:.3f}" for chance in heard))


def hear(name, audio):
    audio = np.clip(audio, -1, 1)
    pcm = (audio * 32_767).astype("<i2").tobytes()
    coded = OUT / f"{name}.ac3"
    ffmpeg = ["ffmpeg", "-v", "error", "-y"]
    # Through a real encoder, as a film's sound has been.
    subprocess.run([*ffmpeg, "-f", "s16le", "-ar", str(RATE), "-ac", "1", "-i", "-", "-ar", "48000", "-ac", "2",
                    "-b:a", "192k", coded], input=pcm, check=True)
    subprocess.run([*ffmpeg, "-i", coded, "-af", BANDS.format(OUT / f"{name}.levels"), "-f", "null", "-"], check=True)
    coded.unlink()
    silero(audio, OUT / f"{name}.silero")


def render(number, pool, songs):
    draw = np.random.default_rng(number)
    plan = [tuple(map(float, line.split("\t"))) for line in (OUT / f"plan-{number}.tsv").read_text().split("\n") if line]
    seconds = plan[-1][1] + 30
    speech, spoken = np.zeros(int(seconds * RATE)), []
    for start, end in plan:
        near = sorted(pool, key=lambda audio: abs(len(audio) / RATE - (end - start)))[:6]
        audio = near[draw.integers(len(near))][: int((end - start) * RATE)]
        at = int(start * RATE)
        # Some lines are muttered, some shouted.
        speech[at : at + len(audio)] += audio * 10 ** (draw.uniform(-9, 3) / 20)
        spoken.append((start, start + len(audio) / RATE))
    (OUT / f"spoken-{number}.tsv").write_text("\n".join(f"{a:.3f}\t{b:.3f}" for a, b in spoken))
    room, score = effects(number, seconds), music(number, seconds)
    parts = np.repeat(draw.choice([0, 0.5, 1.0], int(seconds / 20) + 1, p=[0.5, 0.25, 0.25]), 20 * RATE)[: len(speech)]
    swell = np.convolve(parts, np.ones(RATE) / RATE, "same")
    sung = np.zeros(len(speech))
    for at in range(60, int(seconds) - 60, 150):
        for line in range(10):
            voice = songs[draw.integers(len(songs))]
            begin = int((at + line * 3.1) * RATE)
            voice = voice[: len(sung) - begin]
            sung[begin : begin + len(voice)] += voice
    hear(f"quiet-{number}", speech + 0.3 * room)
    hear(f"scored-{number}", speech + room + 0.7 * score * swell)
    # About as loud as the talk itself.
    hear(f"loud-{number}", speech + 1.6 * room + 1.6 * score * np.maximum(swell, 0.4))
    hear(f"songs-{number}", speech + room + 0.7 * score * swell + 0.9 * sung)
    print("film", number, flush=True)


with ThreadPoolExecutor(2) as pair:
    pool = sum(pair.map(lambda voice: say(voice, [2, 3, 4, 5, 7, 9] * 3), VOICES), [])
    songs = sum(pair.map(lambda voice: say(voice, [5] * 4), SINGERS), [])
    print(len(pool), "lines spoken", flush=True)
    list(pair.map(lambda number: render(number, pool, songs), range(len(list(OUT.glob("plan-*.tsv"))))))
