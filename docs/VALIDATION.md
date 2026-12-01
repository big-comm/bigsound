# BigSound validation

Run from a clean checkout on Linux with Rust stable, GTK >=4.24, libadwaita >=1.10,
gettext and Python 3. The installation script is not a test: it changes the
user's services and audio routing. The validation scripts use offline DSP
processing or explicitly private D-Bus/PipeWire instances.

```bash
CARGO_TARGET_DIR=/tmp/bigsound-target ./scripts/validate.sh
BIGSOUND_TEST_SESSION=1 CARGO_TARGET_DIR=/tmp/bigsound-target ./scripts/validate.sh
cargo audit --deny warnings
python3 scripts/check-publication.py . --history
```

`cargo-audit` and ShellCheck are optional to the local convenience script;
their checks are mandatory before publication and run in CI. The session
and routing integration tests need PipeWire 1.6.10 and WirePlumber 0.5.18
or later (`pipewire`, `pipewire-pulse`, `wireplumber`), `pactl` (libpulse 16
or later, for `-f json`), `pw-cli`, `pw-link`, `pw-dump`, `pw-cat` and
`dbus-run-session`; GTK smoke testing
additionally needs `gtk4-broadwayd`.
Each runs a private PipeWire, pipewire-pulse and WirePlumber with hardware
monitors disabled and BigSound's drop-in and script in private XDG
directories, and does not connect to the user's audio sockets. Fake output
devices carry `device.api` like real ones: null sinks, whose graphs report
their controls in Props once they have run, and a pipe sink whose processed
output the test reads. `LADSPA_PATH` points PipeWire at the plugins under
test: a device graph loads plugins only from the LADSPA search path.

The session test (`scripts/test-session.py`) runs its scenario with no
BigSound program running between the commands, so every `bigsound` command
proves it works alone. It checks every control, the depth alias and every profile in the
live graph, Automatic against a chosen profile and an output taken for a
headphone, presets (a Unicode name, rename in place, import with a name clash
and a rejected file, a path-like name kept in the profiles directory),
invalid input, concurrent writes, writes that fail while another program
holds the lock on the files and leave the confirmed controls in place, and a
write refused while WirePlumber is down. Profiles installed on the host
in `/usr/share/bigsound/profiles` load too, so the test requires the bundled
ones among those listed. It removes and recreates the device 26
times, as a reconnecting Bluetooth device would, and requires each new
graph to hold the controls again. Through the pipe sink it captures the
processed audio across all profiles, the impulse responses of every HRTF
mode and BigEq's response.

