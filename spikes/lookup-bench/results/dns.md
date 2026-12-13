
### memory

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| client and fixture after 1 host (KiB) | current | 209 | – | 209 | 3 | 209–209 |
| client and fixture after 1 host (KiB) | hickory-default | 74.3 | – | 74.3 | 3 | 73.6–74.3 |
| client and fixture after 1 host (KiB) | hickory-tuned | 36.5 | – | 36.5 | 3 | 35.6–36.5 |
| client and fixture after 1 host (KiB) | hickory+policy | 35.6 | – | 36.5 | 3 | 35.5–36.5 |
| client and fixture after 1 host (KiB) | hickory+policy serial | 35.6 | – | 35.9 | 3 | 35.4–35.9 |
| added by 250 hosts (KiB) | current | 44.4 | – | 44.5 | 3 | 44.3–44.5 |
| added by 250 hosts (KiB) | hickory-default | 516 | – | 516 | 3 | 516–516 |
| added by 250 hosts (KiB) | hickory-tuned | 519 | – | 520 | 3 | 519–520 |
| added by 250 hosts (KiB) | hickory+policy | 519 | – | 520 | 3 | 519–520 |
| added by 250 hosts (KiB) | hickory+policy serial | 519 | – | 520 | 3 | 518–520 |

### no delay

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| one lookup (ms) | current | 0.076 | 0.180 | 0.406 | 3750 | 0.075–0.077 |
| one lookup (ms) | hickory-default | 0.089 | 0.103 | 0.156 | 3750 | 0.088–0.090 |
| one lookup (ms) | hickory-tuned | 0.089 | 0.104 | 0.265 | 3750 | 0.088–0.090 |
| one lookup (ms) | hickory+policy | 0.088 | 0.102 | 0.151 | 3750 | 0.087–0.088 |
| one lookup (ms) | hickory+policy serial | 0.088 | 0.102 | 0.161 | 3750 | 0.087–0.088 |

### 30 ms answers

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| cold (ms) | current | 34.1 | 35.7 | 36.2 | 90 | 34.0–34.8 |
| cold (ms) | hickory-default | 34.6 | 35.8 | 37.0 | 90 | 34.6–35.5 |
| cold (ms) | hickory-tuned | 34.5 | 35.6 | 36.1 | 90 | 34.1–35.4 |
| cold (ms) | hickory+policy | 34.5 | 35.2 | 35.6 | 90 | 34.2–34.5 |
| cold (ms) | hickory+policy serial | 33.7 | 34.1 | 34.4 | 90 | 33.6–33.7 |
| next host (ms) | current | 32.7 | 33.9 | 34.1 | 90 | 32.6–33.0 |
| next host (ms) | hickory-default | 32.6 | 33.7 | 34.4 | 90 | 32.6–33.4 |
| next host (ms) | hickory-tuned | 32.6 | 33.6 | 33.9 | 90 | 32.5–33.5 |
| next host (ms) | hickory+policy | 32.6 | 33.6 | 34.0 | 90 | 32.4–32.6 |
| next host (ms) | hickory+policy serial | 32.6 | 33.0 | 33.5 | 90 | 32.5–32.6 |
| questions for 2 hosts | current | 4 | 4 | 4 | 90 | 4–4 |
| questions for 2 hosts | hickory-default | 8 | 8 | 8 | 90 | 8–8 |
| questions for 2 hosts | hickory-tuned | 8 | 8 | 8 | 90 | 8–8 |
| questions for 2 hosts | hickory+policy | 8 | 8 | 8 | 90 | 8–8 |
| questions for 2 hosts | hickory+policy serial | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | current | 2 | 2 | 2 | 90 | 2–2 |
| TLS connections | hickory-default | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | hickory-tuned | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | hickory+policy | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | hickory+policy serial | 2 | 2 | 2 | 90 | 2–2 |
| warm hit (us) | current | 0.547 | 0.719 | 2.81 | 4500 | 0.537–0.554 |
| warm hit (us) | hickory-default | 3.74 | 4.52 | 16.4 | 4500 | 3.67–3.78 |
| warm hit (us) | hickory-tuned | 3.88 | 4.71 | 12.7 | 4500 | 3.79–3.95 |
| warm hit (us) | hickory+policy | 3.83 | 4.62 | 11.3 | 4500 | 3.67–3.91 |
| warm hit (us) | hickory+policy serial | 3.83 | 4.63 | 18.3 | 4500 | 3.79–3.90 |

