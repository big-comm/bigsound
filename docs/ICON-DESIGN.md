# BigSound icon

The icon is a speaker on a graphite base, with a cyan accent and the Big
mark above the speaker.

## Files

- `crates/gtk-app/data/icons/com.bigcommunity.BigSound.svg`: color icon,
  viewBox 128×128.
- `crates/gtk-app/data/icons/com.bigcommunity.BigSound-symbolic.svg`:
  monochrome 16×16 version, with tweeter and cone, without the Big mark,
  which cannot be read at that size.
- `assets/bigsound-speaker-big.png`: 512×512 export with a transparent
  background.

The SVGs are self-contained: no bitmaps, scripts, filters or external
resources.

## Origin of the Big mark

The Big mark reuses the `path72` outline of BigLinux's
`big-audio-converter.svg` icon, which the `big-audio-converter` package
installs in `/usr/share/icons/hicolor/scalable/apps/`. The speaker
composition was drawn for BigSound.
