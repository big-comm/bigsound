#!/usr/bin/env bash
# The package's install script against a scratch root: on an upgrade, the
# links older packages left in /etc/systemd/user for units no package ships
# any more go, the others stay, and a second run changes nothing. Then
# scripts/install.sh into a scratch home, over stand-in builds: the
# microphone filter comes along. systemctl and cargo are stubs that log what
# they are asked; nothing outside the scratch root is touched.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
etc=$root/etc/systemd/user
sed "s|/etc/systemd/user|$etc|g" pkgbuild/bigsound.install >"$root/bigsound.install"
retired=(
    default.target.wants/biglinux-microphone-mic.service
    pipewire.service.wants/biglinux-microphone-mic.service
    default.target.wants/biglinux-microphone-call-source.service
    pipewire.service.wants/biglinux-microphone-call-source.service
    pipewire.service.wants/biglinux-microphone-aec.service
    default.target.wants/biglinux-microphone-aec.service
    default.target.wants/biglinux-microphone-route.service
    pipewire.service.wants/biglinux-microphone-output.service
    default.target.wants/biglinux-microphone-output.service
    default.target.wants/bigsound-daemon.service
)
kept=(
    wireplumber.service.wants/biglinux-microphone.service
    wireplumber.service.wants/bigsound-sync.service
)
for link in "${retired[@]}" "${kept[@]}"; do
    mkdir -p "$etc/${link%/*}"
    ln -s "/usr/lib/systemd/user/${link##*/}" "$etc/$link"
done
# A file an administrator put at a retired unit's path is no link of ours.
plain=pipewire.service.wants/biglinux-microphone-route.service
printf '[Service]\n' >"$etc/$plain"
upgrade() {
    (
        # shellcheck disable=SC2329 # called by the sourced install script
        systemctl() { printf '%s\n' "$*" >>"$root/systemctl.log"; }
        # shellcheck source=/dev/null
        source "$root/bigsound.install"
        post_upgrade 26.11.19-0000 "$1"
    )
}
upgrade 26.11.18-0640
for link in "${retired[@]}"; do
    if [[ -L $etc/$link ]]; then
        printf 'not removed: %s\n' "$link" >&2
        exit 1
    fi
done
for link in "${kept[@]}"; do
    if [[ ! -L $etc/$link ]]; then
        printf 'removed: %s\n' "$link" >&2
        exit 1
    fi
done
if [[ -L $etc/$plain || ! -f $etc/$plain ]]; then
    printf 'removed: %s\n' "$plain" >&2
    exit 1
fi
before=$(find "$etc" | sort)
upgrade 26.11.18-0640
if [[ $(find "$etc" | sort) != "$before" ]]; then
    echo 'a second upgrade changed the links' >&2
    exit 1
fi
if [[ -e $root/systemctl.log && $(<"$root/systemctl.log") == *@(biglinux-microphone-@(mic|call-source|aec|route|output)|bigsound-daemon)* ]]; then
    echo 'systemctl was asked about a unit with no file' >&2
    exit 1
fi
# Past 26.11.18 a daemon's link is one a package failed to remove, and the
# units an administrator disabled since stay off.
if [[ -e $root/systemctl.log && $(<"$root/systemctl.log") == *preset* ]]; then
    echo 'an upgrade from a release without the daemon applied a preset' >&2
    exit 1
fi
daemon=$etc/default.target.wants/bigsound-daemon.service
ln -s /usr/lib/systemd/user/bigsound-daemon.service "$daemon"
upgrade 26.11.16-0000 >/dev/null
if [[ -L $daemon || $(<"$root/systemctl.log") != *'--global preset bigsound-sync.service bigsound-faults.path'* ]]; then
    echo 'an upgrade from the daemon did not enable the units that replace it' >&2
    exit 1
fi
# Before 26.11.15 /usr/lib wanted the daemon, and a mask was the only way off.
: >"$root/systemctl.log"
ln -s /dev/null "$etc/bigsound-daemon.service"
upgrade 26.11.14-0000 >/dev/null
if [[ $(<"$root/systemctl.log") == *bigsound-sync* ]]; then
    echo 'an upgrade from a masked daemon enabled the units that replace it' >&2
    exit 1
