"""Orchestrator: builds the loopback swarm, runs every scenario for both engines, writes JSON.

Usage: python3.15 bench/run.py [--repeats 3] [--scenarios a,b,c,d,e,f] [--quick]
Results go to results/runs.jsonl (one JSON object per run), appended as each run finishes.
"""

import argparse
import json
import os
import shutil
import signal
import socket
import statistics
import sys
import threading
import time

import libtorrent as lt

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import PY, HERE, ROOT, RELEASE, Child, Tracker, footprint_mb  # noqa: E402
from player import MIB, Player  # noqa: E402

DATA = os.path.join(ROOT, "data")
FILM = "film.mkv"
FILM_SIZE = 1 << 30
PIECE = 1 << 20
BITRATE = 1_000_000  # 8 Mbit/s, a typical 1080p film
SEEDERS = 4
MODEST = 768 * 1024  # 4 x 768 KiB/s = 3.1 MB/s, about 3x the bitrate
SCARCE = 325_000  # 4 x 325 kB/s = 1.3 MB/s, 1.3x the bitrate
FAST = 2 * MIB  # for the link scenario: the swarm can fill the 25 Mbit/s link
LINK = ("25", "20", "100")  # Mbit/s, one-way delay ms, queue ms (a modest home connection)


# libtorrent settings per engine label. The main row is tuned for streaming: shallow request
# queues (1 s instead of 3 s) so a new window or a seek is not stuck behind queued requests,
# and blocks of one piece spread over peers instead of one peer fetching whole pieces.
TUNED = json.dumps({"request_queue_time": 1, "whole_pieces_threshold": 1})
LT_SETTINGS = {"libtorrent": TUNED, "libtorrent-untuned": "{}", "libtorrent-deadline": "{}"}
SCALE = float(os.environ.get("BENCH_SCALE", "1"))  # shortens timelines for smoke tests


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def prepare():
    os.makedirs(DATA, exist_ok=True)
    film = os.path.join(DATA, FILM)
    torrent = os.path.join(DATA, "film.torrent")
    if not os.path.exists(film) or os.path.getsize(film) != FILM_SIZE:
        with open(film, "wb") as out:
            for _ in range(FILM_SIZE // (16 * MIB)):
                out.write(os.urandom(16 * MIB))
    if not os.path.exists(torrent):
        storage = lt.file_storage()
        lt.add_files(storage, film)
        # v1 only, like most film torrents (and librqbit 9 speaks v1 only).
        creator = lt.create_torrent(storage, PIECE, lt.create_torrent.v1_only)
        lt.set_piece_hashes(creator, DATA)
        with open(torrent, "wb") as out:
            out.write(lt.bencode(creator.generate()))
    info = lt.torrent_info(torrent)
    return torrent, str(info.info_hash())


class Swarm:
    def __init__(self, torrent, tracker, limit):
        self.seeders = []
        for _ in range(SEEDERS):
            port = free_port()
            child = Child([PY, os.path.join(HERE, "seeder.py"), torrent, DATA, str(port),
                           str(limit), tracker.url])
            child.port = port
            self.seeders.append(child)
        tracker.seed_ports = {c.port for c in self.seeders}
        for child in self.seeders:
            child.wait_for("ready", 30)
        time.sleep(1.0)  # let the listen sockets settle
        self.addresses = ["127.0.0.1:%d" % c.port for c in self.seeders]

    def uploaded(self):
        total = 0
        for child in self.seeders:
            last = child.last("stats")
            total += last["uploaded"] if last else 0
        return total

    def kill(self, count):
        """SIGKILL the last `count` seeders: sockets reset, no goodbye."""
        killed = self.seeders[-count:]
        for child in killed:
            child.proc.send_signal(signal.SIGKILL)
        return [("127.0.0.1:%d" % c.port) for c in killed]

    def close(self):
        for child in self.seeders:
            child.kill()


def percentile(values, q):
    if not values:
        return None
    values = sorted(values)
    index = min(len(values) - 1, max(0, int(round(q / 100 * (len(values) - 1)))))
    return values[index]


def client_args(engine, info_hash, tracker, cache):
    magnet = "magnet:?xt=urn:btih:%s&tr=%s" % (info_hash, tracker.url)
    if engine == "librqbit":
        return [os.path.join(RELEASE, "rqbit_client"), info_hash, tracker.url, cache]
    if engine.startswith("libtorrent"):
        return [PY, os.path.join(HERE, "lt_client.py"), magnet, cache, str(BITRATE)]
    if engine == "python-http-only":
        return [PY, os.path.join(HERE, "lt_client.py"), magnet, cache, str(BITRATE), "--local",
                os.path.join(DATA, FILM)]
    raise ValueError(engine)


def run_one(engine, scenario, repeat, torrent, info_hash):
    limit = {"e": SCARCE, "f": FAST}.get(scenario, MODEST)
    tracker = Tracker()
    swarm = Swarm(torrent, tracker, limit)
    link = None
    probe_target = "self"
    peers = swarm.addresses
    if scenario == "f":
        link = Child([os.path.join(RELEASE, "link_proxy"), *LINK, *swarm.addresses])
        deadline = time.monotonic() + 10
        while not link.history and time.monotonic() < deadline:
            time.sleep(0.05)
        routed = link.history[0]
        peers = routed["peers"]
        probe_target = routed["echo"]
    tracker.set_peers(peers)
    cache = os.path.join(DATA, "cache-%s-%s-%d" % (engine, scenario, repeat))
    shutil.rmtree(cache, ignore_errors=True)
    if engine != "librqbit":  # Panorama's engine wants to create its own directory
        os.makedirs(cache, exist_ok=True)
    result = {"engine": engine, "scenario": scenario, "repeat": repeat, "failures": []}
    uploaded0 = swarm.uploaded()
    probe = Child([PY, os.path.join(HERE, "probe.py"), probe_target])
    t0 = time.monotonic()
    env = dict(os.environ, LT_VARIANT="deadline" if engine == "libtorrent-deadline" else "priority",
               LT_SETTINGS=LT_SETTINGS.get(engine, "{}"))
    client = Child(client_args(engine, info_hash, tracker, cache), env=env)
    peak_footprint = [0.0]
    buffer_trace = []
    done = threading.Event()

    def sample():
        while not done.is_set():
            value = footprint_mb(client.proc.pid)
            if value:
                peak_footprint[0] = max(peak_footprint[0], value)
            done.wait(5)

    threading.Thread(target=sample, daemon=True).start()
    player = None
    try:
        ready = client.wait_for("ready", 90)
        if ready.get("event") != "ready":
            raise RuntimeError("open failed: %s" % ready.get("error"))
        result["ready_s"] = ready["_at"] - t0
        player = Player(ready["url"], ready["size"], BITRATE)

        def tracing():
            while not done.is_set() and not player.stop_flag.is_set():
                buffer_trace.append((time.monotonic(), player.buffered(), player.state,
                                     player.received_end))
                time.sleep(0.2)

        threading.Thread(target=tracing, daemon=True).start()
        deadline = time.monotonic() + 90
        while player.first_play is None and time.monotonic() < deadline:
            time.sleep(0.02)
        if player.first_play is None:
            raise RuntimeError("no first playable data in 90 s")
        start = player.first_play
        result["ttfp_s"] = start - t0

        def until(offset):
            time.sleep(max(0, start + offset * SCALE - time.monotonic()))

        if scenario == "a":
            until(180)
        elif scenario == "b":
            until(30)
            player.seek(int(FILM_SIZE * 0.6) // 4096 * 4096)
            until(60)
            player.seek(int(FILM_SIZE * 0.2) // 4096 * 4096)
            until(90)
        elif scenario == "c":
            until(40)
            killed_at = time.monotonic()
            dead = swarm.kill(SEEDERS // 2)
            tracker.set_peers([p for p in peers if p not in dead])
            result["killed_at_s"] = killed_at - start
            until(120)
        elif scenario == "d":
            until(30)
        elif scenario == "e":
            until(150)
        elif scenario == "f":
            until(120)
        stopped = time.monotonic()
        player.stop()
        result["needed_bytes"] = player.needed_bytes()
        result["seeder_bytes_at_stop"] = swarm.uploaded() - uploaded0
        last = client.last("stats")
        result["engine_bytes_at_stop"] = last["downloaded"] if last else None
        if scenario == "d":
            client.send("close")
            closed = client.wait_for("closed", 30)
            closed_at = closed.get("_at", time.monotonic())
            time.sleep(15 * SCALE)
            result["close_s"] = closed_at - stopped
            result["seeder_bytes_after_close_15s"] = (swarm.uploaded() - uploaded0
                                                      - result["seeder_bytes_at_stop"])
            last = client.last("stats")
            result["engine_bytes_after_close_15s"] = (
                last["downloaded"] - result["engine_bytes_at_stop"]) if last else None
            # When did the seeders' counters stop moving?
            result["seeder_quiet_after_s"] = quiet_after(swarm, stopped)
        # Stalls only count once playing began, and not the waits after seeks.
        stalls = [(s, e if e is not None else stopped) for s, e in player.stalls]
        result["stall_count"] = len(stalls)
        result["stall_total_s"] = sum(e - s for s, e in stalls)
        result["seek_recovery_s"] = [None if r is None else r - q for q, r, _ in player.seeks]
        if any(r is None for r in result["seek_recovery_s"]):
            result["failures"].append("seek did not recover")
        if scenario == "c":
            # Stalls still running at the kill or starting after it.
            after = [(max(s, killed_at), e) for s, e in stalls if e >= killed_at]
            result["stalls_after_kill"] = len(after)
            result["stall_after_kill_s"] = sum(e - s for s, e in after)
            window = [b for t, b, _, _ in buffer_trace if killed_at <= t <= killed_at + 30]
            result["min_buffer_after_kill_mib"] = min(window) / MIB if window else None
            result["rate_recovery_s"] = rate_recovery(client, killed_at, 0.8 * 2 * MODEST)
        stats = client.last("stats")
        result["hash_failures"] = stats.get("hash_failures") if stats else None
        result["failed_bytes"] = stats.get("failed_bytes") if stats else None
        if stats and stats.get("error"):
            result["failures"].append("engine error: %s" % stats["error"])
        result["player_events"] = [name for _, name, _ in player.events]
        # Once a second: seconds since spawn, player state, MiB received, engine MiB downloaded.
        result["trace"] = []
        for at, _, state, received in buffer_trace[::5]:
            engine = client.last("stats", before=at)
            result["trace"].append([round(at - t0, 1), state, round(received / MIB, 1),
                                    round(engine["downloaded"] / MIB, 1) if engine else None])
    except Exception as error:  # noqa: BLE001 - a failed run is a data point
        result["failures"].append(str(error))
        if player:
            player.stop()
            # The same once-a-second timeline as a finished run, to see where it stuck.
            result["player_events"] = [name for _, name, _ in player.events]
            result["trace"] = []
            for at, _, state, received in buffer_trace[::5]:
                engine = client.last("stats", before=at)
                result["trace"].append([round(at - t0, 1), state, round(received / MIB, 1),
                                        round(engine["downloaded"] / MIB, 1) if engine else None])
    finally:
        done.set()
        usage = client.finish()
        result["cpu_s"] = usage.ru_utime + usage.ru_stime
        result["peak_rss_mb"] = usage.ru_maxrss / MIB  # bytes on macOS
        result["peak_footprint_mb"] = peak_footprint[0] or None
        result["wall_s"] = time.monotonic() - t0
        probe.finish()
        time.sleep(0.3)
        rtts = (probe.history[-1].get("rtts_ms") if probe.history else None) or []
        sent = probe.history[-1].get("sent") if probe.history else None
        result["probe"] = {"p50_ms": percentile(rtts, 50), "p95_ms": percentile(rtts, 95),
                           "max_ms": max(rtts) if rtts else None,
                           "lost": (sent - len(rtts)) if sent is not None else None}
        if link:
            link.finish()
            time.sleep(0.2)
            result["link"] = link.history[-1] if len(link.history) > 1 else None
        swarm.close()
        tracker.close()
        shutil.rmtree(cache, ignore_errors=True)
    return result


def quiet_after(swarm, since):
    """Seconds after `since` when the seeders' combined counter last increased."""
    samples = []
    for child in swarm.seeders:
        for message in child.history:
            if message.get("event") == "stats" and message["_at"] >= since:
                samples.append((message["_at"], child, message["uploaded"]))
    last_change = since
    previous = {}
    for at, child, value in sorted(samples, key=lambda s: s[0]):
        if child in previous and value > previous[child]:
            last_change = at
        previous[child] = value
    return last_change - since


def rate_recovery(client, since, target):
    """Seconds after `since` until the engine's own 2-second download rate reaches `target`."""
    samples = [(m["_at"], m["downloaded"]) for m in client.history
               if m.get("event") == "stats" and m["_at"] >= since - 2]
    for i, (at, value) in enumerate(samples):
        if at < since:
            continue
        older = [s for s in samples[:i] if s[0] <= at - 2]
        if older and (value - older[-1][1]) / (at - older[-1][0]) >= target:
            return at - since
    return None


def baseline_probe(torrent, info_hash):
    """Probe RTT with no torrent traffic: loopback alone, and through the idle link."""
    out = {}
    for name in ("loopback", "link"):
        link = None
        target = "self"
        if name == "link":
            link = Child([os.path.join(RELEASE, "link_proxy"), *LINK])
            while not link.history:
                time.sleep(0.05)
            target = link.history[0]["echo"]
        probe = Child([PY, os.path.join(HERE, "probe.py"), target])
        time.sleep(30)
        probe.finish()
        time.sleep(0.3)
        rtts = probe.history[-1]["rtts_ms"]
        out[name] = {"p50_ms": percentile(rtts, 50), "p95_ms": percentile(rtts, 95)}
        if link:
            link.finish()
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--scenarios", default="a,b,c,d,e,f")
    parser.add_argument("--engines", default="librqbit,libtorrent")
    parser.add_argument("--out", default=os.path.join(ROOT, "results", "runs.jsonl"))
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--resume", action="store_true",
                        help="skip runs already in --out, to finish an interrupted run")
    args = parser.parse_args()
    done = set()
    if args.resume and os.path.exists(args.out):
        for line in open(args.out):
            row = json.loads(line)
            if "engine" in row:
                done.add((row["engine"], row["scenario"], row["repeat"]))
    torrent, info_hash = prepare()
    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    if args.baseline:
        with open(args.out, "a") as out:
            out.write(json.dumps({"baseline": baseline_probe(torrent, info_hash)}) + "\n")
    scenarios = args.scenarios.split(",")
    engines = args.engines.split(",")
    for repeat in range(args.repeats):
        for index, scenario in enumerate(scenarios):
            order = engines if (repeat + index) % 2 == 0 else list(reversed(engines))
            for engine in order:
                if (engine, scenario, repeat) in done:
                    continue
                result = run_one(engine, scenario, repeat, torrent, info_hash)
                with open(args.out, "a") as out:
                    out.write(json.dumps(result) + "\n")
                print(json.dumps({k: result.get(k) for k in (
                    "engine", "scenario", "repeat", "ttfp_s", "stall_count", "stall_total_s",
                    "seek_recovery_s", "cpu_s", "peak_rss_mb", "failures")}), flush=True)


if __name__ == "__main__":
    main()
