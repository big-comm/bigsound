# Contributing to the microphone filter

Thanks for helping improve microphone audio on Linux. Contributions do not need to be large: hardware reports, translations, accessibility fixes and reproducible bug reports are all useful.

## Before changing code

1. Read [architecture.md](architecture.md) for process ownership.
2. The window is BigSound's: for UI work, read BigSound's `CONTRIBUTING.md` and `docs/usuario/janela.md`.
3. For audio/backend work, check the dated evidence in [research/](research/) before changing a policy based on performance assumptions.

## Code map

- `crates/biglinux-microphone/src/`: Rust domain model, audio pipeline and runtime services.
- `crates/biglinux-microphone/src/bin/cli.rs`: the backend command surface BigSound's window, the applet and systemd use.
- `crates/biglinux-microphone/src/bin/probe.rs`: diagnostics probe.
- `crates/biglinux-microphone/data/`: systemd units, WirePlumber policy and the stable capture endpoint's arguments.
- `microphone/applet/`: the Plasma applet and its status icons.
- `pkgbuild/`: BigSound's package recipe, which ships the filter.
- `microphone/po/`: translation source of truth.
- `docs/microphone/research/`: dated measurements; check the code before citing them as current behavior.

## Invariants

1. Reading never writes: `settings`, `status`, `show` and `render` change no setting.
2. A command a window starts (`calibrate`, `listen-back`, `voice-print record`) stops and puts back what it changed when it receives SIGTERM or its standard input closes.
3. The person chooses the model and the engine never swaps it. The saved choice and the model the running graph reports are different readings.
4. Unit tests do not prove intelligibility, echo cancellation, XRUN behavior or hardware latency.

## Checks

```bash
cargo fmt --all -- --check
cargo clippy -p biglinux-microphone --all-targets --locked -- -D warnings
cargo test -p biglinux-microphone --locked
python3 scripts/microphone/validate-translations.py
node --test microphone/applet/plasmoid_status.test.cjs
```

BigSound's `scripts/validate.sh` runs them with the rest of the workspace's
checks.

## Audio rules

- What a microphone plays is rendered by the Rust backend and loaded by BigSound's WirePlumber script; no resident process of the filter holds a graph.
- Reconcile on events instead of polling. A paused `AudioMonitor` parks its worker until activation or shutdown wakes it.
- Real-time callbacks do no allocation, locking, filesystem access or subprocess work.
- A started process is not proof that a PipeWire node carries audio; diagnostics and hardware tests are separate.

## Development setup

The Rust backend (`crates/biglinux-microphone/`) builds with the workspace's
Rust 1.98.1 floor.

Do not weaken tests to make an environment limitation disappear. If a test needs a display, PipeWire hardware or an unavailable dependency, document that boundary.

## Pull requests

Keep changes focused. A good pull request explains:

- the user-visible problem;
- why the chosen layer owns the fix;
- compatibility/migration impact;
- tests run;
- hardware checks still required.

## Translations

English strings in source are the gettext source language. Translation catalogs live in `microphone/po/`; see [translations.md](translations.md).

Do not copy `pt_BR` into `pt`, or simplified Chinese into traditional Chinese if both are added in the future. Treat each locale as its own language variant.

## Packaging changes

Read [packaging.md](packaging.md).

## Commit hygiene

Do not commit:

- `target/`, Python caches, makepkg work directories;
- temporary recordings or screenshots unrelated to maintained documentation;
- copied dependency caches;
- one-off review/evidence bundles that belong in release artifacts.

## Reporting a bug

See [support.md](support.md). Include enough system/audio context to reproduce the issue and remove private information from logs before attaching them.
