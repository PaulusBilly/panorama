
### 10 plays for 1 film

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| first rows; joined at start (ms) | current | 25.1 | 27.1 | 27.4 | 300 | 24.4–25.6 |
| first rows; joined at start (ms) | moka get_with | 205 | 207 | 207 | 300 | 204–205 |
| first rows; joined at start (ms) | hybrid moka TinyLFU | 24.2 | 26.4 | 26.6 | 300 | 23.9–24.6 |
| first rows; joined at start (ms) | hybrid moka LRU | 23.9 | 26.3 | 26.4 | 300 | 23.5–24.5 |
| first rows; joined at start (ms) | hybrid map (control) | 24.1 | 26.3 | 26.4 | 300 | 23.3–25.0 |
| all rows; joined at start (ms) | current | 206 | 208 | 209 | 300 | 206–206 |
| all rows; joined at start (ms) | moka get_with | 205 | 207 | 207 | 300 | 204–205 |
| all rows; joined at start (ms) | hybrid moka TinyLFU | 204 | 207 | 207 | 300 | 204–205 |
| all rows; joined at start (ms) | hybrid moka LRU | 204 | 207 | 207 | 300 | 203–205 |
| all rows; joined at start (ms) | hybrid map (control) | 204 | 207 | 207 | 300 | 203–204 |
| first rows; joined at 100 ms (ms) | current | 0.130 | 0.240 | 0.371 | 300 | 0.120–0.137 |
| first rows; joined at 100 ms (ms) | moka get_with | 102 | 106 | 107 | 300 | 101–102 |
| first rows; joined at 100 ms (ms) | hybrid moka TinyLFU | 0.001 | 0.019 | 0.026 | 300 | 0.001–0.001 |
| first rows; joined at 100 ms (ms) | hybrid moka LRU | 0.002 | 0.017 | 0.022 | 300 | 0.001–0.002 |
| first rows; joined at 100 ms (ms) | hybrid map (control) | 0.001 | 0.019 | 0.024 | 300 | 0.001–0.001 |
| all rows; joined at 100 ms (ms) | current | 103 | 108 | 109 | 300 | 102–104 |
| all rows; joined at 100 ms (ms) | moka get_with | 102 | 106 | 107 | 300 | 101–102 |
| all rows; joined at 100 ms (ms) | hybrid moka TinyLFU | 102 | 106 | 107 | 300 | 101–102 |
| all rows; joined at 100 ms (ms) | hybrid moka LRU | 101 | 105 | 106 | 300 | 100–102 |
| all rows; joined at 100 ms (ms) | hybrid map (control) | 102 | 106 | 106 | 300 | 101–102 |
| lookups started | current | 1 | 1 | 1 | 60 | 1–1 |
| lookups started | moka get_with | 1 | 1 | 1 | 60 | 1–1 |
| lookups started | hybrid moka TinyLFU | 1 | 1 | 1 | 60 | 1–1 |
| lookups started | hybrid moka LRU | 1 | 1 | 1 | 60 | 1–1 |
| lookups started | hybrid map (control) | 1 | 1 | 1 | 60 | 1–1 |
| allocated (MiB) | current | 11.3 | 11.3 | 11.3 | 60 | 11.3–11.3 |
| allocated (MiB) | moka get_with | 1.23 | 1.23 | 1.24 | 60 | 1.23–1.23 |
| allocated (MiB) | hybrid moka TinyLFU | 1.21 | 1.21 | 1.21 | 60 | 1.21–1.21 |
| allocated (MiB) | hybrid moka LRU | 1.21 | 1.21 | 1.21 | 60 | 1.21–1.21 |
| allocated (MiB) | hybrid map (control) | 1.19 | 1.19 | 1.19 | 60 | 1.19–1.19 |

### first play leaves at 30 ms; 2 stay

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| lookups started | current | 1 | – | 1 | 3 | 1–1 |
| lookups started | moka get_with | 2 | – | 2 | 3 | 2–2 |
| lookups started | hybrid moka TinyLFU | 1 | – | 1 | 3 | 1–1 |
| lookups started | hybrid moka LRU | 1 | – | 1 | 3 | 1–1 |
| lookups started | hybrid map (control) | 1 | – | 1 | 3 | 1–1 |
| all rows for the rest (ms) | current | 190 | – | 192 | 3 | 188–192 |
| all rows for the rest (ms) | moka get_with | 226 | – | 228 | 3 | 226–228 |
| all rows for the rest (ms) | hybrid moka TinyLFU | 193 | – | 194 | 3 | 190–194 |
| all rows for the rest (ms) | hybrid moka LRU | 191 | – | 192 | 3 | 191–192 |
| all rows for the rest (ms) | hybrid map (control) | 189 | – | 193 | 3 | 188–193 |

