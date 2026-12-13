"""A libtorrent-rasterbar streaming client serving the selected file over loopback HTTP, the way
Panorama's engine serves mpv. Same stdout/stdin protocol as the Rust `rqbit_client`.

Args: magnet save_dir bitrate_bytes_per_sec [--local FILE]
`--local FILE` skips libtorrent and serves a complete file through the same HTTP path: it bounds
what the Python layer itself costs in CPU and memory.

Window logic. Sequential download stays off; the playhead is the piece the newest HTTP reader
is waiting on or sending, and the window is the WINDOW pieces from there (32 x 1 MiB, the same
as librqbit's 32 MiB per-stream lookahead). A move backwards or past the window end is a seek.

LT_VARIANT=priority (default, the best this harness found):
  - As soon as metadata arrives, every piece gets priority 1, so the rest of the file only takes
    bandwidth the window does not need, and the window is placed at the start of the file (the
    app knows where playback starts) instead of waiting for the player's first request.
  - Window pieces get a priority by distance from the playhead: 7 for the first 4 (the player's
    4 MiB start threshold), 6 up to 8, 5 up to 16, 4 up to 32. The picker serves higher
    priorities first; within a priority it is rarest-first, effectively random here.
  - Each move re-grades the window; a seek returns the old window to priority 1.
LT_VARIANT=deadline (libtorrent's documented streaming approach, kept for comparison):
  - set_piece_deadline on every missing window piece once: the first 4 due at k * 10 ms, later
    ones at half their playback time, k * piece_duration / 2; clear_piece_deadlines on a seek.
  In this swarm the time-critical path left the first pieces unrequested for several seconds
  while ordinary requests filled every seeder's queue (see README).
"""

import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

WINDOW = 32
HEAD = 4
VARIANT = os.environ.get("LT_VARIANT", "priority")

started = time.monotonic()
magnet, save_dir, bitrate = sys.argv[1], sys.argv[2], int(sys.argv[3])
local = sys.argv[5] if len(sys.argv) > 5 and sys.argv[4] == "--local" else None
closed = threading.Event()
counters = {"hash_failures": 0}


def emit(**message):
    print(json.dumps(message), flush=True)


if local:
    size = os.path.getsize(local)
    path = local
    piece_len = 1 << 20

    def have(piece):
        return True

    def move(offset):
        pass

else:
    import libtorrent as lt

    session = lt.session({
        "listen_interfaces": "127.0.0.1:0",
        "enable_dht": False, "enable_lsd": False, "enable_upnp": False, "enable_natpmp": False,
        # Panorama's engine only makes outgoing TCP connections; match it.
        "enable_incoming_utp": False, "enable_outgoing_utp": False,
        # Same upload cap as Panorama's default.
        "upload_rate_limit": 1024 * 1024,
        # Every peer is 127.0.0.1 here; a real swarm has one peer per address anyway.
        "allow_multiple_connections_per_ip": True,
        "alert_mask": lt.alert.category_t.status_notification | lt.alert.category_t.error_notification,
        **json.loads(os.environ.get("LT_SETTINGS", "{}")),
    })
    params = lt.parse_magnet_uri(magnet)
    params.save_path = save_dir
    params.flags &= ~lt.torrent_flags.auto_managed & ~lt.torrent_flags.paused
    params.flags &= ~lt.torrent_flags.sequential_download
    handle = session.add_torrent(params)

    def alerts():
        while True:
            session.wait_for_alert(200)
            for alert in session.pop_alerts():
                if isinstance(alert, lt.hash_failed_alert):
                    counters["hash_failures"] += 1

    threading.Thread(target=alerts, daemon=True).start()
    while not handle.status().has_metadata:
        time.sleep(0.02)
    info = handle.torrent_file()
    files = info.files()
    index = max(range(files.num_files()), key=files.file_size)
    file_offset = files.file_offset(index)
    size = files.file_size(index)
    path = os.path.join(save_dir, files.file_path(index))
    piece_len = info.piece_length()
    pieces = info.num_pieces()
    piece_ms = piece_len / bitrate * 1000

    window_lock = threading.Lock()
    window = {"head": None, "set": set()}

    def deadline(k):
        return int(k * 10) if k < HEAD else int(k * piece_ms / 2)

    def urgency(k):
        return 7 if k < HEAD else 6 if k < 8 else 5 if k < 16 else 4

    def have(piece):
        return handle.have_piece(piece)

    def move(offset):
        piece = (file_offset + offset) // piece_len
        with window_lock:
            head = window["head"]
            if head == piece or closed.is_set():
                return
            seek = head is None or piece < head or piece >= head + WINDOW
            window["head"] = piece
            span = range(piece, min(pieces, piece + WINDOW))
            if VARIANT == "priority":
                changes = [(p, 1) for p in window["set"] if p not in span] if seek else []
                changes += [(p, urgency(p - piece)) for p in span if not handle.have_piece(p)]
                window["set"] = {p for p, _ in changes if p in span}
                for p, priority in changes:
                    handle.piece_priority(p, priority)
            else:
                if seek:
                    handle.clear_piece_deadlines()
                    window["set"] = set()
                window["set"] = {p for p in window["set"] if p >= piece}
                for p in span:
                    if p in window["set"] or handle.have_piece(p):
                        continue
                    handle.set_piece_deadline(p, deadline(p - piece))
                    window["set"].add(p)

    if VARIANT == "priority":
        handle.prioritize_pieces([1] * pieces)
        move(0)

