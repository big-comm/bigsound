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

import gi

gi.require_version('Atspi', '2.0')
from gi.repository import Atspi, GLib

APP_ID = 'com.bigcommunity.BigSound'
SINK = 'alsa_output.fake_internal.analog-stereo'
SOURCE = 'alsa_input.fake_internal.analog-stereo'
HDMI = 'alsa_output.fake_hdmi.hdmi-stereo'
BLUETOOTH = 'bluez_output.fake_bluetooth.1'


def wait_for(predicate, description):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        try:
            result = predicate()
            if result:
                return result
        except (OSError, ValueError, KeyError, AssertionError, RuntimeError, StopIteration, AttributeError):
            pass
        time.sleep(.1)
    raise RuntimeError('Timed out: ' + description)


HDMI_SURROUND = 'alsa_output.fake_hdmi.hdmi-surround'


def accessibles(name, role, showing=True):
    """The app's elements named `name` with `role`, only those on screen
    unless `showing` is false."""
    desktop = Atspi.get_desktop(0)
    stack = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
    while stack:
        node = stack.pop()
        if node is None:
            continue
        try:
            if showing and node.get_role() != Atspi.Role.APPLICATION \
                    and not node.get_state_set().contains(Atspi.StateType.SHOWING):
                continue
            if node.get_name() == name and node.get_role_name() == role:
                yield node
            stack.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
        except GLib.Error:
            continue


def accessible(name, role, showing=True):
    return next(accessibles(name, role, showing), None)


def press(name, role, showing=True):
    """Act on the element as a screen reader does. An AdwSwitchRow and its
    switch share a name; the switch is the one with the action."""
    def actionable():
        return next((node for node in accessibles(name, role, showing)
                     if node.get_action_iface() and node.get_action_iface().get_n_actions()), None)
    node = wait_for(actionable, name)
    assert node.get_action_iface().do_action(0), name


def pressed(name, role):
    node = accessible(name, role)
    return node is not None and node.get_state_set().contains(Atspi.StateType.PRESSED)