The session test also runs BigSound's units as the package ships them
(`crates/cli/data`, `ExecStart` pointed at the build) in a systemd user
manager of its own: `/usr/lib/systemd/systemd --user` on the session's
runtime directory and bus, its unit path holding only those units, a
`wireplumber.service` that runs the session's WirePlumber and the few
targets a manager needs, so nothing of the host's loads and the units'
output goes to `user-manager.log`, not the host's journal. `systemd-analyze
--user verify` passes on them, and `systemctl --user enable` links
`bigsound-sync.service` into `wireplumber.service.wants` and
`bigsound-faults.path` into `default.target.wants`. WirePlumber starts
without its state: bigsound-sync.service runs and the mirror holds again
every entry it held. With the Headphones file changed (BigEq at 1 kHz from
4 to 5 dB, as a package update would change it), `systemctl --user restart
wireplumber.service` runs the sync again, the device's entry and the live
graph take 5 dB and `revision` goes one up. bigsound-faults.path creates the
fault folder with mode 0700; a lone fault file of a process that is gone
starts notify-faults, which removes it and exits, and the path unit stays
waiting. With PyGObject, a notification server on the private bus then
checks one notification per failing module, none for a second graph of the
same module, a stale file removed while a fault stands, a click asking
`systemd-run` for the window (a stand-in that refuses and says what it was
asked, which notify-faults logs), the notification withdrawn and
notify-faults ended once the faults go, and no notification while the
window owns its name. Without systemd, the test runs `bigsound sync` alone
and says so.

The routing test (`scripts/test-routing.py`, also run by
`BIGSOUND_TEST_SESSION=1`) plays a tone from an application that follows
the system output, with laptop speakers (ALSA, priority 1009), a Bluetooth
speaker (`bluez5`, 1010) and a USB microphone with a headphone jack (ALSA,
1109). Each check waits for its state and requires it to hold for one
second, long enough for processing.lua to settle: the application plays
on the device chosen in the sound menu, its profile is active, no BigSound
sink exists, and every other device's graph holds that device's own
profile. It covers sound-menu switches, a Bluetooth device appearing and
reconnecting, the Bluetooth speaker taken for a headphone (Automatic then
picks Headphones), the USB microphone not taking the output, controls adjusted
per device, the on/off choice `bigsound sync` publishes when the session
starts, as bigsound-sync.service does, and turning processing off and on while the tone plays: the
laptop output goes dry at the tone's own level and back to the processed
level, with the laptop's controls rather than the graph's defaults. A stream
named and shaped as an echo canceler's reference (`echo-cancel-sink`,
capturing a monitor) must hold the controls of the device it captures, take
live control changes, and lose its graph when processing goes off. When the
host has the BigLinux microphone app installed, its WirePlumber policy picks
the device the reference captures and links it only while a program
records, so the test keeps a recording stream open.

A second session covers Clearer voice, with the microphone app's WirePlumber policy
installed. Before anything is chosen there is no `output-biglinux` and
`processing.lua` tells `cleaning` = `{"loaded": false, "reason": "none"}`. A
program remembered with `bigsound voice remember` makes it load the sink and
the chain behind it: the program's stream plays into the sink, the chain's
capture reads the sink and its playback plays on the speakers, and
`cleaning` tells it loaded for a choice. A voice-like buzz in 2 s bursts at
-28 dBFS under white noise at -45 dBFS, recorded from the speakers'
monitor, keeps its voice within 6 dB and loses at least 20 dB of noise
between the bursts (measured -45.0 to -130.5 dBFS, voice -29.2 to -31.4).
Forgetting the last program unloads both. Two tabs of one browser play: a tab
chosen as the window chooses it (its `voice.stream.<serial>` entry in the
`bigsound` metadata) moves only that one into the filter, a third tab of the
same browser stays on the speakers, and WirePlumber stores no target for the
browser. A tab refused returns to the speakers, a tab that ends takes its
entry with it (`voice-cleanup.lua`), and with nothing chosen the filter goes.
`bigsound voice remember browser` saves the browser and writes
`voice.program.browser` into `bigsound-devices`; the browser's tabs then play
through the filter, a new tab from its first link (WirePlumber's linking log
shows no other target), except a tab refused in the window. A new intensity,
model and channel mode, set through the microphone app's command line, each
load the chain again: for four seconds after each the sink keeps its id, the
links into it keep theirs and the tabs stay running. Invalid settings are
refused, and choosing the filter sink in the sound menu leaves the speakers
the default. A fault mark on the model's plugin refuses the filter and its
tabs play on the speakers until `bigsound reset-faults`; WirePlumber killed
twice before a load ran 5 s marks the model at the third load. `bigsound
sync` changes none of it; a WirePlumber restart keeps the remembered browser
and drops the choices per tab; forgetting the browser unloads the filter. The
default sink stays the speakers throughout.

A third session covers several outputs at once, with the laptop speakers
(the default, BigSound's chain) and the pro-audio interface (Original sound,
no graph). With one output no converter holds `sync:Delay (s)`. After
`bigsound outputs <laptop> <interface>` the application's stream is linked
to both, the interface's monitor records the tone at its own level (-23.0
dBFS) while the laptop pipe plays it, and a second program sent to the
laptop through `target.object` in the default metadata, as the Programs
page sends one, stays on the laptop alone. The delay oracle is the
`Latency` params of each sink's input ports in `pw-dump`, at the clock of
the `settings` metadata: the interface, faster by BigLoud's 77-sample
lookahead, holds `sync:Delay (s)` = 1.604 ms and the laptop 0. `outputs sync
20` moves the interface to 21.604 ms, `outputs sync -20` moves the laptop to
18.396 ms and the interface to 0, and the logs of PipeWire and
pipewire-pulse (`spa.audioconvert` at info level) count no filter graph
loaded across both. The interface disconnected leaves the stream on the
laptop; connected again, it is linked and delayed as before. `outputs
single` takes the extra links out, both converters log the delay removed,
and the laptop's chain keeps its controls. Without
`multi-output.lua` the stream never reaches the second output, and the
check fails there. Not measured: the delay a real Bluetooth or HDMI output
adds beyond what its ports report.

No BigSound process stays running: `bigsound sync` exits once it has
published the files, and `bigsound notify-faults` exits once no plugin
fault stands. Clearer voice runs no process of its own: WirePlumber hosts the
filter. BigSound's WirePlumber script runs a timer only while it steps the
HRTF gains of a mode change, and for 500 ms after a change of what the echo
canceler or the Clearer voice filter should be.

## What each layer establishes

| Layer | Evidence | Limit |
|---|---|---|
| Unit tests | filters, delay, peak safety, invalid values, subprocess deadlines, persistence and control validation | deterministic inputs, not all numerical possibilities |
| Full DSP chain | all 6 profiles at 8, 16, 22.05, 44.1, 48, 96, 192 and 384 kHz; poison recovery, mono centering, sample-peak ceiling; Studio Reference passes a clipped master bit for bit, delayed | the Rust modules only; the HRTF stage runs in PipeWire. The chain check uses sample peaks; true peaks are checked per module |
| DSP modules | BigBass harmonic ratio across levels, no fundamental on the harmonic path and noise gate; BigClarity alias below −80 dB at maximum drive; BigSpace side response without a dip; BigCross delay and flat mono sum; BigEq magnitude within 0.1 dB of the cookbook bands at 48 and 44.1 kHz, gain changes without a step; BigLoud clean bass under compression, true peak within 0.1 dB of the ceiling for sines up to 12 kHz at any phase, the lookahead bound at limiter releases of 5, 10, 50 and 200 ms, a release change without a gain step, the limiter turned off keeping the ceiling while the controls ramp, and the makeup expander: a −60 dBFS floor keeps its level, quiet notes keep a steady gain and a fade does not pump | steady test tones, not program material |
| Allocation counter | process, parameter update and reset allocate zero times after construction | covers the Rust chain, not PipeWire/GTK |
| LADSPA ABI | actual .so lifecycle, null controls/audio, invalid rates, in-place buffers and irregular block sizes; BigLoud's ceiling at limiter releases of 5 to 200 ms, and with the limiter off its input unchanged, delayed; BigDeEsser's input unchanged bit for bit at ratio 1 and its band lowered at ratio 4 | assumes host supplies valid non-null pointers and adequate buffer lengths |
| Stress/performance | complete chain with profile switches and resets, blocks of 64/256/1024 at four rates | offline throughput on one machine, not a hard real-time guarantee |
| Private session | real CLI, alone, WirePlumber script and device graphs, live controls and the depth alias, Automatic and the headphone answer, presets (save, rename, import, delete), concurrent requests, failed-write rollback, plugin faults reported and cleared, `bigsound doctor` on the live graph, 26 device recreations, captured processed audio, impulse responses of every HRTF mode against the shipped files of both head models, the device key `<sink>::<active port>` across an ALSA-profile and a UCM socket, each socket's own entry applied with no BigSound program running, an HRTF mode change without a bend above 0.08, the KEMAR switch (graph loaded again with the controls of its entry, a device coming back playing KEMAR, carried by a preset), a SOFA file loaded with `bigsound head-model load`, refused when damaged, carried by an exported preset and its grid rebuilt when chosen (with `BIGSOUND_SADIE_DIR`), BigEq's live response, a headphone correction imported from an Equalizer APO file playing the cookbook response of its filters and preamp on both channels within 0.1 dB, refused for a `Channel` line, and flat again bit-exact once removed, Original sound (an impulse bit-exact with no BigSound node in the converter, controls refused, no graph back when another device's angle changes, nor when the device comes back or WirePlumber restarts, the limiter alone on a Bluetooth output, also when it comes back, the whole graph back with BigSound) | null and pipe sinks, not physical ALSA/Bluetooth/HDMI devices |
| Private routing | real WirePlumber policy and pipewire-pulse: sound-menu choices, Bluetooth device appearing and reconnecting, USB microphone ignored, live on/off with measured dry and processed levels, a device playing again after a suspend reported live with no later event, per-device profiles in every graph, a Bluetooth device holding its limiter on at −1.5 dB under a 0 dB profile, a Bluetooth speaker taken for a headphone, a pro-audio interface in Original sound with no graph while it plays, a USB microphone asked once whether it records and played in Original sound on the answer, the echo canceler reference's graph, voice cleanup per tab and per program, the Clearer voice filter's sink and chain loaded, reloaded, refused and marked | fake null and pipe sinks, not physical devices; the WirePlumber version is the distribution's |
| GTK | Broadway startup and hidden-Wayland 2× captures of every page with page/profile synchronization; the mixer pages driven through AT-SPI against fake sound cards, each write checked in `pw-dump`; write coalescence/order, number formats, the volume in dB, channel names and the bundled profiles against the slider ranges as unit tests | fake cards, not physical ALSA/Bluetooth/HDMI devices; radios, check boxes and dropdown choices checked by hand; no prolonged interactive regression coverage |
| Security | RustSec and heuristic publication scan of candidates and reachable history | a clean scan does not prove absence of confidential context |

The stress duration is **simulated audio time per rate/block combination**.
For a longer run, use `BIGSOUND_STRESS_SECONDS=600`. The harness records
wall time, realtime factor, p99 and maximum block processing time. Compare
against the block deadline (`block_frames / sample_rate`) and repeat under
controlled CPU load when investigating underruns. Do not turn
machine-dependent performance numbers into brittle CI assertions.

## Cost of processing in the device

Measured in a private session (PipeWire 1.6.10, WirePlumber 0.5.18,
i5-13400): with a null output playing a 200 Hz tone, the main `pipewire`
process used 3.2 % of one core with the graph and 0.17 % without.
Processing on adds no node: the graph lives in the output's converter.

On an older laptop, an i3-2375M (Sandy Bridge, 1.5 GHz, PipeWire 1.6.11),
with 40 s of music-like stereo playing into a null output marked
`device.api = alsa`, the `pipewire` process used 5.6 % of one core in
Natural over 20 s, read from `/proc/<pid>/stat`, and `pw-top` showed each
2048-sample block processed in 2.4 ms; with the depth Off, 4.7 % and
2.0 ms. A capture of that output is bit-identical to one of the graph that
ran BigBass and BigClarity per channel and every voicing's convolvers.

The correction label (`big_correction`, one instance per channel), timed
through its LADSPA entry points on 1024-sample blocks at 48 kHz on the same
i5-13400, two rounds: 0.6 ns per sample flat (no correction: the audio is
copied, no filter runs), 30 to 34 ns with 10 bands, as an AutoEq file sets,
and 48 to 50 ns with all 16 bands, per channel. BigEq with its six bands
active takes 22 to 32 ns per stereo frame in the same run. Ten bands on two
channels at 48 kHz are about 3 ms of CPU per second of audio.

Turning processing on or off swaps the graph at once, which clicks: with a
200 Hz tone at -23 dBFS, the peak second difference of the output reached
0.05 to 0.27 at the switches, against 0.0003 processed and 0.0001 dry in
steady play.

## Original sound

Measured by `scripts/test-session.py` in a private session (PipeWire
1.6.10, WirePlumber 0.5.18) on the pipe device, with a 441 Hz tone
playing: the converter held no graph 0.06 s after `profile apply
original`, and the whole graph again 0.06 s after `profile apply
BigSound`. Across both switches the output held one run of silence of 46
to 89 ms and one of 2 ms. A device in Original sound adds no delay: its
converter holds no graph. On Bluetooth the limiter graph adds the
limiter's 77 samples at 48 kHz.

## Echo canceler reference

The microphone app's echo canceler takes its reference from the output's
monitor, which carries the sound before the device's graph. BigSound loads
the same graph into the reference stream's converter, where it runs on the
stereo monitor ports before the stream mixes down to the canceler's mono:
a stand-in reference captured the mean of the processed device output with
a residual of -96 dB.

How much echo a linear canceler can remove with each reference, measured in
a private session (PipeWire 1.6.10, WirePlumber 0.5.18): a speech-like
signal plays on the laptop pipe sink with the Laptop Speaker profile; the
pipe's processed output, mixed to mono and given a -80 dBFS noise floor, is
the microphone; a 512-tap NLMS filter adapts for 20 s and the echo return
loss enhancement is read over the last 8 s.

| Processing | Reference | ERLE |
|---|---|---|
| off | monitor | 53.3 dB |
| on, Laptop Speaker | monitor, without the graph | 5.3 dB |
| on, Laptop Speaker | reference stream with the graph | 63.5 dB |

The noise floor bounds the figures; with processing on the echo is louder,
so the bound is higher. The microphone app's own canceler was not measured
here: the private session has no acoustic path, and the simulated one
through pipes added a variable delay that kept it from converging even
without processing.

## Audio boundaries and listening

DSP constructors accept finite rates in 8–768 kHz; the checked test matrix
ends at 384 kHz. LADSPA returns a null instance for unsupported rates.
Non-finite audio becomes silence; abnormally large finite input is bounded
to ±16 before stateful processing. Ordinary finite bypass audio is unchanged
inside that bound. Public DSP controls clamp to the supported range;
non-finite controls use defaults. D-Bus rejects invalid controls instead of
advertising values different from the DSP's clamped state.

The last stage is a stereo-linked limiter with 1.5 ms lookahead and 4×
true-peak detection (BS.1770-4 Annex 2) in its detector; it adds 77
samples of latency at 48 kHz, reported on its `latency` port. PipeWire 1.6
reads that port but does not add it to the node's Latency parameter. The
device applies its own volume once, in its hardware mixer when it has one;
the graph maps no volume, since a device graph would otherwise apply the
volume a second time inside BigLoud. BigBass and BigClarity build their harmonics with
Chebyshev polynomials of the band normalized by its peak envelope; BigClarity
band-limits its input to a quarter of the sample rate, so its 2nd harmonic
cannot alias. Every control of the six Rust modules ramps over 20 ms, except
BigLoud's `release_ms`, a time constant: a new release changes how fast the
gain recovers from where it is, so the gain never steps. BigDeEsser's
threshold and ratio need no ramp: the band's gain moves to a new curve
over its 1 ms attack or 50 ms release. BigEq
recomputes its coefficients every 8 samples while a gain ramps and keeps
the filter state. PipeWire's mixer takes a new gain at once, so BigSound's
WirePlumber script crossfades a move of the HRTF amount in up to 16 steps
15 ms apart; `scripts/test-session.py` holds the peak second difference
of a 200 Hz tone across four moves under 0.08, against 0.20 with the gains
set at once. An HRTF mode change loads the graph again, with the new
voicing's impulse responses. Crossfeed is first-order
stereo filtering plus 0–300 µs of extra delay, without Atmos decoding or
head tracking.

Before approving an audio release, listen at moderate levels with matched
loudness against bypass, using speakers and headphones. Check vocals,
percussion, bass-heavy material, hard-panned channels, mono and silence;
inspect distortion/aliasing when changing drive and frequency. Perform
Bluetooth/HDMI hotplug, suspend/resume and a user-session PipeWire restart
on the target distribution. These hardware/listening checks are separate
from automated validation and must be recorded honestly.

## HRTF impulse responses

`data/hrir/` holds the impulse responses of the spatialization stage, one
natural and one intense set per head model and speaker angle (azimuth 15 to
90° in steps of 5 and 47°, elevation -15, 0, 15 and 30°: 272 files, 2.8 MB,
about 1.4 MB compressed), generated from the SADIE II D1 (Neumann KU100) and
D2 (KEMAR) HRIRs; `data/hrir/NOTICE` lists the source, license and
modifications. SADIE II measures no elevation of -20, -10, 10, 20 or 40°, so
the grid takes the measured ones in that range rather than interpolating. To
regenerate them, download `D1_HRIR_SOFA.zip` and `D2_HRIR_SOFA.zip` from
Zenodo record 12092466, extract them into an empty directory and run, with
numpy and h5py installed (about ten minutes):

```bash
python3 -I scripts/make-hrir.py D1_HRIR_SOFA/D1_48K_24bit_256tap_FIR_SOFA.sofa \
    D2_HRIR_SOFA/D2_48K_24bit_256tap_FIR_SOFA.sofa
