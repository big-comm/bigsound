# Architecture

The microphone filter has no window of its own. BigSound's window (page Falar, `crates/gtk-app`, described in [docs/usuario/janela.md](../usuario/janela.md)) and the Plasma applet are its interfaces; the Rust library `biglinux_microphone` in `crates/biglinux-microphone` owns the settings, their policy and what BigSound's WirePlumber script is asked to load.

## Processes

| Program | Lifetime | Responsibility |
| --- | --- | --- |
| `biglinux-microphone-cli` | Short-lived commands, systemd reconciliation, the level daemon | Read and change the settings, calibrate, diagnose, apply the saved state |
| `biglinux-microphone-probe` | Short-lived | Diagnostic measurements |

Nothing of the filter stays resident: `biglinux-microphone.service` runs `autostart` once at each start of WirePlumber, and the level daemon (`biglinux-microphone-agc.service`, the internal `agc` command) runs only while a microphone has a range for it. It sleeps until the graph, the settings file or its own audio frames give it something to do, reads volume and mute from the microphone's `Props` and writes through `wpctl`, so WirePlumber keeps the ALSA mixer policy.

## Settings

The settings live in `$XDG_CONFIG_HOME/biglinux-microphone/settings.json`, else `~/.config`; the applet resolves the same place. A lock file beside it serializes writers. Edits are merged against their original snapshot: unrelated fields another program changed survive, and a conflicting change to the same field is reported. A malformed file is reported and left untouched; `settings` and `status` load strictly too.

Saved intent, effective settings and the observed graph are three readings. A master bypass changes the effective settings without erasing each effect's choice. The saved model is the person's choice and the running graph reports the model it loaded: the settings know DFN3 and DPDFNet, and a file naming any other loads as DFN3.

## Applying changes

`biglinux-microphone-cli set` saves a setting and applies it; BigSound's window and the applet both go through it. `microphone show|render|set|reset <key>` reads and changes one microphone's own chain, which BigSound keeps in its `microphone-chains.json`.

The filters run inside each microphone's converter, where BigSound's `processing.lua` loads them: `pipeline::capture` renders the settings into the `microphone` and `capture` keys of BigSound's `bigsound-devices` mirror, and the command publishes them through `bigsound-core` after each settings write, with the settings' lock released. The graph keeps one shape: a switched-off effect stays in place with neutral controls, so a setting reaches it as a control and recording programs keep their stream; a new noise model loads that model's graph.

The echo canceller runs inside WirePlumber: `pipeline::capture` renders its mode into the `echo-cancel` key, and `processing.lua` decides by the output in use whether to load it, as the smart filter of the default microphone, and says why in the `canceller` key of the `bigsound` metadata, which `status` and `doctor` read. While it runs, the script moves that microphone's graph into the canceller's converter.

The voice filter is BigSound's: its WirePlumber script makes a sink, `output-biglinux`, that chosen programs and browser tabs play into, and a filter-chain behind it that reads the sink's monitor and plays on the default device, whatever the microphone's switch says. `pipeline::voice_filter` renders the output filter's settings into the `voice-filter` key of the mirror. A new model, channel mode or control reloads the chain while the sink keeps its streams, a WirePlumber hook keeps the sink from becoming the default, and the `cleaning` key says why the filter is loaded or not.

## Calibration and listening back

`calibrate` sets a microphone's volume while somebody speaks. A saved range (`level-range`) starts the level daemon, and `level-range off` clears it. `listen-back` plays the processed microphone two seconds late until its standard input closes or SIGTERM arrives, so it ends with the window that started it. A calibration pass that receives SIGTERM puts the volume back; SIGKILL or a power loss cannot.

## Latency

The reports are planning estimates, not end-to-end measurements. Native DFN3 and DPDFNet-2 delay 1919 and 2880 samples at 48 kHz, measured through the packaged LADSPA plugins with attenuation off; DPDFNet-2 also declares its delay on its latency port. With the voice gate on, every denoiser holds its output to 3168 samples (66 ms) so the Silero detector decides on each sample's own input; the report adds that as a `voice-gate` stage. The output chain never runs the voice gate. Device, application and network buffering stay outside the estimate.

## Subprocesses and monitoring

Programs run through big-os-kit's `subprocess` (big-gtk-kit), from argv arrays and an allow-list of absolute paths, with bounded output and a deadline; a run that waits for the program's output starts it in a process group of its own, killed when the program ends or the deadline passes, so nothing it leaves behind holds the run. An empty allow-list denies every program. The audio monitor reuses its FFT plans, windows and buffers, and drops frames rather than block a real-time writer.

## Translation

The gettext domain is `biglinux-microphone`: the applet's QML `i18nd` calls and the engine's sink name share `microphone/po/`. The package installs only the catalogs `microphone/po/LINGUAS` approves; see [translations.md](translations.md).

## Failure boundaries

Settings, generated arguments, service state, plugin availability, graph creation, routing and hardware fail apart: diagnose them apart. A successful command or a node present is not proof of useful denoising. Unit tests do not prove hardware latency, intelligibility, echo performance or the absence of XRUNs; BigSound's `scripts/test-capture.py` and `scripts/test-routing.py` run the graphs, the canceller and the voice filter in a private session, and [packaging.md](packaging.md) draws the package boundary.
