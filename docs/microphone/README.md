# Filter noise — AI Noise Reduction for PipeWire

![The Filter noise window](screenshots/home.png)

BigSound's microphone filter cleans the voice before any program records it.
A GTK4/libadwaita window and a Plasma 6 system-tray applet share one
`$XDG_CONFIG_HOME/biglinux-microphone/settings.json` (default: `~/.config`)
and refresh when that file changes. Concurrent writes use a stable lock and
conflict-aware merging; saved intent is distinct from the observed audio graph.

## Features

### AI noise reduction
- **Three native 48 kHz models** from `speech-enhancement-native`:
  DFN3 (default, the lightest), DFN3-LL and DPDFNet-2; the intensity slider
  drives their attenuation limit
- **Noise that still gets through** — the Silero voice gate inside each denoiser
  plugin mutes the noise that leaks while nobody talks; the microphone delay
  becomes 66 ms with any model (26 ms more for DFN3, 46 ms for DFN3-LL, 6 ms for
  DPDFNet). On by default for the DFN3 models, off for DPDFNet

### Audio processing
- **Equalizer** with ten bands and voice presets
- **Noise gate** — silences the chain during silence
- **Acoustic echo cancellation** — Automatic, Always or Never. Automatic mode
  follows the active output and avoids cancellation for headphones. Each filter
  runs in a module-loader client connected to the existing PipeWire daemon.

### Voice enhancement
- **Dual mono** — stereo duplication of the cleaned voice
- **Radio voice** — broadcast-style compression
- **Voice changer** — pitch slider with Deep / Lower / Natural / Higher / Chipmunk marks

### Voice cleanup for the sound you hear
- Cleans the programs and browser tabs chosen in BigSound, through the
  `output-biglinux` sink this package provides, with its own model and
  intensity. Mono by default, which halves the processing; stereo keeps
  the channel separation. See
  [bigsound-contract.md](bigsound-contract.md).

### Visualization & monitoring
- **Spectrum analyzer** — 30 visual bands, bounded updates and an accessible level reading
- **Headphone monitor** — hear the processed signal with adjustable delay
- **Live parameter updates** — switching an effect or moving a slider changes
  the running chain's controls, so a call keeps its microphone; only a new
  denoiser model, the voice changer or the voice gate switch reload the chain

### User experience
- **Smart-filter routing** — `filter.smart = true`, no virtual device juggling
- **Plasma 6 applet** — toggle the microphone filter from the system tray with
  bidirectional sync against the GTK window
- **Persistent settings** — `serde`-backed JSON, atomic writes

## Requirements

### Runtime
- Linux with PipeWire **>= 1.4**, WirePlumber **>= 0.5**, and systemd user services
- GTK4 **>= 4.22**, libadwaita **>= 1.9**, Python 3 with PyGObject, NumPy and pycairo
- `deepfilternet3-native` and `dpdfnet-native` (the three denoisers and the
  output limiter)
- `gtcrn-aec-native` (echo cancellation)
- `swh-plugins` (gate, compressor, pitch shifter)

### Build (from source)
- Rust **>= 1.98.1** (`rustup` recommended)
- `pkg-config`, `clang`, `pipewire-devel`

## Build & Run

The engine is the `biglinux-microphone` crate of BigSound's workspace
(`crates/biglinux-microphone`); the window and the applet live under
`microphone/` at the repository root.

```bash
cargo build --release -p biglinux-microphone   # the three Rust programs, into target/release/
```

| Program | Role |
|---|---|
| `biglinux-microphone`          | GTK4/libadwaita window, in Python (`microphone/app/biglinux_microphone`) |
| `biglinux-microphone-cli`      | Headless control + diagnostics (`crates/biglinux-microphone/src/bin/cli.rs`) |
| `biglinux-microphone-pwloader` | PipeWire module loader (`crates/biglinux-microphone/src/bin/pwloader.rs`) |
| `biglinux-microphone-probe`    | PipeWire diagnostics probe (`crates/biglinux-microphone/src/bin/probe.rs`) |

```bash
PATH="$PWD/target/release:$PATH" PYTHONPATH=microphone/app python3 -m biglinux_microphone
target/release/biglinux-microphone-cli doctor   # environment diagnostics
```

The `bigsound` package (`pkgbuild/PKGBUILD`) installs the programs, the
window under `/usr/lib/biglinux-microphone`, the systemd user units, the
plasmoid, the WirePlumber policy and the catalogs listed in
`microphone/po/LINGUAS`.

`biglinux-microphone.service` runs `biglinux-microphone-cli autostart` at each
start of WirePlumber to apply the saved settings; afterwards the command that
saves a setting applies it. The package's preset enables it for every account
but system ones, and its hooks never edit user homes or files owned by
WirePlumber.

## Choosing settings

Start with the simple view and the recommended DFN3 model. Advanced controls are optional;
master bypass preserves individual preferences. Buffer previews are reversible,
and expert affinity/memory policies are opt-in. See the
[Portuguese quick guide](guia-rapido.pt_BR.md) for practical choices.

## Source ownership

`crates/big-os-kit`, the subprocess and storage support crate, is under its
MIT license and is maintained with this application. The application remains
GPL-3.0-or-later; `crates/biglinux-microphone/LICENSE-MIT` covers the ported
MIT model contracts.

## Contributing

- BigSound's gate, `scripts/validate.sh`, runs the engine's checks; see
  BigSound's `CONTRIBUTING.md`. `scripts/microphone/test-ui.sh` runs the
  window's tests alone in a hidden X server.
- Source language is English. Translatable UI strings flow through
  gettext: `microphone/po/` is the only translation source of truth. Refresh
  the catalog with `scripts/microphone/update-translations.sh` after touching
  user-facing text.
- Runtime ownership and validation boundaries are documented in
  [ARCHITECTURE.md](ARCHITECTURE.md).

## Architecture

`crates/biglinux-microphone/src/` is split by concern (each module carries a top-level doc-comment):

| Module | Responsibility |
|---|---|
| `config/`   | Settings model + atomic JSON persistence (`$XDG_CONFIG_HOME/biglinux-microphone/settings.json` (default: `~/.config`)) |
| `pipeline/` | Filter-chain module-argument generation and conservative migration |
| `services/` | PipeWire / subprocess integration (`pw-cli`, `wpctl`), live param updates, audio monitor |
| `agc/`      | Calibration passes and the level daemon |
| `bin/`      | The three Rust entrypoints (`cli`, `pwloader`, `probe`) |

The window lives in `microphone/app/biglinux_microphone` (Python, GTK4/libadwaita).

## License for our configuration interface

GNU General Public License v3.0 - see BigSound's `LICENSE` for details.

## Acknowledgments

- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) - Full-band neural denoiser (DFN3 backend)
- [PipeWire](https://pipewire.org/) - Modern audio server
- [GTK4](https://gtk.org/) / [Libadwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/) - UI framework
