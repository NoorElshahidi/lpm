#!/usr/bin/env bash
# CPU and memory cost of `lpm top` at its default 1 s refresh, with 250 extra
# processes, measured from /proc after 30 s in a pseudo-terminal.
# Writes docs/bench/top-overhead.csv.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/dev.sh cargo build --release -q
scripts/dev.sh sh -c '
for i in $(seq 250); do sleep 600 & done
ticks=$(getconf CLK_TCK)
echo "run,seconds,cpu_percent,peak_rss_kib" > /work/docs/bench/top-overhead.csv
for run in 1 2 3; do
    sleep 32 | TERM=xterm script -qfec "stty cols 120 rows 40; exec /target/release/lpm top" /dev/null >/dev/null 2>&1 &
    viewer=$!
    sleep 1
    pid=$(pgrep -n -x lpm)
    start=$(awk "{print \$14+\$15}" /proc/$pid/stat)
    sleep 30
    end=$(awk "{print \$14+\$15}" /proc/$pid/stat)
    hwm=$(awk "/VmHWM/ {print \$2}" /proc/$pid/status)
    kill $pid 2>/dev/null
    wait $viewer 2>/dev/null || true   # only the viewer; the sleepers stay
    awk -v r=$run -v a=$start -v b=$end -v t=$ticks -v h=$hwm "BEGIN { printf \"%d,30,%.3f,%d\\n\", r, (b - a) * 100 / t / 30, h }" >> /work/docs/bench/top-overhead.csv
done
'
cat docs/bench/top-overhead.csv
