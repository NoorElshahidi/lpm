#!/bin/sh
# The demo world for the video, started inside the privileged dev container.
# Order matters: PIDs in a fresh container are handed out sequentially.
cd /tmp
# A small server-like tree: one parent with two children, all "sleep 600".
sh -c "sleep 600 & sleep 600 & exec sleep 600" &
# A zombie: the child exits, the parent (exec'd into sleep) never calls wait().
sh -c "true & exec sleep 600" &
# A worker that ignores SIGTERM.
sh -c 'trap "" TERM; while :; do sleep 0.2; done' &
# A busy "encoder".
sh -c "while :; do :; done # encoder" &
# A "build" with two children, for kill --tree.
sh -c "sleep 900 & sleep 900 & wait # build" &
cat > rules.txt <<'RULES'
# Keep the encoder polite: renice it if it stays busy.
name=encoder cpu>50 for=1s action=renice:19
RULES
exec sleep infinity
