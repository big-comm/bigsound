# Profiles

A profile is the set of settings BigSound applies to a device: bass,
clarity, width, depth, equalizer, volume and protection. This guide explains
how BigSound chooses the profile, what each choice does and where the files
are.

## Change devices

BigSound processes the system's default output, the one you choose in the
sound menu. Changing the device there changes the processed device.
Plugging in or unplugging a device follows the system policy (WirePlumber).

Each change applies the profile for the device type, or the profile you
chose for that device. The other devices also load the chain, each with its
own profile, in case a program plays straight to them.

Virtual outputs (filters, loopbacks, network) are not processed. If one of
them is the default output, the window and `bigsound status` say so.

## Bluetooth

On a Bluetooth device the limiter always stays on, with a ceiling of
−1.5 dB at most: the codecs (SBC, aptX, AAC) distort a louder signal. If the
profile asks for more, such as Headphones with 0 dB or Studio Reference with
the limiter off, the window and `bigsound status` show the ceiling kept.

Processing does not recover what the Bluetooth codec threw away.

## The profiles

| Optimized for | `base` | Profile |
|---|---|---|
| Laptop speakers | `notebook` | Laptop Speaker |
| Headphones | `fones` | Headphones |
| Bluetooth speaker | `bluetooth` | Bluetooth |
| TV or monitor | `tv` | HDMI / TV |
| Speakers, and what no other profile recognizes | `caixas` | BigSound |
| Original sound (no enhancements) | `original` | original |

The Profile column has the names the command line uses; the window shows
the Optimized for column.

Studio Reference (`base` `neutro`) is still available on the command line
(`bigsound profile apply "Studio Reference"`) and as a base for your own
profiles, but it no longer appears among the window's options. It leaves
every module neutral, with spatialization and the limiter off, inside the
chain: the sound comes out the same, delayed by 3.7 ms (176 samples at
48 kHz). A device you had already left on Studio Reference stays on it.

## Original sound

