# Testing

## Gate

BigSound's `scripts/validate.sh` runs the engine's checks with the rest of the
workspace: formatting, Clippy and the Rust tests, every catalog with
`msgfmt --check`, the translation coverage, the tests of the release tools
(`scripts/microphone/test_release_tools.py`) and the applet test.
`BIGSOUND_TEST_SESSION=1` adds `scripts/test-capture.py` and
`scripts/test-routing.py`, which run the graphs, the echo canceller and the
voice filter in a private PipeWire with WirePlumber. Do not infer acoustic
validity from a process exit or a successful settings read.

## The window

The filter's controls are on BigSound's page Falar; `scripts/test-gui.py`
drives them in a hidden session (see `docs/VALIDATION.md`). The Plasma
applet's status reducer has a Node test; nothing drives the applet in a real
Plasma session.

## Full release acceptance

Run the full gate on the exact delivered commit.
Then build/install with makepkg in a clean BigLinux/Arch chroot or VM and test
the plugins and user services together. Validate
suspension, reconnect, source switching, PipeWire/WirePlumber restart, USB,
internal and webcam microphones, headphones/speakers, CPU load, clipping,
XRUNs, latency and echo. Preserve logs and listen to the processed result.

A previous revision's green logs are historical evidence, not a pass for a
reconstructed or subsequently changed tree.
