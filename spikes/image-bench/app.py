#!/usr/bin/env python3
"""Runs a Panorama binary on fixture films with real cached artwork and reads macOS's own
counters: app.py <binary> <art-dir>. Needs an unlocked desktop session and takes the focus; opens
the window six times. RUNS=<n> changes how many scrolls are timed."""
import os, re, subprocess, sys, tempfile, time
from contextlib import contextmanager

binary, art = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
env = {**os.environ, "PANORAMA_BENCH_ART": art}
MIB = 1048576


def cpu(pid):
    """Processor seconds used so far."""
    text = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout
    minutes, seconds = text.strip().split(":")
    return int(minutes) * 60 + float(seconds)


def footprint(pid):
    """Physical footprint, graphics memory included, in MiB."""
    text = subprocess.run(["footprint", "-p", str(pid), "-f", "bytes"], capture_output=True, text=True).stdout
    total = int(re.search(r"Footprint: (\d+) B", text).group(1))
    gpu = sum(int(size) for size in re.findall(r"^\s*(\d+) B.*(?:IOAccelerator|graphics)", text, re.M))
    return total / MIB, gpu / MIB


def process(pid, change=""):
    it = f"(first process whose unix id is {pid})"
    script = f'tell application "System Events" to {change or "get frontmost of " + it}'.replace("IT", it)
    return subprocess.run(["osascript", "-e", script], capture_output=True, text=True).stdout.strip()


def front(pid):
    """A covered window draws nothing, so the app has to be in front to be measured."""
    process(pid, "set frontmost of IT to true")


@contextmanager
def fixture(flag, **extra):
    app = subprocess.Popen([binary, flag], env={**env, **extra}, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        front(app.pid)
        yield app
    finally:
        app.kill()
        app.wait()


def after_browsing():
    with fixture("--bench-scroll", PANORAMA_BENCH_HOLD="1") as app:
        for label, wait in [("10 s after browsing", 16), ("20 s after hiding the app", 20), ("5 s after showing it", 5)]:
            if "hiding" in label:
                process(app.pid, "set visible of IT to false")
            if "showing" in label:
                front(app.pid)
            time.sleep(wait)
            total, gpu = footprint(app.pid)
            print(f"{label}: footprint={total:.0f} MiB graphics={gpu:.0f} MiB", flush=True)


def idle(label, art):
    with fixture("--fixtures", PANORAMA_BENCH_ART=art) as app:
        time.sleep(5)
        before, start = cpu(app.pid), time.time()
        time.sleep(10)
        share = (cpu(app.pid) - before) / (time.time() - start) * 100
        seen = process(app.pid)
        total, gpu = footprint(app.pid)
        print(f"{label}: frontmost={seen} cpu={share:.1f}% footprint={total:.0f} MiB graphics={gpu:.0f} MiB", flush=True)


for _ in range(int(os.environ.get("RUNS", 3))):
    run = subprocess.run(["/usr/bin/time", "-l", binary, "--bench-scroll"], env=env, capture_output=True, text=True).stderr
    line = next(l for l in run.splitlines() if l.startswith("Home fixture"))
    user, system = map(float, re.search(r"([\d.]+) user\s+([\d.]+) sys", run).groups())
    peak = int(re.search(r"(\d+)\s+peak memory footprint", run).group(1)) / MIB
    print(f"{line} cpu_s={user + system:.2f} peak_footprint={peak:.0f} MiB", flush=True)
after_browsing()
idle("idle Home", art)
with tempfile.TemporaryDirectory() as stalled:
    # Pipes nobody writes to, in place of the pictures: every load waits for its first byte.
    for folder, _, names in os.walk(art + "/cache"):
        for name in names:
            place = folder.replace(art, stalled, 1)
            os.makedirs(place, exist_ok=True)
            os.mkfifo(os.path.join(place, name))
    idle("Home while artwork is still loading", stalled)