```

The script checks each file's sha256, prints the mono and side responses
(1/3-octave; the source relative to its mono response at 1 kHz, both sets in
dB re input) and the interaural delay of the source and of the sets at 30°
and 47° on the horizon, how far it moved the sets to the dry delay, the
range of the natural sets' mono response and the worst deviation of the
intense sets from their mono and side targets, and writes byte-identical
files for the same input: `--check` builds them again and fails unless the
files in `data/hrir/` are the same, byte for byte.

Every set is moved, its four paths together, so that the graph's dry path,
delayed by 99 samples, cancels least against it when the two are mixed
(`bighrtf:amount`; see [processing.md](processing.md#spatialization-hrtf)).
The KU100's intense set at 47° on the horizon already sat there and is
byte-identical to the set shipped before the grid. The others moved: the
KU100's natural set at 30° by -3 samples, the KEMAR's intense set at 47° by
-4 and its natural set at 30° by -8, each losing that many samples of its
faded tail and keeping its 1/3-octave mono response within 0.01 dB (KU100
natural), 0.02 dB and 0.11 dB, its side response within 0.06, 0.79 and
0.53 dB, the larger differences below 100 Hz, where the side response is
17 dB and more below the mono one. `crates/qa/tests/hrtf_blend.rs`
measures the blend on every shipped set at 25, 50 and 75 %: its pink-noise
level stays between the dry path's and the set's, within 0.3 dB, and it
cancels at most 3.3 dB (natural) and 2.8 dB (intense) with mono input, never
deeper than the set's own direct and cross paths do.

Above 250 Hz the intense set ends
5 ms after its direct peak: the reference preset's paths keep under -43 dB of
their energy past that point, and a longer tail is heard as an echo. Below
250 Hz a separate side correction brings the bass to the preset's mono
balance; its tail stays under -60 dB. With the Headphones equalizer, the set
is within about 0.8 dB RMS (mono) and 1.0 dB RMS (side) of the reference
preset's measured responses per 1/3 octave. Only 48 kHz files ship: PipeWire's convolver resamples an impulse
response to the graph rate when it loads it.

The same method gives the KEMAR sets. Its intense set at 47° comes within
4.4 dB of the targets from 30 Hz to 16 kHz (KU100: 4.1 dB), with a 530 µs
interaural delay. Its natural set at 30° is flat from 100 Hz to 12 kHz
within -3.1 to +0.3 dB (KU100: -1.0 to +0.3 dB): the two speakers at ±30°
cancel 8.5 dB deep around 1.7 kHz at the KEMAR's ears (KU100: 4.9 dB), and
the center equalizer lifts at most 6 dB. Over the whole grid the natural
sets stay within -6.5 to +2.8 dB (KU100) and -7.9 to +5.1 dB (KEMAR), and
the intense sets within 5.2 dB (KU100) and 8.2 dB (KEMAR) of the targets,
the extremes at the widest angles and the lowest and highest elevations.

The private session test sends an impulse through each channel of a device
graph with the other modules neutral and requires the captured responses of
every mode to match the files of the head model in use within -40 dB, and
those of the other head to miss by more than -20 dB, at 47° on the horizon
and at 60° and 15° up, after setting `bighrtf:azimuth` and
`bighrtf:elevation` loads that angle's files. At an amount of 0.5 it
requires the capture to be the set plus the dry impulse 99 samples in, with
the gains the graph reports, within -40 dB, and to miss with the impulse a
sample earlier or later; off, natural and intense
came within -96 dB with the KU100 and -107 dB with the KEMAR, and the other
head's files missed by +3 to +5 dB. The natural set has a 304 µs interaural delay below
1.5 kHz, the intense set 525 µs.

## Head models from SOFA files

BigSound builds the natural and intense sets of every angle of the grid
from a SOFA file the person loads with the processing of `make-hrir.py`, ported to Rust on FFTW's double
precision transforms (`crates/core/src/hrir.rs`), with libmysofa reading
the file (`sofa.rs`). libmysofa checks the file, resamples it to 48 kHz and
interpolates between measured directions; BigSound also refuses sampling
rates outside 8 to 384 kHz, measurements longer than 65536 samples, more than
100000 directions, delay arrays that do not match the measurements, values
that are not numbers, negative delays or delays over 50 ms, and files over
64 MiB. A measurement whose first arrival comes more than 1 ms in is moved
earlier, all four paths together, so the natural set's 256 taps hold it. The
file is read in a child process, the `bigsound` beside the program that
loads it run with the internal `build-head-model`, limited to 2 GiB of
address space and 60 s of CPU, confined by Landlock to writing in the new
directory of its sets and denied every new socket by a seccomp filter
(`confine::tests` tries both); a crash, an exhausted limit or a 120 s wall time
refuses the file, kills the child's process group and removes everything it
wrote, and the window or command that loaded it keeps running. The sets
move into place only once all of them are built.

On the SADIE II files `make-hrir.py` reads, the port reproduces all 272
shipped sets: the largest sample difference is -144.7 dB (D1) and -145.4 dB
(D2) re each file's peak, the 32-bit float rounding of the files; their
1/3-octave mono and side responses agree within 0.0002 dB from 30 Hz to
16 kHz. The test that measures
this runs when the files are at hand:

```bash
BIGSOUND_SADIE_DIR=<folder with D1_48K_24bit_256tap_FIR_SOFA.sofa and D2_…> \
    cargo test -p bigsound-core --locked -- --include-ignored sadie_sets_match_bundled