### account changes at 30 ms

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| waiting play ends with the old account's rows | current | 0 | – | 0 | 3 | 0–0 |
| waiting play ends with the old account's rows | moka get_with | 1 | – | 1 | 3 | 1–1 |
| waiting play ends with the old account's rows | moka get_with; account in key | 1 | – | 1 | 3 | 1–1 |
| waiting play ends with the old account's rows | hybrid moka TinyLFU | 0 | – | 0 | 3 | 0–0 |
| waiting play ends with the old account's rows | hybrid moka LRU | 0 | – | 0 | 3 | 0–0 |
| waiting play ends with the old account's rows | hybrid map (control) | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | current | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | moka get_with | 1 | – | 1 | 3 | 1–1 |
| next play ends with the old account's rows | moka get_with; account in key | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | hybrid moka TinyLFU | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | hybrid moka LRU | 0 | – | 0 | 3 | 0–0 |
| next play ends with the old account's rows | hybrid map (control) | 0 | – | 0 | 3 | 0–0 |

### failing lookup; 2 x 10 plays

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| lookups started | current | 1 | – | 1 | 3 | 1–1 |
| lookups started | moka get_with | 2 | – | 2 | 3 | 2–2 |
| lookups started | hybrid moka TinyLFU | 1 | – | 1 | 3 | 1–1 |
| lookups started | hybrid moka LRU | 1 | – | 1 | 3 | 1–1 |
| lookups started | hybrid map (control) | 1 | – | 1 | 3 | 1–1 |

### memory

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| empty (KiB) | current | 0.016 | – | 0.016 | 3 | 0.016–0.016 |
| empty (KiB) | moka get_with | 31.6 | – | 31.6 | 3 | 31.6–31.6 |
| empty (KiB) | hybrid moka TinyLFU | 31.1 | – | 31.1 | 3 | 31.1–31.1 |
| empty (KiB) | hybrid moka LRU | 31.1 | – | 31.1 | 3 | 31.1–31.1 |
| empty (KiB) | hybrid map (control) | 0.023 | – | 0.023 | 3 | 0.023–0.023 |
| 24 full lookups (KiB) | current | 10519 | – | 10519 | 3 | 10519–10519 |
| 24 full lookups (KiB) | moka get_with | 10543 | – | 10543 | 3 | 10541–10543 |
| 24 full lookups (KiB) | hybrid moka TinyLFU | 10562 | – | 10565 | 3 | 10561–10565 |
| 24 full lookups (KiB) | hybrid moka LRU | 10559 | – | 10560 | 3 | 10554–10560 |
| 24 full lookups (KiB) | hybrid map (control) | 10519 | – | 10519 | 3 | 10519–10519 |

### page opens a kept film

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | current | 0.156 | 0.303 | 0.594 | 600 | 0.122–0.199 |
| time (us) | moka get_with | 0.160 | 0.334 | 0.485 | 600 | 0.143–0.194 |
| time (us) | hybrid moka TinyLFU | 0.322 | 0.688 | 0.785 | 600 | 0.321–0.329 |
| time (us) | hybrid moka LRU | 0.337 | 0.718 | 0.946 | 600 | 0.332–0.345 |
| time (us) | hybrid map (control) | 0.206 | 0.384 | 0.790 | 600 | 0.206–0.212 |
| allocated (KiB) | current | 0.010 | 0.010 | 0.010 | 600 | 0.010–0.010 |
| allocated (KiB) | moka get_with | 0.038 | 0.040 | 0.040 | 600 | 0.038–0.038 |
| allocated (KiB) | hybrid moka TinyLFU | 0.064 | 0.066 | 0.066 | 600 | 0.064–0.064 |
| allocated (KiB) | hybrid moka LRU | 0.064 | 0.066 | 0.066 | 600 | 0.064–0.064 |
| allocated (KiB) | hybrid map (control) | 0.031 | 0.031 | 0.031 | 600 | 0.031–0.031 |

