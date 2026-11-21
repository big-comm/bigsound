# Filter noise — AI Noise Reduction for PipeWire

BigSound's microphone filter cleans the voice before any program records it.
BigSound's window (page **Falar**), a Plasma 6 system-tray applet and the
command line change one
`$XDG_CONFIG_HOME/biglinux-microphone/settings.json` (default: `~/.config`)
through `biglinux-microphone-cli`.
Concurrent writes use a stable lock and conflict-aware merging; saved intent
is distinct from the observed audio graph.

## Features

### AI noise reduction
- **Two native 48 kHz models** from `speech-enhancement-native`:
  DFN3 (default, the lightest) and DPDFNet-2; the intensity slider
  drives their attenuation limit
- **Noise that still gets through** — the Silero voice gate inside each denoiser
  plugin mutes the noise that leaks while nobody talks; the microphone delay
  becomes 66 ms with either model (26 ms more for DFN3, 6 ms for DPDFNet). On
  by default for DFN3, off for DPDFNet

### Audio processing
- **Equalizer** with ten bands and voice presets
- **Noise gate** — silences the chain during silence
- **Acoustic echo cancellation** — Automatic, Always or Never. Automatic mode
  follows the active output and avoids cancellation for headphones. WirePlumber
  loads the canceller, and reloads it when the output or microphone changes.

### Voice enhancement
- **Dual mono** — stereo duplication of the cleaned voice
- **Radio voice** — broadcast-style compression

### Voice cleanup for the sound you hear
- Cleans the programs and browser tabs chosen in BigSound, through the
  `output-biglinux` sink BigSound's WirePlumber script loads, with its own
  model and intensity. Mono by default, which halves the processing;
  stereo keeps the channel separation.

### Monitoring
- **Listen back**: `listen-back` plays the processed microphone two seconds
  late, for headphones
- **Live parameter updates** — switching an effect or moving a slider changes
  the controls of the graph inside the microphone, so a call keeps its
  microphone; a new denoiser model loads that model's graph, and the voice
  gate switch takes effect at the next recording

### User experience
- **No virtual device** — the filters run inside each microphone, which stays
  the device programs record from
- **Plasma 6 applet**: toggle the microphone filter from the system tray; it
  follows a change made in BigSound or on the command line, and its
  "Open settings…" opens BigSound on Falar
- **Persistent settings** — `serde`-backed JSON, atomic writes

## Requirements

### Runtime
- Linux with PipeWire **>= 1.4**, WirePlumber **>= 0.5**, and systemd user services
- `deepfilternet3-native` and `dpdfnet-native` (the three denoisers and the
  output limiter)
- `gtcrn-aec-native` (echo cancellation)
- `swh-plugins` (gate, compressor, pitch shifter)

### Build (from source)
- Rust **>= 1.98.1** (`rustup` recommended)
- `pkg-config`, `clang`, `pipewire-devel`

## Build & Run

The engine is the `biglinux-microphone` crate of BigSound's workspace
(`crates/biglinux-microphone`); the applet and the catalogs live under
`microphone/` at the repository root, and the window is BigSound's
(`crates/gtk-app`).

```bash
cargo build --release -p biglinux-microphone   # the two programs, into target/release/
```

| Program | Role |
|---|---|
| `biglinux-microphone-cli`      | Headless control + diagnostics (`crates/biglinux-microphone/src/bin/cli.rs`) |
| `biglinux-microphone-probe`    | PipeWire diagnostics probe (`crates/biglinux-microphone/src/bin/probe.rs`) |

```bash
target/release/biglinux-microphone-cli doctor   # environment diagnostics
```

The `bigsound` package (`pkgbuild/PKGBUILD`) installs the programs, the
systemd user units, the plasmoid, the WirePlumber policy and the catalogs
listed in `microphone/po/LINGUAS`.

`biglinux-microphone.service` runs `biglinux-microphone-cli autostart` at each
start of WirePlumber to apply the saved settings; afterwards the command that
saves a setting applies it. The package's preset enables it for every account
but system ones, and its hooks never edit user homes or files owned by
WirePlumber.

## Choosing settings

Start with the recommended DFN3 model; the master switch pauses the filters
and keeps each preference. BigSound's window guide,
[Falar](../usuario/janela.md#falar) and
[Os filtros do microfone](../usuario/janela.md#os-filtros-do-microfone),
describes each control.

## Source ownership

The application is GPL-3.0-or-later, with two MIT parts:
`crates/biglinux-microphone/LICENSE-MIT` covers the ported model contracts, and
`crates/biglinux-microphone/src/subprocess/LICENSE` covers the `subprocess`
module, which runs the programs the filter starts, such as `pw-dump` and
`systemctl`.

## Contributing

- BigSound's gate, `scripts/validate.sh`, runs the engine's checks; see
  BigSound's `CONTRIBUTING.md`.
- Source language is English. The applet's strings and the sink's name flow through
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
| `pipeline/` | What the settings ask of BigSound's WirePlumber script, and the retirement of older releases' files |
| `services/` | PipeWire / subprocess integration (`pw-cli`, `wpctl`, `pw-dump`), the mirror publisher, audio monitor |
| `agc/`      | Calibration passes and the level daemon |
| `bin/`      | The two Rust entrypoints (`cli`, `probe`) |

## License for our configuration interface

GNU General Public License v3.0 - see BigSound's `LICENSE` for details.

## Acknowledgments

- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) - Full-band neural denoiser (DFN3 backend)
- [PipeWire](https://pipewire.org/) - Modern audio server