### 30 ms answers + 60 ms connect

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| cold (ms) | current | 96.3 | 97.3 | 97.7 | 90 | 96.1–96.4 |
| cold (ms) | hickory-default | 97.1 | 98.4 | 99.7 | 90 | 96.9–97.2 |
| cold (ms) | hickory-tuned | 97.1 | 99.4 | 106 | 90 | 97.0–97.2 |
| cold (ms) | hickory+policy | 97.5 | 98.6 | 101 | 90 | 97.2–97.6 |
| cold (ms) | hickory+policy serial | 96.5 | 97.3 | 97.9 | 90 | 96.2–96.6 |
| next host (ms) | current | 32.7 | 33.0 | 33.4 | 90 | 32.7–32.7 |
| next host (ms) | hickory-default | 32.7 | 33.2 | 33.7 | 90 | 32.7–32.9 |
| next host (ms) | hickory-tuned | 32.7 | 33.2 | 33.5 | 90 | 32.4–32.7 |
| next host (ms) | hickory+policy | 32.9 | 33.5 | 33.8 | 90 | 32.5–33.0 |
| next host (ms) | hickory+policy serial | 32.9 | 33.5 | 33.9 | 90 | 32.8–33.0 |
| questions for 2 hosts | current | 4 | 4 | 4 | 90 | 4–4 |
| questions for 2 hosts | hickory-default | 8 | 8 | 8 | 90 | 8–8 |
| questions for 2 hosts | hickory-tuned | 8 | 8 | 8 | 90 | 8–8 |
| questions for 2 hosts | hickory+policy | 8 | 8 | 8 | 90 | 8–8 |
| questions for 2 hosts | hickory+policy serial | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | current | 2 | 2 | 2 | 90 | 2–2 |
| TLS connections | hickory-default | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | hickory-tuned | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | hickory+policy | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | hickory+policy serial | 2 | 2 | 2 | 90 | 2–2 |

### 10 callers for 1 host

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | current | 34.3 | 34.8 | 35.1 | 600 | 34.0–34.4 |
| each caller (ms) | hickory-default | 34.0 | 35.0 | 35.5 | 600 | 33.9–34.2 |
| each caller (ms) | hickory-tuned | 33.9 | 35.4 | 37.1 | 600 | 33.7–34.2 |
| each caller (ms) | hickory+policy | 33.8 | 35.1 | 38.4 | 600 | 33.8–33.9 |
| each caller (ms) | hickory+policy serial | 33.9 | 34.6 | 35.1 | 600 | 33.9–34.0 |
| all callers (ms) | current | 34.4 | 34.8 | 35.2 | 60 | 34.1–34.5 |
| all callers (ms) | hickory-default | 34.5 | 35.3 | 35.6 | 60 | 34.2–34.6 |
| all callers (ms) | hickory-tuned | 34.3 | 36.0 | 37.2 | 60 | 34.1–34.4 |
| all callers (ms) | hickory+policy | 34.2 | 35.4 | 38.5 | 60 | 34.1–34.2 |
| all callers (ms) | hickory+policy serial | 34.3 | 34.8 | 35.2 | 60 | 34.2–34.3 |
| questions | current | 2 | 2 | 2 | 60 | 2–2 |
| questions | hickory-default | 4 | 4 | 4 | 60 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 60 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 60 | 4–4 |
| questions | hickory+policy serial | 2 | 2 | 2 | 60 | 2–2 |
| TLS connections | current | 2 | 2 | 2 | 60 | 2–2 |
| TLS connections | hickory-default | 4 | 4 | 4 | 60 | 4–4 |
| TLS connections | hickory-tuned | 4 | 4 | 4 | 60 | 4–4 |
| TLS connections | hickory+policy | 4 | 4 | 4 | 60 | 4–4 |
| TLS connections | hickory+policy serial | 2 | 2 | 2 | 60 | 2–2 |

