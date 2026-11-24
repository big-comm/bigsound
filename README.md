# BigSound

Fuller, clearer sound on any BigLinux speaker or headphones, and a noise-free microphone, without switching outputs.

![BigSound window on Home: All good with the sound, the Listen card with the speakers, the meter and Improve the sound, the Speak card with the internal microphone and Remove background noise, and Something wrong with the sound?](assets/screenshots/home-light.png)

- Bass that small speakers can play and crisper treble, tuned to the kind of
  device: laptop, headphones, Bluetooth, TV or loudspeakers.
- On headphones, the sound comes from two speakers in front of you, not from
  inside your head.
- Even volume across music, videos and calls, without clipping.
- The microphone without background noise or echo before any program records
  the voice, and the voice of a class or call without noise, in that program
  only.
- Each program's volume and output, the devices, and a guide for when the
  sound fails, in one window.

BigSound processes the sound inside the device you pick in the system's sound
menu. It creates no other output: browsers, players, games and calls go
through it with no setup.

## Install

```sh
sudo pacman -S bigsound
```

The package enables BigSound's units for every user, and the sound is
processed from the next login on. To start now, without logging out:

```sh
systemctl --user daemon-reload
systemctl --user start bigsound-faults.path
systemctl --user restart wireplumber.service
```

Requirements: PipeWire 1.6.10 or newer, WirePlumber 0.5.18, GTK 4.24,
libadwaita 1.10, libmysofa, FFTW and the noise reduction models of
`speech-enhancement-native`; the package installs what is missing. The
optional `voxlock-native` adds **Only my voice** to the microphone.

The `bigsound` package replaces `biglinux-noise-reduction-pipewire` and
`biglinux-microphone`: the microphone's noise filter comes with it, with the
settings already in `~/.config/biglinux-microphone`.

To build and install from source, see
[CONTRIBUTING.md](CONTRIBUTING.md#compilar-e-instalar-a-partir-do-código)
(in Brazilian Portuguese).

## Use

1. Use the sound as usual. With processing on, the default, the device in use
   already plays through BigSound.
2. Open **BigSound** from the applications menu. When something keeps the
   sound from playing, such as a muted device, the volume at 0 % or a stopped
   sound service, **Home** says why at the top and offers the button that
   fixes it; when all is well, the sidebar says "All good".
3. Switch speakers or headphones in the system's sound menu, or with the
   device name on Home (**Change where the sound plays**). BigSound applies
   the new device's profile at once.
4. In **Listen**, adjust the result, the equalizer and your headphones'
   correction, and keep it all with **Save as profile…** in the main menu.
5. In **Speak**, pick the microphone and the noise filter, **Light** or
   **High quality**, or turn on **Only my voice**, which records your voice
   once and lets only it through.
6. In **Programs**, change each program's volume and device, and turn on
   **Clearer voice** to clean up the voice of a program or tab.
7. In **Devices**, see the sound cards and the Bluetooth headphones, with
   their profiles and codecs.

To record or stream with a device, choose **Original sound (no
enhancements)** in **Optimized for**, in Listen: BigSound leaves that
device's sound as it is, with no delay. To listen without processing, turn
off **Improve the sound**.

| Shortcut | Opens |
|---|---|
| `Ctrl+1` | Listen |
| `Ctrl+2` | Speak |
| `Ctrl+3` | Programs |
| `Ctrl+4` | Devices |
| `F10` | the main menu |
| `Esc` or `Alt+←` | back from a subpage |

Processing, profiles and the voice can also be controlled from the terminal:

```sh
bigsound status
bigsound disable
bigsound enable
bigsound profile list
bigsound profile apply Headphones
bigsound profile auto
bigsound voice status
```

`bigsound --help` lists the other commands, and the
[command line reference](docs/usuario/linha-de-comando.md) explains each one.
The microphone filter has its own: `biglinux-microphone-cli help`. The
**Noise filter** applet, in the Plasma system tray, turns the microphone
filter on and off without opening the window.

The guides, in Brazilian Portuguese, describe each part in detail:

- [The window, page by page](docs/usuario/janela.md)
- [Profiles](docs/usuario/perfis.md): optimization per device, depth, head
  model, SOFA files and your own profiles
- [Clearer voice](docs/usuario/voz-mais-clara.md)
- [Diagnosis](docs/usuario/diagnostico.md): when the sound fails
- [The microphone filter](docs/microphone/README.md), inside

## Help

When the sound fails, open **What is happening?…** in the main menu (☰) or
**Something wrong with the sound?** on Home: pick what you notice and see
what to do. **Copy for an AI assistant** prepares a summary of the system,
with no personal data, to paste into an AI site. The
[diagnosis guide](docs/usuario/diagnostico.md) explains each case.

To report a problem, open an issue at
<https://github.com/big-comm/bigsound/issues> with the text of **Support
report…**, in the main menu, or with the output of these commands:

```sh
bigsound doctor
biglinux-microphone-cli doctor
journalctl --user -u bigsound-sync -u bigsound-faults -u 'biglinux-microphone*' -n 50
```

## Contribute

Fixes and improvements are welcome as pull requests.
[CONTRIBUTING.md](CONTRIBUTING.md) explains how to build, validate and send a
change, and the [documentation index](docs/README.md) leads to the
architecture and the processing of each module.

## License

The code is GPL-3.0-or-later; see [LICENSE](LICENSE). The SADIE II impulse
responses in `data/hrir/` are Apache-2.0; see
[data/hrir/NOTICE](data/hrir/NOTICE). The microphone filter's `subprocess`
module and the model contracts the filter ported are MIT; see
[crates/biglinux-microphone/src/subprocess/LICENSE](crates/biglinux-microphone/src/subprocess/LICENSE)
and [crates/biglinux-microphone/LICENSE-MIT](crates/biglinux-microphone/LICENSE-MIT).
