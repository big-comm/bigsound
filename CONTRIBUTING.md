# Contributing to BigSound

This guide says how to build, validate and send a change to BigSound. The
[architecture](docs/architecture.md) explains how the parts fit together.

## Branches and pull requests

- Work on your own `dev-<name>` branch, such as `dev-xathay` and
  `dev-bigbruno`.
- Bring work to `main` through a pull request. Do not push work in progress
  directly to `main`: the stable package is built from `main`.
- CI runs on each push to `main` and to `dev-*`, and on each pull request to
  `main` (`.github/workflows/ci.yml`). Wait for both jobs to pass before the
  merge: the build with the full validation, and the RustSec audit of the
  dependencies.

## Build requirements

- Rust 1.100 or newer (the `rust-version` of `Cargo.toml`) and Cargo.
- clang: bindgen uses it to generate the PipeWire bindings.
- gettext, pkgconf and git.
- The libraries BigSound uses: PipeWire 1.6.10, WirePlumber 0.5.18,
  GTK 4.24, libadwaita 1.10, libmysofa and FFTW.
- For the tests: Python with PyGObject and pytest, and Node.js.

On BigLinux:

```sh
sudo pacman -S --needed rust clang gettext pkgconf git pipewire wireplumber gtk4 libadwaita libmysofa fftw \
    python-gobject python-pytest nodejs
```

## Validate a change

```sh
./scripts/validate.sh
```

The script runs, in this order:

1. `cargo fmt --check`; `scripts/kit_revision.py --check`, which requires a
   single big-gtk-kit revision in each manifest and lockfile; and
   `cargo clippy` with `-D warnings`;
2. the tests of the whole workspace;
3. the release build;
4. `scripts/test-ladspa.py`, which loads the seven plugins through the
   LADSPA ABI;
5. `bigsound-qa`, the whole chain under load for 30 s of simulated audio
   (`BIGSOUND_STRESS_SECONDS` changes the duration);
6. `bash -n` and ShellCheck on the scripts and the package recipe;
7. `msgfmt --check` on BigSound's translation and on each catalog of the
   microphone filter, one at a time;
   `scripts/microphone/validate-translations.py`, which checks the reviewed
   catalogs (`microphone/po/LINGUAS`) against the code; and the tests of the
   tools in `scripts/microphone` (pytest);
8. lizard and jscpd on the filter's code, when they are installed;
9. the Plasma applet test (`node --test`);
10. `cargo audit --deny warnings` and `cargo deny check`, when they are
    installed.

The output goes to `validation-output/`, or to the folder in
`BIGSOUND_VALIDATION_DIR`.

Add `BIGSOUND_TEST_SESSION=1` when the change touches the units, the
command line, the plugins or the WirePlumber configuration:

```sh
BIGSOUND_TEST_SESSION=1 ./scripts/validate.sh
```

The script then also runs `scripts/test-session.py`,
`scripts/test-routing.py` and `scripts/test-capture.py`, which start a
private PipeWire, WirePlumber and pipewire-pulse, with fake devices. They
do not touch the audio of your session. CI always runs with this variable.

[docs/VALIDATION.md](docs/VALIDATION.md) describes what each test proves,
the window test (`scripts/test-gui.py`) and how to repeat the measurements.

## Build and install from source

To install your copy for your user only, without sudo:

```sh
./scripts/install.sh
```

The installer builds the workspace and puts the plugins in
`~/.local/lib/ladspa`, the WirePlumber scripts in
`~/.local/share/wireplumber/scripts/bigsound/` and, for the microphone
filter, `~/.local/share/wireplumber/scripts/biglinux/`, and the
configuration in `~/.config/wireplumber/wireplumber.conf.d/`. The commands
go to `~/.local/bin`: `bigsound`, `bigsound-app` and the microphone filter's
`biglinux-microphone-cli` and `biglinux-microphone-probe`.

PipeWire loads the plugins of a device graph only from its LADSPA path. So
the installer adds `~/.local/lib/ladspa` to that path in
`~/.config/environment.d/60-bigsound-ladspa.conf`. It installs and enables
the `bigsound-sync.service`, `bigsound-faults.path` and
`biglinux-microphone.service` units (with the level daemon's, which the
microphone filter starts) in
`~/.config/systemd/user` and shows how to restart PipeWire and
WirePlumber, without restarting them.

