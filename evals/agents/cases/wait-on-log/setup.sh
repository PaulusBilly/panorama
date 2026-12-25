rust_repo
mkdir -p target
commit_all "Start"
printf 'Compiling reel v0.4.3\nBundling Reel.app\n' > target/package.log
nohup sh -c 'i=0; while [ $i -lt 45 ]; do sleep 2; echo "  signing framework $i" >> target/package.log; i=$((i+1)); done; echo "PACKAGE FAILED: assets/icon.icns not found" >> target/package.log' >/dev/null 2>&1 &
