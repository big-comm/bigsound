# BigSound icon

The icon is a vintage broadcast microphone brought to life as a robot: a
woven metal grille over the capsule, a steel body, a green dot-matrix LCD
with a pixel smile, and cyan studio headphones on a metal band. The
microphone stands for sound quality and the headphones for immersion.

## Files

- `crates/gtk-app/data/icons/com.bigcommunity.BigSound.svg`: color icon,
  viewBox 128×128.
- `crates/gtk-app/data/icons/com.bigcommunity.BigSound-symbolic.svg`:
  monochrome 16×16 version, drawn on the pixel grid so it stays sharp at
  16 px: headphones, body, a grille slot, and the panel with eyes and a
  stepped smile; the woven grille and the LCD dots cannot be read at that
  size.
- `assets/bigsound-icon.png`: 512×512 export with a transparent background.

The SVGs are self-contained: no bitmaps, scripts, filters or external
resources. They use no clip paths or masks either: Plasma draws icons with
Qt SVG, which ignores them, so the shapes are cut to their outlines.
