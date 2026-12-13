#!/bin/sh
# The full benchmark, as run for the README. About 95 minutes.
set -e
cd "$(dirname "$0")/.."
PY=/opt/homebrew/opt/python@3.15/bin/python3.15
$PY bench/run.py --baseline --repeats 3 ${RESUME:+--resume}
$PY bench/run.py --repeats 1 --scenarios a,b --engines libtorrent-untuned,libtorrent-deadline
$PY bench/run.py --repeats 1 --scenarios a --engines python-http-only
