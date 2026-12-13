"""Player emulator shared by both engines: reads the stream URL over HTTP like mpv's demuxer.

- Start (and every seek) needs START bytes contiguous at the playhead before the clock runs.
- Playing consumes `bitrate` bytes a second. The reader keeps at most `readahead` bytes ahead.
- If the playhead catches the received data, that is a stall; it ends when RESUME bytes are
  buffered again. Waiting after a seek is seek recovery, not a stall.
- `needed` is the union of byte ranges the player actually received.
"""

import socket
import threading
import time
from urllib.parse import urlparse

MIB = 1 << 20
START = 4 * MIB
RESUME = 2 * MIB


class Player:
    def __init__(self, url, size, bitrate, readahead=10 * MIB):
        self.url = urlparse(url)
        self.size = size
        self.bitrate = bitrate
        self.readahead = readahead
        self.lock = threading.Lock()
        self.ranges = []  # closed [start, end) received per connection
        self.events = []  # (monotonic, name, detail)
        self.stalls = []  # (start, end)
        self.seeks = []  # (requested_at, recovered_at or None, target)
        self.first_play = None
        self.created = time.monotonic()
        self.stop_flag = threading.Event()
        self.state = "starting"
        self.playhead = 0.0
        self.last_tick = time.monotonic()
        self.generation = 0
        self._connect(0)
        self.clock = threading.Thread(target=self._clock, daemon=True)
        self.clock.start()

    # Reader -----------------------------------------------------------------
    def _connect(self, offset):
        with self.lock:
            self.conn_start = offset
            self.received_end = offset
            self.ranges.append([offset, offset])
            self.generation += 1
            generation = self.generation
        threading.Thread(target=self._read, args=(offset, generation), daemon=True).start()

    def _read(self, offset, generation):
        try:
            sock = socket.create_connection((self.url.hostname, self.url.port), timeout=30)
        except OSError:
            self.events.append((time.monotonic(), "connect_failed", offset))
            return
        sock.settimeout(0.25)
        request = ("GET %s HTTP/1.1\r\nHost: %s:%d\r\nRange: bytes=%d-\r\nConnection: close\r\n\r\n"
                   % (self.url.path, self.url.hostname, self.url.port, offset))
        sock.sendall(request.encode())
        header = b""
        try:
            while b"\r\n\r\n" not in header:
                if self._stale(generation):
                    return
                try:
                    chunk = sock.recv(4096)
                except socket.timeout:
                    continue
                if not chunk:
                    self.events.append((time.monotonic(), "eof_in_header", offset))
                    return
                header += chunk
            body = header.split(b"\r\n\r\n", 1)[1]
            self._got(body, generation)
            while not self._stale(generation):
                with self.lock:
                    ahead = self.received_end - self.playhead
                if ahead >= self.readahead:
                    time.sleep(0.01)
                    continue
                try:
                    chunk = sock.recv(65536)
                except socket.timeout:
                    continue
                if not chunk:
                    return
                self._got(chunk, generation)
        except OSError:
            self.events.append((time.monotonic(), "read_error", offset))
        finally:
            sock.close()

    def _stale(self, generation):
        return self.stop_flag.is_set() or generation != self.generation

    def _got(self, chunk, generation):
        with self.lock:
            if generation != self.generation:
                return
            self.received_end += len(chunk)
            self.ranges[-1][1] = self.received_end

    # Clock ------------------------------------------------------------------
    def _clock(self):
        while not self.stop_flag.is_set():
            time.sleep(0.02)
            now = time.monotonic()
            with self.lock:
                dt = now - self.last_tick
                self.last_tick = now
                buffered = self.received_end - self.playhead
                if self.state in ("starting", "seeking"):
                    if buffered >= START or self.received_end >= self.size:
                        if self.state == "starting":
                            self.first_play = now
                        else:
                            self.seeks[-1][1] = now
                        self.state = "playing"
                elif self.state == "playing":
                    self.playhead = min(self.playhead + self.bitrate * dt, self.size)
                    if self.playhead >= self.received_end and self.received_end < self.size:
                        self.playhead = self.received_end
                        self.state = "stalled"
                        self.stalls.append([now, None])
                elif self.state == "stalled":
                    if buffered >= RESUME or self.received_end >= self.size:
                        self.stalls[-1][1] = now
                        self.state = "playing"

    # Control ----------------------------------------------------------------
    def seek(self, target):
        with self.lock:
            if self.state == "stalled":
                self.stalls[-1][1] = time.monotonic()
            self.state = "seeking"
            self.playhead = float(target)
            self.seeks.append([time.monotonic(), None, target])
        self._connect(target)

    def stop(self):
        self.stop_flag.set()
        now = time.monotonic()
        with self.lock:
            if self.state == "stalled" and self.stalls and self.stalls[-1][1] is None:
                self.stalls[-1][1] = now
        self.stopped = now

    def needed_bytes(self):
        merged = []
        for start, end in sorted(tuple(r) for r in self.ranges if r[1] > r[0]):
            if merged and start <= merged[-1][1]:
                merged[-1][1] = max(merged[-1][1], end)
            else:
                merged.append([start, end])
        return sum(end - start for start, end in merged)

    def buffered(self):
        with self.lock:
            return self.received_end - self.playhead