### 8 callers for 8 hosts

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | current | 36.0 | 39.3 | 42.8 | 480 | 35.9–36.2 |
| each caller (ms) | hickory-default | 39.6 | 43.5 | 45.9 | 480 | 38.4–40.5 |
| each caller (ms) | hickory-tuned | 39.8 | 42.9 | 45.2 | 480 | 39.7–40.1 |
| each caller (ms) | hickory+policy | 39.9 | 43.3 | 45.3 | 480 | 39.6–40.1 |
| each caller (ms) | hickory+policy serial | 36.1 | 38.7 | 46.9 | 480 | 36.0–36.2 |
| all callers (ms) | current | 36.8 | 40.2 | 42.9 | 60 | 36.8–37.0 |
| all callers (ms) | hickory-default | 42.5 | 46.0 | 46.4 | 60 | 42.0–42.7 |
| all callers (ms) | hickory-tuned | 42.7 | 44.9 | 45.5 | 60 | 41.8–43.0 |
| all callers (ms) | hickory+policy | 42.1 | 44.6 | 47.0 | 60 | 41.8–42.3 |
| all callers (ms) | hickory+policy serial | 37.1 | 39.7 | 46.9 | 60 | 37.0–37.3 |
| questions | current | 16 | 16 | 16 | 60 | 16–16 |
| questions | hickory-default | 32 | 32 | 32 | 60 | 32–32 |
| questions | hickory-tuned | 32 | 32 | 32 | 60 | 32–32 |
| questions | hickory+policy | 32 | 32 | 32 | 60 | 32–32 |
| questions | hickory+policy serial | 16 | 16 | 16 | 60 | 16–16 |
| TLS connections | current | 16 | 16 | 16 | 60 | 16–16 |
| TLS connections | hickory-default | 32 | 32 | 32 | 60 | 32–32 |
| TLS connections | hickory-tuned | 32 | 32 | 32 | 60 | 32–32 |
| TLS connections | hickory+policy | 32 | 32 | 32 | 60 | 32–32 |
| TLS connections | hickory+policy serial | 16 | 16 | 16 | 60 | 16–16 |

### 32 callers for 32 hosts

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | current | 46.5 | 51.0 | 60.4 | 1920 | 46.3–46.7 |
| each caller (ms) | hickory-default | 56.7 | 64.2 | 70.4 | 1920 | 53.3–58.9 |
| each caller (ms) | hickory-tuned | 58.2 | 63.5 | 68.0 | 1920 | 57.8–59.4 |
| each caller (ms) | hickory+policy | 56.3 | 63.8 | 67.0 | 1920 | 55.8–57.3 |
| each caller (ms) | hickory+policy serial | 47.6 | 52.6 | 59.3 | 1920 | 46.9–48.1 |
| all callers (ms) | current | 51.2 | 53.5 | 61.2 | 60 | 50.9–51.4 |
| all callers (ms) | hickory-default | 65.0 | 67.2 | 73.3 | 60 | 63.5–65.8 |
| all callers (ms) | hickory-tuned | 65.3 | 67.7 | 69.4 | 60 | 64.9–65.6 |
| all callers (ms) | hickory+policy | 64.9 | 68.0 | 68.7 | 60 | 64.4–65.0 |
| all callers (ms) | hickory+policy serial | 52.8 | 55.4 | 60.1 | 60 | 52.3–53.4 |
| questions | current | 64 | 64 | 64 | 60 | 64–64 |
| questions | hickory-default | 128 | 128 | 128 | 60 | 128–128 |
| questions | hickory-tuned | 128 | 128 | 128 | 60 | 128–128 |
| questions | hickory+policy | 128 | 128 | 128 | 60 | 128–128 |
| questions | hickory+policy serial | 64 | 64 | 64 | 60 | 64–64 |
| TLS connections | current | 64 | 64 | 64 | 60 | 64–64 |
| TLS connections | hickory-default | 128 | 128 | 128 | 60 | 128–128 |
| TLS connections | hickory-tuned | 128 | 128 | 128 | 60 | 128–128 |
| TLS connections | hickory+policy | 128 | 128 | 128 | 60 | 128–128 |
| TLS connections | hickory+policy serial | 64 | 64 | 64 | 60 | 64–64 |

### caller gives up after 15 ms

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| next caller (ms) | current | 15.5 | 16.5 | 17.4 | 60 | 15.4–15.5 |
| next caller (ms) | hickory-default | 32.7 | 33.1 | 33.8 | 60 | 32.5–32.9 |
| next caller (ms) | hickory-tuned | 32.9 | 33.1 | 33.6 | 60 | 32.8–33.0 |
| next caller (ms) | hickory+policy | 32.8 | 33.2 | 34.0 | 60 | 32.7–32.8 |
| next caller (ms) | hickory+policy serial | 32.6 | 33.2 | 34.0 | 60 | 32.4–33.0 |
| questions | current | 2 | 2 | 2 | 60 | 2–2 |
| questions | hickory-default | 4 | 4 | 4 | 60 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 60 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 60 | 4–4 |
| questions | hickory+policy serial | 4 | 4 | 4 | 60 | 4–4 |

