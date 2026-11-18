#!/usr/bin/env bash
# Exercise the Python/Adw front-end's rendered control tree in a headless
# session. The backend is stubbed inside the tests, so nothing here touches
# PipeWire, systemd or audio. Arguments go to pytest.
set -euo pipefail
cd "$(dirname -- "${BASH_SOURCE[0]}")/../../microphone"

for tool in python3 xvfb-run timeout; do
    command -v "$tool" >/dev/null || { printf 'Required UI test tool: %s\n' "$tool" >&2; exit 1; }
done

# A bare xvfb server has no GL or portals: force the software renderer and the
# X11 backend, and keep everything in C locale so title assertions see msgids.
# The tests stub the backend and never touch the session bus, so no dbus here.
export PYTHONPATH="app${PYTHONPATH:+:$PYTHONPATH}"
# The window remembers one preference of its own (ui.ini). Point the config
# directory at a throwaway one so a test run never reads — or rewrites — the
# settings of the person running it.
XDG_CONFIG_HOME="$(mktemp -d)"
export XDG_CONFIG_HOME
trap 'rm -rf -- "$XDG_CONFIG_HOME"' EXIT
export LANG=C.UTF-8 LC_ALL=C.UTF-8 LANGUAGE=C
export GDK_BACKEND=x11 GSK_RENDERER=cairo

timeout --kill-after=5s 120s xvfb-run -a \
    python3 -m pytest -q -p no:cacheprovider "$@" app/tests
