#!/usr/bin/env bash
# Install BigSound for the current user: builds the LADSPA plugins and
# installs them with the WirePlumber script and configuration that run the
# BigSound chain inside the output devices, the daemon and the app. Nothing
# needs sudo.
#
# PipeWire loads the plugins of a converter graph only from its LADSPA
# search path, so ~/.local/lib/ladspa is added to it through
# environment.d. WirePlumber loads its script and PipeWire the search path
# when they start: this tells how to restart them and leaves the running
# session alone.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIGSOUND_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
# Honour CARGO_TARGET_DIR (useful when the checkout lives in a
# cloud-synced folder: it keeps gigabytes of build artifacts out of sync).
TARGET_DIR="${CARGO_TARGET_DIR:-$BIGSOUND_DIR/target}"
LADSPA_DIR="$HOME/.local/lib/ladspa"
WP_CONF_DIR="$HOME/.config/wireplumber/wireplumber.conf.d"
WP_SCRIPT_DIR="$HOME/.local/share/wireplumber/scripts/bigsound"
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
step "compilando workspace em release..."
cd "$BIGSOUND_DIR"
TARGET_DIR="$(realpath -m "$TARGET_DIR")"
cargo build --workspace --release --locked --quiet
ok "build pronto (BigBass + BigClarity + BigSpace + BigCross + BigEq + BigLoud)"

# 2. Remove the audio engine of earlier versions
# It ran the chain in a PipeWire process of its own, as a "BigSound" sink.
if [[ -e "$SYSTEMD_DIR/bigsound-filter-chain.service" ]]; then
    systemctl --user disable --now bigsound-filter-chain.service >/dev/null 2>&1 || true
    rm "$SYSTEMD_DIR/bigsound-filter-chain.service"
    ok "motor de áudio antigo removido (bigsound-filter-chain.service)"
fi
rm -f "$PW_CONF_DIR/bigsound-filter-chain.conf"
LEGACY_CONF="$PW_CONF_DIR/filter-chain.conf.d/10-bigsound.conf"
if [[ -e "$LEGACY_CONF" ]]; then
    rm "$LEGACY_CONF"
    systemctl --user try-restart filter-chain.service
    ok "configuração antiga removida: $LEGACY_CONF"
fi

# 3. Plugins, HRTF responses and the WirePlumber script
install -d -m 755 "$LADSPA_DIR" "$HRIR_DIR" "$WP_CONF_DIR" "$WP_SCRIPT_DIR" "$ENVIRONMENT_DIR"
for name in bass clarity space cross eq loud; do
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
    -e "s|__BIGSOUND_HRIR_DIR__|$HRIR_DIR|g" \
    "$BIGSOUND_DIR/configs/wireplumber/80-bigsound.conf.in" > "$WP_CONF_DIR/80-bigsound.conf"
install -m 644 "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/processing.lua" \
    "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/voice-cleanup.lua" \
    "$BIGSOUND_DIR/configs/wireplumber/scripts/bigsound/reopen-chosen.lua" "$WP_SCRIPT_DIR/"
# LADSPA_PATH replaces PipeWire's default search path, so it lists it too.
printf 'LADSPA_PATH=%s:/usr/lib64/ladspa:/usr/lib/ladspa:/usr/lib\n' "$LADSPA_DIR" \
    > "$ENVIRONMENT_DIR/60-bigsound-ladspa.conf"
ok "plugins em $LADSPA_DIR/, configuração em $WP_CONF_DIR/80-bigsound.conf"

# 4. Install binaries (daemon, CLI, GTK app)
# `install` does an atomic unlink+copy so a currently-running daemon
# doesn't trigger ETXTBSY ("Text file busy") on subsequent runs.
mkdir -p "$BIN_DIR"
DAEMON_BUILT="$TARGET_DIR/release/bigsound-daemon"
CLI_BUILT="$TARGET_DIR/release/bigsound"
APP_BUILT="$TARGET_DIR/release/bigsound-app"
[[ -f "$DAEMON_BUILT" ]] || { err "bigsound-daemon não foi gerado"; exit 1; }
[[ -f "$CLI_BUILT" ]]    || { err "bigsound (CLI) não foi gerado";  exit 1; }
[[ -f "$APP_BUILT" ]]    || { err "bigsound-app (GTK) não foi gerado"; exit 1; }
install -m 755 "$DAEMON_BUILT" "$BIN_DIR/bigsound-daemon"
install -m 755 "$CLI_BUILT"    "$BIN_DIR/bigsound"
install -m 755 "$APP_BUILT"    "$BIN_DIR/bigsound-app"
ok "binários instalados em $BIN_DIR/ (bigsound-daemon, bigsound, bigsound-app)"

# 4a. Install .desktop entry so GNOME activities lists "BigSound"
mkdir -p "$APPS_DIR"
install -m 644 "$BIGSOUND_DIR/crates/gtk-app/data/com.bigcommunity.BigSound.desktop" "$APPS_DIR/"
update-desktop-database "$APPS_DIR" 2>/dev/null || true
ok "atalho de aplicativo registrado: $APPS_DIR/com.bigcommunity.BigSound.desktop"
install -Dm 644 "$BIGSOUND_DIR/crates/gtk-app/data/com.bigcommunity.BigSound.metainfo.xml" \
    "$METAINFO_DIR/com.bigcommunity.BigSound.metainfo.xml"
ok "metadados AppStream instalados em $METAINFO_DIR/"

