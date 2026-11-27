#!/usr/bin/env bash
# Captures real LPM output for the report into docs/report-assets/.
# Runs a small scenario inside the dev container: a zombie, a process that
# ignores SIGTERM, a busy loop, a fork storm.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/dev.sh cargo build --release -q
LPM_PRIVILEGED=1 scripts/dev.sh sh -c '
set -u
L=/target/release/lpm
A=/work/docs/report-assets
cd /tmp
# A small workload: a server-like tree, a zombie whose parent never reaps,
# a stubborn worker and a busy encoder.
sh -c "sleep 600 & sleep 600 & exec sleep 600" &
sh -c "true & exec sleep 600" &           # child exits, parent never waits -> zombie
sh -c "trap \"\" TERM; while :; do sleep 0.2; done" &
STUBBORN=$!
sh -c "while :; do :; done # encoder" &
BUSY=$!
sleep 1.5
ZOMBIE=$($L list --state Z --json | grep -m1 "\"pid\"" | tr -dc 0-9)

{ echo "$ lpm list --limit 8"; $L list --limit 8; } > $A/list.txt
{ echo "$ lpm tree"; $L tree; } > $A/tree.txt
{ echo "$ lpm info $ZOMBIE"; $L info $ZOMBIE; } > $A/info-zombie.txt
{ echo "$ lpm kill 1"; $L kill 1 2>&1; echo "(exit $?)"; } > $A/kill-init.txt
{ echo "$ lpm kill --name 600 --dry-run"; $L kill --name 600 --dry-run 2>&1;
  echo "$ lpm kill --name 600"; $L kill --name 600 2>&1 </dev/null; echo "(exit $?)"; } > $A/kill-many.txt
{ echo "$ lpm kill $STUBBORN --grace 1"; $L kill $STUBBORN --grace 1 2>&1; } > $A/kill-grace.txt
{ echo "$ lpm kill $ZOMBIE"; $L kill $ZOMBIE 2>&1; echo "(exit $?)"; } > $A/kill-zombie.txt
{ echo "$ lpm nice $BUSY 15"; $L nice $BUSY 15; } > $A/nice.txt
{ echo "$ lpm watch --rule \"name=encoder cpu>50 for=2s action=stop\" --interval 0.5 --duration 4";
  $L watch --rule "name=encoder cpu>50 for=2s action=stop" --interval 0.5 --duration 4 2>&1; } > $A/watch.txt
{ echo "$ lpm run --cpu-time 1 -- sh -c \"while :; do :; done\""; $L run --cpu-time 1 -- sh -c "while :; do :; done" 2>&1; echo "(exit $?)"; } > $A/run-cputime.txt
{ echo "$ lpm run --mem 64M -- sh -c \"head -c 300000000 /dev/zero | tail -n 1 >/dev/null\"";
  $L run --mem 64M -- sh -c "head -c 300000000 /dev/zero | tail -n 1 >/dev/null" 2>&1; echo "(exit $?)"; } > $A/run-mem.txt
{ echo "$ lpm run --max-procs 8 -- sh -c \"for i in \$(seq 30); do sleep 2 & done; wait\"";
  $L run --max-procs 8 -- sh -c "for i in \$(seq 30); do sleep 2 & done; wait" 2>&1 | uniq | head -8; } > $A/run-pids.txt
kill -CONT $BUSY 2>/dev/null
cd /work
cargo run --release -q --example screenshot -- 112 22 > $A/top.txt
cargo run --release -q --example screenshot -- 112 22 tree > $A/top-tree.txt
cargo run --release -q --example screenshot -- 112 22 down kill > $A/top-kill.txt
'
ls -l docs/report-assets