generation = [0]
TRACE = os.environ.get("LT_TRACE")


def note(what, **fields):
    if TRACE:
        with open(TRACE, "a") as out:
            out.write(json.dumps({"t": round(time.monotonic() - started, 2), "note": what,
                                  "thread": threading.get_ident() % 10000, **fields}) + "\n")


def trace_wait(piece, waited):
    """Where the piece the player waits on is: which peers hold its blocks, and how each peer
    treats us. Diagnostics only; set LT_TRACE to a file path."""
    queue = [q for q in handle.get_download_queue() if q["piece_index"] == piece]
    blocks = []
    for q in queue:
        for b in q["blocks"]:
            blocks.append((b["state"], "%s:%s" % b["peer"] if b.get("peer") else "-"))
    peers = [{
        "peer": "%s:%s" % p.ip,
        "choked_us": bool(p.flags & p.choked),
        "interested": bool(p.flags & p.interesting),
        "queue": p.download_queue_length,
        "requests_out": p.request_timeout if False else p.download_queue_length,
        "down_kBps": round(p.down_speed / 1000),
        "has_piece": bool(p.pieces[piece]) if len(p.pieces) > piece else None,
    } for p in handle.get_peer_info()]
    state = {"t": round(time.monotonic() - started, 1), "piece": piece,
             "waited_s": round(waited, 1), "priority": handle.piece_priority(piece),
             "in_download_queue": bool(queue), "blocks": blocks, "peers": peers,
             "num_peers": handle.status().num_peers,
             "downloaded_MB": round(handle.status().total_payload_download / 1e6, 1)}
    with open(TRACE, "a") as out:
        out.write(json.dumps(state) + "\n")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        if self.path != "/stream" or closed.is_set():
            self.send_error(404)
            return
        start = 0
        header = self.headers.get("Range")
        if header and header.startswith("bytes="):
            start = int(header[6:].split("-")[0] or 0)
        generation[0] += 1
        mine = generation[0]
        note("request", start=start, generation=mine)
        self.send_response(206)
        self.send_header("Content-Range", "bytes %d-%d/%d" % (start, size - 1, size))
        self.send_header("Content-Length", str(size - start))
        self.send_header("Connection", "close")
        self.end_headers()
        position = start
        base = 0 if local else file_offset
        # libtorrent creates the file when it writes the first piece. Opening it before then
        # used to fail and silently drop the request, so a slow start never started at all.
        if generation[0] == mine:
            move(position)
        while not os.path.exists(path):
            if closed.is_set():
                return
            time.sleep(0.01)
        with open(path, "rb") as source:
            while position < size and not closed.is_set():
                if generation[0] == mine:
                    note("move", position=position)
                    move(position)
                    note("moved", position=position)
                piece = (base + position) // piece_len
                waited = time.monotonic()
                traced = waited
                while not have(piece):
                    if closed.is_set():
                        return
                    time.sleep(0.01)
                    if TRACE and time.monotonic() - traced >= 2:
                        traced = time.monotonic()
                        trace_wait(piece, traced - waited)
                note("have", piece=piece)
                end = min(size, (piece + 1) * piece_len - base)
                source.seek(position)
                while position < end:
                    data = source.read(min(256 * 1024, end - position))
                    if not data:
                        return
                    try:
                        self.wfile.write(data)
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        return
                    position += len(data)

    def log_message(self, *args):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
server.daemon_threads = True
threading.Thread(target=server.serve_forever, daemon=True).start()
emit(event="ready", url="http://127.0.0.1:%d/stream" % server.server_address[1], size=size,
     open_ms=int((time.monotonic() - started) * 1000))


def report():
    while True:
        if local:
            emit(event="stats", t=time.monotonic() - started, downloaded=0, verified=size,
                 peers=0, dl_bps=0, error=None)
        else:
            s = handle.status()
            emit(event="stats", t=time.monotonic() - started, downloaded=s.total_payload_download,
                 verified=s.total_wanted_done, peers=s.num_peers, dl_bps=s.download_payload_rate,
                 failed_bytes=s.total_failed_bytes, redundant=s.total_redundant_bytes,
                 hash_failures=counters["hash_failures"], error=None)
        time.sleep(0.2)


threading.Thread(target=report, daemon=True).start()
for line in sys.stdin:
    if line.strip() == "close":
        # What closing a stream does in Panorama: stop serving and pause the torrent.
        closed.set()
        if not local:
            handle.clear_piece_deadlines()
            handle.pause()
        emit(event="closed", t=time.monotonic() - started)
    else:
        break
os._exit(0)
