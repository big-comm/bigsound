# BigSound validation

Run from a clean checkout on Linux with Rust stable, GTK4, libadwaita >=1.4,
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
integration test needs `pipewire`, `pipewire-pulse`, `pactl` (libpulse 16 or
later, for `-f json`), `pw-cli`, `pw-link`, `pw-dump`, `pw-cat`,
`pw-metadata`, `stdbuf`, `dbus-run-session`, `gdbus` and PyGObject; GTK smoke
testing additionally needs `gtk4-broadwayd`. It starts no hardware monitors
or session manager and does not connect to the user's audio sockets. The
daemon follows the graph through the private `pipewire-pulse` events, as it
does on a desktop.

The private bus has no systemd user manager, so `scripts/fake-systemd.py`
stands in for it: it serves `bigsound-filter-chain.service` with the calls
and signals the daemon uses, runs the engine when the unit starts and marks
the unit failed when the engine dies. The session test starts the daemon
with the engine stopped and requires it to report that within one second,
starts the engine through the daemon, then kills it and starts it again.

The routing integration test (`scripts/test-routing.py`, also run by
`BIGSOUND_TEST_SESSION=1`) adds `wireplumber`, `pipewire-pulse`, `pactl`,
`pw-metadata` and `stdbuf`. It runs a private WirePlumber with hardware
monitors disabled, an application playing audio, and fake output devices
named and prioritised like real hardware: laptop speakers / desktop jack
(1009), Bluetooth (1010) and USB (1109). It simulates a laptop gaining a
Bluetooth speaker and the desktop where the v0.7.2 bug was reported, and
checks the whole path (application → BigSound → one device) and the profile
after every connection, disconnection, sound-menu choice and on/off switch.
Each check waits for that state and requires it to hold for one second,
several of the daemon's 250 ms event batches.

The daemon does nothing while nothing changes: it reacts to
`pactl -f json subscribe` and `pw-metadata --monitor` events and has no
timer. To check, run the routing session with the daemon under
`strace -f -e trace=execve,clone,clone3` and leave it idle for 60 s with an
application playing: no process is spawned and the daemon's threads do not
wake up.

## What each layer establishes

| Layer | Evidence | Limit |
|---|---|---|
| Unit tests | filters, delay, peak safety, invalid values, subprocess deadlines, persistence and control validation | deterministic inputs, not all numerical possibilities |
| Full DSP chain | all 15 profiles at 8, 16, 22.05, 44.1, 48, 96, 192 and 384 kHz; poison recovery, mono centring, sample-peak ceiling | the Rust modules only; the HRTF stage runs in PipeWire. The chain check uses sample peaks; true peaks are checked per module |
| DSP modules | BigBass harmonic ratio across levels, no fundamental on the harmonic path and noise gate; BigClarity alias below −80 dB at maximum drive; BigSpace side response without a dip; BigCross delay and flat mono sum; BigEq magnitude within 0.1 dB of the cookbook bands at 48 and 44.1 kHz, gain changes without a step; BigLoud clean bass under compression and true peak within 0.1 dB of the ceiling for sines up to 12 kHz at any phase | steady test tones, not programme material |
| Allocation counter | process, parameter update and reset allocate zero times after construction | covers the Rust chain, not PipeWire/GTK |
| LADSPA ABI | actual .so lifecycle, null controls/audio, invalid rates, in-place buffers and irregular block sizes | assumes host supplies valid non-null pointers and adequate buffer lengths |
| Stress/performance | complete chain with profile switches and resets, blocks of 64/256/1024 at four rates | offline throughput on one machine, not a hard real-time guarantee |
| Private session | real D-Bus CLI/daemon, engine state before and after the engine runs, live PipeWire controls, concurrent requests, profile persistence, real partial-profile rollback, engine crash and restart, captured processed audio, impulse responses of every HRTF mode against the shipped files, BigEq's live response | no physical ALSA/Bluetooth/HDMI device or WirePlumber policy; systemd is a stand-in |
| Private routing | real WirePlumber policy and pipewire-pulse on simulated laptop and desktop: fresh install, Bluetooth connect/disconnect/reconnect, sound-menu choices keep processing, quick switches, USB microphone ignored, fixed device, on/off, per-device profiles, state across daemon restarts | fake null sinks, not physical devices; the WirePlumber version is the distribution's |
| GTK | Broadway startup and private X11 2× captures with mode/profile synchronization; write coalescence/order unit tests | no comprehensive accessibility, visual or prolonged interactive regression coverage |
| Security | RustSec and heuristic publication scan of candidates and reachable history | a clean scan does not prove absence of confidential context |

