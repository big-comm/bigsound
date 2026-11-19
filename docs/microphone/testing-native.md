# Native regression testing

Record the tested Git commit and dependency versions with every result. A
workflow's own revision can differ from the application revision it checks out.
A passing compilation is not evidence that ignored tests were executed.

## Application checks

```sh
cargo fmt --all --check
cargo clippy -p biglinux-microphone --all-targets --all-features --locked -- -D warnings
cargo test -p biglinux-microphone --locked -- --test-threads=1
scripts/microphone/test-ui.sh
node --test microphone/applet/plasmoid_status.test.cjs
python3 scripts/microphone/validate-translations.py
```

Doctests build and run a helper binary under `TMPDIR`. On a BigLinux workstation
`/tmp` is mounted `noexec`, so `cargo test` reports `doctest failed` there while
every other test passes. Point `TMPDIR` at an executable path — for example
`TMPDIR=~/.cache/biglinux-microphone-tests` — before counting that step.

The workspace's floor is Rust 1.98.1, the version BigLinux ships; keep the
strict Clippy gate clean on it as well as on newer toolchains.

## GTK and libadwaita contracts

Install Xvfb, xauth, Python 3 with PyGObject and pytest, and a usable font.
`test-ui.sh` runs `microphone/app/tests` under `xvfb-run` with the X11
backend, the Cairo renderer, the C locale and a throwaway `XDG_CONFIG_HOME`.
The tests stub the backend, so nothing touches PipeWire, systemd or the
developer's devices. Its arguments go to pytest.

## Graphs and routing with WirePlumber

BigSound's `scripts/test-capture.py` and `scripts/test-routing.py` start
PipeWire and WirePlumber in a private D-Bus and runtime directory with fake
devices, and check the microphones' graphs, the echo canceller and the voice
filter its WirePlumber script hosts (see `docs/VALIDATION.md`).

## Release acceptance

Use a disposable desktop session for routing, selected models, device changes,
preview restoration and recovery under load. Measure latency, XRUNs, completed
denoising work, channel separation and distortion. Validate keyboard navigation,
large text, contrast, AT-SPI/Orca and the real Plasma applet. A QML reducer test
is not a Plasma interaction test. Installation and upgrades
need independent acceptance. The CI policy is not release certification.

## Primary references

- Cargo test selection: https://doc.rust-lang.org/cargo/commands/cargo-test.html
- Libadwaita initialization: https://gnome.pages.gitlab.gnome.org/libadwaita/doc/main/initialization.html
- GTK threading: https://docs.gtk.org/gtk4/section-threading.html
