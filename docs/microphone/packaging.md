# Packaging

The production target is BigLinux/Arch-family packaging. The microphone filter
ships inside the `bigsound` package (`pkgbuild/PKGBUILD`), which provides,
conflicts with and replaces `biglinux-noise-reduction-pipewire` and
`biglinux-microphone`, the packages it shipped in before.

## What the package installs for the filter

- `biglinux-microphone-cli` and `biglinux-microphone-probe` in `/usr/bin`;
- the systemd user units under `/usr/lib/systemd/user`, with
  `biglinux-microphone.service` in BigSound's preset;
- the WirePlumber policy from `crates/biglinux-microphone/data/`;
- the Plasma applet with its status icons from `microphone/applet/`;
- only the catalogs `microphone/po/LINGUAS` approves, under
  `/usr/share/locale`;
- this documentation under `/usr/share/doc/bigsound/microphone/`, preserving
  relative links.

The package ships no Python: the filter's window is BigSound's own
(`bigsound-app`, page Falar).

## Upgrades

Earlier packages shipped a Python window: `/usr/bin/biglinux-microphone`,
`/usr/lib/biglinux-microphone`, `/usr/share/biglinux-microphone`, and the
desktop entry, metainfo and icon of `br.com.biglinux.microphone`. The package
owned every one of them, so pacman removes them on upgrade, and the recipe
test (`crates/biglinux-microphone/tests/wireplumber_policy.rs`) fails if
`package()` installs one again. The settings in
`~/.config/biglinux-microphone` stay: the engine reads them.

The install script (`pkgbuild/bigsound.install`) retires the links earlier
packages left in `/etc/systemd/user` for units no package ships;
`scripts/test-install.sh` runs it against a scratch root.

## Build and test cost

`build()` compiles the engine with the rest of the workspace, once, in
release. The tests run in BigSound's gate, `scripts/validate.sh`, not in the
recipe.
