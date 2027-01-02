#!/bin/sh
# Desktop session entrypoint (#3770): start a virtual X display (:99) and the
# openbox window manager, then run the container arguments — the CMD
# `tail -f /dev/null` keeps the container alive.
#
# Runs as the host uid (docker run --user). /tmp/.X11-unix is a 1777 tmpfs
# mount (container.rs virtual_display_run_args), because /tmp is the host
# scratch bind mount.
set -eu

export DISPLAY=:99

# A container restart keeps the tmpfs and /tmp contents: drop any stale
# socket and lock so Xvfb always starts a fresh display.
rm -f /tmp/.X11-unix/X99 /tmp/.X99-lock

Xvfb :99 -screen 0 1280x800x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &

# Wait for the socket to appear (up to ~10 s; no extra packages needed).
waited=0
while [ ! -S /tmp/.X11-unix/X99 ]; do
    waited=$((waited + 1))
    if [ "$waited" -ge 100 ]; then
        echo "Xvfb did not create /tmp/.X11-unix/X99 within 10 s; Xvfb log:" >&2
        cat /tmp/xvfb.log >&2 || true
        exit 1
    fi
    sleep 0.1
done

openbox >/tmp/openbox.log 2>&1 &

exec "$@"