# Architecture

The microphone filter has no window of its own. BigSound's window (page Falar, `crates/gtk-app`) and the Plasma applet are its interfaces; the Rust backend owns persistent settings, policy and what BigSound's WirePlumber script is asked to load.

## Process model

| Process | Lifetime | Responsibility |
| --- | --- | --- |
| `biglinux-microphone-cli` | Short-lived commands / systemd reconciliation | Read/write settings, calibration, diagnostics, apply desired state |
| `biglinux-microphone-probe` | Short-lived | Diagnostic measurements |

Nothing of the filter stays resident: `biglinux-microphone.service` runs once at each start of WirePlumber, and the level daemon runs only while a microphone has a range for it.

## Status

`status` returns saved settings separately from observed PipeWire endpoints. The microphone graph exports its denoising flag and model identifier, so an absent filter cannot appear enabled just because its switch was saved. Idle/suspended endpoints are ready for clients, not proof of an acoustic result.

## Rust backend

In `crates/biglinux-microphone/`, `src/config/` contains the persistent settings model and policy, `src/pipeline/` builds desired PipeWire filter graphs and `src/services/` performs runtime I/O and reconciliation.

The persisted settings file is:

```text
$XDG_CONFIG_HOME/biglinux-microphone/settings.json
```

with the usual `~/.config` fallback.

Desired state and effective state differ: the saved model is the person's choice, and the running graph reports the model it actually loaded. The settings know two models (DFN3, DPDFNet); a file naming any other number, 12 included, loads as DFN3.

Both `settings` and `status` use strict loading: a malformed settings file reports failure and remains untouched.

Latency reports are planning estimates, not end-to-end measurements. Native DFN3 and DPDFNet-2 have separate reference delays (1919 and 2880 samples at 48 kHz, measured through the packaged LADSPA plugins with attenuation disabled; DPDFNet-2 also declares its delay on its latency port). With the voice gate on, every denoiser plugin holds its output to 3168 samples (66 ms) so the Silero detector decides on each sample's own input; the report adds that as a `voice-gate` stage. The output chain never runs the voice gate. Device, application and network buffering remain outside the estimate, and a different live plugin build still needs validation.

## Audio graph and routing

The backend integrates with the existing PipeWire daemon rather than launching a second audio server. BigSound's WirePlumber script hosts the microphone's graphs, the echo canceller and the voice filter from the settings this package publishes; WirePlumber policy is responsible for routing.

The voice filter is BigSound's: its WirePlumber script makes a sink, `output-biglinux`, that chosen programs and browser tabs play into, and loads a filter-chain behind it that reads the sink's monitor and plays on the default device, while BigSound sends a program through it, whatever the microphone's switch says. `pipeline::voice_filter` renders the output filter's settings into the `voice-filter` key of the mirror. A new model, channel mode or control reloads the chain while the sink keeps its streams, and a WirePlumber hook keeps the sink from becoming the default.

Model/plugin availability is runtime-dependent. A settings value naming a model is not proof that its plugin loaded successfully; diagnostics and graph observation are separate concerns.

## Calibration and monitoring

Volume can be adjusted manually or calibrated for a microphone (`calibrate`). A saved minimum/maximum range (`level-range`) enables the bounded automatic gain control, and `level-range off` clears it. The backend starts its gain-control service only when a saved device has a range.

Listen back (`listen-back`), the delayed live return, is how a person hears the result; it ends when its standard input closes or SIGTERM arrives, so it ends with the window that started it.

A calibration pass that receives SIGTERM puts the microphone's volume back. A forced SIGKILL or power loss cannot provide the same cleanup guarantee.

## Packaging boundary

See [packaging.md](packaging.md).

## Internationalization

The gettext domain is `biglinux-microphone`. English source strings are extracted from the applet's QML and the engine's sink name into `microphone/po/`. The package compiles only locales approved in `microphone/po/LINGUAS` to `/usr/share/locale/<lang>/LC_MESSAGES/biglinux-microphone.mo`.

## Failure boundaries

Keep these separate when diagnosing a problem:

- configuration serialization;
- policy/model selection;
- plugin availability;
- PipeWire graph creation;
- routing visibility;
- hardware capture/playback;
- package/runtime dependency compatibility.

A successful process exit does not prove acoustic quality. Unit tests do not prove hardware latency, intelligibility, echo performance or absence of XRUNs.
