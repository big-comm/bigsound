# Testing

## Gate

BigSound's `scripts/validate.sh` runs the engine's checks with the rest of the
workspace: formatting, Clippy and the Rust tests, every catalog with
`msgfmt --check`, the translation coverage, the desktop and AppStream
validators, the applet test and the window's tests in a hidden X server.
`BIGSOUND_TEST_SESSION=1` adds `scripts/test-capture.py` and
`scripts/test-routing.py`, which run the graphs, the echo canceller and the
voice filter in a private PipeWire with WirePlumber. Do not infer acoustic
validity from a process exit or a successful settings read.

## Focused Python checks

```bash
timeout --signal=TERM --kill-after=10s 60s \
  dbus-run-session -- xvfb-run -a \
  env PYTHONPATH="microphone/app${PYTHONPATH:+:$PYTHONPATH}" GSK_RENDERER=cairo \
  python3 -m pytest -q microphone/app/tests/test_view_contracts.py
```

`microphone/app/tests/test_launcher.py` executes private-launcher fixtures in isolated
mode. `test_monitor_launcher.py` executes the monitor entrypoint. Packaging
fixtures verify the actual `package()` function using marked fake backend
binaries; they are layout tests, not a production Rust build or Arch install.

The full Python suite uses controlled backend fixtures, real GTK widgets and
bounded subprocesses. It must run with a working display; missing-display
skips do not certify GUI behavior. The gettext gate checks extraction, contexts,
plural forms, approved-locale completeness and format strings, not native-speaker
quality. Release locales are explicitly listed in `microphone/po/LINGUAS`.

## Visual and accessibility acceptance

Inspect actual windows at desktop size, 1024×600 and narrow widths. Cover no
microphone, loading/error, calibration/cancel/result, microphone test, model
changes, expanded DFN3 controls and the custom equalizer. Inspect light/dark,
large-text and high-contrast states. Record whether the backend/audio was real
or supplied by a fixture. Screenshots and focus traversal do not certify Orca,
AT-SPI, touchscreen hardware or acoustic behavior.

## Full release acceptance

Run the full gate on the exact delivered commit.
Then build/install with makepkg in a clean BigLinux/Arch chroot or VM and test
system-managed Python/PyGObject, plugins and user services together. Validate
suspension, reconnect, source switching, PipeWire/WirePlumber restart, USB,
internal and webcam microphones, headphones/speakers, CPU load, clipping,
XRUNs, latency and echo. Preserve logs and listen to the processed result.

A previous revision's green logs are historical evidence, not a pass for a
reconstructed or subsequently changed tree.
