# Command line

The `bigsound` command does the work by itself: it reads and writes the
files in `~/.config/bigsound` and writes, through PipeWire, the
`bigsound-devices` metadata that the WirePlumber script applies to the
outputs. It needs PipeWire and WirePlumber with BigSound's configuration,
not a BigSound service; `bigsound voice set` also calls the microphone
filter's `biglinux-microphone-cli`, which keeps the filter settings.
Everything it changes applies at once and also shows in the window.
`bigsound --help` and `bigsound <command> --help` show the help in English.

A command that changes something waits its turn behind the other programs
that change the same files (the window, another `bigsound`), for 5 seconds
at most. It ends only after WirePlumber has received the change. If
WirePlumber does not run BigSound's configuration, the command refuses and
changes nothing. The device in use is the default output, as the
WirePlumber script reports it; with no sound card or Bluetooth device in
use, the commands that change the controls or the profile refuse.

## Processing

| Command | What it does |
|---|---|
| `bigsound status` | Shows whether processing is on, the processed device, whether its graph has run, the limiter, the microphones, the voice filter, the profile and the choice (automatic or yours). |
| `bigsound enable` | Turns processing on: the device in use plays through BigSound. |
| `bigsound disable` | Turns processing off: the device plays without BigSound. |
| `bigsound doctor` | Checks the installation, the plugins and the processed devices without changing anything: it measures the dropouts and the load of each device that plays, and starts with the versions of BigSound, PipeWire and WirePlumber and the system. The whole output serves as a report when you ask for help: paths inside your home folder show from `~`, and network and Bluetooth addresses, serial numbers, the computer name, your login and your name are removed, with a mark in their place. It takes about 2 seconds when a device plays. See [Troubleshooting](troubleshooting.md). |
| `bigsound doctor --json` | The same checks in a JSON object, for a program to read (see [The JSON report](#the-json-report)). |
| `bigsound reset-faults` | Loads the plugins that failed again. A plugin that fails stays marked, and no device loads a graph with it until this command: an output plays the Original sound, a microphone goes without filters. The command clears the marks and shows the name of each plugin that comes back. If the plugin fails again, it is marked again. |
| `bigsound sync` | Publishes again to WirePlumber the settings the files keep, and turns the **Voice** filter on or off according to the remembered programs. The `bigsound-sync.service` unit runs this command at every WirePlumber start, at login and after a restart; it waits up to 10 seconds for WirePlumber to create BigSound's metadata. When the microphones' settings cannot be published, it says so and exits with status 1, after publishing the rest. |

## Controls

| Command | What it does |
|---|---|
| `bigsound list` | Lists the names of all controls, such as `bigbass:mix`, and the `depth` shortcut. |
| `bigsound show` | Lists all controls with their current value. |
| `bigsound get <name>` | Shows the value of a control. |
| `bigsound set <name> <value>` | Changes a control; the value is a number. A value out of range is refused. |
| `bigsound head-model` | Shows the HRTF head model in use. |
| `bigsound head-model <model>` | Plays another model: `"Neumann KU100"`, `KEMAR` or `sofa:` followed by the SHA-256 of a SOFA file already loaded. A model saved by an older version, without the sets for every angle, gets those sets before it plays. The sound pauses for a moment. |
| `bigsound head-model load <file.sofa>` | Saves a SOFA file (up to 64 MiB), builds its sets in a separate, confined process and plays it on the device in use; shows the model, `sofa:` followed by the SHA-256. A file that does not work is refused, and nothing of it is kept. See [Your head measurements](profiles.md#your-head-measurements-sofa). |

```sh
bigsound set bigloud:amount 0.5
bigsound set depth 1
bigsound set bigeq:1k 3
bigsound head-model KEMAR
```

`depth` goes from 0 to 3 (Off, Soft, Natural, Intense), and the equalizer
bands (`bigeq:low`, `300`, `1k`, `3k`, `6k`, `high`) go from −12 to
12 dB. [Profiles](profiles.md#depth) explains each value of `depth`.

Spatialization (HRTF) has four controls:

| Control | Values | What it does |
|---|---|---|
| `bighrtf:mode` | 0 to 3 | The HRTF voicing: 0 off, 1 natural (neutral center, the Soft depth), 2 intense (reference timbre for headphones, the Intense depth), 3 separated (that timbre in the center, each side in its place, the Natural depth). |
| `bighrtf:amount` | 0 to 1 (default 0.5) | How much of the HRTF plays together with the sound without it: 0 only the direct sound, 1 only the HRTF. |
| `bighrtf:azimuth` | 15 to 90 (default 47) | The angle of the virtual speakers to each side of the front, in degrees: 15, 20, 25, 30, 35, 40, 45, 47, 50 and in steps of 5 up to 90. |
| `bighrtf:elevation` | −15 to 30 (default 0) | The height of the virtual speakers above the horizon, in degrees: −15, 0, 15 or 30. |

Angle and height go to the nearest point on the list (halfway between two,
the lower one): `bigsound set bighrtf:azimuth 46` plays 45°, and
`bigsound get` shows 45. Changing the angle or the height loads the graph
again, and the sound pauses for a moment, as when you change the head
model. `depth 1` (Soft) sets the natural voicing at 30°, `depth 2`
(Natural) the separated voicing at 47° and `depth 3` (Intense) the intense
voicing at 47°. Each keeps the height and, if the amount was at 0, sets it
to 0.5 (50 %).

```sh
bigsound set bighrtf:amount 0.5
bigsound set bighrtf:azimuth 60
bigsound set bighrtf:elevation 15
```

## Profiles

| Command | What it does |
|---|---|
| `bigsound profile list` | Lists the names of all profiles, the included ones and yours. |
| `bigsound profile show <name>` | Shows the JSON of a profile. |
| `bigsound profile apply <name>` | Plays a profile on the device in use, as your choice. `original` is the Original sound, without BigSound's chain (see [Original sound](profiles.md#original-sound)). |
| `bigsound profile auto` | Returns the device in use to Automatic. |
| `bigsound profile active` | Shows the profile the device in use plays. |
| `bigsound profile save <name>` | Saves the settings in use as a profile of yours, without choosing it for the device: the chosen profile stays the same until `bigsound profile apply <name>`. In the window, saving also applies. A profile of yours with the same name is replaced. |
| `bigsound profile rename <old> <new>` | Renames a profile of yours. |
| `bigsound profile import <file>` | Adds the profile a file contains and shows the name it received. A profile that carries a SOFA file not yet on this computer saves the file and builds its sets; one that only names a SOFA file that is not here is refused. |
| `bigsound profile export <name> <file>` | Writes a profile to a file, with the head model's SOFA file, for `profile import` on this or another computer. |
| `bigsound profile export --current [--name <name>] <file>` | Writes the settings in use, without saving them as a profile first. In the file, the profile is named `<name>`, or `Current settings` without `--name`, the name the window also uses. |
| `bigsound profile delete <name>` | Deletes a profile of yours. The included profiles cannot be deleted. |

`profile export` only creates a new file: if the file already exists, even
as a symbolic link, it refuses and changes nothing. With `--force` it
replaces the file in one step, so a failure leaves the old one whole. Anyone
can read the new file (permission 0644 minus the `umask`), like any
document: a profile keeps nothing secret.

```sh
bigsound profile export Rock ~/rock.bigsound.json
bigsound profile export --current --name "Meu som" ~/meu-som.bigsound.json --force
```

## Devices

`<output>` is the output's `node.name`, as `bigsound status` shows it in
brackets.

| Command | What it does |
|---|---|
| `bigsound device headphone <output>` | Automatic treats the output as headphones from now on. |
| `bigsound device recording <output>` | Automatic treats the output as a device for recording or streaming from now on, and plays the Original sound on it, without BigSound. |
| `bigsound device unset <output>` | Automatic treats the output by what it declares again. |
| `bigsound device dismiss <output>` | Stops asking what the output is: whether a Bluetooth device is headphones, whether a USB output is for recording. |

## Play on more than one place at once

`<output>` is the output's `node.name`, as `bigsound status` shows it in
brackets. There is no virtual output: each program that follows the output
in use also plays on the others, and each output keeps its own processing.

| Command | What it does |
|---|---|
| `bigsound outputs <output> <output>...` | Plays on two to eight outputs at once. The output in use always plays; if it is not among the named ones, it plays too. |
| `bigsound outputs single` | Plays on the output in use only again. |
| `bigsound outputs sync <ms>` | Fixes the sync, from −200 to 200 ms: a positive value delays the other outputs relative to the output in use, a negative one delays the output in use. The setting stays saved for next time. |
| `bigsound outputs show` | Shows where the sound plays and the sync setting. |

Each output waits for the slowest one: WirePlumber reads the latency each
one reports and delays the faster ones by the difference, up to 0.5 s. A
program you sent to an output on the Programs page stays on that output
only. Turning the mode on loads the delay once on each output, which
interrupts their sound for a moment; fixing the sync does not interrupt.

## Headphone correction

`<output>` is the output's key as `bigsound status` shows it in brackets;
without it, the output in use applies. An output that is not in use must be
one BigSound has already saved.

| Command | What it does |
|---|---|
| `bigsound headphone-correction import <file> [<output>]` | Plays the correction from the `ParametricEQ.txt` (Equalizer APO format) that autoeq.app generates for the headphone model. The profile stops playing its own equalizer curve on this output. |
| `bigsound headphone-correction off [<output>]` | Stops playing the correction and keeps it. |
| `bigsound headphone-correction on [<output>]` | Plays the kept correction again. |
| `bigsound headphone-correction remove [<output>]` | Forgets the correction. |
| `bigsound headphone-correction show` | Shows the correction of the output in use and the hearing adjustment, if any. |

What the file may contain is in
[The window](window.md#sound-outputs-and-microphones). A refused file exits
with status 1 and the line that caused the refusal.

## Clearer voice

Remembering or forgetting a program turns the voice filter on or off in the
same command: the filter stays on while a program is remembered or a sound
is chosen in the window. You choose a single sound, such as one tab, in the
window, and the choice lasts while the window is open.

| Command | What it does |
|---|---|
| `bigsound voice status` | Shows the filter (running, starting, off and why, refused because of a failure), its settings, the sounds that play, with the number of each one, and the remembered programs. |
| `bigsound voice remember <program>` | Cleans every sound of a program from now on; WirePlumber loads the filter. |
| `bigsound voice forget <program>` | Forgets the program; WirePlumber unloads the filter if nothing else wants it. |
| `bigsound voice set <setting> <value>` | Changes a filter setting: `model dfn3\|dpdfnet`, `intensity 0..100` or `channels stereo\|mono`. |

[Clearer voice](clearer-voice.md) explains the filter.

## Only my voice

Only my voice (`only-my-voice`) keeps only the voice recorded for it and
removes other voices; the noise filter, when on, runs before it. It comes
from the optional `voxlock-native` package, and the microphone filter's
command, `biglinux-microphone-cli`, turns it on and records the voice. The
program filter, above, does not have it.

| Command | What it does |
|---|---|
| `biglinux-microphone-cli voice-print show` | Says, in JSON, whether it can be turned on: `installed` (the package), `realtime` with `cpu_seconds_per_minute` (CPU seconds per minute of sound, measured once per package version; the first call takes a few seconds) and `realtime_limit`, `voice` (a voice is recorded) and `error` (why the measurement did not run). |
| `biglinux-microphone-cli voice-print record <microphone>` | Records the voice from the microphone with that `node.name`, without its filters, until it has 6 s of voice or 20 s pass. Prints one JSON line per step: `preparing`, `listening` (`voice_seconds`, `wanted_seconds`, `elapsed_seconds`, `limit_seconds`, `too_quiet`), and at the end `saved` or `failed` with `cause`. A SIGTERM or a closed standard input cancels. |
| `biglinux-microphone-cli voice-print delete` | Deletes the recorded voice; first, Only my voice turns off on every microphone. |
| `biglinux-microphone-cli set only-my-voice on` | Turns it on for every microphone without settings of its own; `microphone set <key> only-my-voice on` for one only. |

The exit statuses of these commands:

| Status | When |
|---|---|
| 10 | `set only-my-voice on` without the `voxlock-native` package (`voxlock-not-installed`). |
| 11 | `set only-my-voice on` on a computer that cannot run it in real time (`voxlock-not-realtime`). |
| 12 | `set only-my-voice on` with no recorded voice (`voxlock-no-voice`). |
| 13 | `voice-print record` heard less than 3 s of voice before the limit (`voice-too-short`); the previous voice stays. |
| 14 | `voice-print record` was canceled (`cancelled`); the previous voice stays. |

## The JSON report

`bigsound doctor --json` runs the same checks and prints, at the end, a
single object. It lets a program, such as the window, state each result in
its own words; the exit status is the same as for the text.

```json
{
  "bigsound": "0.7.3", "pipewire": "1.6.10", "wireplumber": "0.5.18",
  "system": "BigLinux", "kernel": "7.2.15-2-big", "desktop": "KDE",
  "problems": 1,
  "checks": [
    {"id": "files.drop-in", "status": "ok",
     "text": "WirePlumber drop-in: /home/ana/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf",
     "values": {"path": "/home/ana/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf", "shadowed": []}}
  ]
}
```

An unknown version or system name comes as `null`. `status` is `ok` or
`problem`, `text` is the line of the text report, without its prefix and
without the removals, and `values` carries what the check read, as it read
it: the program that shows the object to someone removes from it what
identifies the person, with the marks in that person's language. A check
can appear more than once, one per program or device. The ids do not change
between versions:

| `id` | What it checks | `values` |
|---|---|---|
| `files.home` | `HOME` points to a folder (only appears as a problem) | `variables`: the variables without an absolute path |
| `files.drop-in`, `files.script`, `files.voice-script` | WirePlumber's configuration, scripts (`files.script` once per script) and voice script are installed once | `file`: the file's name, `path` (or `null` if missing), `shadowed`: the copies it hides |
| `pipewire.dump` | `pw-dump` answered (only appears as a problem) | `error` |
| `plugins.load` | The plugins load and describe themselves | `count`; in a problem, `path`, `label` and `error` |
| `plugins.search-path` | PipeWire and WirePlumber find the plugins on the LADSPA path | `host`, `search_path`, `outside`: the plugins outside it |
| `pipewire.ladspa-support` | PipeWire and WirePlumber load LADSPA plugins in a graph | `host`, `path` (or `null`), `error` |
| `state.read` | BigSound's state was read: the files and PipeWire (only appears as a problem) | `error` |
| `daemon.fault` | A module failed (only appears as a problem) | `plugin` |
| `daemon.failed-modules` | Controls that do not apply until the graph loads again (only appears as a problem) | `modules` |
| `wireplumber.configuration` | WirePlumber loaded BigSound's configuration | nothing |
| `processing.state` | Processing is off, or on with no sound card or Bluetooth device in use | `enabled`, `device` (`null`) |
| `device.fault` | A plugin marked as failed keeps the graph out of the device in use until `bigsound reset-faults` (only appears as a problem, in place of `device.graph`) | `device`, `plugin` |
| `microphone.capturing` | What each ALSA microphone records while the microphone switch is on: a problem when a marked plugin takes the filters away; without Only my voice, which the person turned on, the text says why | `microphone` (the `<node.name>::<Route>` key), `graph` (`voice` or `original`), `model` (or `null`), `fault` (the plugin, or `null`), `fallback` (`voxlock-plugin-missing`, `voxlock-voice-missing` or `null`) |
| `microphone.in-use` | The microphone the microphone filter uses, the chosen noise model, what runs and the estimated processing latency (never a problem) | `microphone` (the `node.name`, or `null`), `description` (or `null`), `chosen_model` (`dfn3` or `dpdfnet`), `model` (what runs, or `null` with the filter stopped), `latency_ms` (or `null`) |
| `microphone.echo-canceler` | The echo canceler WirePlumber loads for Remove echo: a problem when a marked plugin refuses it or the module did not load | `loaded`, `reason` (`on`, `speakers`, `off`, `headphones`, `no-microphone`, `fault` or `failed`), `fault` (the plugin, or `null`) |
| `voice.filter` | The voice filter WirePlumber loads: a problem when a marked plugin refuses it or the module did not load | `loaded`, `reason` (`chosen`, `none`, `off`, `fault` or `failed`), `fault` (the plugin, or `null`) |
| `device.graph` | The graph of the device in use, and that of another processed device when it differs from its entry | `device`, `description`, `profile`, `adjusted` and `graph`, see below; with `mismatched` and `unjudged`, also `controls`; with `unjudged`, also `automatic` and `picked`; another device carries only `device`, `graph`, `controls`, `automatic` and `picked` |
| `device.measurement` | `pw-top` measured (only appears as a problem) | `error` |
| `device.dropouts` | The dropouts and the load of each processed device | `device`, `awake`, `format`, `dropouts`, `dropouts_during_check`, `load_percent` (the last four `null` without a measurement) |

The `graph` of `device.graph` says what the device has: `live` (the graph
ran with the profile's controls), `mismatched` (the graph has controls that
differ from those of the device's entry in the `bigsound-devices` metadata,
listed in `controls`, a problem), `unjudged` (the graph differs from an
entry written for the `automatic` profile, which Automatic was choosing;
WirePlumber only plays that entry while Automatic chooses the same profile,
and `picked` says what it chooses now on the device in use, or is `null` on
another device, so the graph is not judged), `not-run` (it has not played
yet), `missing` (it plays without the graph, a problem), `unknown` (no
`pw-dump`, a problem), `original` (Original sound, no graph by choice),
`limiter` (Original sound on a Bluetooth device, only the limiter) or
`unexpected` (Original sound, but a graph reports controls, a problem).

## Exit status

| Status | When |
|---|---|
| 0 | The command did what it was asked, or `bigsound doctor` found no problem. |
| 1 | The request was refused or could not be carried out (the message says why: no PipeWire, no BigSound configuration in WirePlumber, another program changing the files for more than 5 seconds, a file from a newer BigSound version, a SOFA file that does not work, or, in `bigsound voice set`, the microphone app's command failing), the `profile export` file already exists, `bigsound sync` could not publish the microphones' settings, or `bigsound doctor` found a problem. |
| 2 | The command was typed wrong: unknown command, missing argument, a value that is not a number, or `profile export` with no name and no `--current` (or with both, or with `--name` without `--current`). The message shows the correct usage. |

Two commands are internal and do not appear in the help.
`bigsound notify-faults` tells the desktop about plugins that failed:
`bigsound-faults.path` starts it, and it exits when no failure is left.
`bigsound build-head-model <file.sofa> <folder>` is the child process that
builds the sets of a head model, started by the window and by
`head-model load`. It exits with 0, with 2 for a file it refuses and with 1
when it cannot confine itself or write.
