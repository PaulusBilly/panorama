"""Shared pieces: bencode, the loopback tracker, and JSON-line child processes."""

import json
import os
import queue
import re
import socket
import struct
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

PY = "/opt/homebrew/opt/python@3.15/bin/python3.15"
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
RELEASE = os.path.join(ROOT, "target", "release")


def bencode(value):
    if isinstance(value, int):
        return b"i%de" % value
    if isinstance(value, bytes):
        return b"%d:%s" % (len(value), value)
    if isinstance(value, str):
        return bencode(value.encode())
    if isinstance(value, list):
        return b"l" + b"".join(bencode(v) for v in value) + b"e"
    if isinstance(value, dict):
        items = sorted((k.encode() if isinstance(k, str) else k, v) for k, v in value.items())
        return b"d" + b"".join(bencode(k) + bencode(v) for k, v in items) + b"e"
    raise TypeError(type(value))


class Tracker:
    """HTTP tracker on 127.0.0.1 that hands leechers the current seeder list and seeders nothing.

    Seeders are recognized by their listen port, not by `left=0`: librqbit announces `left=0`
    while it is still fetching metadata.

    The orchestrator edits the list to model peer loss or to route peers through the link proxy.
    """

    def __init__(self):
        self.peers = []  # ["127.0.0.1:port", ...]
        self.seed_ports = set()
        self.lock = threading.Lock()
        self.announces = 0
        tracker = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                url = urlparse(self.path)
                if url.path != "/announce":
                    self.send_error(404)
                    return
                query = parse_qs(url.query)
                port = int(query.get("port", ["0"])[0])
                with tracker.lock:
                    tracker.announces += 1
                    peers = [] if port in tracker.seed_ports else list(tracker.peers)
                compact = b"".join(
                    socket.inet_aton(p.rsplit(":", 1)[0]) + struct.pack(">H", int(p.rsplit(":", 1)[1]))
                    for p in peers
                )
                body = bencode({"interval": 15, "min interval": 5, "complete": len(peers),
                                "incomplete": 1, "peers": compact})
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = "http://127.0.0.1:%d/announce" % self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def set_peers(self, peers):
        with self.lock:
            self.peers = list(peers)

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class Child:
    """A child process that prints one JSON object per line. Keeps every line with arrival time."""

    def __init__(self, args, env=None):
        self.started = time.monotonic()
        self.proc = subprocess.Popen(
            args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, bufsize=1, env=env,
        )
        self.lines = queue.Queue()
        self.history = []
        self.rusage = None
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            try:
                message = json.loads(line)
            except ValueError:
                continue
            message["_at"] = time.monotonic()
            self.history.append(message)
            self.lines.put(message)

    def wait_for(self, event, timeout):
        deadline = time.monotonic() + timeout
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError(event)
            try:
                message = self.lines.get(timeout=left)
            except queue.Empty:
                raise TimeoutError(event)
            if message.get("event") in (event, "error"):
                return message

    def send(self, line):
        try:
            self.proc.stdin.write(line + "\n")
            self.proc.stdin.flush()
        except (BrokenPipeError, ValueError, OSError):
            pass

    def last(self, event, before=None):
        found = None
        for message in list(self.history):
            if message.get("event") == event and (before is None or message["_at"] <= before):
                found = message
        return found

    def finish(self, timeout=15):
        """Ask to quit, then reap with wait4 for exact CPU time and peak RSS."""
        self.send("quit")
        try:
            self.proc.stdin.close()
        except Exception:
            pass
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            pid, status, usage = os.wait4(self.proc.pid, os.WNOHANG)
            if pid:
                self.rusage = usage
                self.proc.returncode = status
                return usage
            time.sleep(0.05)
        self.proc.kill()
        _, _, usage = os.wait4(self.proc.pid, 0)
        self.rusage = usage
        return usage

    def kill(self):
        if self.proc.poll() is None:
            self.proc.kill()
        try:
            os.wait4(self.proc.pid, 0)
        except ChildProcessError:
            pass


def footprint_mb(pid):
    """Physical footprint (dirty + compressed memory). Unlike RSS it leaves out clean
    file-backed pages, which matters for libtorrent's memory-mapped storage."""
    try:
        out = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True,
                             timeout=10).stdout
    except Exception:
        return None
    match = re.search(r"Footprint: ([\d.]+) (KB|MB|GB)", out)
    if not match:
        return None
    return float(match.group(1)) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[match.group(2)]