### play opens a kept film

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | current | 63.0 | 72.7 | 727 | 600 | 62.0–64.0 |
| time (us) | moka get_with | 0.129 | 0.149 | 0.170 | 600 | 0.125–0.134 |
| time (us) | hybrid moka TinyLFU | 0.460 | 0.542 | 0.917 | 600 | 0.454–0.465 |
| time (us) | hybrid moka LRU | 0.469 | 0.617 | 1.33 | 600 | 0.460–0.481 |
| time (us) | hybrid map (control) | 0.354 | 0.383 | 0.808 | 600 | 0.338–0.365 |
| allocated (KiB) | current | 438 | 438 | 438 | 600 | 438–438 |
| allocated (KiB) | moka get_with | 0.038 | 0.040 | 0.040 | 600 | 0.038–0.038 |
| allocated (KiB) | hybrid moka TinyLFU | 0.258 | 0.359 | 0.359 | 600 | 0.258–0.258 |
| allocated (KiB) | hybrid moka LRU | 0.258 | 0.359 | 0.359 | 600 | 0.258–0.258 |
| allocated (KiB) | hybrid map (control) | 0.258 | 0.258 | 0.258 | 600 | 0.258–0.258 |

### film not kept

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | current | 0.030 | 0.038 | 0.041 | 600 | 0.030–0.031 |
| time (us) | moka get_with | 0.091 | 0.105 | 0.143 | 600 | 0.091–0.095 |
| time (us) | hybrid moka TinyLFU | 0.058 | 0.067 | 0.082 | 600 | 0.058–0.058 |
| time (us) | hybrid moka LRU | 0.059 | 0.068 | 0.083 | 600 | 0.058–0.060 |
| time (us) | hybrid map (control) | 0.013 | 0.015 | 0.023 | 600 | 0.013–0.015 |
| allocated (KiB) | current | 0.006 | 0.006 | 0.006 | 600 | 0.006–0.006 |
| allocated (KiB) | moka get_with | 0.038 | 0.040 | 0.040 | 600 | 0.038–0.038 |
| allocated (KiB) | hybrid moka TinyLFU | 0.016 | 0.018 | 0.018 | 600 | 0.016–0.016 |
| allocated (KiB) | hybrid moka LRU | 0.016 | 0.018 | 0.018 | 600 | 0.016–0.016 |
| allocated (KiB) | hybrid map (control) | 0 | 0 | 0 | 600 | 0–0 |

### store one; evict one

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | current | 19.9 | 28.5 | 49.8 | 300 | 19.3–20.2 |
| time (us) | moka get_with | 19.6 | 22.4 | 26.7 | 300 | 19.5–19.7 |
| time (us) | hybrid moka TinyLFU | 19.5 | 21.4 | 33.8 | 300 | 19.4–19.6 |
| time (us) | hybrid moka LRU | 22.2 | 28.4 | 34.0 | 300 | 20.2–24.5 |
| time (us) | hybrid map (control) | 19.5 | 29.1 | 47.8 | 300 | 19.4–19.5 |
| allocated (KiB) | current | 0.090 | 0.090 | 1.40 | 300 | 0.090–0.090 |
| allocated (KiB) | moka get_with | 3.63 | 4.28 | 4.72 | 300 | 3.63–3.63 |
| allocated (KiB) | hybrid moka TinyLFU | 2.41 | 3.06 | 3.33 | 300 | 2.41–2.41 |
| allocated (KiB) | hybrid moka LRU | 2.47 | 3.11 | 3.55 | 300 | 2.47–2.47 |
| allocated (KiB) | hybrid map (control) | 0.111 | 0.111 | 1.12 | 300 | 0.111–0.111 |

### one answer to 10 plays

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | current | 639 | 821 | 1278 | 300 | 624–687 |
| time (us) | hybrid moka TinyLFU | 18.8 | 19.1 | 28.9 | 300 | 18.8–18.8 |
| time (us) | hybrid moka LRU | 18.9 | 19.1 | 26.1 | 300 | 18.9–18.9 |
| time (us) | hybrid map (control) | 18.8 | 19.2 | 26.6 | 300 | 18.8–18.9 |
| allocated (KiB) | current | 4382 | 4382 | 4382 | 300 | 4382–4382 |
| allocated (KiB) | hybrid moka TinyLFU | 0.352 | 0.352 | 0.352 | 300 | 0.352–0.352 |
| allocated (KiB) | hybrid moka LRU | 0.352 | 0.352 | 0.352 | 300 | 0.352–0.352 |
| allocated (KiB) | hybrid map (control) | 0.352 | 0.352 | 0.352 | 300 | 0.352–0.352 |

