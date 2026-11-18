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
scripts/microphone/test-pipewire.sh
node --test microphone/applet/plasmoid_status.test.cjs
python3 scripts/microphone/validate-translations.py
```

Doctests build and run a helper binary under `TMPDIR`. On a BigLinux workstation
`/tmp` is mounted `noexec`, so `cargo test` reports `doctest failed` there while
every other test passes. Point `TMPDIR` at an executable path — for example
`TMPDIR=~/.cache/biglinux-microphone-tests` — before counting that step.

The workspace's floor is Rust 1.98.1, the version BigLinux ships; keep the
strict Clippy gate clean on it as well as on newer toolchains.

The normal Rust suite leaves native PipeWire cases ignored. `test-pipewire.sh`
executes only its explicit ignored contract in a private session; its `--no-run`
compilation does not execute a second test suite.

## GTK and libadwaita contracts

Install Xvfb, xauth, Python 3 with PyGObject and pytest, and a usable font.
`test-ui.sh` runs `microphone/app/tests` under `xvfb-run` with the X11
backend, the Cairo renderer, the C locale and a throwaway `XDG_CONFIG_HOME`.
The tests stub the backend, so nothing touches PipeWire, systemd or the
developer's devices. Its arguments go to pytest.

## Real PipeWire module and lifecycle contracts

Install PipeWire audio modules and the SWH LADSPA plugins. `test-pipewire.sh`
creates a private runtime directory and DBus session. Its fixture refuses an
existing daemon socket and loads generated microphone, stereo playback and
mono playback graphs using the production module loader. It observes node
publication, recreates the microphone while playback remains alive, and stops
playback without removing the microphone. Children are reaped and a deadline
bounds native hangs.

No systemd user units, WirePlumber, physical devices or neural runtimes are
started by this fixture. Passing proves the tested graph loading/lifecycle,
not routing policy, denoising, audio quality or hardware latency.

## Routing and levels with WirePlumber

`scripts/microphone/test-routing.py [TARGET_DIR]` starts PipeWire and
WirePlumber with the filter's policy in a private D-Bus and runtime directory, fake ALSA
microphones and speakers, and the built loaders (default `target/debug`). It
checks the smart-filter microphone, default-source changes, echo canceller
routing and live control changes, and measures the floor, peak and full-scale
samples an application records. A second session, with pipewire-pulse, moves a
player into the output filter's sink and measures the noise it removes, and
checks that other players bypass it, that the sink never becomes the default,
that live controls and 26 chain reloads keep the player in it and that
stopping it returns the player to the speakers. It reloads the chain with
SIGHUP, as the unit's `ExecReload` does, since no systemd runs there. It needs the speech-enhancement-native,
GTCRN-AEC and SWH plugins installed, so CI does not run it. Its echo canceller
and microphone chain loaders predate the canceller WirePlumber loads and the
filter inside each microphone; `scripts/test-capture.py` covers both.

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