```

Without them it is reported as ignored. Building the 136 sets of the grid
from the 36 MB D2 file takes 2.3 s in the confined child of a release build,
reading it included. A model stored before the grid holds one natural and
one intense set, and one stored before the separated voicing lacks its
sets; choosing it again (`bigsound head-model sofa:<sha256>`, or the
window) or `bigsound sync`, which runs at each start of WirePlumber,
builds what is missing from the stored file. `scripts/test-session.py`
and `scripts/test-gui.py` take the same variable: the session test loads the D2 file with `bigsound head-model load`, captures the
device graph playing the built files (within -107 dB in every mode, the
KU100's files missing by +3 to +5 dB), refuses a truncated and a malformed
file and a missing file with exit status 1, keeps the model remembered,
imports an exported preset carrying the file on a clean data
folder, where it rebuilds the sets and plays them, builds the grid of a
model stored before it once `bigsound head-model` chooses it, and the
separated sets of a model without them once `bigsound sync` runs after
WirePlumber restarts with sound playing, the device's graph loading again
with the built files; without the
variable it prints that it skipped the SOFA part. The GUI test refuses a damaged file in the alert that offers
another, then loads D2 (or, without the variable, the MIT KEMAR file
libmysofa ships) through the file dialog: the row says it is building while
the window answers, then names the loaded file, the profile shows as
adjusted and the model's directory holds every set.

`crates/core/src/heads.rs` runs the parent's side against stand-in builders
(a refusal, a failure, a crash, a stall past the timeout, a success and a
rebuild): each outcome is reported and nothing but a whole model is left;
`crates/cli/tests/head_model.rs` loads hostile files through
`bigsound head-model load` (over 64 MiB, garbage, a bare HDF5 signature, a
FIFO, a link to one, a dangling link, a directory), each refused with its
reason and nothing stored; `crates/core/src/confine.rs` checks that the
confined thread cannot read or write outside its directory.

## Publication and reproducibility

Keep `Cargo.lock` committed and build with `--locked`; packaging uses
`--frozen` after a locked fetch. Packaging clears workspace release artifacts
while retaining dependency builds: normalized archive timestamps must not
allow stale Cargo fingerprints to reuse an earlier application binary.
The recipe remaps build/home paths so panic locations do not expose the
builder's machine identity even after stripping. Actions have read-only permissions, fixed
revisions and time limits. Review the diff, screenshots, SVG/PNG metadata
and author identity before committing or uploading. The publication checker also checks author/committer identities in history and
prints finding categories and locations, never the matched secret. It
checks the working tree and, with `--history`, all locally reachable blobs
and commit messages. It does not rewrite Git history or examine unrelated
repositories. No AI coauthor trailer is added by these workflows.

## Arch package recipe

`pkgbuild/PKGBUILD` follows the layout of the other `big-comm` packages. It
clones `big-comm/bigsound` (build-package points testing builds at the
`dev-*` branch) and versions the package by build date. To package the
committed state of your own branch instead, use the recipe copy in
[CONTRIBUTING.md](../CONTRIBUTING.md#build-and-install-from-source).

For a bounded CPU-load soak:

```bash
python3 scripts/stress-under-load.py target/release/bigsound-qa 600
```

This runs at most four load workers and reports peak DSP-process RSS; it does
not change system services, scheduler policy or global CPU settings. The script
starts itself in a systemd user scope limited to 2 CPUs, 1.5 GiB of RAM without
swap and idle I/O at 100 MB/s per disk, so the load stays off the rest of the
machine; without `systemd-run` it refuses to run.

## Native high-resolution GUI captures

The harness drives the real window, so it runs only inside a hidden Wayland
session, never on your desktop: a private compositor at least 1200x1000
logical pixels, with its own session bus and accessibility (AT-SPI) bus. It
refuses to start unless `WAYLAND_DISPLAY` names that compositor and
`GUI_SESSION_RUNTIME` names the session's private runtime directory, the
variable that marks the session as a hidden one.

The maintainers start that session with `gui-run`, a wrapper from their own
tooling that BigSound does not ship. It starts a headless compositor, a
private `dbus-daemon` with an AT-SPI bus, and sets both variables. With
another headless compositor, start the same buses and export
`GUI_SESSION_RUNTIME` yourself; only the `gui-run` setup is tested. The suite
runs at 1280x720 pixels and scale 1, the smallest screen BigSound supports, so
every journey also proves the window fits it; the README screenshots come from
a run at scale 2 and 2400x1600. Inside the session:

```bash
cargo build --release --workspace --locked
python3 scripts/test-gui.py --target target/release --theme light
python3 scripts/test-gui.py --target target/release --theme dark
```

Requires `big-shot` for the captures, `gapplication`, gettext, a
Brazilian Portuguese locale, the private-session tools above, a C compiler
with the PipeWire headers and PyGObject with AT-SPI (`Atspi-2.0`). The wheel
check sends real pointer input through the compositor's EIS with libei and
`eis_input.py` from the same tooling as `gui-run`
(`$BIGAGENTS_TOOLS/skills/linux-ui-a11y/scripts`, `~/.agents` by default).
`--capture DIRECTORY` selects the output directory (default
`validation-output/gui`, ignored by Git).

The harness adds private PipeWire, pipewire-pulse and WirePlumber
instances, test profiles and XDG directories, WirePlumber's state included.
The window does everything itself, a SOFA file loaded and Clearer voice included.
It does not attach to the user's display, audio server or physical devices.
`scripts/fake-card.c`, compiled by the harness, exports three sound cards to
the private PipeWire the way a session manager exports real ones: an
internal card (speakers, an unplugged headphone jack, two microphones), a
graphics card's HDMI with a stereo and a 5.1 profile and IEC958 formats, and
a Bluetooth headphone with SBC, AAC and LDAC. Each publishes its profiles and
sockets as `EnumProfile`, `Profile`, `EnumRoute` and `Route` params, a null
sink or source per profile device, and keeps what it is written. The
microphone app's command line is the built one beside the window, never the
installed one.

It captures its GTK views per theme at 2× scale through the application's
actions: Listen, Type of sound and Adjust to my taste, Listen playing a tone
loud, with Details open and quieter, Listen with Original sound chosen, with
the speakers muted and asking whether a USB output records, Advanced
settings, Equalizer, Type of sound after a profile is chosen, Advanced
settings with Amount changed and with the angles moved, Sound outputs,
Sound outputs with the HDMI device's More settings open, Devices, with the
headphones in Listening and speaking, with the receiver's mode unavailable
and with no sound card,
Sound outputs with the 5.1 channels and a test tone playing, with the
internal card off and answering No to Test the sound, Listen's Change where
the sound plays with the check boxes of several places and Listen playing on
two, Microphones with the headphone microphone kept off, Microphones, Speak,
its "?", its Change the microphone, with Details open, Voice sound in Custom
and More options, Programs with nothing playing, with two
programs playing and one recording, with a program sent to the TV and its card open, and with the voice
highlighted, the
diagnostic report with its technical details open, Adjust to my taste
with a preset saved in the window, and the alert of a change refused while
another program holds the files' lock.

A 1 kHz tone near full scale plays on the speakers: at 100 % the meters of
Home and Listen say "Too loud" or "Almost too loud", at 30 % "Good
level", and muted "Muted", so they read the sound after the output's
volume. On Listen, the first card names the output in use as `pactl` has
it, the meter rests with "Nothing playing", Details opens and closes the
analyzer, and Tab from Change where the sound plays reaches Details, the
volume and its number, Test the sound,
Improve the sound, Type of sound, Enveloping sound and Adjust to my taste in
that order. Original sound applied from the command line selects its tile,
says itself under Improve the sound and in the Sound outputs tag, and leaves
Enveloping sound, Bass, Clarity, Even volume and the way to Advanced
settings insensitive, until BigSound is applied again. The speakers muted
with `pactl` make the card say why, with Test the sound, and its Unmute
unmutes them in PipeWire; at 0 % its Show the volume gives the focus
to their volume. In Sound outputs, Test the sound links a `bigsound.test-tone`
stream to the speakers, then asks "Did you hear the sound?": Yes puts it at
rest, No says what the computer plays and at what volume, and Try another
device opens Change where the sound plays on Listen. A null sink with
`device.bus = usb` made the default asks whether it records, and Use the
original sound plays Original sound on it. The "Too loud" mark of Sound
outputs is not driven here:
the fake cards' sources give silence, and a virtual source fed full scale
is read as a monitor, which Microphones does not meter; a unit test checks
which strips take the mark, and `bigsound-audio`'s test checks the latch.

On Speak, opened by `input-view` and by `bigsound-app --input` on a window
already open and on a new one, the first card names the microphone in use
as `pactl` has it, with "You speak through this microphone" and the model,
the meter rests with "Microphone not in use now", and Tab from Change the
microphone reaches Details, the mute, the volume and its number, Adjust
volume for my voice, Hear my voice, Remove background noise, Light or High
quality, the "?", the intensity, Remove echo, Voice sound and More
options in that order. A test
source a recorder records, at 50 % (−18 dBFS), is offered by Change the
microphone with Adjust each microphone…; choosing it makes it `pactl`'s
default source, its meter says "Good level", Details opens and closes the
analyzer, and Adjust each microphone… opens Microphones with both. The noise
switch, Light and High quality, the intensity (by drag in the shared
capture entry first) and Remove echo reach the microphone app's
settings.json and its `show`, and Remove echo then reads what
`processing.lua` tells of the canceler; Adjust volume for my voice opens
the calibration, and Hear my voice links the listen-back nodes
in `pw-dump` until pressed again. In the Voice sound card, Podcast writes the podcast
curve to the settings and the shared entry, Custom shows the bands,
and Natural turns the equalizer off; in More options, Even out loud and
quiet speech and Microphone filters reach the settings and the shared entry,
Silence when I'm not speaking and Voice detection wait while Remove
background noise is off, a DFN3 tuning set on the command line shows its
note until Back to default, and Microphones opens the list of microphones.

On Listen, Change where the sound plays ends in Play on more than one place
at once…, which shows check boxes, the speakers checked, writes nothing yet
and puts the focus on an output not in use; Space checks it and Play on 2
writes both outputs to `device-controls.json` and links the player that
follows the output in use to both in `pw-dump`. The card then says "Playing
on 2 places", with a volume for each and Fix the sync, whose +40 ms
reaches the file, and the sidebar says "2 places"; Back to one place only
plays on the speakers alone again and keeps the sync. With the check boxes
open, the output in use changing outside the window keeps the speakers
checked beside the new one, and nothing plays until asked.

On the mixer pages it acts through AT-SPI, as a screen reader does, and
checks each effect in `pw-dump`: the volume of a socket at 120 % and the
note above 100 %, its mute, its extra delay in 10 ms steps, the
device-in-use radio following an outside default change, the formats read
back, a profile changed outside reaching the dropdown, the HDMI link opening
More settings with Volume of each speaker on (the section absent from the
strip and from More settings before it opens), a test tone linked to the
rear left channel alone, and both WirePlumber settings written and restored.
On Devices the sidebar counts the three cards, each card reads its model,
the headphones' Listening only and Listening and speaking are chosen from
their list with the pointer and change the card's profile, each with the
line of what it costs, the receiver's 5.1 warns inside its card while it is
in use and unavailable (`fake-card` makes its last profile unavailable on
SIGUSR1), and Connect Bluetooth headphones… starts the launcher the harness
installs under the desktop entry of Plasma's Bluetooth settings. A last
window, with the fake cards stopped, shows None connected and the empty
card with the Bluetooth button, and another one, whose data directories
hold no such desktop entry, shows it without. With the 5.1 channels open,
the mouse wheel over a volume scrolls the page and leaves the volume, and
after a click on the slider moves the volume and not the page. With the
internal card set to its Off profile from outside, Sound outputs names the
cause, kept out of the focus chain, and Turn on restores the duplex profile,
the best one, until its sink is back and the cause gone; Microphones offers
the microphone of the Bluetooth headphones in A2DP among its inputs, and
Use this microphone puts them in the call profile. On Programs, with
nothing playing: the card Nothing playing, the sidebar saying the same, no
section named and Computer alerts kept. Then, with a media player on the
session bus that plays from a child process and `pw-cat` streams for a game
and a recorder: a card for each under Playing and Recording, the sidebar
counting "2 playing · 1 recording", a card's meter at rest in silence,
reading a tone near full scale and resting muted, and the card gone with
its program; a program's volume and mute on its stream, Computer alerts in
WirePlumber's `route-settings`; "Playing on:" under each program's row
sending the game to the TV (the target in the metadata and the link) and
back to the device in use; Turn on every time in this program hidden until
Clearer voice is on, Volume of each side writing one side of the stream,
Tab reaching every control of the cards in order and the arrows moving a
volume; the recorder sent to what the speakers play (its line saying what
it listens to, never a file, and its volume on its stream); the player
matched to its stream and named after its MPRIS identity, what it plays
beside the name (title, artist and album), the local cover shown and an
http one refused, previous, play/pause and next in the open card reaching
the player, the card wider than the old 600 px page, and Clearer voice: the
game linked to the filter sink with the window's entry for it and the
filter loaded, Change where {program} plays waiting meanwhile, the card of
the filter's settings shown only then, Turn on every time in this program
saving the game in `voice-programs.json` and `bigsound-devices` and
forgetting it, the filter's quality written and shown back, the voice
turned off (the filter unloaded) and on again with its switch, and the game
out of the filter. At the end the window closes normally with Clearer voice
on: its entry goes and the filter unloads; a second window killed with
Clearer voice on leaves its entry until the game's stream ends, when
`voice-cleanup.lua` drops it. With the programs playing, the speakers' More
settings reads the format their node runs at in `pw-dump`. The help
journeys are in `scripts/gui_help.py`. The main menu offers What is
happening?…, Support report… and About BigSound after the presets. What is
happening? lists the nine symptoms in order, then the two kept; a
microphone muted from outside is unmuted from its symptom; Test plays the
tone; Measure 5 seconds opens a connection for the watch, which closes with
the finding or with the dialog, and on a sound chip that powers down Try it
writes one rule file after asking; a row with an arrow opens its page and
closes the dialog. Support report counts and removes that rule, says
`bigsound doctor --json` in plain words under Technical details (a summary
that counts the problem lines of the text report, a row per problem), and
Copy puts on the clipboard, read with `wl-paste`, exactly the text shown.
Copy for an AI assistant, opened from a symptom and from the report, shows
a text within 6000 characters that carries the symptom and names neither
the test host, nor its user, nor the home folder; its size is said with the
locale's grouping, Copy copies what is shown, and after each dialog closes
the window has the child processes and the PipeWire connections it had
before.

Home's service states are in `scripts/gui_home_states.py`, which
`python3 scripts/gui_home_states.py` also runs alone with test-gui.py's
options. A stand-in for the user's systemd owns `org.freedesktop.systemd1`
on the hidden session bus for those journeys only: it answers Subscribe
and RestartUnit, asks the test to restart the process it started for each
unit, and ends each job with JobRemoved, "failed" for PipeWire and
"dependency" for the others when told to fail. WirePlumber started with
BigSound's drop-in emptied (which also hides an installed copy) shows "The
enhancements were not loaded", and Restart the sound service restarts
`pipewire.service`, `pipewire-pulse.service` and `wireplumber.service` in
that order. WirePlumber killed three times shows the loop with its count,
both meters and Speak's sidebar row "Unstable" and the sound test
insensitive; the button reads "Restarting the sound service…" and waits
while the restart runs; one more kill shows "Restarting did not help", whose
Ask an AI for help opens the text that counts WirePlumber's departures;
the state ends once WirePlumber has run for a minute. PipeWire stopped
shows "The sound service stopped" on Home and in Listen's banner, never that
WirePlumber lacks BigSound's configuration, both meters "No sound service" and a
dash under the other pages (read as "No sound service"); a failed restart
shows systemd's results; the window recovers after Restart and after
PipeWire comes back by itself, and opened with PipeWire stopped it says so
on Home instead of the settings page. The window then has the child
processes and PipeWire connections it had before.

The window changes BigSound as the command does, each
change checked in the files under `~/.config/bigsound` and in
`bigsound-devices` as `pw-dump` shows it: Bass dragged through 18 values
reaches the speakers' entry and their `Props` at once and the files once it
rests, with one `revision` for the whole drag (the run prints the seconds
to the entry and to `Props`); a preset saved from the card plays, then is
renamed and deleted from its tile's menu; Headphones chosen as a tile;
processing turned off and on; and `bigsound set` from the terminal moves
the slider. With the files' lock held by the test as another program would
hold it, turning processing off ends in an alert that names the program
holding the settings, the files and the mirror unchanged, and the switch
back on.

It also checks window survival, distinct views, profile
synchronization and absence of GTK critical errors. All child processes are
stopped on exit.

GTK 4.24 gives a radio, a check box and an `AdwExpanderRow` no accessible
action, and a dropdown's list item one that chooses nothing, so choosing a
device, ticking a format, picking a codec or socket, the monitor strips
inside the collapsed expander, and the remember mark under a program are
checked with real pointer and keyboard input in a hidden session, by hand.
The test picks a card's mode in Devices with the real pointer.

The audio crate's own test runs against the private session of
`scripts/audio-session.sh`. It is ignored by default, so a plain `cargo test`
lists it as ignored rather than passed; `BIGSOUND_TEST_SESSION=1
scripts/validate.sh` runs it:

```bash
scripts/audio-session.sh --fixtures cargo test -p bigsound-audio --test live_session -- --ignored --test-threads=1
```

It follows a PipeWire restart, writes volume and mute against `pactl`, hears
a test tone loudest in the band of its 440 Hz in a tap's spectrum, and
writes a WirePlumber setting and an output's monitor mute, which `pactl`
reports on the monitor source while the output keeps playing.

### Cost at rest

Measured in a hidden session (`/proc/PID/task/*/stat` and context switches
over 60 s, frames as `wl_surface.commit` with `WAYLAND_DEBUG=client`), the
window on Sound outputs with nothing playing: no frames, at most one tick
and three context switches a minute, none of them on the PipeWire thread. With a
steady tone playing, the output's meter wakes the main thread 25 times a
second and draws nothing while the level holds; with a level that moves,
the bar redraws at the frame rate, about 8 % of one core here. On another
page, or with the window minimized, no meter exists and the cost is back to
the idle figures. On Programs with nothing playing, the window draws no
frames and its threads switch at most three times a minute, none of them
the PipeWire thread, while the media players are followed. With a program
playing silence or a steady tone and another recording, the cards' meters
wake the main thread 25 times a second and draw no frame while the level
holds; on another page they wake it no more. On Devices, which has no
meter, the window draws no frame and uses no CPU time in a minute, and its
threads switch three times, none of them the PipeWire thread.

Listen meters the output in use and analyzes its spectrum only while the
page shows and something plays. Measured the same way over 30 s with a
release build, a chord of 17 sines from 80 Hz to 8 kHz playing, at a load of
15 to 40: Listen 2.8 % of one core (the main thread 2.5 %, the realtime
thread that runs the FFT 0.23 %), with Details open 4.5 %, Home with its
meter alone 1.8 % (0.10 % on the realtime thread), a page without a meter
0.03 %; Listen with nothing playing 0 % and no wakeups.

This is a reproducible integration/capture smoke test, not a substitute for
screen-reader review, hardware testing or complete GUI fault injection.

## Profile writes

A profile reaches a device graph in one write of the device's entry in the
`bigsound-devices` metadata, which BigSound's WirePlumber script applies.
When the write fails, the command and the window keep the confirmed
controls and profile; the session test injects such a failure for a control and for a
profile.