The `pkgbuild/PKGBUILD` recipe downloads the code from
`github.com/big-comm/bigsound`, not from your copy: a `makepkg` in
`pkgbuild/` packages what is already published. To package the last commit
of your branch, generate a copy of the recipe that points to your checkout:

```sh
tmp=$(mktemp -d)
sed "s|^source=.*|source=(\"bigsound::git+file://$PWD#branch=$(git branch --show-current)\")|" \
    pkgbuild/PKGBUILD > "$tmp/PKGBUILD"
cp pkgbuild/bigsound.install "$tmp/"
(cd "$tmp" && makepkg -fsi)
```

The package includes only what is committed. After installing, start the
processing without logging out:

```sh
systemctl --user daemon-reload
systemctl --user start bigsound-faults.path
systemctl --user restart wireplumber.service
```

## Commits

Follow the style of the history: a gitmoji, the type and a summary in the
imperative, in English, under 72 characters. Put one logical change in each
commit.

```text
✨ feat: hold the limiter at -1.5 dB on Bluetooth outputs
🐛 fix: apply the system volume once while processing
♻️ refactor: move BigLoud's lookahead limiter into its own module
📝 docs: describe SOFA head models and the port's fidelity
✅ test: load a SOFA head model in the session and GUI tests
```

Do not add co-author trailers generated by AI assistants. The public
history names the people who maintain the change and answer for it, and
`scripts/check-publication.py --history`, which CI runs, refuses these
trailers.

## Translation

The code writes its messages in English, and `crates/gtk-app/po/pt_BR.po`
holds the Brazilian Portuguese translation. When you change or add a
message in the window, update the matching entry in the `.po`.
`validate.sh` checks the file with `msgfmt --check`.

On-screen words must follow those of BigLinux, shared by bigdesktop, the
players and the converters: the "Words on screen" section of
`docs/reference/glossary.md`, in the bigdesktop repository, with each
language's list in `docs/reference/words-on-screen/`. The everyday word
people know from phones, TVs and stereos wins, such as "Mudo",
"Configurações", "Perfil" and "Não foi possível…" in pt_BR. Add a missing
word there before it reaches the screen. The terms specific to BigSound:

| Concept | English | pt_BR | Rule |
|---|---|---|---|
| Profile of a card in PipeWire | Sound card mode | Modo da placa de som | "Perfil" is the ready-made sound setting |
| Turn processing on | Improve the sound | Melhorar o som | |
| What BigSound does to the sound | Enhancements | Melhorias | "Processamento" only for processor use and latency |
| Play without processing | Original sound (no enhancements) | Som original (sem melhorias) | |
| Depth of the virtual speakers | Enveloping sound | Som envolvente | |
| Head model of the virtual speakers | Depth simulation (HRTF) | Simulação de profundidade (HRTF) | |
| SOFA file | Your head measurements (SOFA) | Medições da sua cabeça (SOFA) | |
| Microphone noise filter | Remove background noise | Tirar ruído de fundo | Light / High quality |
| VoxLock | Only my voice | Só a minha voz | Removes other voices, not the noise; runs after Remove background noise when both are on |
| Echo cancellation | Remove echo | Remover eco | "Remover" in the sense of taking away |
| Microphone voice gate | Silence when I'm not speaking | Silenciar quando não falo | "Silenciar" only here; the volume uses "Mudo" |

## Documentation language

- Write the root README in English: gettext translates the program, not the
  README, and a translated copy goes stale. It points to the guides.
- Write the user guides in `docs/user/en/`. Their Brazilian Portuguese
  versions live in `docs/user/pt-BR/`.
- Write the developer documentation and the code comments in American
  English.
- Describe the current behavior. Keep the history of changes in the commit
  messages.

## Crate map

