
### memory

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| client and fixture after 1 host (KiB) | current over HTTP/2 | 167 | – | 167 | 3 | 167–167 |
| added by 250 hosts (KiB) | current over HTTP/2 | 55.9 | – | 55.9 | 3 | 55.8–55.9 |

### no delay

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| one lookup (ms) | current over HTTP/2 | 0.084 | 0.191 | 0.905 | 3750 | 0.084–0.085 |

### 30 ms answers

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| cold (ms) | current over HTTP/2 | 33.8 | 34.6 | 35.2 | 90 | 33.2–34.0 |
| next host (ms) | current over HTTP/2 | 32.6 | 33.0 | 33.2 | 90 | 32.3–32.7 |
| questions for 2 hosts | current over HTTP/2 | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | current over HTTP/2 | 2 | 2 | 2 | 90 | 2–2 |
| warm hit (us) | current over HTTP/2 | 0.532 | 0.653 | 6.91 | 4500 | 0.530–0.536 |

### 30 ms answers + 60 ms connect

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| cold (ms) | current over HTTP/2 | 96.1 | 97.3 | 98.9 | 90 | 95.8–96.5 |
| next host (ms) | current over HTTP/2 | 32.8 | 33.2 | 35.9 | 90 | 32.7–32.8 |
| questions for 2 hosts | current over HTTP/2 | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | current over HTTP/2 | 2 | 2 | 2 | 90 | 2–2 |

### 10 callers for 1 host

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | current over HTTP/2 | 33.9 | 34.8 | 35.0 | 600 | 33.8–34.0 |
| all callers (ms) | current over HTTP/2 | 34.0 | 34.8 | 35.1 | 60 | 33.8–34.0 |
| questions | current over HTTP/2 | 2 | 2 | 2 | 60 | 2–2 |
| TLS connections | current over HTTP/2 | 2 | 2 | 2 | 60 | 2–2 |

### 8 callers for 8 hosts

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | current over HTTP/2 | 35.4 | 37.2 | 38.0 | 480 | 35.0–35.7 |
| all callers (ms) | current over HTTP/2 | 35.9 | 37.7 | 38.0 | 60 | 35.8–36.4 |
| questions | current over HTTP/2 | 16 | 16 | 16 | 60 | 16–16 |
| TLS connections | current over HTTP/2 | 16 | 16 | 16 | 60 | 16–16 |

### 32 callers for 32 hosts

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | current over HTTP/2 | 44.5 | 50.7 | 54.6 | 1920 | 43.9–45.1 |
| all callers (ms) | current over HTTP/2 | 47.3 | 53.5 | 55.8 | 60 | 46.0–47.9 |
| questions | current over HTTP/2 | 64 | 64 | 64 | 60 | 64–64 |
| TLS connections | current over HTTP/2 | 64 | 64 | 64 | 60 | 64–64 |

### caller gives up after 15 ms

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| next caller (ms) | current over HTTP/2 | 15.6 | 16.7 | 17.2 | 60 | 15.5–15.7 |
| questions | current over HTTP/2 | 2 | 2 | 2 | 60 | 2–2 |