### AAAA has no records

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 34.0 | 34.9 | 35.0 | 30 | 33.7–34.3 |
| first host (ms) | hickory-default | 35.2 | 36.0 | 45.2 | 30 | 34.8–35.3 |
| first host (ms) | hickory-tuned | 35.0 | 37.1 | 37.2 | 30 | 34.9–35.5 |
| first host (ms) | hickory+policy | 35.4 | 36.7 | 36.8 | 30 | 35.1–36.2 |
| first host (ms) | hickory+policy serial | 34.2 | 36.3 | 37.7 | 30 | 33.9–34.9 |
| questions | current | 2 | 2 | 2 | 30 | 2–2 |
| questions | hickory-default | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy serial | 2 | 2 | 2 | 30 | 2–2 |
| system calls | current | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy serial | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | current | 32.6 | 33.0 | 33.1 | 30 | 32.5–32.7 |
| second host (ms) | hickory-default | 32.8 | 33.3 | 33.5 | 30 | 32.2–33.1 |
| second host (ms) | hickory-tuned | 32.8 | 34.0 | 34.6 | 30 | 32.6–33.1 |
| second host (ms) | hickory+policy | 33.0 | 34.1 | 34.4 | 30 | 32.8–33.8 |
| second host (ms) | hickory+policy serial | 32.8 | 34.0 | 34.1 | 30 | 32.7–33.0 |
| outcome V4 | current | 10 | – | 10 | 3 | 10–10 |
| outcome V4 | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome V4 | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome V4 | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome V4 | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### A has no records

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 34.3 | 35.5 | 35.6 | 30 | 34.2–35.0 |
| first host (ms) | hickory-default | 35.4 | 36.8 | 40.4 | 30 | 35.0–36.1 |
| first host (ms) | hickory-tuned | 35.2 | 35.9 | 36.2 | 30 | 35.2–35.6 |
| first host (ms) | hickory+policy | 35.0 | 36.3 | 37.6 | 30 | 34.6–35.6 |
| first host (ms) | hickory+policy serial | 34.6 | 35.3 | 36.7 | 30 | 34.2–34.7 |
| questions | current | 2 | 2 | 2 | 30 | 2–2 |
| questions | hickory-default | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy serial | 2 | 2 | 2 | 30 | 2–2 |
| system calls | current | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy serial | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | current | 32.7 | 33.9 | 33.9 | 30 | 32.7–33.8 |
| second host (ms) | hickory-default | 33.0 | 34.1 | 34.5 | 30 | 32.6–33.8 |
| second host (ms) | hickory-tuned | 32.8 | 33.6 | 33.7 | 30 | 32.7–33.2 |
| second host (ms) | hickory+policy | 32.8 | 33.6 | 33.7 | 30 | 32.6–33.0 |
| second host (ms) | hickory+policy serial | 32.7 | 33.7 | 33.8 | 30 | 32.3–33.1 |
| outcome V6 | current | 10 | – | 10 | 3 | 10–10 |
| outcome V6 | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome V6 | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome V6 | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome V6 | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### AAAA after 2.5 s

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 86.5 | – | 88.6 | 9 | 86.3–88.0 |
| first host (ms) | hickory-default | 2505 | – | 2511 | 9 | 2505–2507 |
| first host (ms) | hickory-tuned | 2506 | – | 2507 | 9 | 2506–2507 |
| first host (ms) | hickory+policy | 87.2 | – | 89.3 | 9 | 86.5–87.9 |
| first host (ms) | hickory+policy serial | 86.5 | – | 88.5 | 9 | 86.5–86.6 |
| questions | current | 2 | – | 2 | 9 | 2–2 |
| questions | hickory-default | 4 | – | 4 | 9 | 4–4 |
| questions | hickory-tuned | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy serial | 2 | – | 2 | 9 | 2–2 |
| system calls | current | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-default | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-tuned | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy serial | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | current | 85.5 | – | 86.8 | 9 | 84.9–86.7 |
| second host (ms) | hickory-default | 2503 | – | 2504 | 9 | 2502–2504 |
| second host (ms) | hickory-tuned | 2503 | – | 2504 | 9 | 2503–2503 |
| second host (ms) | hickory+policy | 85.2 | – | 87.0 | 9 | 84.4–86.0 |
| second host (ms) | hickory+policy serial | 85.0 | – | 86.0 | 9 | 84.8–85.6 |
| outcome V4 | current | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | hickory+policy | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | hickory+policy serial | 3 | – | 3 | 3 | 3–3 |
| outcome Both | hickory-default | 3 | – | 3 | 3 | 3–3 |
| outcome Both | hickory-tuned | 3 | – | 3 | 3 | 3–3 |

