"""Exercise package() with explicit fake Rust files; not an Arch build test."""
import os
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
NAME = 'bigsound'
BINS = ('biglinux-microphone-cli', 'biglinux-microphone-probe', 'biglinux-microphone-pwloader')
# What package() installs besides the microphone filter.
OTHER_BUILDS = ('libbig_bass.so', 'libbig_clarity.so', 'libbig_space.so', 'libbig_cross.so',
                'libbig_eq.so', 'libbig_loud.so', 'bigsound', 'bigsound-app')


def fixture_tree(tmp_path):
    source = tmp_path/'src'/NAME
    source.mkdir(parents=True)
    # The window is copied so a stale bytecode cache can be planted in it;
    # everything else package() only reads, straight from the checkout.
    for entry in ROOT.iterdir():
        if entry.name not in ('.git', 'microphone'):
            (source/entry.name).symlink_to(entry, target_is_directory=entry.is_dir())
    (source/'microphone').mkdir()
    for entry in (ROOT/'microphone').iterdir():
        if entry.name != 'app':
            (source/'microphone'/entry.name).symlink_to(entry, target_is_directory=entry.is_dir())
    shutil.copytree(ROOT/'microphone/app', source/'microphone/app',
                    ignore=shutil.ignore_patterns('__pycache__', '*.pyc'))
    cache = source/'microphone/app/biglinux_microphone/__pycache__'
    cache.mkdir()
    (cache/'must-not-ship.pyc').write_bytes(b'fixture')
    return source


def package(tmp_path, source):
    env = os.environ.copy()
    env.update(srcdir=str(source.parent), pkgdir=str(tmp_path/'payload'))
    return subprocess.run(['bash', '-c', 'set -e; source "$1"; package', 'package-fixture',
                           str(ROOT/'pkgbuild/PKGBUILD')],
                          env=env, text=True, capture_output=True, timeout=30)


def test_package_preserves_private_layout(tmp_path):
    source = fixture_tree(tmp_path)
    target = source.parent/'target'/'release'
    target.mkdir(parents=True)
    for name in BINS + OTHER_BUILDS:
        (target/name).write_bytes(b'FAKE-RUST-BINARY-LAYOUT-TEST\n')
    done = package(tmp_path, source)
    assert done.returncode == 0, done.stderr
    payload = tmp_path/'payload'
    entry = payload/'usr/bin/biglinux-microphone'
    assert entry.is_symlink()
    assert os.readlink(entry) == '../lib/biglinux-microphone/launcher.py'
    assert entry.resolve().is_file()
    assert entry.read_text().startswith('#!/usr/bin/python3 -I')
    for name in BINS:
        assert (payload/'usr/bin'/name).read_bytes().startswith(b'FAKE-RUST-BINARY')
    assert not list(payload.rglob('*.pyc'))
    assert not list(payload.rglob('__pycache__'))
    # A rolling base moves the interpreter on its own schedule; a front-end left
    # in /usr/lib/python3.N/site-packages leaves 3.N+1's search path with it.
    assert not list((payload/'usr/lib').glob('python*'))
    assert len(list((payload/'usr/share/locale').glob('*/LC_MESSAGES/biglinux-microphone.mo'))) == 1
    docs = payload/'usr/share/doc'/NAME/'microphone'
    assert (docs/'screenshots/home.png').is_file()
    assert (docs/'guia-rapido.pt_BR.md').is_file()
    assert (docs/'support.md').is_file()
    for link in payload.rglob('*'):
        if link.is_symlink():
            assert link.resolve().is_relative_to(payload)


def test_package_refuses_missing_backend_before_creating_gui_payload(tmp_path):
    source = fixture_tree(tmp_path)
    target = source.parent/'target'/'release'
    target.mkdir(parents=True)
    for name in OTHER_BUILDS:
        (target/name).write_bytes(b'FAKE-RUST-BINARY-LAYOUT-TEST\n')
    done = package(tmp_path, source)
    assert done.returncode != 0
    assert not (tmp_path/'payload/usr/lib/biglinux-microphone').exists()
