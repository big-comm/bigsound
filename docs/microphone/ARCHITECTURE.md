# Architecture — Filter noise

## Processes and ownership

A Python GTK4/libadwaita window, one Rust library (`biglinux_microphone`) and
three Rust entry points:

| Program | Responsibility |
| --- | --- |
| `biglinux-microphone` | Python window (`microphone/app/biglinux_microphone`), its live meter and tasks |
| `biglinux-microphone-cli` | Settings mutations, diagnostics, reconciliation and the level daemon |
| `biglinux-microphone-pwloader` | Host one PipeWire module in a client process |
| `biglinux-microphone-probe` | Diagnostic measurements |

The playback loader is a client of the existing PipeWire server, which
schedules its nodes with the rest of the graph. A plugin that crashes ends the
loader, not the server. `node.async` is an
asynchronous scheduling choice, not an adaptive-resampler switch; evaluate its
added cycle latency separately.

## State contracts

Desired preferences, effective processing settings and observed graph state are
different. A master bypass changes the effective projection without erasing the
user's sub-effect choices. The persistent JSON lives under
`$XDG_CONFIG_HOME/biglinux-microphone`, else `$HOME/.config`. Loaders and the
applet resolve that same location.

A stable sibling lock serializes participating writers. Edits are merged
against their original snapshot; unrelated external fields survive and a
conflicting change to the same field is reported. Invalid JSON is not silently
overwritten. Atomic replacement protects a single file; it is not a multi-file
transaction and does not by itself solve concurrent read-modify-write.

## Applying changes

`biglinux-microphone-cli set` saves a setting and applies it; the window and the
applet both go through it. `biglinux-microphone.service` reconciles at each
start of WirePlumber. `services/reconcile.rs` renders effective settings, compares them with
the previous applied snapshot, inspects actual nodes, updates live parameters
and reconciles only the affected loaders. Missing/error nodes and incomplete
updates cannot be represented as fully applied settings. Failures propagate to
callers.

The microphone's filters run inside each microphone's converter, where
BigSound's `processing.lua` loads them: `pipeline::capture` renders the
settings into the `microphone` and `capture` keys of BigSound's
`bigsound-devices` mirror, and the command publishes them through
`bigsound-core` after each settings write, with the settings' lock released.
The graph keeps one shape: a switched-off effect stays in place with neutral
controls, so every setting reaches it as a control and recording applications
keep their stream; a new noise model loads the model's graph. The echo
canceller runs inside WirePlumber: `pipeline::capture` renders its mode and
experimental switches into the `echo-cancel` key, and `processing.lua` decides
by the output in use whether to load it, as the smart filter of the default
microphone, and tells why in the `canceller` key of the `bigsound` metadata,
which `status` and `doctor` read. While it runs, the script moves that
microphone's graph into the canceller's converter.
The output filter's loader runs only while BigSound or the command line asks
for it. It holds the `output-biglinux` sink and, on a new chain shape, reloads
only the chain behind it on SIGHUP, so the streams in the sink stay
([bigsound-contract.md](bigsound-contract.md)).

Persistence, generated arguments, service state and plugin inference have
separate failure modes. Successful `systemctl` invocation alone is insufficient;
node presence is checked. Presence is still not proof of useful denoising, so
listening and measurement tests remain necessary.

## Interface and lifecycle

See [architecture.md](architecture.md) for the window: blocking
backend work runs on a worker with generation guards, rendering never writes
settings, and closing the window releases its monitor without requiring a
healthy audio server. The Plasma applet reads the status when it loads, when
`settings.json` changes, after an action and when its popup opens.

## Monitoring and subprocesses

FFT plans, windows, normalization and scratch buffers are reused. Visualization
is bounded and favors recent frames; hidden capture must not intentionally block
a real-time writer. The subprocess boundary uses argv arrays, explicit policies,
nonblocking Unix I/O, bounded captured output, full-operation deadlines and
process-group cleanup. An explicitly empty allow-list denies every executable.

The level daemon sleeps until the graph, the settings file or its own audio
frames give it something to do. It reads volume and mute from the microphone's
`Props` and writes through `wpctl`, so WirePlumber keeps the ALSA mixer policy.

## Dependencies and translation

Native target: Rust >= 1.98.1, Python 3 with PyGObject, GTK >= 4.22,
libadwaita >= 1.9, PipeWire >= 1.4, WirePlumber >= 0.5, systemd user services,
the speech-enhancement-native plugins and the SWH LADSPA plugins.

The gettext domain is `biglinux-microphone`. Python `_()` calls and QML
`i18nd` calls share the catalog. Extraction coverage is checked independently of
PO syntax and translation completeness.

## Tests and evidence

BigSound's `scripts/validate.sh` runs the portable gates. Under
`scripts/microphone/`, run `test-ui.sh` for the window in a headless session,
`test-pipewire.sh` for module loading in a private PipeWire, `test-routing.py`
for routing and levels with WirePlumber in a private session, and
`test-miri.sh` for the selected pure data-model tests. No
passing test constitutes an acoustic benchmark or an accessibility/visual-design
certification.