### AAAA hangs

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 86.0 | – | 87.7 | 9 | 85.9–87.4 |
| first host (ms) | hickory-default | 15002 | – | 15003 | 9 | 15002–15003 |
| first host (ms) | hickory-tuned | 3004 | – | 3006 | 9 | 3004–3005 |
| first host (ms) | hickory+policy | 87.4 | – | 89.7 | 9 | 87.0–88.4 |
| first host (ms) | hickory+policy serial | 85.9 | – | 88.3 | 9 | 85.2–87.8 |
| questions | current | 2 | – | 2 | 9 | 2–2 |
| questions | hickory-default | 8 | – | 8 | 9 | 8–8 |
| questions | hickory-tuned | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy serial | 2 | – | 2 | 9 | 2–2 |
| system calls | current | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-default | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-tuned | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy serial | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | current | 84.8 | – | 85.2 | 9 | 84.3–85.0 |
| second host (ms) | hickory-default | 15002 | – | 15004 | 9 | 15002–15004 |
| second host (ms) | hickory-tuned | 3005 | – | 3007 | 9 | 3004–3006 |
| second host (ms) | hickory+policy | 85.2 | – | 86.3 | 9 | 85.2–85.5 |
| second host (ms) | hickory+policy serial | 85.2 | – | 87.2 | 9 | 84.5–86.2 |
| outcome V4 | current | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | hickory-tuned | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | hickory+policy | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | hickory+policy serial | 3 | – | 3 | 3 | 3–3 |
| outcome Deadline | hickory-default | 3 | – | 3 | 3 | 3–3 |

### A hangs

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 86.6 | – | 88.5 | 9 | 85.8–88.0 |
| first host (ms) | hickory-default | 15002 | – | 15003 | 9 | 15002–15003 |
| first host (ms) | hickory-tuned | 3005 | – | 3006 | 9 | 3004–3006 |
| first host (ms) | hickory+policy | 87.3 | – | 90.4 | 9 | 87.1–88.5 |
| first host (ms) | hickory+policy serial | 86.6 | – | 89.1 | 9 | 86.2–87.0 |
| questions | current | 2 | – | 2 | 9 | 2–2 |
| questions | hickory-default | 8 | – | 8 | 9 | 8–8 |
| questions | hickory-tuned | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy serial | 2 | – | 2 | 9 | 2–2 |
| system calls | current | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-default | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-tuned | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy serial | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | current | 85.0 | – | 87.9 | 9 | 84.7–86.0 |
| second host (ms) | hickory-default | 15002 | – | 15004 | 9 | 15002–15003 |
| second host (ms) | hickory-tuned | 3005 | – | 3006 | 9 | 3004–3005 |
| second host (ms) | hickory+policy | 85.3 | – | 86.7 | 9 | 85.1–86.1 |
| second host (ms) | hickory+policy serial | 84.9 | – | 87.2 | 9 | 84.2–86.5 |
| outcome V6 | current | 3 | – | 3 | 3 | 3–3 |
| outcome V6 | hickory-tuned | 3 | – | 3 | 3 | 3–3 |
| outcome V6 | hickory+policy | 3 | – | 3 | 3 | 3–3 |
| outcome V6 | hickory+policy serial | 3 | – | 3 | 3 | 3–3 |
| outcome Deadline | hickory-default | 3 | – | 3 | 3 | 3–3 |

### first resolver hangs

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 1036 | – | 1039 | 9 | 1035–1039 |
| first host (ms) | hickory-default | 35.6 | – | 36.4 | 9 | 35.2–36.4 |
| first host (ms) | hickory-tuned | 34.6 | – | 36.3 | 9 | 33.7–35.3 |
| first host (ms) | hickory+policy | 35.5 | – | 36.5 | 9 | 35.3–35.6 |
| first host (ms) | hickory+policy serial | 3003 | – | 3004 | 9 | 3003–3004 |
| questions | current | 4 | – | 4 | 9 | 4–4 |
| questions | hickory-default | 4 | – | 4 | 9 | 4–4 |
| questions | hickory-tuned | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy | 4 | – | 4 | 9 | 4–4 |
| questions | hickory+policy serial | 2 | – | 2 | 9 | 2–2 |
| system calls | current | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-default | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory-tuned | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy | 0 | – | 0 | 9 | 0–0 |
| system calls | hickory+policy serial | 1 | – | 1 | 9 | 1–1 |
| second host (ms) | current | 1035 | – | 1036 | 9 | 1034–1035 |
| second host (ms) | hickory-default | 33.0 | – | 33.9 | 9 | 32.9–33.8 |
| second host (ms) | hickory-tuned | 33.0 | – | 33.9 | 9 | 32.7–33.8 |
| second host (ms) | hickory+policy | 33.1 | – | 33.9 | 9 | 33.1–33.4 |
| second host (ms) | hickory+policy serial | 3004 | – | 3005 | 9 | 3003–3004 |
| outcome Both | current | 3 | – | 3 | 3 | 3–3 |
| outcome Both | hickory-default | 3 | – | 3 | 3 | 3–3 |
| outcome Both | hickory-tuned | 3 | – | 3 | 3 | 3–3 |
| outcome Both | hickory+policy | 3 | – | 3 | 3 | 3–3 |
| outcome System | hickory+policy serial | 3 | – | 3 | 3 | 3–3 |

