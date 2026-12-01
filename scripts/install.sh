#!/usr/bin/env bash
# Install BigSound for the current user: builds the LADSPA plugins and
# installs them with the WirePlumber script and configuration that run the
# BigSound chain inside the output devices, the command with its user units,
# the microphone filter's command line, units and WirePlumber policy, and the
# app. Nothing needs sudo.
#
# PipeWire loads the plugins of a converter graph only from its LADSPA
# search path, so ~/.local/lib/ladspa is added to it through
# environment.d. WirePlumber loads its script and PipeWire the search path
# when they start: this tells how to restart them and leaves the running
# session alone.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIGSOUND_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
# Honor CARGO_TARGET_DIR (useful when the checkout lives in a
# cloud-synced folder: it keeps gigabytes of build artifacts out of sync).
TARGET_DIR="${CARGO_TARGET_DIR:-$BIGSOUND_DIR/target}"
LADSPA_DIR="$HOME/.local/lib/ladspa"
WP_CONF_DIR="$HOME/.config/wireplumber/wireplumber.conf.d"
WP_SCRIPT_DIR="$HOME/.local/share/wireplumber/scripts/bigsound"
WP_MIC_SCRIPT_DIR="$HOME/.local/share/wireplumber/scripts/biglinux"
MIC_DATA="$BIGSOUND_DIR/crates/biglinux-microphone/data"
ENVIRONMENT_DIR="$HOME/.config/environment.d"
PW_CONF_DIR="$HOME/.config/pipewire"
BIN_DIR="$HOME/.local/bin"
SYSTEMD_DIR="$HOME/.config/systemd/user"
APPS_DIR="$HOME/.local/share/applications"
METAINFO_DIR="$HOME/.local/share/metainfo"
PROFILES_DIR="$HOME/.config/bigsound/profiles"
HRIR_DIR="$HOME/.local/share/bigsound/hrir"
ICON_BASE="$HOME/.local/share/icons/hicolor"
LOCALE_BASE="$HOME/.local/share/locale"

C_OK='\033[1;32m'
C_ERR='\033[1;31m'
C_RST='\033[0m'
C_DIM='\033[2m'
ok()  { echo -e "${C_OK}✓${C_RST} $*"; }
err() { echo -e "${C_ERR}✗${C_RST} $*" >&2; }
step(){ echo -e "${C_DIM}▸${C_RST} $*"; }

# 1. Build
step "building the workspace in release mode..."
cd "$BIGSOUND_DIR"
TARGET_DIR="$(realpath -m "$TARGET_DIR")"
cargo build --workspace --release --locked --quiet
ok "build done (BigBass + BigClarity + BigSpace + BigCross + BigEq + BigLoud)"

# 2. Remove the audio engine and the service of earlier versions
# The engine ran the chain in a PipeWire process of its own, as a "BigSound"
# sink; the service, bigsound-daemon, is replaced by the user units below.
if [[ -e "$SYSTEMD_DIR/bigsound-daemon.service" ]]; then
    systemctl --user disable --now bigsound-daemon.service >/dev/null 2>&1 || true
    rm "$SYSTEMD_DIR/bigsound-daemon.service"
    ok "old service removed (bigsound-daemon.service)"
fi
rm -f "$BIN_DIR/bigsound-daemon"
if [[ -e "$SYSTEMD_DIR/bigsound-filter-chain.service" ]]; then
    systemctl --user disable --now bigsound-filter-chain.service >/dev/null 2>&1 || true
    rm "$SYSTEMD_DIR/bigsound-filter-chain.service"
    ok "old audio engine removed (bigsound-filter-chain.service)"
fi
rm -f "$PW_CONF_DIR/bigsound-filter-chain.conf"
LEGACY_CONF="$PW_CONF_DIR/filter-chain.conf.d/10-bigsound.conf"
if [[ -e "$LEGACY_CONF" ]]; then
    rm "$LEGACY_CONF"
    systemctl --user try-restart filter-chain.service
    ok "old configuration removed: $LEGACY_CONF"
fi

