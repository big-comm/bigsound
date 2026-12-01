#!/usr/bin/env bash
# The package's install script against a scratch root: on an upgrade, the
# links older packages left in /etc/systemd/user for units no package ships
# any more go, the others stay, and a second run changes nothing. systemctl
# is a stub that logs what it is asked; nothing outside the scratch root is
# touched.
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
        post_upgrade 26.11.19-0000 26.11.18-0640
    )
}
upgrade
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
upgrade
if [[ $(find "$etc" | sort) != "$before" ]]; then
    echo 'a second upgrade changed the links' >&2
    exit 1
fi
if [[ -e $root/systemctl.log && $(<"$root/systemctl.log") == *@(biglinux-microphone-@(mic|call-source|aec|route|output)|bigsound-daemon)* ]]; then
    echo 'systemctl was asked about a unit with no file' >&2
    exit 1
fi
printf 'Install: %d links of retired units removed, %d others and a plain file kept, a second upgrade changes nothing\n' \
    "${#retired[@]}" "${#kept[@]}"