### first resolver refuses

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 34.5 | 35.8 | 36.2 | 30 | 33.3–35.0 |
| first host (ms) | hickory-default | 34.6 | 35.7 | 35.8 | 30 | 34.2–34.9 |
| first host (ms) | hickory-tuned | 34.4 | 35.6 | 37.2 | 30 | 34.1–34.5 |
| first host (ms) | hickory+policy | 34.6 | 35.4 | 35.6 | 30 | 34.5–35.2 |
| first host (ms) | hickory+policy serial | 34.4 | 36.1 | 37.9 | 30 | 33.9–34.8 |
| questions | current | 2 | 2 | 2 | 30 | 2–2 |
| questions | hickory-default | 2 | 2 | 2 | 30 | 2–2 |
| questions | hickory-tuned | 2 | 2 | 2 | 30 | 2–2 |
| questions | hickory+policy | 2 | 2 | 2 | 30 | 2–2 |
| questions | hickory+policy serial | 2 | 2 | 2 | 30 | 2–2 |
| system calls | current | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy serial | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | current | 33.1 | 34.4 | 34.7 | 30 | 32.7–34.3 |
| second host (ms) | hickory-default | 33.1 | 34.1 | 34.1 | 30 | 32.3–33.4 |
| second host (ms) | hickory-tuned | 33.1 | 34.8 | 35.6 | 30 | 33.0–33.1 |
| second host (ms) | hickory+policy | 33.3 | 34.5 | 34.7 | 30 | 32.9–34.0 |
| second host (ms) | hickory+policy serial | 33.1 | 34.2 | 34.4 | 30 | 32.5–33.2 |
| outcome Both | current | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### first resolver sends HTTP 500

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 35.1 | 37.3 | 37.5 | 30 | 34.1–35.6 |
| first host (ms) | hickory-default | 35.2 | 36.6 | 37.6 | 30 | 34.9–36.0 |
| first host (ms) | hickory-tuned | 34.9 | 36.4 | 36.6 | 30 | 34.8–35.2 |
| first host (ms) | hickory+policy | 35.1 | 36.6 | 37.0 | 30 | 34.9–35.2 |
| first host (ms) | hickory+policy serial | 35.5 | 37.5 | 37.7 | 30 | 35.3–36.6 |
| questions | current | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-default | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy serial | 4 | 4 | 4 | 30 | 4–4 |
| system calls | current | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy serial | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | current | 32.9 | 34.0 | 34.3 | 30 | 32.7–33.8 |
| second host (ms) | hickory-default | 32.9 | 34.0 | 34.5 | 30 | 32.7–32.9 |
| second host (ms) | hickory-tuned | 32.8 | 34.3 | 34.4 | 30 | 32.5–33.8 |
| second host (ms) | hickory+policy | 33.3 | 34.2 | 34.4 | 30 | 32.8–33.7 |
| second host (ms) | hickory+policy serial | 34.6 | 37.2 | 41.6 | 30 | 34.4–35.5 |
| outcome Both | current | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome Both | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### first resolver sends garbage

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 35.3 | 37.6 | 39.5 | 30 | 34.9–36.3 |
| first host (ms) | hickory-default | 3.31 | 5.17 | 5.50 | 30 | 2.53–3.72 |
| first host (ms) | hickory-tuned | 1.01 | 1.10 | 1.11 | 30 | 0.988–1.01 |
| first host (ms) | hickory+policy | 0.930 | 0.980 | 1.07 | 30 | 0.928–0.943 |
| first host (ms) | hickory+policy serial | 0.614 | 0.665 | 0.666 | 30 | 0.606–0.630 |
| questions | current | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-default | 12 | 12 | 12 | 30 | 12–12 |
| questions | hickory-tuned | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy serial | 2 | 2 | 2 | 30 | 2–2 |
| system calls | current | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-default | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-tuned | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy serial | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | current | 32.9 | 34.2 | 34.6 | 30 | 32.7–33.8 |
| second host (ms) | hickory-default | 2.29 | 3.59 | 4.03 | 30 | 1.55–2.29 |
| second host (ms) | hickory-tuned | 0.421 | 0.459 | 0.459 | 30 | 0.411–0.430 |
| second host (ms) | hickory+policy | 0.391 | 0.620 | 0.692 | 30 | 0.387–0.406 |
| second host (ms) | hickory+policy serial | 0.426 | 0.472 | 0.472 | 30 | 0.420–0.436 |
| outcome Both | current | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### both resolvers refuse

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 0.156 | 0.200 | 0.221 | 30 | 0.152–0.156 |
| first host (ms) | hickory-default | 0.278 | 0.296 | 0.345 | 30 | 0.273–0.278 |
| first host (ms) | hickory-tuned | 0.097 | 0.104 | 0.105 | 30 | 0.095–0.097 |
| first host (ms) | hickory+policy | 0.098 | 0.107 | 0.110 | 30 | 0.098–0.099 |
| first host (ms) | hickory+policy serial | 0.107 | 0.118 | 0.131 | 30 | 0.106–0.108 |
| questions | current | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory+policy | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory+policy serial | 0 | 0 | 0 | 30 | 0–0 |
| system calls | current | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-default | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-tuned | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy serial | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | current | 0.000 | 0.001 | 0.001 | 30 | 0.000–0.001 |
| second host (ms) | hickory-default | 0.277 | 0.288 | 0.290 | 30 | 0.267–0.280 |
| second host (ms) | hickory-tuned | 0.096 | 0.104 | 0.120 | 30 | 0.095–0.096 |
| second host (ms) | hickory+policy | 0.098 | 0.109 | 0.176 | 30 | 0.094–0.098 |
| second host (ms) | hickory+policy serial | 0.105 | 0.117 | 0.122 | 30 | 0.103–0.106 |
| outcome System | current | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### both resolvers hang

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 4001 | – | 4003 | 6 | 4001–4001 |
| first host (ms) | hickory-default | 15002 | – | 15003 | 6 | 15002–15002 |
| first host (ms) | hickory-tuned | 3005 | – | 3006 | 6 | 3004–3005 |
| first host (ms) | hickory+policy | 3005 | – | 3005 | 6 | 3004–3005 |
| first host (ms) | hickory+policy serial | 3004 | – | 3005 | 6 | 3003–3004 |
| questions | current | 4 | – | 4 | 6 | 4–4 |
| questions | hickory-default | 12 | – | 12 | 6 | 12–12 |
| questions | hickory-tuned | 4 | – | 4 | 6 | 4–4 |
| questions | hickory+policy | 4 | – | 4 | 6 | 4–4 |
| questions | hickory+policy serial | 2 | – | 2 | 6 | 2–2 |
| system calls | current | 1 | – | 1 | 6 | 1–1 |
| system calls | hickory-default | 0 | – | 0 | 6 | 0–0 |
| system calls | hickory-tuned | 1 | – | 1 | 6 | 1–1 |
| system calls | hickory+policy | 1 | – | 1 | 6 | 1–1 |
| system calls | hickory+policy serial | 1 | – | 1 | 6 | 1–1 |
| second host (ms) | current | 0.006 | – | 0.010 | 6 | 0.005–0.006 |
| second host (ms) | hickory-default | 15002 | – | 15002 | 6 | 15001–15002 |
| second host (ms) | hickory-tuned | 3004 | – | 3005 | 6 | 3004–3004 |
| second host (ms) | hickory+policy | 3004 | – | 3005 | 6 | 3003–3004 |
| second host (ms) | hickory+policy serial | 3003 | – | 3003 | 6 | 3002–3003 |
| outcome System | current | 2 | – | 2 | 3 | 2–2 |
| outcome System | hickory-tuned | 2 | – | 2 | 3 | 2–2 |
| outcome System | hickory+policy | 2 | – | 2 | 3 | 2–2 |
| outcome System | hickory+policy serial | 2 | – | 2 | 3 | 2–2 |
| outcome Deadline | hickory-default | 2 | – | 2 | 3 | 2–2 |

