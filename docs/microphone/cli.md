# biglinux-microphone-cli

The command line of the microphone filter. BigSound's window and `bigsound`
run it for every change of a microphone's chain; it is also the way to read
and change the settings by hand. `biglinux-microphone-cli help` prints the
same commands with their arguments.

The settings live in `$XDG_CONFIG_HOME/biglinux-microphone/settings.json`
(`~/.config` when unset), written under `settings.lock` beside it; a
microphone's own chain lives in BigSound's
`$XDG_CONFIG_HOME/bigsound/microphone-chains.json`, under BigSound's lock.
A change saves first, then publishes the microphones' entries into
BigSound's mirror, which WirePlumber's script plays.

## Commands

| Command | What it does |
| --- | --- |
| `settings` (or none) | Prints the saved settings as JSON |
| `status` | Prints one JSON line with the microphone and voice filter switches |
| `show` | Prints the settings every microphone without its own chain follows, in the words `set` takes |
| `render [<key> <value>]...` | Prints the capture entry those settings would play, changing nothing |
| `set <key> <value>...` | Changes the settings, all or none, saves and publishes them |
| `microphone show <key>...` | Prints each microphone's chain, its own or the shared one |
| `microphone render <key> [<setting> <value>]...` | Prints the entry the microphone would play, changing nothing |
| `microphone set <key> <setting> <value>...` | Changes the microphone's own chain, starting from the shared settings, and publishes it |
| `microphone reset <key>` | The microphone follows the shared settings again |
| `apply` | Publishes the saved settings again and starts or stops the level daemon |
| `autostart` | What the user unit runs as WirePlumber starts: retires what older releases left, then `apply` |
| `calibrate [quick\|position] [<microphone>]` | Levels a microphone while someone speaks and saves where it landed |
| `level-range <low%> <high%>\|off [<microphone>]` | Sets by hand the range the level daemon moves the capture volume in |
| `listen-back <microphone>` | Plays the microphone through the output in use two seconds late, until standard input closes |
| `profile list\|save\|apply\|delete [<name>]` | Scenarios: the filter preferences under a name |
| `voice-print show\|record <microphone>\|delete` | VoxLock's recorded voice and whether VoxLock runs here |
| `models` | Prints each noise model's plugin, label and whether it is installed |
| `doctor` | Checks the installation end to end; exits 1 when a check fails |
| `agc` | Internal: the level daemon `biglinux-microphone-agc.service` runs |

`<key>` of a microphone is the one BigSound's WirePlumber script gives it:
`<node.name>::<active port>`, or the `node.name` alone. `<microphone>` is a
`node.name`.

## Exit status

| Status | Meaning |
| --- | --- |
| 0 | Done |
| 1 | Refused or failed; the line on standard error says why, and a refused change saved nothing |
| 10 | `set only-my-voice on` without the `voxlock-native` package |
| 11 | `set only-my-voice on` on a computer that does not run VoxLock in real time |
| 12 | `set only-my-voice on` before a voice is recorded |
| 13 | `voice-print record` heard less than 3 s of voice; the earlier voice stays |
| 14 | `voice-print record` was cancelled; the earlier voice stays |
| 15 | Another program holds the lock of the settings: nothing changed, try again |
| 16 | The settings are saved, but the microphones do not follow them yet; `apply` publishes them again |
| 17 | The settings file cannot be read: nothing changed; mend the file or move it away |

## The keys `set` writes

Switches take `on` or `off`; percentages 0 to 100. Each key writes one
field of `settings.json`; `microphone set` takes the chain keys only (marked
*chain*).

| Key | Field | Values |
| --- | --- | --- |
| `mic` | `mic_bypass` (inverted); turning it on also turns `noise_reduction.enabled` on when no effect would run | switch |
| `denoiser` *chain* | `noise_reduction.enabled`; on also clears `mic_bypass` | switch |
| `model` *chain* | `noise_reduction.model` | `dfn3`, `dpdfnet` |
| `only-my-voice` *chain* | `noise_reduction.only_my_voice`: VoxLock after the noise filter, or alone while it is off; on also clears `mic_bypass` | switch (statuses 10 to 12) |
| `mic-intensity` *chain* | `noise_reduction.strength` | percentage |
| `silence-gate` | `noise_reduction.silence_depth`, 0 to 40 dB | percentage |
| `silence-curve` | `noise_reduction.silence_curve_db` | 10 dB values separated by commas, or `off` |
| `voice-gate` | `noise_reduction.voice_gate`, or `dpdfnet_voice_gate` while DPDFNet is chosen | switch |
| `voice-gate-depth` | `noise_reduction.voice_gate_depth_db` | 1 to 60 dB |
| `voice-sensitivity` | `noise_reduction.voice_sensitivity` | 1 (keeps quiet voices) to 5 |
| `dfn-post-filter` | `noise_reduction.post_filter_beta` | 0 to 1 |
| `dfn-snr-gate` | `noise_reduction.min_snr_override_db` | -40 to 0 dB, or `auto` |
| `dfn-startup-mute` | `noise_reduction.startup_mute_ms` | 0 to 1000 ms |
| `echo` | `echo_cancel.mode`; other than `off` clears `mic_bypass` | `auto`, `on`, `off` |
| `echo-async-delay`, `echo-track-delay`, `echo-hb-guard`, `echo-reference-bypass` | `echo_cancel.gtcrn_async_delay`, `gtcrn_track_delay`, `gtcrn_hb_guard`, `gtcrn_reference_bypass`: experimental switches of the echo canceler | switch |
| `compressor` *chain* | `compressor.enabled` | switch |
| `compressor-intensity` *chain* | `compressor.intensity` | percentage |
| `deesser` *chain* | `deesser.enabled` | switch |
| `deesser-intensity` *chain* | `deesser.intensity` | percentage |
| `mic-equalizer` *chain* | `equalizer.enabled`; on also clears `mic_bypass` | switch |
| `mic-eq-preset` *chain* | `equalizer.preset` and its bands | a preset's name |
| `mic-eq-bands` *chain* | `equalizer.bands` | 10 finite dB values separated by commas |
| `output-voices` | `output_filter.noise_reduction.enabled`: the voice filter of the sound you hear | switch |
| `output-model` | `output_filter.noise_reduction.model` | `dfn3`, `dpdfnet` |
| `output-intensity` | `output_filter.noise_reduction.strength` | percentage |
| `output-channels` | `output_filter.channel_mode` | `stereo`, `mono` |
| `equalizer` | `output_filter.equalizer.enabled` | switch |
| `eq-preset` | `output_filter.equalizer.preset` and its bands; turns it on | a preset's name |
| `output-filter-notice` | `ui.output_filter_notice`, whether the window explained the voice filter | switch |

Written by other commands: `mic_calibration.devices.<node.name>` by
`calibrate` (the everyday volume and the voice it heard) and `level-range`
(`min_volume`, `max_volume`); `profiles` by `profile`. Read by nothing:
`output_filter.target_sink_name`, kept from older releases.