def mixer_pages(run, view, shot):
    """Saída, Entrada and Placas e perfis: each action the person takes, and
    what it did to the private graph."""
    def objects():
        return json.loads(run(['pw-dump']))

    def card(description):
        return next(o for o in objects() if o['type'].endswith('Device')
                    and o['info']['props'].get('device.description') == description)

    def route(description, socket):
        routes = card(description)['info']['params'].get('Route', [])
        return next(r['props'] for r in routes if r['name'] == socket)

    def node_props(name):
        node = next(o for o in objects() if o['type'].endswith('Node')
                    and o['info']['props'].get('node.name') == name)
        return node['info']['params']['Props'][0]

    def metadata(name, key):
        for o in objects():
            if o['type'].endswith('Metadata') and o['props'].get('metadata.name') == name:
                for entry in o.get('metadata') or []:
                    if entry['key'] == key:
                        return entry['value']
        return None

    def tone():
        found = objects()
        names = {o['id']: o['info']['props'].get('node.name') for o in found if o['type'].endswith('Node')}
        channels = {o['id']: o['info']['props'].get('audio.channel') for o in found if o['type'].endswith('Port')}
        return {(channels.get(o['info']['input-port-id']), names.get(o['info']['input-node-id']))
                for o in found if o['type'].endswith('Link') and names.get(o['info']['output-node-id']) == 'bigsound.test-tone'}

    tv, internal = 'TU116 High Definition Audio Controller', 'Áudio interno'
    # WirePlumber restores a socket's level when the socket comes up; a write
    # before that would be undone by it.
    wait_for(lambda: route(tv, 'hdmi-output-0')['channelVolumes'] != [0.4, 0.4], 'sockets restored')
    captures = []
    view('output-view')
    captures.append(shot('output'))
    # The radio follows the device in use. GTK gives a radio no accessible
    # action, so choosing one is checked with the pointer, by hand.
    checked = lambda name: accessible(name, 'radio button').get_state_set().contains(Atspi.StateType.CHECKED)
    run(['pactl', 'set-default-sink', HDMI])
    wait_for(lambda: checked('Usar TV ou monitor') and not checked('Usar Alto-falantes'), 'TV in use')
    run(['pactl', 'set-default-sink', SINK])
    wait_for(lambda: checked('Usar Alto-falantes'), 'speakers in use')
    # The volume and the mute land on the card's socket.
    accessible('Volume de TV ou monitor', 'slider').get_value_iface().set_current_value(120)
    wait_for(lambda: all(abs(level - 1.2 ** 3) < 0.01 for level in route(tv, 'hdmi-output-0')['channelVolumes']), 'TV at 120%')
    wait_for(lambda: accessible('Proteção contra estouro', 'button'), 'the note above 100%')
    press('Silenciar TV ou monitor', 'toggle button')
    wait_for(lambda: route(tv, 'hdmi-output-0')['mute'], 'TV muted')
    press('Silenciar TV ou monitor', 'toggle button')
    wait_for(lambda: not route(tv, 'hdmi-output-0')['mute'], 'TV unmuted')
    accessible('Volume de TV ou monitor', 'slider').get_value_iface().set_current_value(100)
    # Mais ajustes: the formats the receiver decodes and the extra delay.
    press('Mais ajustes de TV ou monitor', 'toggle button')
    # A check box has no accessible action either: the receiver's formats are
    # set from outside and read back.
    run(['pw-cli', 'set-param', str(card(tv)['id']), 'Route',
         '{ index: 0, device: 0, props: { iec958Codecs: [ PCM AC3 DTS ] }, save: true }'])
    wait_for(lambda: accessible('DTS', 'check box').get_state_set().contains(Atspi.StateType.CHECKED), 'DTS shown')
    for delay in (10_000_000, 20_000_000):
        press('Aumentar o atraso', 'button')
        wait_for(lambda: route(tv, 'hdmi-output-0')['latencyOffsetNsec'] == delay, 'delay of 10 ms more')
    captures.append(shot('output-more'))
    press('Mais ajustes de TV ou monitor', 'toggle button')

    # Another program puts the receiver in 5.1; its link in Placas e perfis
    # opens Mais ajustes and the six channels, and each channel plays a tone.
    tv_card = card(tv)['id']
    run(['pw-cli', 'set-param', str(tv_card), 'Profile', '{ index: 2 }'])
    wait_for(lambda: any(o['type'].endswith('Node') and o['info']['props'].get('node.name') == HDMI_SURROUND
                         for o in objects()), '5.1 output')
    view('cards-view')
    wait_for(lambda: accessible('Perfil de TV ou monitor: Surround 5.1 digital (HDMI)', 'combo box'), '5.1 profile shown')
    captures.append(shot('cards'))
    press('Formatos do aparelho e teste das caixas, em Saída', 'button')
    wait_for(lambda: pressed('Ajustar canais separadamente: TV ou monitor', 'toggle button'), 'channels split')
    assert pressed('Mais ajustes de TV ou monitor', 'toggle button')
    press('Testar Traseiro esquerdo de TV ou monitor', 'button')
    wait_for(lambda: tone() == {('RL', HDMI_SURROUND)}, 'tone on the rear left only')
    captures.append(shot('output-test'))
    wait_for(lambda: not tone(), 'tone over')

    # Settings for every device, through WirePlumber's own.
    view('cards-view')
    for key, name in [('node.features.audio.mono', 'Todas as saídas em mono'),
                      ('bluetooth.autoswitch-to-headset-profile', 'Ligar o microfone do Bluetooth sozinho')]:
        before = metadata('sm-settings', key)
        press(name, 'switch')
        wait_for(lambda: metadata('sm-settings', key) is (not before), name)
        press(name, 'switch')
        wait_for(lambda: metadata('sm-settings', key) is before, name + ' back')

    # Entrada. What each output plays sits in a collapsed expander, which
    # offers a screen reader no action; its strips are checked by hand.
    view('input-view')
    wait_for(lambda: accessible('Volume de Microfone interno', 'slider'), 'microphone strip')
    captures.append(shot('input'))
    return captures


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
            # Sound cards with profiles and sockets: an internal card, a
            # graphics card's HDMI and a Bluetooth headphone.
            fake_card = work / 'fake-card'
            subprocess.run(['cc', '-std=gnu11', '-O1', '-o', str(fake_card), str(source / 'scripts/fake-card.c')]
                           + run(['pkg-config', '--cflags', '--libs', 'libpipewire-0.3']).split(), check=True)
            for kind in ('internal', 'hdmi', 'bluetooth'):
                start([str(fake_card), kind], 'card-' + kind)
            wait_for(lambda: all(name in run(['pactl', 'list', 'short', 'sinks']) for name in (SINK, HDMI, BLUETOOTH)), 'output devices')
            # WirePlumber takes the default only once its metadata exists.
            wait_for(lambda: run(['pactl', 'set-default-sink', SINK]) == '', 'default output')
            wait_for(lambda: run(['pactl', 'set-default-source', SOURCE]) == '', 'default input')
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
            captures += mixer_pages(run, view, shot)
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