# 3. Plugins, HRTF responses and the WirePlumber script
install -d -m 755 "$LADSPA_DIR" "$HRIR_DIR" "$WP_CONF_DIR" "$WP_SCRIPT_DIR" "$ENVIRONMENT_DIR"
for name in bass clarity space cross eq loud deesser; do
    install -m 755 "$TARGET_DIR/release/libbig_$name.so" "$LADSPA_DIR/big_$name.so"
done
install -m 644 "$BIGSOUND_DIR"/data/hrir/*.wav "$BIGSOUND_DIR/data/hrir/NOTICE" \
    "$BIGSOUND_DIR/data/hrir/LICENSE" "$HRIR_DIR/"
sed -e "s|__BIG_BASS_SO_PATH__|$LADSPA_DIR/big_bass.so|g" \
    -e "s|__BIG_CLARITY_SO_PATH__|$LADSPA_DIR/big_clarity.so|g" \
    -e "s|__BIG_SPACE_SO_PATH__|$LADSPA_DIR/big_space.so|g" \
    -e "s|__BIG_CROSS_SO_PATH__|$LADSPA_DIR/big_cross.so|g" \
    -e "s|__BIG_EQ_SO_PATH__|$LADSPA_DIR/big_eq.so|g" \
    -e "s|__BIG_LOUD_SO_PATH__|$LADSPA_DIR/big_loud.so|g" \
    -e "s|__BIG_DEESSER_SO_PATH__|$LADSPA_DIR/big_deesser.so|g" \
    -e "s|__BIGSOUND_HRIR_DIR__|$HRIR_DIR|g" \
    "$BIGSOUND_DIR/configs/wireplumber/80-bigsound.conf.in" > "$WP_CONF_DIR/80-bigsound.conf"
install -m 644 "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/processing.lua" \
    "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/voice-cleanup.lua" \
    "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/reopen-chosen.lua" \
    "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/multi-output.lua" "$WP_SCRIPT_DIR/"
# The microphone filter's policy: the echo canceler's links, and its output
# filter sink never made the default.
install -d -m 755 "$WP_MIC_SCRIPT_DIR"
install -m 644 "$MIC_DATA"/wireplumber/scripts/biglinux/*.lua "$WP_MIC_SCRIPT_DIR/"
install -m 644 "$MIC_DATA"/wireplumber/wireplumber.conf.d/*.conf "$WP_CONF_DIR/"
# The microphones' own data loop, read by PipeWire when it starts.
install -Dm 644 "$BIGSOUND_DIR/configs/pipewire/60-bigsound-capture-loop.conf" \
    "$PW_CONF_DIR/pipewire.conf.d/60-bigsound-capture-loop.conf"
# LADSPA_PATH replaces PipeWire's default search path, so it lists it too.
printf 'LADSPA_PATH=%s:/usr/lib64/ladspa:/usr/lib/ladspa:/usr/lib\n' "$LADSPA_DIR" \
    > "$ENVIRONMENT_DIR/60-bigsound-ladspa.conf"
ok "plugins in $LADSPA_DIR/, configuration in $WP_CONF_DIR/80-bigsound.conf"

# 4. Install binaries (CLI, GTK app, the microphone filter's command line)
# `install` does an atomic unlink+copy so a currently-running program
# doesn't trigger ETXTBSY ("Text file busy") on subsequent runs.
mkdir -p "$BIN_DIR"
CLI_BUILT="$TARGET_DIR/release/bigsound"
APP_BUILT="$TARGET_DIR/release/bigsound-app"
[[ -f "$CLI_BUILT" ]]    || { err "bigsound (CLI) was not built";  exit 1; }
[[ -f "$APP_BUILT" ]]    || { err "bigsound-app (GTK) was not built"; exit 1; }
install -m 755 "$CLI_BUILT"    "$BIN_DIR/bigsound"
install -m 755 "$APP_BUILT"    "$BIN_DIR/bigsound-app"
# bigsound and the window run the microphone filter's command beside them.
install -m 755 "$TARGET_DIR/release/biglinux-microphone-cli" \
    "$TARGET_DIR/release/biglinux-microphone-probe" "$BIN_DIR/"
ok "binaries installed in $BIN_DIR/ (bigsound, bigsound-app, biglinux-microphone-cli, biglinux-microphone-probe)"

# 4a. Install .desktop entry so GNOME activities lists "BigSound"
mkdir -p "$APPS_DIR"
install -m 644 "$BIGSOUND_DIR/crates/gtk-app/data/com.bigcommunity.BigSound.desktop" "$APPS_DIR/"
update-desktop-database "$APPS_DIR" 2>/dev/null || true
ok "application launcher registered: $APPS_DIR/com.bigcommunity.BigSound.desktop"
install -Dm 644 "$BIGSOUND_DIR/crates/gtk-app/data/com.bigcommunity.BigSound.metainfo.xml" \
    "$METAINFO_DIR/com.bigcommunity.BigSound.metainfo.xml"
ok "AppStream metadata installed in $METAINFO_DIR/"

# 4a.1. Install application icons (full-color + symbolic)
ICON_SCALABLE="$ICON_BASE/scalable/apps"
ICON_SYMBOLIC="$ICON_BASE/symbolic/apps"
mkdir -p "$ICON_SCALABLE" "$ICON_SYMBOLIC"
install -m 644 "$BIGSOUND_DIR/crates/gtk-app/data/icons/com.bigcommunity.BigSound.svg" \
    "$ICON_SCALABLE/com.bigcommunity.BigSound.svg"
install -m 644 "$BIGSOUND_DIR/crates/gtk-app/data/icons/com.bigcommunity.BigSound-symbolic.svg" \
    "$ICON_SYMBOLIC/com.bigcommunity.BigSound-symbolic.svg"
gtk-update-icon-cache -f -t "$ICON_BASE" 2>/dev/null || true
ok "icon installed in $ICON_SCALABLE/ (full color) and $ICON_SYMBOLIC/ (symbolic)"

# 4a.2. Compile + install translation catalogs
# `.po` (source) → `.mo` (binary), one per locale. Strings live in
# crates/gtk-app/po/ and target /usr/share/locale/<LANG>/LC_MESSAGES/
# (system) or ~/.local/share/locale/<LANG>/LC_MESSAGES/ (user). The GTK
# app's init_i18n() picks the user path first, then falls back.
PO_DIR="$BIGSOUND_DIR/crates/gtk-app/po"
if command -v msgfmt >/dev/null; then
    PO_COUNT=0
    for po in "$PO_DIR"/*.po; do
        [[ -f "$po" ]] || continue
        lang="$(basename "$po" .po)"
        target="$LOCALE_BASE/$lang/LC_MESSAGES/bigsound.mo"
        mkdir -p "$(dirname "$target")"
        msgfmt -o "$target" "$po" 2>&1
        PO_COUNT=$((PO_COUNT + 1))
    done
    ok "$PO_COUNT translation(s) compiled into $LOCALE_BASE/<lang>/LC_MESSAGES/bigsound.mo"
else
    err "msgfmt not found: install 'gettext' for translations (the UI stays in English)"
fi

# 4b. Install bundled profiles
# Bundled profiles (00-/10-/20-/30-/40-*.json) are always overwritten so
# the user gets pattern fixes from upgrades. User-saved profiles
# (99-user-*.json) are left as they are.
mkdir -p "$PROFILES_DIR"
PROFILE_COUNT=0
for src in "$BIGSOUND_DIR/crates/core/data/profiles/"*.json; do
    [[ -f "$src" ]] || continue
    base="$(basename "$src")"
    install -m 644 "$src" "$PROFILES_DIR/$base"
    PROFILE_COUNT=$((PROFILE_COUNT + 1))
done
ok "$PROFILE_COUNT bundled profile(s) updated in $PROFILES_DIR/ (user 99-user-*.json kept)"

# 5. Install the systemd user units, pointed at the copies in ~/.local/bin
# instead of the packaged ones in /usr/bin.
mkdir -p "$SYSTEMD_DIR"
for unit in "$BIGSOUND_DIR"/crates/cli/data/bigsound-{sync.service,faults.path,faults.service} \
    "$MIC_DATA"/systemd/biglinux-microphone{,-agc}.service; do
    sed -e 's|^ExecStart=/usr/bin/bigsound |ExecStart="%h/.local/bin/bigsound" |' \
        -e 's|^ExecStart=/usr/bin/biglinux-microphone-cli |ExecStart="%h/.local/bin/biglinux-microphone-cli" |' \
        "$unit" > "$SYSTEMD_DIR/${unit##*/}"
    chmod 644 "$SYSTEMD_DIR/${unit##*/}"
