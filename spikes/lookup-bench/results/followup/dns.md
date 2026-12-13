
### memory

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| client and fixture after 1 host (KiB) | before | 209 | – | 209 | 3 | 209–209 |
| client and fixture after 1 host (KiB) | after | 209 | – | 209 | 3 | 209–209 |
| added by 250 hosts (KiB) | before | 44.4 | – | 44.5 | 3 | 44.3–44.5 |
| added by 250 hosts (KiB) | after | 44.4 | – | 44.4 | 3 | 44.3–44.4 |

### no delay

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| one lookup (ms) | before | 0.076 | 0.177 | 0.350 | 3750 | 0.076–0.077 |
| one lookup (ms) | after | 0.077 | 0.175 | 0.433 | 3750 | 0.076–0.078 |

### 30 ms answers

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| cold (ms) | before | 34.1 | 35.0 | 35.5 | 90 | 34.1–34.2 |
| cold (ms) | after | 34.0 | 35.1 | 37.2 | 90 | 33.5–34.3 |
| next host (ms) | before | 32.6 | 33.2 | 33.7 | 90 | 32.3–32.8 |
| next host (ms) | after | 32.4 | 33.3 | 38.1 | 90 | 32.2–32.6 |
| questions for 2 hosts | before | 4 | 4 | 4 | 90 | 4–4 |
| questions for 2 hosts | after | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | before | 2 | 2 | 2 | 90 | 2–2 |
| TLS connections | after | 2 | 2 | 2 | 90 | 2–2 |
| warm hit (us) | before | 0.543 | 0.721 | 8.96 | 4500 | 0.534–0.555 |
| warm hit (us) | after | 0.536 | 0.722 | 47.8 | 4500 | 0.532–0.538 |

### 30 ms answers + 60 ms connect

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| cold (ms) | before | 96.1 | 97.7 | 112 | 90 | 95.8–96.5 |
| cold (ms) | after | 96.2 | 97.1 | 97.6 | 90 | 96.0–96.4 |
| next host (ms) | before | 32.6 | 33.3 | 33.9 | 90 | 32.5–32.7 |
| next host (ms) | after | 32.6 | 33.0 | 33.6 | 90 | 32.5–32.6 |
| questions for 2 hosts | before | 4 | 4 | 4 | 90 | 4–4 |
| questions for 2 hosts | after | 4 | 4 | 4 | 90 | 4–4 |
| TLS connections | before | 2 | 2 | 2 | 90 | 2–2 |
| TLS connections | after | 2 | 2 | 2 | 90 | 2–2 |

### 10 callers for 1 host

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | before | 34.3 | 35.5 | 38.3 | 600 | 34.1–34.4 |
| each caller (ms) | after | 34.4 | 34.9 | 37.7 | 600 | 34.2–34.4 |
| all callers (ms) | before | 34.4 | 35.5 | 38.4 | 60 | 34.1–34.5 |
| all callers (ms) | after | 34.4 | 35.0 | 37.7 | 60 | 34.3–34.5 |
| questions | before | 2 | 2 | 2 | 60 | 2–2 |
| questions | after | 2 | 2 | 2 | 60 | 2–2 |
| TLS connections | before | 2 | 2 | 2 | 60 | 2–2 |
| TLS connections | after | 2 | 2 | 2 | 60 | 2–2 |

### 8 callers for 8 hosts

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | before | 35.9 | 37.8 | 40.3 | 480 | 35.7–36.1 |
| each caller (ms) | after | 36.2 | 38.0 | 49.0 | 480 | 36.2–36.3 |
| all callers (ms) | before | 36.8 | 38.7 | 40.3 | 60 | 36.5–37.0 |
| all callers (ms) | after | 37.1 | 38.8 | 49.0 | 60 | 37.0–37.1 |
| questions | before | 16 | 16 | 16 | 60 | 16–16 |
| questions | after | 16 | 16 | 16 | 60 | 16–16 |
| TLS connections | before | 16 | 16 | 16 | 60 | 16–16 |
| TLS connections | after | 16 | 16 | 16 | 60 | 16–16 |

### 32 callers for 32 hosts

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| each caller (ms) | before | 45.3 | 51.4 | 55.1 | 1920 | 42.2–46.7 |
| each caller (ms) | after | 46.6 | 51.0 | 53.2 | 1920 | 46.3–46.7 |
| all callers (ms) | before | 50.7 | 55.0 | 56.4 | 60 | 45.9–50.9 |
| all callers (ms) | after | 51.3 | 53.8 | 54.1 | 60 | 51.3–51.6 |
| questions | before | 64 | 64 | 64 | 60 | 64–64 |
| questions | after | 64 | 64 | 64 | 60 | 64–64 |
| TLS connections | before | 64 | 64 | 64 | 60 | 64–64 |
| TLS connections | after | 64 | 64 | 64 | 60 | 64–64 |

