# The BigSound window

This guide goes through the window page by page: what each control shows
and what changes when you use it.

The window has two columns, always in view; its minimum width is 770 px. On
the left is the list of pages, each with its state below its name:

| Page | The state shows | Example |
|---|---|---|
| Listen | where the sound plays and the volume, or in how many places | Laptop · 72%, 2 places |
| Speak | the microphone in use and the volume | Internal mic. · 100% |
| Programs | how many programs play, use the microphone and record sound | 2 playing · 1 recording |
| Devices | how many sound cards and Bluetooth headphones are connected | 3 connected |

Above them is **Home**, with one card for where the sound plays and another
for the microphone in use. When something is wrong, such as the sound
service stopped, a plugin that failed or the output muted, a sentence at the
top says what, with the button that fixes it; when all is well, the
sentence does not appear and the sidebar says "All good". While a plugin
has failed, on the output or on a microphone, the Listen item shows an
error icon in place of its own.

The main menu (☰, or `F10`) has **Save as profile…**, **Import
profile…** and **Export profile…**; then **What is happening?…** and
**Support report…**; and **About BigSound**. The first dialog lists
symptoms and what to do about each one, and it is what the **Something
wrong with the sound?** line on Home opens; it is described in
[Troubleshooting](troubleshooting.md#what-is-happening). The report checks
the installation with `bigsound doctor` for whoever helps you; it is
described in [Report a problem](troubleshooting.md#report-a-problem). About
lists, under Credits, the projects that created the models of the voice
filters. The keyboard shortcuts are in the [README](../../../README.md#use).

`bigsound-app --input` opens the window on the **Speak** page, or brings the
window that is already open to it. This is what **Open settings…**, in the
microphone filter's applet in the Plasma system tray, does.

Every number next to a slider accepts typing: click it, or reach it with
`Tab` and press `Enter`, type the value and confirm with `Enter`; `Esc`
gives up. The accepted range shows below ("From 0% to 153%"). A muted
volume says **Muted** in place of the percentage, in the warning color.

The mouse wheel over a slider scrolls the page, so that scrolling down a
page of volumes does not change what passes under the pointer. A slider
responds to the wheel only when it has the keyboard focus, after a click on
it or after you reach it with `Tab`. The arrow keys and screen readers
change the slider as usual.

The window opens at once and follows BigSound's settings without polling:
a change made from the terminal, or a device plugged in, shows as soon as
it happens. It needs no BigSound service, not even for **Voice**. If a
change fails, the window says why (another program changing the settings,
no sound device in use, WirePlumber without BigSound's configuration) and
the controls go back to what the settings keep.

## Listen

![Listen page: playing on Speakers, the meter at Good level, the volume with Test the sound, Improve the sound, Enveloping sound and Adjust to my taste](../../../assets/screenshots/main-light.png)

Listen brings together where the sound plays and how it sounds. The first
card says **Playing on:** and the name of the output in use, with the model
below it.

**Change where the sound plays** (the button with the output's name) opens
the list of outputs, each with its icon, name and model; the one in use has
the check mark. On a Bluetooth device the list warns: "The sound arrives a
little late, and the maximum volume is limited". Choosing an output moves
the sound to it. With two outputs or more, the list ends in **Play on more
than one place at once…**, which replaces the list with check boxes, with
the output in use already checked: "Choose 2 places or more", the note "The
sound may be a little out of sync between them.", **Back to one place
only** and **Play on N**, which works with two or more checked. If the
output in use is not among them, the first checked one becomes the output
in use.

With the sound in several places, the card says **Playing on 2 places** (or
however many there are), "Speakers and TV, at the same time", and shows a
volume for each place, each with its own processing. **Fix the sync** goes
from −200 to +200 ms: positive delays the other places, negative delays the
output in use. **Back to one place only**, in the output list, returns the
sound to the output in use only; the sync setting stays saved for next
time. A program you sent to an output in Programs stays on that output
only. The
[command line](command-line.md#play-on-more-than-one-place-at-once) says
how the delay between the outputs is measured.

Below the name is the level meter, with the word on the right: "Good
level", "Low", "Almost too loud" or "Too loud". The meter reads the sound
after the output volume. When stopped, it says "Nothing playing", "Muted"
or "No sound service". It only measures while the page is in view and
something plays; a hidden or minimized window measures nothing.
**Details** opens the analyzer: **Now / Peak** in dB, the level bar with
the scale from −50 to −10 dB, one bar per band from 60 Hz to 10.5 kHz with
the peak it held, the lines at −20, −40 and −60 dB and the frequencies
below. It starts closed. With the sound near the maximum, the card warns:
"**Too loud: it may distort.** Turn it down here and up on the receiver or
the speaker."

Then come the volume of the output in use, with the mute button, and **Test
the sound**, which "Plays a short sound, at a moderate volume" and asks
**Did you hear the sound?** (see
[Sound outputs](#sound-outputs-and-microphones)). On a Bluetooth device, a
line says: "Bluetooth: the maximum volume is limited and the sound arrives
a little late. To play or record live, use a cable."

When the computer sees why there is no sound, the card gives the reason on
one line, with a button that fixes it. The window checks, in this order,
what it already reads from the sound service:

| The card says | When | The button |
|---|---|---|
| No sound device found | there is no sound card or Bluetooth device that plays, and no card would give sound in another mode | **See the devices** opens Devices |
| No sound: the sound card … is off / only records now | there is no output, and the card's mode is the reason | **Check the sound card** leads to the button that fixes it in Cards to check |
| No sound: nothing is plugged in where … plays | the card says nothing is plugged in for the mode of the output in use, such as an HDMI port with no screen | **Check the sound card** |
| No sound: … is muted | the output in use is muted | **Unmute** |
| No sound: the volume is at 0% | the volume of the output in use is 0% | **Show the volume** puts the focus on the volume |
| … is muted | the only program that plays is muted | **Unmute** unmutes the program |

A default output that is neither a sound card nor a Bluetooth device, such
as a filter, is not checked. The line goes away as soon as the reason no
longer applies.

A Bluetooth device that does not declare itself headphones asks **Looks
like headphones?**, with **Optimize for headphones** and a button to
dismiss the question. A USB output that declares itself neither headphones
nor a speaker asks **Do you record or stream with this device?**, with
**Use the original sound** and a button to dismiss the question; both
answers stay remembered for the device.

**Improve the sound** turns BigSound's enhancements on and off on every
device. Below it, a line says what it does now:

- **More bass, clear voices and steady volume**: the device in use plays
  through BigSound, or starts to with the first sound.
- **No enhancements on this device, by your choice.**: you chose Original
  sound for the device in use.
- **Off**: the sound plays without processing.
- **Stopped**: WirePlumber is without BigSound's configuration, and the
  line shows the command that restarts it, or a plugin failed. A banner at
  the top of the page says which module and offers **Try again**, which
  clears the mark and loads the processing again; if the plugin fails once
  more, the mark and the banner come back. The same banner appears when a
  marked plugin leaves a microphone without its filters.

**Type of sound** says what the sound is optimized for and opens its page:
**Optimized for** is on **Automatic**, the choice for the recognized device
type, or on **Choose**. **Choose** shows six tiles (Laptop speakers,
Headphones, Bluetooth speaker, TV or monitor, Speakers and **Original sound
(no enhancements)**) and your **My profiles**. Automatic can also choose
Original sound, as on an audio interface; its line then says "Original
sound (no enhancements)". Each profile of yours has a ⋮ menu, also opened
with a right click, with Rename…, Export… and Delete. Delete asks first,
because the profile's settings are lost and there is no way to undo it.

On **Original sound (no enhancements)**, "BigSound leaves the sound of this
device alone; no delay". On a Bluetooth device the tile says "No
enhancements; only Bluetooth's protection against distortion stays". While
the device in use plays the original sound, Sound outputs marks its row with
**In use · Original sound**, and Enveloping sound, Quick adjustments,
Advanced settings and the Equalizer are unavailable with the note "This
device plays the original sound.": BigSound refuses to change them. Choose
another tile to adjust the sound again. What Original sound does is in
[Profiles](profiles.md#original-sound).

**Enveloping sound** chooses Off, Soft, Natural or Intense, and the line
below the buttons says what the choice does. The **Amount** of each choice
is in Advanced settings.

**Adjust to my taste** opens the page of fine adjustments:

- **You changed these settings.** appears when a control differs from the
  optimization, with **Back to default** and **Save as profile…**.
- The **Quick adjustments** are Bass, Clarity and **Even volume**, which
  brings quiet speech and loud scenes to a similar volume (it is a
  compressor). The number of each one goes from 0 to 100 and says how much
  of the effect comes in; it is not a percentage of the volume. Each slider
  marks the value of the optimization in use, and the number next to it
  accepts typing.
- **More options** leads to the **Equalizer**, to **Advanced settings** and
  to **Sound outputs**.

With processing off, Type of sound and Enveloping sound are unavailable and
the quick adjustments disappear. What each choice does is in
[Profiles](profiles.md).

## Speak

![Speak page: Internal microphone with the button to change it, the meter, Details, the volume, Adjust volume for my voice and Hear my voice; Remove background noise with Light and High quality and the intensity, Only my voice and Remove echo; Voice sound and More options](../../../assets/screenshots/speak-light.png)

Speak is the page of the microphone in use. The first card gives its name,
such as "Internal microphone", and below it "You speak through this
microphone" with the model.

**Change the microphone** (the button with the microphone's name) opens the
list of microphones, **Speak through**, each with its icon, name and model;
the one in use has the check mark. Choosing one starts recording from it.
With two microphones or more, the list ends in **Adjust each
microphone…**, which opens **Microphones**, where each one has its own
volume and settings (see [Microphones](#sound-outputs-and-microphones)).
The same button is on the Speak card on Home.

Below the name is the meter, with the word on the right: "Good level",
"Low", "Almost too loud" or "Too loud". It only measures while a program
records the microphone; when stopped, it says "Microphone not in use now",
"Muted" or "No sound service". **Details** opens the same analyzer as in
Listen, with the microphone's sound. Then come the microphone volume, with
the mute button, **Adjust volume for my voice**, which opens
[Adjust volume](#adjust-volume), and **Hear my voice**, which plays the
microphone 2 s later on the output in use and turns into **Stop
listening**. Use headphones: through speakers, the sound goes back into the
microphone.

The second card cleans the voice, with a switch for each filter:

- **Remove background noise** "Removes fan, keyboard and other noises."
  Turning it on also turns on the microphone filters, if they were off.
- **Light** and **High quality** choose the filter. The **?** explains:
  Light is fast and removes common noise; High quality removes more and
  uses more of the computer. Under **Technical details**, Light is
  DeepFilterNet3 (about 40 ms of delay) and High quality is the 48 kHz
  DPDFNet-2 (about 60 ms; about 5 times more processor).
- **Intensity**, from 0 to 100%, says how much of the noise goes; less
  keeps the voice more natural. The filter choice and the intensity apply
  only with the filter on.
- **Only my voice** (experimental) "Keeps only your voice: other voices
  near you and the TV are removed." It uses VoxLock (it learns from 3 s of
  your voice; about 24 ms of delay, one whole processor core) in place of
  Light or High quality, so the two switches are never on together: turning
  one on turns the other off, and Remove background noise says "Only my
  voice removes it too". Turning Only my voice off turns off the noise
  filter, which keeps Light or High quality for when you turn it on again.
- **Remove echo** turns echo cancellation on in Automatic mode, or turns it
  off. Below it, a line says what it does now: when on, "People on the call
  do not hear their own voice back"; or "Off with headphones".

With no settings of yours, Remove background noise starts on, with Light at
full intensity, and Remove echo on Automatic.

### Only my voice

Only my voice needs the `voxlock-native` package and a computer that runs
VoxLock without delaying the sound. The window asks
`biglinux-microphone-cli voice-print show` about this each time Speak
appears and after you record or delete the voice; the first question after
you install or update the package measures the processor for a few seconds.
Without the package, the switch is unavailable with the line "Only my
voice: Not installed."; on a computer that is too slow, with "Only my
voice: This computer cannot use this without delaying the sound.".

Turning Only my voice on without a recorded voice opens **Record your
voice**: read the text on the card aloud, alone. The meter shows the level,
the bar fills only while it hears a voice, up to 6 s of voice (20 s at
most), and the line below says "Listening to your voice…" or, in bold,
"Speak a little louder". **Cancel**, closing the dialog or closing the
window stop the recording and keep the voice there was. At the end, "Your
voice was recorded" offers **Use**, which turns Only my voice on, and
**Record again**. If it heard too little voice, or the recording failed,
the page says why, with **Try again**. The recording stays on this computer
only, in `~/.local/share/voxlock-native/voice.f32`. With a recorded voice,
the switch applies at once.

With Only my voice in use, **Record again** and **Delete my voice** appear
below it. Delete asks first ("Delete your voice?"): BigSound goes back to
Light on every microphone that used Only my voice, and the voice is
deleted.

If the package is removed or the voice disappears after you chose it, the
microphone plays Light in its place, and the card says why: "The microphone
is using Light: no voice is recorded for Only my voice.", with **Record
your voice**, or "The microphone is using Light: Only my voice is not
installed (the voxlock-native package).".

When a plugin fails and takes the filters off the microphone in use, a
banner at the top of Speak says which one, as in Listen, with **Try
again**.

These controls change the filters the microphone in use plays: those of
every microphone, or its own, if it has them. In that case, the card says
"Only for …, which has filters of its own".

The **Voice sound** card chooses between **Natural** ("Your voice as it
is", the equalizer off), **Podcast** ("More body and brightness, as on the
radio") and **Custom**, which shows the ten equalizer bands below, from −40
to +40 dB.

**More options** gathers the rest:

- **Voice**: **Even out loud and quiet speech** (a compressor) and **Soften
  harsh S sounds** (a de-esser), each with its intensity. The group's
  description says whose filters these are: how many microphones follow
  those of every microphone, or that they apply only to the microphone in
  use.
- **Every microphone**: **When to remove the echo** (**Automatic**, which
  removes it when the microphone can hear the speakers and not with
  headphones, **Always** or **Off**); **Silence when I'm not speaking**,
  which silences the noise left over while you do not speak, with **Voice
  detection**, from **Very sensitive**, which keeps quiet voices and lets
  more noise through, to **Very strict**, which silences more noise and can
  cut words said quietly. Both apply only with the noise filter on, and
  each filter keeps its own choice: on **High quality** it starts off. With
  Light (DFN3) and one of its settings made on the command line
  (`dfn-snr-gate`, `dfn-post-filter` or `dfn-startup-mute`), a line says
  "Values set on the command line replace the recommended ones for DFN3.",
  with **Back to default**. **Microphone filters** turns the filters of
  every microphone on or off, also each one's own filters and echo
  cancellation.
- **Microphones** opens the list of microphones, described below.

## Advanced settings

![Advanced settings: Bass boost, Clarity and Stereo with their controls](../../../assets/screenshots/advanced-light.png)

The controls appear in the order the sound passes through them:

1. Bass boost: **Bass frequency** and **Filter original bass**.
2. Clarity.
3. Stereo: **Stereo width** and **Bass centre**.
4. Depth: head model, **Amount**, **Speaker angle** and **Speaker height**.
5. Equalizer, which opens the Equalizer page.
6. Volume and protection: **Input gain**, **Clipping protection**,
   **Output ceiling** and **Protection release**.

The sliders with continuous values mark the value of the optimization in
use, and their number accepts typing.

The **Depth** group has **Depth simulation (HRTF)**, **Amount**, from 0 to
100% (50% by default), which says how far the sound comes out of the head
by mixing the direct sound with that of the virtual speakers, and the
**Speaker angle** and **Speaker height** of the virtual speakers. Speaker
angle and Speaker height stop only at the measured angles and show the
angle in degrees ("47°"). The angle applies when you release the slider, or
half a second after the last arrow key; a typed angle goes to the nearest
measured angle. While the sound loads at the new angle, about 1 second, a
spinner turns next to the number. With depth on Off or Soft, the three
sliders are unavailable and the group says they apply with Natural or
Intense. What each one does to the sound is in
[Profiles](profiles.md#depth).

## Equalizer

![Equalizer: six points from 100 Hz to 12 kHz at 0 dB, with Flat and Back to default](../../../assets/screenshots/equalizer-light.png)

Six points, from 100 Hz to 12 kHz, over the curve of their sum. The curve
is computed with the same filters that play the sound, at 48 kHz, and the
caption says its range.

**Flat** sets the bands to zero, and **Back to default** returns to the
optimization's equalizer. In Advanced settings, the Equalizer row says
"From the optimization", "Flat" or "Custom".

## Programs

![Programs page: the cards of a game, of a radio with the cover art and the track that plays, and of Computer alerts, and that of a recorder](../../../assets/screenshots/programs-light.png)

**Playing** has one card per program that plays, in the order they
started, and **Computer alerts** at the end. **Recording** appears when a
program records, with one card for each. With nothing playing or recording,
the page shows the **Nothing playing** card, and Computer alerts stays
below it. In the sidebar, Programs says how many play and how many record:
"2 playing · 1 recording".

A Playing card has, on its first line:

- the program's icon and name, and next to the name what it plays;
- below the name, the meter of its sound with the level word ("Good level",
  "Too loud"), "Silent" when nothing sounds and "Muted" when the program is
  muted;
- the mute and the volume with the percentage.

And on the second:

- **Playing on: Speakers**, which opens the menu of where the program
  plays. The menu starts with "Always the device in use (now …)", the
  default.
- The media player buttons, when one matches the program (see below).
- **Clearer voice**, which turns the voice filter on for that program only;
  with it on, **Turn on every time in this program** appears (see
  [Clearer voice](clearer-voice.md)).
- **Volume of each side** (or **Volume of each channel**), on a sound with
  two sides or more: shows a volume for each side, with the percentage that
  accepts typing. The card's volume keeps the difference between the sides.

In a narrow window the volume moves to a line of its own, below the name.

The **Computer alerts** card is the volume every alert and notification
sound starts with. Its meter shows the alert that plays.

The card of a program that records has its name, what it hears ("Listening
to Internal microphone" or "Recording what plays on Speakers"), the red dot
with "Recording" and the meter of the sound it receives. Below:

- **Record from**, with the microphones and "What plays on …" for each
  output; with processing on, that choice says "(without BigSound's
  enhancements)", because the recording receives the sound before
  processing. The output in use that plays the Original sound has no such
  note: whoever records it hears what it plays.
- **Volume of this recording**, with the mute, which says how much the
  program hears of you or of what plays.
- **Volume of each side**, as on the Playing cards.

When a media player (MPRIS) matches the program, the card uses what the
player says:

- Next to the name appear the title, the artist and the album, the parts
  the player reports, and "· Paused" when paused. A long text ends in "…";
  resting the pointer on it shows the whole text.
- In place of the icon appears the album cover, when the player points to a
  file on the computer. A cover on the internet is not downloaded: the card
  keeps the program's icon.
- When the program presents itself only with the executable's name, the
  card uses the name and icon the player gives itself.
- The open card has the previous track, play or pause, and next track
  buttons. Previous and next appear when the player has a list to go
  through, and are grayed out when there is no track to go to.

Without a player, the card shows next to the name the title the program
itself gives the sound, when it gives one.

## Sound outputs and Microphones

These pages do what pavucontrol does. Every volume is the same row: the
device's name and detail, "In use", the tools and, below, the mute, the
slider from 0 to 153% with a mark at 100% and the sound level inside it.
The number accepts typing, and its tooltip shows the value in dB; the
slider's tooltip shows the peak of the incoming sound, in dBFS ("Peak:
−12.3 dBFS"). Above 100%, the note "Above 100%, the sound may distort."
leads to **Clipping protection**.

On an input, and on the output in use when it plays the Original sound, the
row shows **Too loud** as soon as the sound reaches the maximum (0 dBFS),
which is when it distorts: "The sound is distorting; turn the volume down".
The mark stays until you click it. On a processed output it does not
appear: BigSound's limiter holds the sound below the maximum.

On an input a program records, a line below the volume says what the level
means, with the words of the Speak meter: "No sound" up to −60 dBFS, "Low"
up to −42 dBFS, "Good level" up to −9 dBFS, "Almost too loud" up to
−3 dBFS and, above that, "Too loud". The level it reads falls slowly after
each peak, so the word does not change between one syllable and the next.
When muted, or when no one records anymore, the line goes away.

**Sound outputs**, in Listen › Adjust to my taste, lists the outputs in the
system's order:

- The radio button, or the name, puts an output in use without moving it.
- **Test the sound**, on the row of the output in use, "Plays a short
  sound, at a moderate volume": one second of 440 Hz at −20 dBFS, which goes
  through the processing and the output volume. Then the row asks **Did you
  hear the sound?**, with **Yes** and **No**. **No** gives the reason the
  window sees, with the button that fixes it (the same list as on the first
  card of Listen); if it sees none, it says the computer is playing on that
  output and at what volume, and asks you to check that the TV, the speaker
  or the headphones are on with their volume up, with **Try another
  device**, which opens Change where the sound plays in Listen.
- **More settings** opens, first, **Volume of each side** (on a two-channel
  device) or **Volume of each speaker** (on one with more channels, such as
  5.1); a one-channel device has no such part. When on, it gives a volume
  to each channel of the current profile, and on an output each channel has
  **Test**: a one-second sound on that channel only, which goes through the
  processing. On an input with more than two channels it is called
  **Volume of each channel**. Then come the connector, **Sync with the
  picture**, which delays or advances the sound from −500 to 500 ms, and,
  on HDMI or S/PDIF, the formats the device decodes. Below, read only, the
  **Format in use**, in which PipeWire opened the device, such as "2
  channels, 48 kHz, S32LE"; a device no one uses stays suspended and shows
  "none, nothing playing". Microphones has the same line.
- On the output in use, **More settings** also has **Correct my
  headphones** and **Adjust to my hearing**, described below.
- A Bluetooth device recognized as a speaker asks "Looks like headphones?".
- Play on more than one place at once is in the output list, in
  [Listen](#listen).

**Correct my headphones** plays on the output in use the correction for your
headphone model. On [autoeq.app](https://autoeq.app), choose the model and
the **Equalizer APO (ParametricEQ)** format, and download the
`ParametricEQ.txt`; then use **Import…** and choose the file. The line says
what applies, such as "Correction for Sennheiser HD 600 applied · 10
filters". The switch turns the correction off without forgetting it,
**Replace…** imports another and the trash can removes it. BigSound neither
downloads nor ships corrections: the file is the one you chose.

BigSound reads from the file the `Preamp` line and up to 10 `PK`, `LSC`
and `HSC` filters (`LS` and `HS` with Q), each with `Fc` from 10 Hz to
20 kHz, `Gain` from −20 to 20 dB and `Q` from 0.1 to 10, and the preamp
from −30 to 12 dB; comment lines and `OFF` filters do not count. A file
with anything else (another filter type, `Channel`, `Include`, a value out
of range, more than 10 filters, more than 64 KiB) is refused whole, with
the line and the reason.

While the correction plays, the profile stops playing its own equalizer
curve on this output: the curve of the Headphones profile is for headphones
in general, and the file already corrects this pair. The bands you changed
on this output still apply. When the correction is off or removed, the
curve comes back.

**Adjust to my hearing** tunes the sound for each ear. With the headphones
on, the test plays six tones (250 Hz, 500 Hz, 1 kHz, 2 kHz, 4 kHz and
8 kHz) in one ear and then in the other. Each tone starts low; **Louder**
and **Quieter** change it in steps of 2 dB, from −80 to −20 dBFS, and **I
hear it** keeps the level at which you can barely hear it. At the end, each
band of each ear rises half the distance to the tone that ear heard best,
up to 6 dB, and the volume of both ears goes down by as much as the bands
together rise at the highest point, so nothing clips.

During the test the output plays without BigSound's effects (only the
headphone correction, if any), so each tone reaches one ear only. Changing
the volume, the output in use or the connector stops the test, because the
levels no longer compare; closing the test window does too. The result
stays saved for that output and connector. This is not a medical exam: the
test balances what each ear hears with these headphones and does not
measure your hearing.

No correction plays on Original sound or with processing off.

**Microphones**, in Speak › More options, lists the inputs with the same
controls:

- Bluetooth headphones that play music have their microphone off so the
  music plays better; it appears below the inputs, as "Microphone of …",
  with **Use this microphone**, which puts the headphones in conversation
  mode.
- The ⌄ of each microphone handles the volume for your voice and the
  filters of that microphone only; it is described in
  [The microphone filters](#the-microphone-filters).
- **The sound that plays, for recording** has one row per output. Its
  volume and mute apply only to whoever records that output, and the row
  says who records it now. Whoever records an output receives the sound
  before BigSound: with processing on, the row says "without BigSound's
  enhancements", except on the output in use that plays the Original sound.

**Cards to check** appears above the list, in Sound outputs and in
Microphones, when the profile of a card is the reason it gives no sound
there, or gives worse sound than it could; also with the list empty. Each
line gives the card and the cause, and **Turn on** or **Use** switches the
card to the profile that fixes it. The change applies at once and you can
undo it in [Devices](#devices); the line goes away when PipeWire shows the
new profile. The causes and the choice of profile are in
[Troubleshooting](troubleshooting.md#no-sound-on-an-output-or-input).

The sound level is measured only on the rows of the page in view, on an
output that plays or on an input a program records. With the window hidden
or minimized, or on another page, nothing is measured.

## Devices

![Devices page: the cards of Bluetooth headphones with the codec and the microphone switch, internal audio, TV or monitor and Connect Bluetooth headphones, and All outputs in mono](../../../assets/screenshots/devices-light.png)

Devices shows one card for each sound card and each Bluetooth headphone or
speaker, in two columns, or in one with the window below 840 px. The
sidebar item counts the cards: "3 connected", "1 connected" or "None
connected".

Each card has the icon, the name and, below it, the model: the chip of an
internal card ("Realtek ALC257"), the name of a Bluetooth device
("WH-1000XM4") or, on a video output, the screen and the connector
("AVR-X1700H · HDMI / DisplayPort"). **Sound card mode** decides which
outputs and inputs the card offers. The modes are named by their use, with
the technical name below in the list: first **Off**, then the modes with a
microphone, then the ones that only play and, last, **Separate channels
(advanced)**. On a Bluetooth device, **Listening and speaking** and
**Listening only**. On the other cards, the name says what the output plays
and what the input records: **Sound and microphone**, or **Headphones and
microphone** on a USB microphone, webcam or headset, whose output is the
headphone one; **Sound only, no microphone**; **Only microphone, nothing
plays**; **5.1 speakers** and **7.1 speakers**; **Digital stereo output**
and **5.1 surround for a receiver**; on a video output, **Stereo** and
**5.1 surround**, and **Stereo, output 2** on the card's second output. A
mode with no known name shows its technical name. The digital modes the
system makes up for USB microphones, webcams and headsets, which have no
digital connector, do not appear. A mode the card cannot use now appears
grayed out in the list, with "(unavailable)", and cannot be chosen.

- On a Bluetooth device, a line below the mode says what it costs: "Best
  sound, no microphone" on Listening only, and "For calls; the sound loses
  quality" on Listening and speaking.
- When the mode in use has no microphone and no other device has one, the
  card warns "This mode has no microphone: your voice does not reach
  calls." and offers the mode with a microphone ("Use Sound and
  microphone"). Only one card warns, and a wired card comes before the
  Bluetooth headphones, whose microphone makes the music worse.
- If the mode in use has become unavailable, the card warns: "This mode is
  not available now. Turn on the TV or the receiver and check the HDMI
  cable." On a Bluetooth device the warning says to connect the headphones
  again, and on the other cards to check the cable; in both cases, or to
  choose another mode.
- On a TV or monitor with an output, **Receiver formats and speaker test,
  in Sound outputs** opens More settings for that output.
- On a Bluetooth device, **Wireless sound quality (codec)** chooses among
  the codecs the headphones accept in the mode in use, each with what it
  does below its name ("Standard: works with every headphone", "Voice in
  calls, good"); Opus, which only works between two computers with
  PipeWire, does not appear. **Turn on the headset's microphone by itself**
  (`bluetooth.autoswitch-to-headset-profile`, from WirePlumber) moves the
  headphones to Listening and speaking "When a program asks for it". There
  is only one switch: with more than one pair of Bluetooth headphones, each
  card shows it and the line says "on every Bluetooth headset". Without
  Bluetooth headphones with a microphone connected, it does not appear.

The last card, **Connect Bluetooth headphones…**, "Opens the system's
Bluetooth": the Plasma Bluetooth module, Blueman or the GNOME panel,
whichever is installed first. Without any of them, the card does not
appear.

With no sound card and no Bluetooth device, the page shows **No sound
device**, "The computer found no sound card, speaker or headphones. Connect
speakers, headphones or Bluetooth headphones.", with the same Bluetooth
button.

Below the cards, **All outputs in mono** (`node.features.audio.mono`, from
WirePlumber) makes both sides play the same sound, useful for people who
hear with one ear only.

## The microphone filters

The microphone filter cleans the voice before any program records it. It
appears in two places: in [Speak](#speak), with the filters the microphone
in use plays, and in the ⌄ of each microphone, in Microphones, with the
volume for your voice, **Listen to the microphone** and the filters of that
microphone only. The settings live in `~/.config/biglinux-microphone`, the
same ones the tray applet and `biglinux-microphone-cli` change.

### The ⌄ of each microphone

After the connector, the ⌄ of a microphone has:

- **Volume for your voice**, which says whether the volume has already been
  adjusted for your voice ("Adjusted for your voice" or "Not adjusted yet:
  measure once for this microphone"), with **Adjust volume**. With the
  microphone muted, the button is unavailable.
- **Follow my voice**, after a measurement: the volume goes up and down with
  your voice, between **Minimum volume (%)** and **Maximum volume (%)**,
  from 0 to 300%. When you turn it on, the limits start 20 points below and
  above the current volume; **Apply volume limits** saves the ones you
  change. Only the microphone in use is followed: on another one, the line
  says "while in use". Before a measurement, it says "Adjust the volume
  first".
- **Listen to the microphone**, which plays the microphone 2 s later on the
  output in use, so you hear how it sounds. Use headphones: through
  speakers, the sound goes back into the microphone. It stops when you turn
  it off, when the microphone goes away or when the window closes; if it
  stops by itself, the line says why ("Stopped: …").
- **Filters of this microphone**: **Noise filter**, **Quality** (Light,
  High quality or Only my voice, which asks for and records the voice as in
  [Speak](#only-my-voice)), **Intensity** and **More filters**, with **Even
  out loud and quiet speech**, **Soften harsh S sounds** and the
  **Equalizer** with **Adjust equalizer**. The microphone follows the
  filters of every microphone until you change a filter here: the change
  gives it filters of its own, which start from those of every microphone,
  and Speak then changes its own. The line says which applies ("Follows the
  filters of every microphone" or "This microphone's own settings"), and
  **Back to default** makes the microphone follow those of every microphone
  again. A note says when the microphone records another way: "The filters
  run after echo cancellation", "Records without filters" or the failure
  that left it without filters. On a microphone the filters cannot reach,
  such as one in a pro-audio mode, the line says "BigSound's filters do not
  reach this microphone".

### Adjust volume

**Adjust volume** measures your voice and sets the volume of that
microphone. Click **Start** and keep talking, at your usual loudness and
distance, until the bar fills: it only moves while you talk, and it fills
with 3 seconds of voice. During the measurement the noise filter stays at
100% and the voice detector on, so only your voice counts; at the end the
microphone goes back to its settings. Then "Your microphone is adjusted"
appears, with **Done** and **Adjust again**. If the measurement did not hear
a voice, "I could not adjust the microphone" appears, with the reason and
**Try again**. **Cancel**, or closing the dialog, stops the measurement and
restores the earlier volume and settings.