done
systemctl --user daemon-reload
systemctl --user enable bigsound-sync.service biglinux-microphone.service >/dev/null 2>&1
systemctl --user enable --now bigsound-faults.path >/dev/null 2>&1
ok "units installed in $SYSTEMD_DIR/ (bigsound-sync.service, bigsound-faults.path, biglinux-microphone.service)"

# 6. Next steps
echo
echo -e "BigSound processes the output chosen in the ${C_OK}sound menu${C_RST}, without creating another output."
echo -e "To activate it, log out and back in, or run:"
echo -e "  ${C_DIM}systemctl --user daemon-reload${C_RST}"
echo -e "  ${C_DIM}systemctl --user restart pipewire.service pipewire-pulse.service wireplumber.service${C_RST}"
echo
echo -e "GTK frontend: open ${C_OK}'BigSound'${C_RST} from the application menu, or from the terminal:"
echo -e "  ${C_DIM}bigsound-app${C_RST}"
echo
echo -e "Live tuning from the terminal:"
echo -e "  ${C_DIM}bigsound status${C_RST}                        # processed device and profile"
echo -e "  ${C_DIM}bigsound show${C_RST}                          # everything + current values"
echo -e "  ${C_DIM}bigsound set bigloud:amount 0.5${C_RST}        # example"
echo -e "  ${C_DIM}bigsound set bigbass:loudness_db 8${C_RST}     # example (sync L+R)"
echo
echo -e "To uninstall everything:"
echo -e "  ${C_DIM}systemctl --user disable --now bigsound-sync.service bigsound-faults.path biglinux-microphone.service${C_RST}"
echo -e "  ${C_DIM}rm \"$WP_CONF_DIR/80-bigsound.conf\" \"$ENVIRONMENT_DIR/60-bigsound-ladspa.conf\"${C_RST}"
echo -e "  ${C_DIM}rm \"$WP_CONF_DIR\"/60-biglinux-{echo-cancel-routing,output-filter-not-default}.conf${C_RST}"
echo -e "  ${C_DIM}rm -r \"$WP_MIC_SCRIPT_DIR\"${C_RST}"
echo -e "  ${C_DIM}rm \"$PW_CONF_DIR/pipewire.conf.d/60-bigsound-capture-loop.conf\"${C_RST}"
echo -e "  ${C_DIM}rm -r \"$WP_SCRIPT_DIR\"${C_RST}"
echo -e "  ${C_DIM}rm \"$LADSPA_DIR\"/big_{bass,clarity,space,cross,eq,loud,deesser}.so${C_RST}"
echo -e "  ${C_DIM}rm -r \"$HRIR_DIR\"${C_RST}"
echo -e "  ${C_DIM}rm \"$BIN_DIR\"/{bigsound,bigsound-app,biglinux-microphone-cli,biglinux-microphone-probe}${C_RST}"
echo -e "  ${C_DIM}rm \"$SYSTEMD_DIR\"/{bigsound-sync.service,bigsound-faults.path,bigsound-faults.service}${C_RST}"
echo -e "  ${C_DIM}rm \"$SYSTEMD_DIR\"/biglinux-microphone{,-agc}.service${C_RST}"
echo -e "  ${C_DIM}rm \"$APPS_DIR/com.bigcommunity.BigSound.desktop\"${C_RST}"
echo -e "  ${C_DIM}rm \"$METAINFO_DIR/com.bigcommunity.BigSound.metainfo.xml\"${C_RST}"
