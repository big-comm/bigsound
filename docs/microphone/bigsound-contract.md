# BigSound contract

BigSound offers voice cleanup per program and per browser tab. It moves the
chosen streams into a sink this project provides, and drives that sink through
`biglinux-microphone-cli`. This page is the contract both sides implement.
Its version is the `contract` field of the status, currently `1`; it changes
when a node name, verb or field below changes meaning.

## Version check

BigSound offers the feature when `/usr/bin/biglinux-microphone-cli` exists and
`biglinux-microphone-cli output-filter status` exits 0 with a JSON object whose
`contract` is a version BigSound implements. A release without the feature
answers `error: unknown command` on stderr and exits 1.

## The sink

| Property | Value |
| --- | --- |
| `node.name` | `output-biglinux` (stable) |
| `media.class` | `Audio/Sink` |
| `node.description` | "Voice cleanup (BigLinux)", translated; do not match on it |
| `factory.name` | `support.null-audio-sink`, owned by `biglinux-microphone-pwloader` |

Move a stream into it by node name, as `pactl move-sink-input` or the
`target.object` metadata do. WirePlumber's stream restore remembers such a move
per application, so a browser's other tabs follow unless BigSound targets each
stream itself.

Behind the sink, `output-biglinux-capture` reads its monitor and
`output-biglinux-out` plays the result on the default output device, with no
target of its own. BigSound's device graph on that device still processes it.
The sink's volume applies to what the person hears.

**Never the default.** A WirePlumber hook
(`output-filter-not-default.lua`) drops `output-biglinux` from the default-sink
candidates. Choosing it in a sound menu or with `wpctl set-default` leaves the
previous device as the default.

## Lifecycle

- `output-filter on` saves the request, starts
  `biglinux-microphone-output.service`, waits for the sink and its chain, and
  prints the status. The request is saved, so the sink comes back at login.
- `output-filter off` saves the release and stops the unit. The sink leaves the
  graph and WirePlumber moves its streams to the default device.
- BigSound turns the filter on while at least one program or tab is chosen, and
  off when none is.
- If the loader crashes, the sink goes with it: the streams play unfiltered on
  the default device while systemd restarts the unit (at most five times in
  30 seconds).

## Commands

| Command | Output |
| --- | --- |
| `output-filter on\|off\|status` | the status, one JSON line |
| `set output-model dfn3\|dfn3-ll\|dpdfnet` | `set output-model = dfn3` |
| `set output-intensity 0..100` | `set output-intensity = 70` |
| `set output-channels stereo\|mono` | `set output-channels = mono` |
| `get output-model\|output-intensity\|output-channels` | the value, as `set` takes it |

A failure exits 1 with `error: ...` on stderr. A valid value is saved even when
applying it failed; the status says what runs. Commands that write take the
settings lock, so concurrent calls run one after the other.

Status:

```json
{"contract":1,"version":"5.0.0","requested":true,"running":true,"sink":"output-biglinux","model":"dfn3","intensity":70,"channels":"stereo"}
```

- `requested`: somebody asked for the sink.
- `running`: the sink and its chain are in the graph; `null` when the graph
  cannot be read.

Every setting applies without disconnecting the streams in the sink. Intensity
is a live control. A new model or channel mode rebuilds the chain behind the
sink, which stays: the sound pauses while the chain starts, about one second
with DFN3, whose startup mute hides its first frames, and no measurable gap
with DPDFNet.

These settings live in this project's `settings.json`, under `output_filter`,
separate from the microphone's. BigSound changes them only through these
commands; the microphone window shows no output controls and points to
BigSound instead.

## Echo canceller reference

The canceller's reference is the monitor of the physical output device.
BigSound's device graph runs inside the device node, after that monitor, so the
reference misses it: with nonlinear stages in the device graph the measured
echo return loss enhancement drops from about 52 to 26 dB.

The agreed remedy is on BigSound's side: apply the same device graph, with the
same live controls, to the reference stream. That stream is:

| Property | Value |
| --- | --- |
| `node.name` | `echo-cancel-sink` |
| `media.class` | `Stream/Input/Audio` (an input stream, with input ports) |
| `stream.capture.sink`, `stream.monitor` | `true` |
| `node.link-group` | starts with `echo-cancel-`, shared with `echo-cancel-capture` and `echo-cancel-source` |
| client `application.process.binary` | `biglinux-microphone-pwloader` |
| linked to | the monitor ports of the physical ALSA or Bluetooth sink |

It exists only while echo cancellation is active (`aec_running` in
`biglinux-microphone-cli status`), and is linked only while some program
records. A route change or a setting change recreates it with a new id and
serial, so follow node additions by the properties above instead of keeping
an id.