### caller gives up after 15 ms

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| next caller (ms) | before | 15.5 | 16.7 | 16.9 | 60 | 15.3–15.7 |
| next caller (ms) | after | 15.6 | 16.5 | 17.3 | 60 | 15.4–15.6 |
| questions | before | 2 | 2 | 2 | 60 | 2–2 |
| questions | after | 2 | 2 | 2 | 60 | 2–2 |

### AAAA has no records

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 34.0 | 34.5 | 35.0 | 30 | 33.4–34.2 |
| first host (ms) | after | 33.9 | 35.0 | 35.2 | 30 | 33.8–33.9 |
| questions | before | 2 | 2 | 2 | 30 | 2–2 |
| questions | after | 2 | 2 | 2 | 30 | 2–2 |
| system calls | before | 0 | 0 | 0 | 30 | 0–0 |
| system calls | after | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | before | 32.7 | 33.4 | 33.5 | 30 | 32.4–32.8 |
| second host (ms) | after | 32.7 | 33.0 | 33.2 | 30 | 32.3–32.7 |
| questions for the second host | before | 2 | 2 | 2 | 30 | 2–2 |
| questions for the second host | after | 2 | 2 | 2 | 30 | 2–2 |
| outcome V4 | before | 10 | – | 10 | 3 | 10–10 |
| outcome V4 | after | 10 | – | 10 | 3 | 10–10 |

### A has no records

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 33.8 | 35.0 | 35.1 | 30 | 33.7–33.8 |
| first host (ms) | after | 34.2 | 34.9 | 35.1 | 30 | 34.0–34.2 |
| questions | before | 2 | 2 | 2 | 30 | 2–2 |
| questions | after | 2 | 2 | 2 | 30 | 2–2 |
| system calls | before | 0 | 0 | 0 | 30 | 0–0 |
| system calls | after | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | before | 32.6 | 33.1 | 33.4 | 30 | 32.1–32.8 |
| second host (ms) | after | 32.7 | 33.1 | 33.4 | 30 | 32.0–32.9 |
| questions for the second host | before | 2 | 2 | 2 | 30 | 2–2 |
| questions for the second host | after | 2 | 2 | 2 | 30 | 2–2 |
| outcome V6 | before | 10 | – | 10 | 3 | 10–10 |
| outcome V6 | after | 10 | – | 10 | 3 | 10–10 |

### AAAA after 2.5 s

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 85.0 | – | 87.0 | 9 | 84.3–86.8 |
| first host (ms) | after | 86.0 | – | 87.7 | 9 | 85.8–86.1 |
| questions | before | 2 | – | 2 | 9 | 2–2 |
| questions | after | 2 | – | 2 | 9 | 2–2 |
| system calls | before | 0 | – | 0 | 9 | 0–0 |
| system calls | after | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | before | 84.9 | – | 86.1 | 9 | 84.7–85.4 |
| second host (ms) | after | 85.3 | – | 86.1 | 9 | 84.6–85.7 |
| questions for the second host | before | 2 | – | 2 | 9 | 2–2 |
| questions for the second host | after | 2 | – | 2 | 9 | 2–2 |
| outcome V4 | before | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | after | 3 | – | 3 | 3 | 3–3 |

### AAAA hangs

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 85.6 | – | 86.4 | 9 | 84.6–86.4 |
| first host (ms) | after | 86.2 | – | 87.4 | 9 | 85.7–86.3 |
| questions | before | 2 | – | 2 | 9 | 2–2 |
| questions | after | 2 | – | 2 | 9 | 2–2 |
| system calls | before | 0 | – | 0 | 9 | 0–0 |
| system calls | after | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | before | 84.8 | – | 86.0 | 9 | 84.4–85.3 |
| second host (ms) | after | 84.6 | – | 85.6 | 9 | 84.5–85.1 |
| questions for the second host | before | 2 | – | 2 | 9 | 2–2 |
| questions for the second host | after | 2 | – | 2 | 9 | 2–2 |
| outcome V4 | before | 3 | – | 3 | 3 | 3–3 |
| outcome V4 | after | 3 | – | 3 | 3 | 3–3 |