# 4a.1. Install application icons (full-colour + symbolic)
ICON_SCALABLE="$ICON_BASE/scalable/apps"
ICON_SYMBOLIC="$ICON_BASE/symbolic/apps"
mkdir -p "$ICON_SCALABLE" "$ICON_SYMBOLIC"
install -m 644 "$BIGSOUND_DIR/crates/gtk-app/data/icons/com.bigcommunity.BigSound.svg" \
    "$ICON_SCALABLE/com.bigcommunity.BigSound.svg"
install -m 644 "$BIGSOUND_DIR/crates/gtk-app/data/icons/com.bigcommunity.BigSound-symbolic.svg" \
    "$ICON_SYMBOLIC/com.bigcommunity.BigSound-symbolic.svg"
gtk-update-icon-cache -f -t "$ICON_BASE" 2>/dev/null || true
ok "ícone instalado em $ICON_SCALABLE/ (full colour) e $ICON_SYMBOLIC/ (symbolic)"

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
    ok "$PO_COUNT tradução(ões) compiladas em $LOCALE_BASE/<lang>/LC_MESSAGES/bigsound.mo"
else
    err "msgfmt não encontrado — instale 'gettext' para ter traduções (a UI vai ficar em inglês)"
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
ok "$PROFILE_COUNT profile(s) bundled atualizados em $PROFILES_DIR/ (user 99-user-*.json preservados)"

# 5. Install systemd user unit + (re)start the daemon
# The canonical unit file ships with ExecStart=/usr/bin/bigsound-daemon
# (correct for packaged installs). For this user-local install, patch the
# path to point at $HOME/.local/bin/bigsound-daemon where install -m 755
# just placed the binary above.
mkdir -p "$SYSTEMD_DIR"
sed 's|^ExecStart=/usr/bin/bigsound-daemon|ExecStart="%h/.local/bin/bigsound-daemon"|' \
    "$BIGSOUND_DIR/crates/daemon/data/bigsound-daemon.service" \
    > "$SYSTEMD_DIR/bigsound-daemon.service"
chmod 644 "$SYSTEMD_DIR/bigsound-daemon.service"
# bigsound-sync.service publishes the settings at each start of WirePlumber;
# bigsound-faults.path tells the desktop while a plugin fault stands.
for unit in bigsound-sync.service bigsound-faults.path bigsound-faults.service; do
    sed 's|^ExecStart=/usr/bin/bigsound |ExecStart="%h/.local/bin/bigsound" |' \
        "$BIGSOUND_DIR/crates/cli/data/$unit" > "$SYSTEMD_DIR/$unit"
    chmod 644 "$SYSTEMD_DIR/$unit"
done
systemctl --user daemon-reload
systemctl --user enable bigsound-daemon.service bigsound-sync.service >/dev/null 2>&1
systemctl --user enable --now bigsound-faults.path >/dev/null 2>&1
# Restart so the new binary is picked up.
systemctl --user restart bigsound-daemon.service
sleep 1
if systemctl --user is-active bigsound-daemon.service >/dev/null; then
    ok "bigsound-daemon.service rodando"
else
    err "bigsound-daemon.service NÃO subiu — veja: journalctl --user -u bigsound-daemon -n 20"
    exit 1
fi

# 6. Next steps
echo
echo -e "O BigSound processa a saída escolhida no ${C_OK}menu de som${C_RST}, sem criar outra saída."
echo -e "Para ativar, saia e entre de novo na sessão, ou rode:"
echo -e "  ${C_DIM}systemctl --user daemon-reload${C_RST}"
echo -e "  ${C_DIM}systemctl --user restart pipewire.service pipewire-pulse.service wireplumber.service${C_RST}"
echo
echo -e "Frontend GTK: abra no menu de aplicativos como ${C_OK}'BigSound'${C_RST}, ou pelo terminal:"
echo -e "  ${C_DIM}bigsound-app${C_RST}"
echo
echo -e "Tuning ao vivo via terminal:"
echo -e "  ${C_DIM}bigsound status${C_RST}                        # dispositivo processado e perfil"
echo -e "  ${C_DIM}bigsound show${C_RST}                          # tudo + valores atuais"
echo -e "  ${C_DIM}bigsound set bigloud:amount 0.5${C_RST}        # exemplo"
echo -e "  ${C_DIM}bigsound set bigbass:loudness_db 8${C_RST}     # exemplo (sync L+R)"
echo
echo -e "Pra desinstalar tudo:"
echo -e "  ${C_DIM}systemctl --user disable --now bigsound-daemon.service${C_RST}"
echo -e "  ${C_DIM}rm \"$WP_CONF_DIR/80-bigsound.conf\" \"$ENVIRONMENT_DIR/60-bigsound-ladspa.conf\"${C_RST}"
echo -e "  ${C_DIM}rm -r \"$WP_SCRIPT_DIR\"${C_RST}"
echo -e "  ${C_DIM}rm \"$LADSPA_DIR\"/big_{bass,clarity,space,cross,eq,loud}.so${C_RST}"
echo -e "  ${C_DIM}rm -r \"$HRIR_DIR\"${C_RST}"
echo -e "  ${C_DIM}rm \"$BIN_DIR/bigsound\" \"$BIN_DIR/bigsound-daemon\" \"$BIN_DIR/bigsound-app\"${C_RST}"
echo -e "  ${C_DIM}rm \"$SYSTEMD_DIR/bigsound-daemon.service\" \"$APPS_DIR/com.bigcommunity.BigSound.desktop\"${C_RST}"
echo -e "  ${C_DIM}rm \"$METAINFO_DIR/com.bigcommunity.BigSound.metainfo.xml\"${C_RST}"
