#!/usr/bin/env bash
# A/B listening helper: plays each WAV under a banner naming it, so the
# listener always knows which version is sounding. Used for DSP tuning.
#
# Usage:
#   ./ab-listen.sh /path/to/dir          # every WAV in the directory
#   ./ab-listen.sh file1.wav file2.wav   # explicit list

set -euo pipefail

if [[ $# -eq 0 ]]; then
    printf 'usage: %s DIR | FILE.wav...\n' "${0##*/}" >&2
    exit 2
elif [[ -d "$1" && $# -eq 1 ]]; then
    FILES=()
    for f in "$1"/*.wav; do
        name=${f##*/}
        FILES+=("$f:${name%.wav}")
    done
else
    FILES=()
    for f in "$@"; do
        name=${f##*/}
        FILES+=("$f:${name%.wav}")
    done
fi

C_BANNER='\033[1;36m'
C_RESET='\033[0m'
C_DIM='\033[2m'

for entry in "${FILES[@]}"; do
    file="${entry%%:*}"
    label="${entry#*:}"

    if [[ ! -f "$file" ]]; then
        echo "▸ skipping (does not exist): $file"
        continue
    fi

    echo
    echo -e "${C_BANNER}════════════════════════════════════════════════════════════${C_RESET}"
    echo -e "${C_BANNER}  $label${C_RESET}"
    echo -e "${C_BANNER}════════════════════════════════════════════════════════════${C_RESET}"
    echo -e "${C_DIM}  $file${C_RESET}"
    echo

    # MPV expands these property expressions, not the shell.
    # shellcheck disable=SC2016
    mpv --no-video \
        --term-status-msg='  ▸ ${time-pos} / ${duration} (vol ${volume}%)' \
        "$file" || { echo "(interrupted)"; exit 0; }

    echo
    echo -en "${C_DIM}  Enter for the next one · Ctrl+C to stop... ${C_RESET}"
    read -r _
done

echo
echo "── end of A/B ──"
