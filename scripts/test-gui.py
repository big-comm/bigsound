#!/usr/bin/env python3
"""Capture the real GTK pages with a private PipeWire session and daemon.

Runs inside a hidden Wayland session (`gui-run -- python3 scripts/test-gui.py`),
which brings a private compositor, session bus and accessibility bus. The
harness adds private XDG directories, PipeWire, WirePlumber, pipewire-pulse
and the BigSound daemon, so nothing reaches the person's display or audio.
"""
import argparse
import hashlib
import json
import os
import shutil
import struct
import subprocess
import tempfile
import time
from pathlib import Path

APP_ID = 'com.bigcommunity.BigSound'
SINK = 'alsa_output.pci-0000_00_1f.3.analog-stereo'


def wait_for(predicate, description):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        try:
            result = predicate()
            if result:
                return result
        except (OSError, ValueError, KeyError, AssertionError, RuntimeError):
            pass
        time.sleep(.1)
    raise RuntimeError('Timed out: ' + description)


def main(args):
    if not os.environ.get('WAYLAND_DISPLAY') or not os.environ.get('GUI_SESSION_RUNTIME'):
        raise SystemExit('Run inside a hidden session: gui-run -- python3 scripts/test-gui.py')
    source = Path(args.source).resolve()
    target = Path(args.target).resolve()
    capture = Path(args.capture).resolve()
    capture.mkdir(parents=True, exist_ok=True)
    children = []
    logs = []
    with tempfile.TemporaryDirectory(prefix='bigsound-gui-') as temporary:
        work = Path(temporary)
        for d in ('runtime', 'runtime/pulse', 'config', 'data', 'cache', 'state'):
            (work / d).mkdir(mode=0o700)
        env = dict(os.environ, XDG_RUNTIME_DIR=str(work / 'runtime'), PIPEWIRE_RUNTIME_DIR=str(work / 'runtime'),
                   XDG_CONFIG_HOME=str(work / 'config'), XDG_DATA_HOME=str(work / 'data'), XDG_CACHE_HOME=str(work / 'cache'),
                   # WirePlumber keeps defaults and levels here: never the person's own.
                   XDG_STATE_HOME=str(work / 'state'),
                   DBUS_SYSTEM_BUS_ADDRESS='unix:path=' + str(work / 'unavailable-system'),
                   LC_ALL='pt_BR.UTF-8', LANGUAGE='pt_BR', ADW_DEBUG_COLOR_SCHEME='prefer-' + args.theme,
                   GSETTINGS_BACKEND='memory', GTK_USE_PORTAL='0', GIO_USE_VFS='local')
        # The compositor's socket lives in the session's own runtime directory.
        wayland = Path(os.environ['WAYLAND_DISPLAY'])
        if not wayland.is_absolute():
            wayland = Path(os.environ['XDG_RUNTIME_DIR']) / wayland
        env['WAYLAND_DISPLAY'] = str(wayland)
        # The hidden session points audio clients nowhere; these use the private one.
        env.pop('PULSE_SERVER', None)
        env.pop('PIPEWIRE_REMOTE', None)
        profiles = work / 'config/bigsound/profiles'
        profiles.mkdir(parents=True)
        for f in (source / 'crates/daemon/data/profiles').glob('*.json'):
            shutil.copyfile(f, profiles / f.name)
        template = (source / 'configs/wireplumber/80-bigsound.conf.in').read_text()
        for name in ('bass', 'clarity', 'space', 'cross', 'eq', 'loud'):
            template = template.replace('__BIG_' + name.upper() + '_SO_PATH__', str(target / f'libbig_{name}.so'))
        template = template.replace('__BIGSOUND_HRIR_DIR__', str(source / 'data/hrir'))
        dropins = work / 'config/wireplumber/wireplumber.conf.d'
        dropins.mkdir(parents=True)
        (dropins / '80-bigsound.conf').write_text(template)
        scripts = work / 'data/wireplumber/scripts/bigsound'
        scripts.mkdir(parents=True)
        for script in (source / 'configs/wireplumber/scripts/bigsound').glob('*.lua'):
            shutil.copy(script, scripts)
        (dropins / '90-no-hardware.conf').write_text('wireplumber.profiles = { main = { monitor.alsa = disabled monitor.bluez = disabled monitor.bluez-midi = disabled monitor.alsa-midi = disabled monitor.v4l2 = disabled monitor.libcamera = disabled } }\n')
        # PipeWire loads the plugins of a converter graph only from its LADSPA search path.
        env['LADSPA_PATH'] = str(target)
        catalog = work / 'data/locale/pt_BR/LC_MESSAGES/bigsound.mo'
        catalog.parent.mkdir(parents=True)
        subprocess.run(['msgfmt', '--check', '-o', str(catalog), str(source / 'crates/gtk-app/po/pt_BR.po')], check=True)
        for kind, file in [('scalable', 'com.bigcommunity.BigSound.svg'), ('symbolic', 'com.bigcommunity.BigSound-symbolic.svg')]:
            dest = work / 'data/icons/hicolor' / kind / 'apps' / file
            dest.parent.mkdir(parents=True)
            shutil.copyfile(source / 'crates/gtk-app/data/icons' / file, dest)
        (work / 'data/icons/hicolor/index.theme').write_text('[Icon Theme]\nName=BigSound test\nDirectories=scalable/apps,symbolic/apps\n[scalable/apps]\nSize=128\nType=Scalable\nMinSize=16\nMaxSize=512\nContext=Applications\n[symbolic/apps]\nSize=16\nType=Scalable\nMinSize=16\nMaxSize=512\nContext=Applications\n')

        def start(argv, name):
            log = open(work / (name + '.log'), 'wb')
            logs.append(log)
            proc = subprocess.Popen(argv, env=env, stdout=log, stderr=log)
            children.append(proc)
            return proc

        def run(argv, check=True):
            result = subprocess.run(argv, env=env, text=True, capture_output=True, timeout=15)
            if check and result.returncode:
                raise RuntimeError(result.stderr[-1000:])
            return result.stdout.strip()

        def cli(*arguments):
            return run([str(target / 'bigsound'), *arguments])

        def view(action):
            run(['gapplication', 'action', APP_ID, action])
            time.sleep(.8)

        def themed(name):
            return name + '-' + args.theme + '.png'

        def shot(name):
            path = capture / themed(name)
            run(['big-shot', '--fullscreen', '--no-pointer', '-o', str(path)])
            return path

        try:
            start(['pipewire'], 'pipewire')
            wait_for(lambda: (work / 'runtime/pipewire-0').exists(), 'private PipeWire')
            start(['wireplumber'], 'wireplumber')
            start(['pipewire-pulse'], 'pipewire-pulse')
            wait_for(lambda: subprocess.run(['pactl', 'info'], env=env, capture_output=True).returncode == 0, 'pipewire-pulse')
            run(['pw-cli', 'create-node', 'adapter', '{ factory.name = support.null-audio-sink node.name = ' + SINK + ' node.description = "Áudio interno estéreo analógico" media.class = Audio/Sink audio.position = [ FL FR ] object.linger = true device.api = alsa }'])
            wait_for(lambda: SINK in run(['pactl', 'list', 'short', 'sinks']), 'output device')
            # WirePlumber takes the default only once its metadata exists.
            wait_for(lambda: run(['pactl', 'set-default-sink', SINK]) == '', 'default output')
            daemon = start([str(target / 'bigsound-daemon')], 'daemon')
            wait_for(lambda: subprocess.run([str(target / 'bigsound'), 'list'], env=env, capture_output=True).returncode == 0, 'audio daemon')
            cli('profile', 'apply', 'BigSound')
            app = start([str(target / 'bigsound-app')], 'app')
            wait_for(lambda: run(['gapplication', 'action', APP_ID, 'processing-view']) == '', 'GTK window')
            time.sleep(2)
            captures = [shot('processing')]
            view('advanced-view')
            captures.append(shot('advanced'))
            view('equalizer-view')
            captures.append(shot('equalizer'))
            view('programs-view')
            captures.append(shot('programs'))
            view('processing-view')
            cli('profile', 'apply', 'Laptop Speaker')
            time.sleep(3)
            captures.append(shot('profile'))
            cli('profile', 'apply', 'BigSound')
            time.sleep(1)
            print(json.dumps({'captures': str(capture), 'active': cli('profile', 'active')}), flush=True)
            digests = []
            for path in captures:
                data = path.read_bytes()
                assert data[:8] == b'\x89PNG\r\n\x1a\n', path
                width, height = struct.unpack('>II', data[16:24])
                assert width >= 1200 and height >= 1000, (path, width, height)
                digests.append(hashlib.sha256(data).hexdigest())
            assert len(set(digests)) == len(digests), 'Pages and profiles must look different'
            assert cli('profile', 'active') == 'BigSound'
            assert app.poll() is None and daemon.poll() is None
            text = (work / 'app.log').read_text(errors='replace')
            assert 'CRITICAL' not in text and 'ERROR' not in text, text[-1000:]
            print('GTK/Wayland capture and page/profile synchronization completed.', flush=True)
        except Exception:
            for name in ['pipewire.log', 'wireplumber.log', 'pipewire-pulse.log', 'daemon.log', 'app.log']:
                file = work / name
                if file.exists():
                    print(name + ': ' + file.read_text(errors='replace')[-2000:], flush=True)
            raise
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait()
            for log in logs:
                log.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    root = Path(__file__).resolve().parents[1]
    parser.add_argument('--source', default=str(root))
    parser.add_argument('--target', default=str(root / 'target/release'))
    parser.add_argument('--capture', default=str(root / 'validation-output/gui'))
    parser.add_argument('--theme', choices=('light', 'dark'), default='light')
    main(parser.parse_args())
