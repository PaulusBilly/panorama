#!/bin/sh
# Regenerates the clip behind Settings > Diagnostics > Test playback: six seconds of FFmpeg's
# own moving test pattern (H.264) and a quiet 440 Hz tone (AAC). Nothing in it is third-party.
set -eu
out="$(dirname "$0")/../crates/panorama-app/assets/playback/test.mp4"
ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc2=size=640x360:rate=30:duration=6" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=6" \
  -af "volume=-12dB,afade=t=in:d=0.2,afade=t=out:st=5.8:d=0.2,aformat=channel_layouts=stereo" \
  -c:v libx264 -profile:v high -pix_fmt yuv420p -crf 30 -preset slow -g 60 -threads 1 \
  -c:a aac -b:a 64k -map_metadata -1 -fflags +bitexact -flags:v +bitexact -flags:a +bitexact \
  -movflags +faststart "$out"