fi
printf 'Install: %d links of retired units removed, %d others and a plain file kept, a second upgrade changes nothing, units preset only coming from an unmasked daemon\n' \
    "${#retired[@]}" "${#kept[@]}"

# scripts/install.sh for a person: the stand-ins take the place of the build,
# which a stub cargo skips. The stubs are exported functions, not files on
# PATH: bash skips a file on a noexec mount, such as /tmp when TMPDIR is
# unset, and runs the next cargo or systemctl it finds.
home=$root/home built=$root/target/release
mkdir -p "$home" "$built"
for name in bass clarity space cross eq loud deesser; do
    : >"$built/libbig_$name.so"
done
for program in bigsound bigsound-app biglinux-microphone-cli biglinux-microphone-probe; do
    : >"$built/$program"
done
export stubs_log=$root/stubs.log
cargo() { printf '%s\n' "cargo $*" >>"$stubs_log"; }
systemctl() { printf '%s\n' "systemctl $*" >>"$stubs_log"; }
export -f cargo systemctl
bash -c 'cargo stub-check; systemctl stub-check' || :
if [[ $(<"$stubs_log") != $'cargo stub-check\nsystemctl stub-check' ]]; then
    echo 'a stub did not answer: install.sh would run the real program' >&2
    exit 1
fi
HOME=$home CARGO_TARGET_DIR=$root/target scripts/install.sh >"$root/install.log"
units=$home/.config/systemd/user
for file in .local/bin/biglinux-microphone-cli .local/bin/biglinux-microphone-probe \
    .local/share/wireplumber/scripts/biglinux/echo-cancel-routing.lua \
    .local/share/wireplumber/scripts/biglinux/output-filter-not-default.lua \
    .config/wireplumber/wireplumber.conf.d/60-biglinux-echo-cancel-routing.conf \
    .config/wireplumber/wireplumber.conf.d/60-biglinux-output-filter-not-default.conf; do
    if [[ ! -f $home/$file ]]; then
        printf 'install.sh left out %s\n' "$file" >&2
        exit 1
    fi
done
for unit in biglinux-microphone.service biglinux-microphone-agc.service; do
    if [[ $(<"$units/$unit") != *'ExecStart="%h/.local/bin/biglinux-microphone-cli" '* ]]; then
        printf '%s does not run the copy in ~/.local/bin\n' "$unit" >&2
        exit 1
    fi
done
if [[ $(<"$stubs_log") != *'systemctl --user enable bigsound-sync.service biglinux-microphone.service'* ]]; then
    echo 'install.sh did not enable biglinux-microphone.service' >&2
    exit 1
fi
# BigSound's own part: the seven plugins, the head models, the graph with
# every path filled in, the search path, and its units on the copy.
for name in bass clarity space cross eq loud deesser; do
    if [[ ! -f $home/.local/lib/ladspa/big_$name.so ]]; then
        printf 'install.sh left out big_%s.so\n' "$name" >&2
        exit 1
    fi
done
if ! compgen -G "$home/.local/share/bigsound/hrir/*.wav" >/dev/null \
    || [[ ! -f $home/.local/share/bigsound/hrir/NOTICE ]]; then
    echo 'install.sh left out the head models' >&2
    exit 1
fi
graph=$home/.config/wireplumber/wireplumber.conf.d/80-bigsound.conf
if [[ ! -f $graph ]] || grep -q '__BIG' "$graph"; then
    echo 'install.sh left 80-bigsound.conf out or a path in it unfilled' >&2
    exit 1
fi
if [[ ! -f $home/.config/environment.d/60-bigsound-ladspa.conf ]]; then
    echo 'install.sh left out the plugins search path' >&2
    exit 1
fi
for unit in bigsound-sync.service bigsound-faults.service; do
    if [[ $(<"$units/$unit") != *'ExecStart="%h/.local/bin/bigsound" '* ]]; then
        printf '%s does not run the copy in ~/.local/bin\n' "$unit" >&2
        exit 1
    fi
done
echo 'Source install: the microphone filter installed with BigSound, its units on the copy in ~/.local/bin'