The stress duration is **simulated audio time per rate/block combination**.
For a longer run, use `BIGSOUND_STRESS_SECONDS=600`. The harness records
wall time, realtime factor, p99 and maximum block processing time. Compare
against the block deadline (`block_frames / sample_rate`) and repeat under
controlled CPU load when investigating underruns. Do not turn
machine-dependent performance numbers into brittle CI assertions.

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
reads that port but does not add it to the node's Latency parameter. The engine passes the sink volume to BigLoud's `volume_l` and
`volume_r` controls (`capture.volumes`), ahead of the limiter, and keeps the
stream's soft volume at 1. BigBass and BigClarity build their harmonics with
Chebyshev polynomials of the band normalised by its peak envelope; BigClarity
band-limits its input to a quarter of the sample rate, so its 2nd harmonic
cannot alias. Every control of the six Rust modules ramps over 20 ms; BigEq
recomputes its coefficients every 8 samples while a gain ramps and keeps
the filter state. PipeWire's mixer takes a new gain at once, so the daemon
crossfades an HRTF mode change in 16 steps. Crossfeed is first-order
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

`data/hrir/` holds the impulse responses of the spatialisation stage,
generated from the SADIE II D1 (KU100) HRIRs; `data/hrir/NOTICE` lists the
source, licence and modifications. To regenerate them, download
`D1_HRIR_SOFA.zip` from Zenodo record 12092466, extract it into an empty
directory and run, with numpy and h5py installed:

```bash
python3 -I scripts/make-hrir.py D1_HRIR_SOFA/D1_48K_24bit_256tap_FIR_SOFA.sofa
```

The script checks the file's sha256, prints the mono and side responses
(1/3-octave; the source relative to its mono response at 1 kHz, both sets in
dB re input) and the interaural delay of the source and of both sets, the
worst deviation of the intense set from its mono and side targets, and writes
byte-identical files for the same input. The intense set ends 5 ms after its
direct peak: the reference preset's paths keep under -43 dB of their energy
past that point, and a longer tail is heard as an echo. With the Headphones
equalizer, the set is within 0.79 dB RMS (mono) and 1.0 dB RMS (side,
100 Hz-16 kHz) of the reference preset's measured responses per 1/3 octave;
below 100 Hz its side stays 30 dB or more under the mono instead of the
preset's 40 dB. Only 48 kHz files ship: PipeWire's convolver resamples an impulse
response to the graph rate when it loads it.

The private session test sends an impulse through each channel of BigSound
with the other modules neutral and requires the captured responses of every
mode to match the files within -40 dB: off is bit-exact, natural and intense
came within -121 and -125 dB. The natural set has a 304 µs interaural delay
below 1.5 kHz, the intense set 529 µs.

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
committed state of the current branch locally, build a copy whose source
points at this checkout:

```bash
tmp=$(mktemp -d)
sed "s|^source=.*|source=(\"bigsound::git+file://$PWD#branch=$(git branch --show-current)\")|" \
    pkgbuild/PKGBUILD > "$tmp/PKGBUILD"
(cd "$tmp" && makepkg -f)
```

For a bounded CPU-load soak:

```bash
python3 scripts/stress-under-load.py target/release/bigsound-qa 600
```

This runs at most four load workers and reports peak DSP-process RSS; it does
not change system services, scheduler policy or global CPU settings.

## Native high-resolution GUI captures

Build the workspace first, then run:

```bash
cargo build --release --workspace --locked
python3 scripts/test-gui.py --target target/release --theme light
python3 scripts/test-gui.py --target target/release --theme dark
```

Requires Xvfb, xauth, xdotool, ImageMagick (`magick`), gettext, a Brazilian
Portuguese locale and the private-session tools above. `--xvfb PATH` selects
a test executable without installing it. `--capture DIRECTORY` selects the
output directory (default `validation-output/gui`, ignored by Git).

The harness starts its own authenticated X11 server without TCP, private
D-Bus and PipeWire instances, test profiles and XDG directories. It does not
attach to the user's display, audio server or physical devices. It captures
three actual GTK views per theme at native 2× scale, strips PNG metadata and checks
window/daemon survival, distinct views, profile synchronization and absence
of GTK critical errors. All child processes are stopped on exit.

This is a reproducible integration/capture smoke test, not a substitute for
screen-reader review, hardware testing or complete GUI fault injection.

## Legacy pw-cli profile boundary

Older `pw-cli` versions use a fixed 1024-byte POD buffer for `set-param`.
The daemon partitions profile updates into bounded batches without splitting
stereo aliases. The Rust regression test checks a conservative encoded-size
bound. Profile selection is committed only after all batches succeed.

The private-session test injects one failure in the second profile batch,
then confirms every live control returns to the previous state and the cached
profile remains unchanged. If restoration fails because the graph is gone,
the daemon retries only the previous confirmed cache. Multiple batches do
not imply a sample-synchronous, globally atomic profile change.