### A hangs

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 86.3 | – | 86.6 | 9 | 85.9–86.6 |
| first host (ms) | after | 86.3 | – | 87.5 | 9 | 85.7–86.7 |
| questions | before | 2 | – | 2 | 9 | 2–2 |
| questions | after | 2 | – | 2 | 9 | 2–2 |
| system calls | before | 0 | – | 0 | 9 | 0–0 |
| system calls | after | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | before | 85.6 | – | 86.1 | 9 | 85.1–85.9 |
| second host (ms) | after | 85.8 | – | 86.5 | 9 | 85.5–85.9 |
| questions for the second host | before | 2 | – | 2 | 9 | 2–2 |
| questions for the second host | after | 2 | – | 2 | 9 | 2–2 |
| outcome V6 | before | 3 | – | 3 | 3 | 3–3 |
| outcome V6 | after | 3 | – | 3 | 3 | 3–3 |

### first resolver hangs

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 1036 | – | 1037 | 9 | 1036–1037 |
| first host (ms) | after | 1036 | – | 1037 | 9 | 1036–1037 |
| questions | before | 4 | – | 4 | 9 | 4–4 |
| questions | after | 4 | – | 4 | 9 | 4–4 |
| system calls | before | 0 | – | 0 | 9 | 0–0 |
| system calls | after | 0 | – | 0 | 9 | 0–0 |
| second host (ms) | before | 1035 | – | 1036 | 9 | 1034–1035 |
| second host (ms) | after | 32.6 | – | 33.3 | 9 | 32.5–33.0 |
| questions for the second host | before | 4 | – | 4 | 9 | 4–4 |
| questions for the second host | after | 2 | – | 2 | 9 | 2–2 |
| outcome Both | before | 3 | – | 3 | 3 | 3–3 |
| outcome Both | after | 3 | – | 3 | 3 | 3–3 |

### first resolver refuses

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 34.5 | 34.9 | 35.0 | 30 | 34.2–34.6 |
| first host (ms) | after | 34.2 | 35.6 | 35.7 | 30 | 34.2–34.4 |
| questions | before | 2 | 2 | 2 | 30 | 2–2 |
| questions | after | 2 | 2 | 2 | 30 | 2–2 |
| system calls | before | 0 | 0 | 0 | 30 | 0–0 |
| system calls | after | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | before | 33.1 | 33.8 | 33.9 | 30 | 32.9–33.3 |
| second host (ms) | after | 32.6 | 33.1 | 33.3 | 30 | 32.5–32.7 |
| questions for the second host | before | 2 | 2 | 2 | 30 | 2–2 |
| questions for the second host | after | 2 | 2 | 2 | 30 | 2–2 |
| outcome Both | before | 10 | – | 10 | 3 | 10–10 |
| outcome Both | after | 10 | – | 10 | 3 | 10–10 |

### first resolver sends HTTP 500

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 35.7 | 36.4 | 36.5 | 30 | 35.3–35.9 |
| first host (ms) | after | 35.6 | 36.8 | 36.9 | 30 | 35.3–36.1 |
| questions | before | 4 | 4 | 4 | 30 | 4–4 |
| questions | after | 4 | 4 | 4 | 30 | 4–4 |
| system calls | before | 0 | 0 | 0 | 30 | 0–0 |
| system calls | after | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | before | 32.9 | 33.2 | 33.2 | 30 | 32.8–33.1 |
| second host (ms) | after | 32.9 | 33.3 | 33.8 | 30 | 32.3–32.9 |
| questions for the second host | before | 4 | 4 | 4 | 30 | 4–4 |
| questions for the second host | after | 2 | 2 | 2 | 30 | 2–2 |
| outcome Both | before | 10 | – | 10 | 3 | 10–10 |
| outcome Both | after | 10 | – | 10 | 3 | 10–10 |

### first resolver sends garbage

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 35.7 | 39.3 | 41.5 | 30 | 35.6–36.7 |
| first host (ms) | after | 35.5 | 36.4 | 36.5 | 30 | 35.0–35.6 |
| questions | before | 4 | 4 | 4 | 30 | 4–4 |
| questions | after | 4 | 4 | 4 | 30 | 4–4 |
| system calls | before | 0 | 0 | 0 | 30 | 0–0 |
| system calls | after | 0 | 0 | 0 | 30 | 0–0 |
| second host (ms) | before | 33.0 | 33.5 | 33.8 | 30 | 32.9–33.1 |
| second host (ms) | after | 32.7 | 33.3 | 33.3 | 30 | 32.3–32.8 |
| questions for the second host | before | 4 | 4 | 4 | 30 | 4–4 |
| questions for the second host | after | 2 | 2 | 2 | 30 | 2–2 |
| outcome Both | before | 10 | – | 10 | 3 | 10–10 |
| outcome Both | after | 10 | – | 10 | 3 | 10–10 |

