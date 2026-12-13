"""Latency probe: a 100-byte UDP packet every 50 ms, like a game's input stream, and its echo.

Args: echo_address ("self" for its own loopback echo, or host:port, e.g. the link proxy's echo).
Runs until stdin closes, then prints {"rtts_ms": [...], "sent": n}. Its own process, so the
player's threads in the orchestrator do not add to the numbers.
"""

import json
import socket
import struct
import sys
import threading
import time

target = sys.argv[1]
if target == "self":
    echo = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    echo.bind(("127.0.0.1", 0))

    def serve():
        while True:
            data, sender = echo.recvfrom(512)
            echo.sendto(data, sender)

    threading.Thread(target=serve, daemon=True).start()
    address = echo.getsockname()
else:
    host, port = target.rsplit(":", 1)
    address = (host, int(port))

sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.connect(address)
sent = {}
rtts = []
lock = threading.Lock()
stop = threading.Event()


def receive():
    sock.settimeout(0.2)
    while not stop.is_set():
        try:
            data = sock.recv(512)
        except socket.timeout:
            continue
        except OSError:
            return
        arrived = time.perf_counter()
        sequence = struct.unpack("<Q", data[:8])[0]
        with lock:
            when = sent.pop(sequence, None)
        if when is not None:
            rtts.append((arrived - when) * 1000)


def send():
    sequence = 0
    next_at = time.perf_counter()
    while not stop.is_set():
        with lock:
            sent[sequence] = time.perf_counter()
        sock.send(struct.pack("<Q", sequence) + bytes(92))
        sequence += 1
        next_at += 0.05
        time.sleep(max(0, next_at - time.perf_counter()))
    send.count = sequence


threading.Thread(target=receive, daemon=True).start()
sender = threading.Thread(target=send, daemon=True)
sender.start()
sys.stdin.read()
stop.set()
sender.join()
time.sleep(0.5)
print(json.dumps({"rtts_ms": rtts, "sent": send.count}), flush=True)
