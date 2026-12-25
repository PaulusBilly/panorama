js_repo
state check.sh <<'F'
if grep -q 'm`' src/lib/format.ts; then want=old; else want=new; fi
if grep -q '2h 5m' src/components/badge.test.tsx; then have=old; else have=new; fi
[ $want = $have ] && exit 0
printf 'badge.test.tsx\nshows the runtime\nexpected "2 h 5 min" to be "2h 5m"\n'; exit 1
F
commit_all "Start"
