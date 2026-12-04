#!/usr/bin/env bash
# Repeatable local gate; writes build/evidence files only to the selected directories.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
evidence_dir="${BIGSOUND_VALIDATION_DIR:-$PWD/validation-output}"
mkdir -p "$evidence_dir"
cargo fmt --all -- --check
python3 scripts/kit_revision.py --check
cargo clippy --workspace --all-targets --all-features --locked --target-dir "$target_dir" -- -D warnings
cargo test --workspace --locked --target-dir "$target_dir" | tee "$evidence_dir/tests.txt"
cargo build --workspace --release --locked --target-dir "$target_dir"
python3 scripts/test-ladspa.py "$target_dir/release" | tee "$evidence_dir/ladspa.txt"
"$target_dir/release/bigsound-qa" "${BIGSOUND_STRESS_SECONDS:-30}" | tee "$evidence_dir/performance.csv"
for shell_source in scripts/*.sh scripts/microphone/*.sh pkgbuild/PKGBUILD pkgbuild/bigsound.install; do
    bash -n "$shell_source"
done
if command -v shellcheck >/dev/null; then
    shellcheck scripts/*.sh scripts/microphone/*.sh crates/gtk-app/data/biglinux-microphone
    shellcheck --shell=bash pkgbuild/bigsound.install
    # makepkg provides the package metadata and srcdir/pkgdir variables,
    # and runs each function with errexit, so a failed cd stops it.
    shellcheck --shell=bash --exclude=SC2034,SC2154,SC2164 pkgbuild/PKGBUILD
else
    echo 'ShellCheck skipped: install shellcheck for the full shell lint gate.' >&2
fi
scripts/test-install.sh | tee "$evidence_dir/install.txt"
msgfmt --check -o "$evidence_dir/pt_BR.mo" crates/gtk-app/po/pt_BR.po
# Every catalog of the window ships, so each holds pt_BR's messages, all
# translated and none fuzzy.
for catalog in crates/gtk-app/po/*.po; do
    msgfmt --check -o /dev/null "$catalog"
    msgcmp --use-untranslated "$catalog" crates/gtk-app/po/pt_BR.po
    if [[ -n $(msgattrib --untranslated "$catalog")$(msgattrib --only-fuzzy "$catalog") ]]; then
        printf '%s: untranslated or fuzzy messages\n' "$catalog" >&2
        exit 1
    fi
done
# The Plasma applet and the microphone filter keep their own domain: every
# catalog is checked alone, the reviewed ones in LINGUAS against the sources
# too.
for catalog in microphone/po/*.po; do
    msgfmt --check -o /dev/null "$catalog"
done
python3 scripts/microphone/validate-translations.py \
    --report "$evidence_dir/microphone-translations.json" >/dev/null
desktop-file-validate crates/gtk-app/data/com.bigcommunity.BigSound.desktop
appstreamcli validate --no-net crates/gtk-app/data/com.bigcommunity.BigSound.metainfo.xml
# The listing as the package installs it, translated from the window's catalogs.
env -u LINGUAS msgfmt --xml --template=crates/gtk-app/data/com.bigcommunity.BigSound.metainfo.xml \
    -d crates/gtk-app/po -o "$evidence_dir/com.bigcommunity.BigSound.metainfo.xml"
appstreamcli validate --no-net "$evidence_dir/com.bigcommunity.BigSound.metainfo.xml"
summaries=$(grep -c '<summary xml:lang=' "$evidence_dir/com.bigcommunity.BigSound.metainfo.xml")
if [[ $summaries -ne $(wc -w <crates/gtk-app/po/LINGUAS) ]]; then
    printf 'the listing lacks a summary in some language of crates/gtk-app/po/LINGUAS\n' >&2
    exit 1
fi
python3 -m pytest -q -p no:cacheprovider scripts/microphone/test_release_tools.py \
    | tee "$evidence_dir/microphone-release-tools.txt"
if command -v lizard >/dev/null && command -v jscpd >/dev/null; then
    lizard crates/biglinux-microphone/src/ -l rust -C 25 -w
    jscpd --min-lines 50 --min-tokens 100 --threshold 5 --reporters console --silent \
        crates/biglinux-microphone/src/
else
    echo 'Complexity and duplication skipped: install lizard and jscpd for the microphone engine.' >&2
fi
# The Plasma applet's reading of the filter's status.
node --test microphone/applet/plasmoid_status.test.cjs
if [[ "${BIGSOUND_TEST_SESSION:-0}" == 1 ]]; then
    python3 scripts/test-session.py "$target_dir/release" | tee "$evidence_dir/session.txt"
    python3 scripts/test-routing.py "$target_dir/release" | tee "$evidence_dir/routing.txt"
    python3 scripts/test-capture.py "$target_dir/release" | tee "$evidence_dir/capture.txt"
    scripts/audio-session.sh --fixtures cargo test --locked --target-dir "$target_dir" \
        -p bigsound-audio --test hang_up -- --ignored | tee "$evidence_dir/hang-up.txt"
    scripts/audio-session.sh --fixtures cargo test --locked --target-dir "$target_dir" \
        -p bigsound-audio --test live_session -- --ignored --test-threads=1 \
        | tee "$evidence_dir/live-session.txt"
fi
if command -v cargo-audit >/dev/null; then
    audit_args=(--deny warnings)
    if [[ -n "${BIGSOUND_AUDIT_DB:-}" ]]; then
        audit_args+=(--db "$BIGSOUND_AUDIT_DB" --no-fetch)
    fi
    cargo audit "${audit_args[@]}" | tee "$evidence_dir/dependencies.txt"
else
    echo 'RustSec audit skipped: install cargo-audit and run cargo audit --deny warnings before publishing.' >&2
fi
if command -v cargo-deny >/dev/null; then
    cargo deny check 2>&1 | tee "$evidence_dir/deny.txt"
else
    echo 'cargo-deny skipped: install cargo-deny and run cargo deny check before publishing.' >&2
fi
echo "Validation evidence: $evidence_dir"