**Original sound (no enhancements)**, the `original` profile, takes
BigSound's chain off the device: nothing is added to the sound and nothing
delays it. What the program plays reaches the card sample by sample, with
only the system volume. On a Bluetooth device only the limiter stays, with
the ceiling at −1.5 dB, which the codecs need (see [Bluetooth](#bluetooth));
it delays the sound by 1.6 ms.

```sh
bigsound profile apply original
```

A device on Original sound has nothing to adjust, so the controls, the head
model and `bigsound profile save` refuse the request until you choose
another option. Switching to or from Original sound loads the device's
chain again, once: the sound stops for about a tenth of a second. Changing
the speaker angle of another device does not touch a device on Original
sound.

In **Automatic**, a card in pro-audio mode (the mode of audio interfaces,
in Devices) plays the Original sound. A USB output that declares itself
neither headphones nor a speaker, and that no profile recognizes, such as
an audio interface or a USB microphone with a headphone output, stays
processed, and the window asks once: **Do you record or stream with this
device?** The answer stays remembered for that output. On the command line,
`bigsound device recording <output>` answers yes, and Automatic then
chooses Original sound for it; `bigsound device dismiss <output>` stops the
question.

In **Automatic**, the default, each device plays the profile for its type.
Choosing a profile, in the window or with `bigsound profile apply`, applies
to that device and stays remembered until you return to Automatic
(`bigsound profile auto`).

A Bluetooth output that does not declare itself headphones is taken for a
speaker. If it is headphones, answer **Looks like headphones?** in the
window, or run `bigsound device headphone <output>`: Automatic then chooses
Headphones for it.

**Back to default** applies the whole profile in use again, advanced
controls included, and keeps the mode (Automatic or your choice). It
appears when a control differs from the profile.

## Depth

Depth (`depth`) has four values:

| `depth` | In the window | What it does |
|---|---|---|
| 0 | Off | no spatialization |
| 1 | Soft | HRTF: two virtual speakers in front, with a neutral center |
| 2 | Natural | HRTF: the reference timbre for headphones in the center, each side in its place |
| 3 | Intense | HRTF: the reference timbre for headphones in the center and at the sides |

The device profiles start on Natural; Studio Reference, on Off. Switching
between the HRTF modes pauses the sound for a moment, as BigSound loads
the impulse responses of the new one.

Soft, Natural and Intense are shortcuts: Soft puts the speakers at 30° to
each side, Natural and Intense at 47°. All three keep the height and, if
the amount was at 0, set it to 50%. Off turns the HRTF off without
touching the amount, the angle or the height. Every depth turns off the
crossfeed, which only the command line sets; with the HRTF off, the window
shows it as Soft.

In Intense, a sound on one side alone leaks into the other ear in the bass
and mids, at times louder than on its own side. Natural has the same timbre
in the center and lets each side leak only as much as it would from two
real speakers.

With Soft, Natural or Intense, three controls adjust the HRTF:

- **Amount** (in Advanced settings, in the Depth group), from 0 to 100%:
  mixes the direct sound with the sound of the virtual speakers. At 100%
  only the speakers play and the sound comes more from inside the head;
  below that the direct sound comes back little by little, and the stage
  moves closer to the ears, with less coloration. It changes at once,
  without a pause.
- **Speaker angle** (in Advanced settings, in the Depth group): the angle of
  the virtual speakers to each side of the front, from 15° to 90°. The
  slider stops only at the measured points: 15°, 20°, 25°, 30°, 35°, 40°,
  45°, 47° and in steps of 5° up to 90°. Wider, the stage gets wider;
  narrower, the sound gathers in the center. Intense brings the timbre to
  the same curves at every angle, so there the angle mostly changes the
  width, not the timbre.
- **Speaker height** (in the same group): −15°, 0°, 15° or 30° relative to
  ear height. The sense of height is weak: the measurements come from an
  artificial head, not yours, and much of the height cue lives in the
  timbre, which the voicings correct.

There are no speakers behind the head. Changing the angle or the height
loads the device's graph again with the measurements for that angle, so the
sound pauses for about 1 second. The slider applies the angle when you
release it, or half a second after the last key, and shows a loading
indicator until the graph plays at the new angle. With Off, Speaker angle
and Speaker height are unavailable, with a line that explains why.

## Depth simulation (HRTF)

The HRTF simulates the speakers with measurements made on an artificial
head. There are two, from the SADIE II database: the Neumann KU100 (the
default) and the KEMAR. Choose in Advanced settings or with
`bigsound head-model KEMAR`.

Changing the model loads the device's graph again, so the sound pauses for
a moment. The model is part of the profile: a profile of yours keeps it by
name, and a profile without a model plays the KU100.

## Your head measurements (SOFA)

You can also use measurements of your own head, or of another one, in a
SOFA file (AES69, `SimpleFreeFieldHRIR`, up to 64 MiB). Use **Load your head
measurements (SOFA)…** in the **Depth simulation (HRTF)** list, or
`bigsound head-model load <file.sofa>` in the terminal.

BigSound reads the file in a separate process, with a memory and time
limit, and builds the Natural and Intense sets as it does for the KU100 and
the KEMAR; no BigSound service needs to be running. The result goes to
`~/.local/share/bigsound/hrtf/<sha256>/`. It takes a few seconds, while the
line says it is building the model, and then the model plays as
"Own file: <name>".

A file that does not work (damaged, cut short, without both ears, larger
than 64 MiB or taking more than two minutes to read) is refused with a
warning that gives the reason and offers to choose another, and nothing of
it is kept.

A model saved by an older version of BigSound, without every set this
version plays, gets them when the session starts or when you choose it
again; until then, its device plays the Neumann KU100.

The profile keeps the model as `"hrtf": {"sofa": {"name", "sha256"}}`. An
exported profile carries the SOFA file itself inside it, in base64. When
you import the profile on another computer, BigSound saves the file and
builds the sets again.

## My profiles

**Save as profile…** saves the current settings under any name of up to 64
characters. The profile remembers the type of the device in use in the
`base` field.

The file of a profile of yours is
`~/.config/bigsound/profiles/99-user-<name>.json`, with the name in
lowercase, only letters and numbers joined by `-`. The displayed name stays
inside the JSON. Importing a profile with a name that already exists adds
" (2)".

```sh
bigsound profile save "Filmes no sofá"
bigsound profile rename "Filmes no sofá" "Filmes"
bigsound profile import Filmes.bigsound.json
bigsound profile delete "Filmes"
```

## Your own profile files

Profiles live in `/usr/share/bigsound/profiles/` and in
`~/.config/bigsound/profiles/` (or `$XDG_CONFIG_HOME/bigsound/profiles/`).
A profile of yours with the same name as an included one takes its place.
A file whose `name` is empty or only spaces, has a control character or is longer than
256 bytes is left out, with a warning; the window and `profile save` take
names of up to 64 characters without spaces at either end.

The window and the command read that folder each time they read the state.
After you edit a file there, publish the profile to the devices that play
it:

```sh
bigsound sync
```

Only the `99-user-*.json` files appear in **My profiles**. A profile with
another file name appears in `bigsound profile list` and applies with
`bigsound profile apply`.

## Automatic rules

BigSound's WirePlumber script chooses the Automatic profile, by the rules
in the `bigsound.rules` section of `80-bigsound.conf`, also with the window
closed. The last rule that recognizes the output wins. A rule compares the
properties of the output's node (`node.name`, `device.api`,
`device.form-factor`, `device.profile.pro`...), the name of the connector in
use (`route.name`) and what you said about the output (`bigsound.answer`,
`headphone` or `recording`). A value that starts with `~` is a POSIX
extended regular expression, and `null` matches a missing property.

To change the choice, add rules in a file of yours in
`~/.config/wireplumber/wireplumber.conf.d/`, for example
`90-bigsound-regras.conf`, and restart WirePlumber
(`systemctl --user restart wireplumber`). Your rules come after the
included ones and win where both recognize the output:

```text
bigsound.rules = [
    {
        matches = [ { node.name = "~^alsa_output\\.usb-Minha_Caixa" } ]
        actions = { profile = "Laptop Speaker" }
    }
]
```

Without a setting of yours, the script plays the included profiles, which
the `bigsound.profiles` section keeps. The `match_patterns` field of old
profiles is ignored.

## Settings per device

A change made to a profile stays with the device where you made it. When
you listen on it again (another output, a restart of WirePlumber or of the
session), BigSound applies the profile again, chosen or automatic, with the
changed controls. The window and `bigsound status` show when the profile is
adjusted, and **Back to default** applies the profile again without the
changes.

If the chosen profile no longer exists, or Automatic starts choosing
another one, the device plays the Automatic profile without the changes.

BigSound remembers the 16 most recently adjusted devices, in
`~/.config/bigsound/device-controls.json`. Only the differences from the
profile are kept, so the other controls follow the profile's updates. To use
an adjustment on other devices, save it as a profile.

## Profiles from earlier versions

A profile of yours keeps the format version in `version`. One from an
earlier version loads converted to the current format:

- A crossfeed delay saved as total delay loses the filter's delay (280 µs
  with a 700 Hz cutoff become 53 µs).
- Without the spatialization controls, it loads with spatialization off and
  the equalizer flat.
- Without `bigloud:release_ms`, the release is 50 ms; without
  `bigloud:limiter`, the limiter stays on.
- Without `base`, the profile counts as `caixas`.
