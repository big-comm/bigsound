# Clearer voice

**Clearer voice**, on a program's card in **Programs**, removes the
background noise from voices in that program or browser tab only: a class,
a call, a podcast. The rest of the sound plays as it is.

## When the filter cannot run

The filter uses the same models that remove noise from the microphone, and
it runs even with the microphone filters off. When it cannot run, a banner
at the top of **Programs** says why: if a filter module failed, with the
**Try again** button; if the filter did not start, or WirePlumber did not
load BigSound's configuration, with the **Restart the sound service**
button. In every case your choices stay saved, and the chosen sounds play
without cleanup on the device in use until the filter comes back.

## One sound or a whole program

When on, the **Clearer voice** button applies to that sound while it plays
and the BigSound window is open. The other tabs of the same browser stay as
they are. Closing the window undoes the choices per sound.

With it on, the **Turn on every time in this program** switch appears. It
remembers the program; in a browser, it applies to every tab. All of its
sounds go through the filter, now and every time it plays, also after you
restart the computer. Turning the switch off forgets the program. The
switch is available while the voice is clearer or the program is
remembered. The remembered programs are in
`~/.config/bigsound/voice-programs.json`.

With the clearer voice, the program plays through the filter on the output
in use, and **Playing on:** is unavailable until you turn the button off;
the card says "With the clearer voice, it plays on the device in use".

## Filter settings

While a program uses the filter, the **Clearer voice** card, after the
Playing cards, says which programs and shows the filter settings, which
apply to all of them:

- **Quality**: Light (DFN3 model) or High quality (DPDFNet).
- **Intensity**: from 0 to 100%.
- **Join both sides**: the filter works in mono, with half the processing,
  or in stereo.

The microphone filter keeps these settings in
`~/.config/biglinux-microphone`, apart from the microphone settings. You
adjust the microphone voice in [Speak](window.md#speak).

## When the filter runs

The filter stays on while a program is remembered, in any desktop and after
you restart the computer, and while a sound chosen in the window plays. It
turns off when you forget the last program and no sound is chosen, when the
last chosen sound ends, or when you close the window with no program
remembered. WirePlumber, which already handles the sound, loads and unloads
the filter by itself: no BigSound service keeps running for this.

When it turns on, it takes about 1 second to start, and the chosen sound
plays without cleanup until then. Changing a setting reloads the filter
without taking the sounds out of it. If the filter stops because of a
failure, the sound goes back to the output device, without cleanup, until
the filter comes back.

## From the terminal

```sh
bigsound voice status
bigsound voice remember firefox
bigsound voice forget firefox
bigsound voice set intensity 60
```

- `voice status` shows the filter and its settings, what is playing, with
  the number of each sound, and the remembered programs.
- `voice remember` and `voice forget` remember and forget a program by the
  name of its executable (`application.process.binary`), as `voice status`
  shows it; WirePlumber then turns the filter on or off.
- You choose a single sound, such as one tab, in the window.
- `voice set` accepts `model dfn3|dpdfnet`, `intensity 0..100` and
  `channels stereo|mono`.
