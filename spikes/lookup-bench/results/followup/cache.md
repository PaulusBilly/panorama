
### 10 plays for 1 film

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first rows; joined at start (ms) | before | 25.7 | 27.3 | 27.5 | 300 | 25.2–25.9 |
| first rows; joined at start (ms) | after | 24.2 | 26.3 | 26.4 | 300 | 22.9–25.0 |
| all rows; joined at start (ms) | before | 206 | 209 | 210 | 300 | 205–206 |
| all rows; joined at start (ms) | after | 204 | 207 | 207 | 300 | 204–204 |
| first rows; joined at 100 ms (ms) | before | 0.141 | 0.277 | 0.563 | 300 | 0.137–0.142 |
| first rows; joined at 100 ms (ms) | after | 0.001 | 0.017 | 0.070 | 300 | 0.001–0.001 |
| all rows; joined at 100 ms (ms) | before | 103 | 107 | 108 | 300 | 102–103 |
| all rows; joined at 100 ms (ms) | after | 102 | 106 | 107 | 300 | 101–102 |
| lookups started | before | 1 | 1 | 1 | 60 | 1–1 |
| lookups started | after | 1 | 1 | 1 | 60 | 1–1 |
| allocated (MiB) | before | 11.3 | 11.3 | 11.3 | 60 | 11.3–11.3 |
| allocated (MiB) | after | 1.19 | 1.19 | 1.19 | 60 | 1.19–1.19 |

### first play leaves at 30 ms; 2 stay

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| lookups started | before | 1 | – | 1 | 3 | 1–1 |
| lookups started | after | 1 | – | 1 | 3 | 1–1 |
| all rows for the rest (ms) | before | 191 | – | 193 | 3 | 191–193 |
| all rows for the rest (ms) | after | 188 | – | 191 | 3 | 188–191 |

### account changes at 30 ms

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| waiting play ends with the old account's rows | before | 0 | – | 0 | 3 | 0–0 |
| waiting play ends with the old account's rows | after | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | before | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | after | 0 | – | 0 | 3 | 0–0 |

### failing lookup; 2 x 10 plays

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| lookups started | before | 1 | – | 1 | 3 | 1–1 |
| lookups started | after | 1 | – | 1 | 3 | 1–1 |

### memory

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| empty (KiB) | before | 0.016 | – | 0.016 | 3 | 0.016–0.016 |
| empty (KiB) | after | 0.016 | – | 0.016 | 3 | 0.016–0.016 |
| 24 full lookups (KiB) | before | 10519 | – | 10519 | 3 | 10519–10519 |
| 24 full lookups (KiB) | after | 10519 | – | 10519 | 3 | 10519–10519 |

### page opens a kept film

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | before | 0.164 | 0.317 | 0.521 | 600 | 0.116–0.186 |
| time (us) | after | 0.163 | 0.312 | 0.373 | 600 | 0.125–0.189 |
| allocated (KiB) | before | 0.010 | 0.010 | 0.010 | 600 | 0.010–0.010 |
| allocated (KiB) | after | 0.010 | 0.010 | 0.010 | 600 | 0.010–0.010 |

### play opens a kept film

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | before | 63.0 | 75.8 | 84.0 | 600 | 61.8–63.8 |
| time (us) | after | 0.344 | 0.377 | 0.854 | 600 | 0.312–0.352 |
| allocated (KiB) | before | 438 | 438 | 438 | 600 | 438–438 |
| allocated (KiB) | after | 0.224 | 0.224 | 0.225 | 600 | 0.224–0.224 |

### film not kept

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | before | 0.033 | 0.036 | 0.052 | 600 | 0.033–0.033 |
| time (us) | after | 0.037 | 0.040 | 0.086 | 600 | 0.031–0.037 |
| allocated (KiB) | before | 0.006 | 0.006 | 0.006 | 600 | 0.006–0.006 |
| allocated (KiB) | after | 0.006 | 0.006 | 0.006 | 600 | 0.006–0.006 |

### store one; evict one

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | before | 20.2 | 26.7 | 49.8 | 300 | 20.0–20.3 |
| time (us) | after | 21.4 | 29.1 | 61.8 | 300 | 20.0–22.3 |
| allocated (KiB) | before | 0.090 | 0.090 | 1.40 | 300 | 0.090–0.090 |
| allocated (KiB) | after | 0.051 | 0.051 | 1.36 | 300 | 0.051–0.051 |

### one answer to 10 plays

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | before | 624 | 680 | 831 | 300 | 623–626 |
| time (us) | after | 18.6 | 23.8 | 29.3 | 300 | 18.5–19.0 |
| allocated (KiB) | before | 4382 | 4382 | 4382 | 300 | 4382–4382 |
| allocated (KiB) | after | 0.312 | 0.312 | 0.312 | 300 | 0.312–0.312 |

### account change; 24 kept

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | before | 448 | 488 | 583 | 60 | 446–452 |
| time (us) | after | 453 | 532 | 615 | 60 | 437–474 |
| freed at once (KiB) | before | 10516 | 10516 | 10516 | 60 | 10516–10516 |
| freed at once (KiB) | after | 10516 | 10516 | 10516 | 60 | 10516–10516 |

### browsing; 20% go back

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | before | 15.9 | – | 15.9 | 3 | 15.9–15.9 |
| reused (%) | after | 15.9 | – | 15.9 | 3 | 15.9–15.9 |
| gone as soon as it finished (%) | before | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | after | 0 | – | 0 | 3 | 0–0 |

### browsing; 50% go back

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | before | 39.0 | – | 39.0 | 3 | 39.0–39.0 |
| reused (%) | after | 39.0 | – | 39.0 | 3 | 39.0–39.0 |
| gone as soon as it finished (%) | before | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | after | 0 | – | 0 | 3 | 0–0 |

### browsing; 80% go back

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | before | 63.5 | – | 63.5 | 3 | 63.5–63.5 |
| reused (%) | after | 63.5 | – | 63.5 | 3 | 63.5–63.5 |
| gone as soon as it finished (%) | before | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | after | 0 | – | 0 | 3 | 0–0 |

### 400 films by popularity

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | before | 36.5 | – | 36.5 | 3 | 36.5–36.5 |
| reused (%) | after | 36.5 | – | 36.5 | 3 | 36.5–36.5 |
| gone as soon as it finished (%) | before | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | after | 0 | – | 0 | 3 | 0–0 |