### both resolvers refuse

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 0.345 | 0.554 | 0.663 | 30 | 0.316–0.422 |
| first host (ms) | after | 0.370 | 0.839 | 1.40 | 30 | 0.189–0.432 |
| questions | before | 0 | 0 | 0 | 30 | 0–0 |
| questions | after | 0 | 0 | 0 | 30 | 0–0 |
| system calls | before | 1 | 1 | 1 | 30 | 1–1 |
| system calls | after | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | before | 0.002 | 0.003 | 0.006 | 30 | 0.002–0.003 |
| second host (ms) | after | 0.002 | 0.004 | 0.005 | 30 | 0.001–0.003 |
| questions for the second host | before | 0 | 0 | 0 | 30 | 0–0 |
| questions for the second host | after | 0 | 0 | 0 | 30 | 0–0 |
| outcome System | before | 10 | – | 10 | 3 | 10–10 |
| outcome System | after | 10 | – | 10 | 3 | 10–10 |

### both resolvers hang

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 4002 | – | 4003 | 6 | 4001–4002 |
| first host (ms) | after | 4002 | – | 4003 | 6 | 4002–4002 |
| questions | before | 4 | – | 4 | 6 | 4–4 |
| questions | after | 4 | – | 4 | 6 | 4–4 |
| system calls | before | 1 | – | 1 | 6 | 1–1 |
| system calls | after | 1 | – | 1 | 6 | 1–1 |
| second host (ms) | before | 0.006 | – | 0.007 | 6 | 0.004–0.006 |
| second host (ms) | after | 0.005 | – | 0.008 | 6 | 0.002–0.005 |
| questions for the second host | before | 0 | – | 0 | 6 | 0–0 |
| questions for the second host | after | 0 | – | 0 | 6 | 0–0 |
| outcome System | before | 2 | – | 2 | 3 | 2–2 |
| outcome System | after | 2 | – | 2 | 3 | 2–2 |

### untrusted certificate

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 1.74 | 2.54 | 3.12 | 30 | 1.64–1.74 |
| first host (ms) | after | 1.35 | 2.31 | 3.78 | 30 | 0.884–1.64 |
| questions | before | 0 | 0 | 0 | 30 | 0–0 |
| questions | after | 0 | 0 | 0 | 30 | 0–0 |
| system calls | before | 1 | 1 | 1 | 30 | 1–1 |
| system calls | after | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | before | 0.003 | 0.004 | 0.004 | 30 | 0.002–0.003 |
| second host (ms) | after | 0.001 | 0.003 | 0.004 | 30 | 0.001–0.001 |
| questions for the second host | before | 0 | 0 | 0 | 30 | 0–0 |
| questions for the second host | after | 0 | 0 | 0 | 30 | 0–0 |
| outcome System | before | 10 | – | 10 | 3 | 10–10 |
| outcome System | after | 10 | – | 10 | 3 | 10–10 |

### NXDOMAIN

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 67.9 | 69.5 | 69.9 | 30 | 67.1–68.2 |
| first host (ms) | after | 67.8 | 70.3 | 72.1 | 30 | 67.5–68.0 |
| questions | before | 4 | 4 | 4 | 30 | 4–4 |
| questions | after | 4 | 4 | 4 | 30 | 4–4 |
| system calls | before | 1 | 1 | 1 | 30 | 1–1 |
| system calls | after | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | before | 64.9 | 65.9 | 69.5 | 30 | 64.8–65.0 |
| second host (ms) | after | 65.1 | 65.6 | 65.7 | 30 | 65.0–65.4 |
| questions for the second host | before | 4 | 4 | 4 | 30 | 4–4 |
| questions for the second host | after | 4 | 4 | 4 | 30 | 4–4 |
| outcome System | before | 10 | – | 10 | 3 | 10–10 |
| outcome System | after | 10 | – | 10 | 3 | 10–10 |

### sinkhole answer

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first host (ms) | before | 67.7 | 69.2 | 69.4 | 30 | 66.9–68.0 |
| first host (ms) | after | 68.4 | 69.8 | 70.6 | 30 | 68.1–68.6 |
| questions | before | 4 | 4 | 4 | 30 | 4–4 |
| questions | after | 4 | 4 | 4 | 30 | 4–4 |
| system calls | before | 1 | 1 | 1 | 30 | 1–1 |
| system calls | after | 1 | 1 | 1 | 30 | 1–1 |
| second host (ms) | before | 64.8 | 66.2 | 66.3 | 30 | 64.7–64.9 |
| second host (ms) | after | 65.3 | 66.5 | 66.5 | 30 | 65.0–65.3 |
| questions for the second host | before | 4 | 4 | 4 | 30 | 4–4 |
| questions for the second host | after | 4 | 4 | 4 | 30 | 4–4 |
| outcome System | before | 10 | – | 10 | 3 | 10–10 |
| outcome System | after | 10 | – | 10 | 3 | 10–10 |