### account change; 24 kept

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| time (us) | current | 457 | 500 | 513 | 60 | 445–490 |
| time (us) | hybrid moka TinyLFU | 448 | 467 | 477 | 60 | 448–450 |
| time (us) | hybrid moka LRU | 450 | 477 | 488 | 60 | 448–456 |
| time (us) | hybrid map (control) | 445 | 469 | 480 | 60 | 444–446 |
| freed at once (KiB) | current | 10516 | 10516 | 10516 | 60 | 10516–10516 |
| freed at once (KiB) | hybrid moka TinyLFU | 10522 | 10524 | 10524 | 60 | 10522–10522 |
| freed at once (KiB) | hybrid moka LRU | 10522 | 10522 | 10522 | 60 | 10522–10522 |
| freed at once (KiB) | hybrid map (control) | 10517 | 10517 | 10517 | 60 | 10517–10517 |

### browsing; 20% go back

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | current | 15.9 | – | 15.9 | 3 | 15.9–15.9 |
| reused (%) | hybrid moka TinyLFU | 1.36 | – | 1.64 | 3 | 1.14–1.64 |
| reused (%) | hybrid moka LRU | 16.2 | – | 16.2 | 3 | 16.2–16.2 |
| reused (%) | hybrid map (control) | 15.9 | – | 15.9 | 3 | 15.9–15.9 |
| gone as soon as it finished (%) | current | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid moka TinyLFU | 92.3 | – | 92.7 | 3 | 92.2–92.7 |
| gone as soon as it finished (%) | hybrid moka LRU | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid map (control) | 0 | – | 0 | 3 | 0–0 |

### browsing; 50% go back

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | current | 39.0 | – | 39.0 | 3 | 39.0–39.0 |
| reused (%) | hybrid moka TinyLFU | 8.08 | – | 8.16 | 3 | 8.06–8.16 |
| reused (%) | hybrid moka LRU | 40.2 | – | 40.2 | 3 | 40.2–40.2 |
| reused (%) | hybrid map (control) | 39.0 | – | 39.0 | 3 | 39.0–39.0 |
| gone as soon as it finished (%) | current | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid moka TinyLFU | 84.9 | – | 85.0 | 3 | 84.6–85.0 |
| gone as soon as it finished (%) | hybrid moka LRU | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid map (control) | 0 | – | 0 | 3 | 0–0 |

### browsing; 80% go back

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | current | 63.5 | – | 63.5 | 3 | 63.5–63.5 |
| reused (%) | hybrid moka TinyLFU | 25.7 | – | 25.7 | 3 | 25.6–25.7 |
| reused (%) | hybrid moka LRU | 67.2 | – | 67.2 | 3 | 67.2–67.2 |
| reused (%) | hybrid map (control) | 63.5 | – | 63.5 | 3 | 63.5–63.5 |
| gone as soon as it finished (%) | current | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid moka TinyLFU | 67.4 | – | 67.4 | 3 | 67.3–67.4 |
| gone as soon as it finished (%) | hybrid moka LRU | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid map (control) | 0 | – | 0 | 3 | 0–0 |

### 400 films by popularity

| metric | variant | median | p95 | max | samples | runs |
|---|---|---|---|---|---|---|
| reused (%) | current | 36.5 | – | 36.5 | 3 | 36.5–36.5 |
| reused (%) | hybrid moka TinyLFU | 55.9 | – | 55.9 | 3 | 55.3–55.9 |
| reused (%) | hybrid moka LRU | 41.8 | – | 41.8 | 3 | 41.8–41.8 |
| reused (%) | hybrid map (control) | 36.5 | – | 36.5 | 3 | 36.5–36.5 |
| gone as soon as it finished (%) | current | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid moka TinyLFU | 41.1 | – | 41.3 | 3 | 41–41.3 |
| gone as soon as it finished (%) | hybrid moka LRU | 0 | – | 0 | 3 | 0–0 |
| gone as soon as it finished (%) | hybrid map (control) | 0 | – | 0 | 3 | 0–0 |