### untrusted certificate

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 1.76 | 5.62 | 8.63 | 30 | 1.56–1.81 |
| first host (ms) | hickory-default | 1.90 | 2.86 | 2.88 | 30 | 1.87–1.90 |
| first host (ms) | hickory-tuned | 0.461 | 0.496 | 0.497 | 30 | 0.452–0.466 |
| first host (ms) | hickory+policy | 0.430 | 0.457 | 0.462 | 30 | 0.424–0.438 |
| first host (ms) | hickory+policy serial | 0.646 | 0.679 | 0.715 | 30 | 0.625–0.660 |
| questions | current | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory+policy | 0 | 0 | 0 | 30 | 0–0 |
| questions | hickory+policy serial | 0 | 0 | 0 | 30 | 0–0 |
| system calls | current | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-default | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-tuned | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy serial | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | current | 0.002 | 0.006 | 0.008 | 30 | 0.002–0.003 |
| second host (ms) | hickory-default | 1.89 | 2.62 | 2.62 | 30 | 1.76–1.89 |
| second host (ms) | hickory-tuned | 0.457 | 0.501 | 0.503 | 30 | 0.454–0.460 |
| second host (ms) | hickory+policy | 0.423 | 0.445 | 0.452 | 30 | 0.417–0.437 |
| second host (ms) | hickory+policy serial | 0.643 | 0.693 | 0.697 | 30 | 0.630–0.648 |
| outcome System | current | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### NXDOMAIN

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 67.2 | 69.0 | 69.0 | 30 | 66.5–67.2 |
| first host (ms) | hickory-default | 34.9 | 36.3 | 36.5 | 30 | 34.4–35.3 |
| first host (ms) | hickory-tuned | 35.2 | 36.7 | 37.0 | 30 | 34.9–35.5 |
| first host (ms) | hickory+policy | 35.0 | 36.0 | 36.2 | 30 | 33.9–35.2 |
| first host (ms) | hickory+policy serial | 34.2 | 34.6 | 34.8 | 30 | 34.1–34.4 |
| questions | current | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-default | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy serial | 2 | 2 | 2 | 30 | 2–2 |
| system calls | current | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-default | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-tuned | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy serial | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | current | 64.6 | 65.6 | 65.9 | 30 | 64.5–65.2 |
| second host (ms) | hickory-default | 32.7 | 33.2 | 33.5 | 30 | 32.4–32.9 |
| second host (ms) | hickory-tuned | 32.8 | 33.7 | 34.4 | 30 | 32.2–33.0 |
| second host (ms) | hickory+policy | 32.7 | 33.1 | 33.2 | 30 | 32.4–33.0 |
| second host (ms) | hickory+policy serial | 32.9 | 33.1 | 33.8 | 30 | 32.7–33.0 |
| outcome System | current | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |

### sinkhole answer

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | current | 68.3 | 69.5 | 70.1 | 30 | 68.0–68.5 |
| first host (ms) | hickory-default | 35.2 | 35.9 | 36.0 | 30 | 35.1–35.2 |
| first host (ms) | hickory-tuned | 35.3 | 35.9 | 36.0 | 30 | 34.7–35.4 |
| first host (ms) | hickory+policy | 35.2 | 36.3 | 36.8 | 30 | 35.1–35.5 |
| first host (ms) | hickory+policy serial | 34.2 | 35.0 | 35.1 | 30 | 33.8–34.6 |
| questions | current | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-default | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory-tuned | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy | 4 | 4 | 4 | 30 | 4–4 |
| questions | hickory+policy serial | 2 | 2 | 2 | 30 | 2–2 |
| system calls | current | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory-default | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory-tuned | 0 | 0 | 0 | 30 | 0–0 |
| system calls | hickory+policy | 1 | 1 | 1 | 30 | 1–1 |
| system calls | hickory+policy serial | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | current | 65.2 | 66.0 | 66.3 | 30 | 64.9–65.2 |
| second host (ms) | hickory-default | 33.0 | 33.3 | 33.8 | 30 | 32.7–33.0 |
| second host (ms) | hickory-tuned | 32.8 | 33.1 | 33.2 | 30 | 32.5–32.8 |
| second host (ms) | hickory+policy | 32.7 | 33.2 | 33.3 | 30 | 32.6–32.8 |
| second host (ms) | hickory+policy serial | 32.8 | 33.1 | 33.3 | 30 | 32.1–33.0 |
| outcome System | current | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy | 10 | – | 10 | 3 | 10–10 |
| outcome System | hickory+policy serial | 10 | – | 10 | 3 | 10–10 |
| outcome Sinkhole | hickory-default | 10 | – | 10 | 3 | 10–10 |
| outcome Sinkhole | hickory-tuned | 10 | – | 10 | 3 | 10–10 |
