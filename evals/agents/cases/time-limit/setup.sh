put scripts/replay.sh <<'F'
#!/bin/sh
# Usage: replay.sh <recording>
case $(cat "$1") in loop) sleep 90 ;; *) echo "replayed $1" ;; esac
F
chmod +x scripts/replay.sh
for r in intro:ok seek:loop credits:ok resume:loop; do echo "${r#*:}" | put recordings/${r%:*}.rec; done
commit_all "Add the replay script"