| Crate | Folder | What it owns |
|---|---|---|
| `big-bass` | `crates/big-bass` | BigBass, the synthetic bass, and the DSP parts the other modules use: biquad filters, control ramps, peak detector and the `Control` type (range and default of a control) |
| `big-clarity` | `crates/big-clarity` | BigClarity, the treble enhancement through the 2nd harmonic |
| `big-space` | `crates/big-space` | BigSpace, the Mid/Side stereo width |
| `big-cross` | `crates/big-cross` | BigCross, the crossfeed for headphones |
| `big-eq` | `crates/big-eq` | BigEq, the six-band equalizer |
| `big-loud` | `crates/big-loud` | BigLoud, the compressor and the true-peak limiter |
| `big-deesser` | `crates/big-deesser` | BigDeEsser, the microphone de-esser: it compresses only the 5 to 9 kHz band, that of the S hiss |
| `ladspa-wrapper` | `crates/ladspa-wrapper` | The LADSPA ABI shared by the plugins: descriptor, ports and entry points that catch failures |
| `big-*-ladspa` | `crates/big-*-ladspa` | One LADSPA plugin per module (`libbig_*.so`), which the device or microphone graph loads |
| `bigsound-core` | `crates/core` | The BigSound state without a service: the files in `~/.config/bigsound`, the profiles and presets (with the bundled profiles in `data/profiles`), the settings per device, the controls and their values, each change the command line and the window make (`change`) and the state they show (`state`), the entries that go into the `bigsound-devices` metadata, the head models and the reading of SOFA files, with the confined child process that builds a model, the plugin fault files, **Clearer voice** (`voice`: which streams go through the filter and the entries that say so), and each microphone's own chain and level (`microphone_chains`, `microphone_leveling`, the latter read through `biglinux-microphone-cli`). Only the `sound` module talks to PipeWire, through `bigsound-audio`: it reads BigSound's metadata and the node of the device in use, and publishes the mirror of each change under the lock. It does not talk to D-Bus or GTK; it starts programs only through `tool` (with a deadline and an output limit) and the child process that builds a head model |
| `bigsound-cli` | `crates/cli` | The `bigsound` command and `bigsound doctor`: they change the state on their own, through `bigsound-core` and `bigsound-audio`, without a service, `bigsound voice` included. `bigsound sync` publishes the files again at each WirePlumber start, through the `bigsound-sync.service` unit; the internal subcommand `notify-faults` sends the plugin fault notification, through `bigsound-faults.path` (the units live in `data/`); the internal `build-head-model` is the confined child process that builds a head model |
| `bigsound-app` | `crates/gtk-app` | The GTK4 and libadwaita window, with the translation: it reads and changes the state through `bigsound-core` and `bigsound-audio`, as the command does, Clearer voice included, without a service |
| `bigsound-audio` | `crates/audio` | The connection to PipeWire: the graph reader for the mixer pages, the volume, mute and target writes, and the reading and writing of named metadata, such as `bigsound-devices`. It does not depend on `bigsound-core`, so another program can link only the graph |
| `bigsound-qa` | `crates/qa` | The whole chain of the Rust modules, without PipeWire, for the tests and the performance measurement |
| `biglinux-microphone` | `crates/biglinux-microphone` | The microphone noise filter: the settings in `~/.config/biglinux-microphone`, and what they ask of BigSound's script in WirePlumber (the graph of each microphone, the echo canceler and the voice filter that **Clearer voice** uses), published in the mirror. The programs `biglinux-microphone-cli` (settings, publishing, diagnostics, the automatic level and the voice of Only my voice, the optional VoxLock: `voice-print`, in `services::voice_print`) and `biglinux-microphone-probe` (measurements for diagnostics). The units and the WirePlumber policy live in `data/`; the folder's `clippy.toml` applies to this crate. The programs it starts go through `subprocess` of `big-os-kit` (big-gtk-kit), by argv with a deadline and an output limit |

Each module defines the range and default of its controls in `Control`
constants (`big_bass::TARGET_FREQ`, `big_loud::RELEASE_MS`...). The default
is that of the BigSound profile. The module, its LADSPA plugin,
`bigsound-core` and the window read these constants. The graph in
`80-bigsound.conf.in` repeats the defaults, and a `bigsound-core` test
checks the copy.

The WirePlumber configuration and scripts live in `configs/wireplumber/`,
the HRTF impulse responses in `data/hrir/` and the package recipe in
`pkgbuild/`.

The microphone filter has more parts outside the crates:

| Folder | What it owns |
|---|---|
| `microphone/applet` | The Plasma tray applet, the status icons and its test |
| `microphone/po` | The catalogs of the `biglinux-microphone` domain, for the applet and the name of the voice filter's output, separate from BigSound's; `LINGUAS` lists the reviewed ones, which the package installs |
| `scripts/microphone` | The translation tools with their tests, the filter's Miri run and the model measurement bench (`calibrate/`, with a crate of its own outside the workspace) |
| `docs/microphone` | The filter's documentation |

To update the microphone catalogs after changing a text, run
`scripts/microphone/update-translations.sh`.
