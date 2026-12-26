Quick lookup in the code, don't edit anything. File names and counts are enough:

1. Which `.rs` files directly inside `panorama-app/src/playback` and `panorama-app/src/routes/player` (not their subfolders) call `Instant::now`? Leave out test files.
2. In each crate's `src`, how many times does `cfg(windows)` or `target_os = "windows"` appear, and in which files?
3. Which test files in `panorama-core` use `tokio::time::advance` or `start_paused`, and which modules do they cover?
4. Which scripts, `.sh`, `.py` or `.ps1`, does any workflow or doc mention, and are there any that nothing mentions?
