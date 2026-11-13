#!/usr/bin/env python3
"""Capture the real GTK pages with a private PipeWire session and daemon.

Runs inside a hidden Wayland session at least 1200x1000 logical pixels
(`gui-run --scale 2 --size 2400x1600 -- python3 scripts/test-gui.py`), which
brings a private compositor, session bus and accessibility bus. The
harness adds private XDG directories, PipeWire, WirePlumber, pipewire-pulse
and the BigSound daemon, so nothing reaches the person's display or audio.
"""
import argparse
import hashlib
import importlib.util
import json
import os
import shutil
import struct
import subprocess
import sys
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

# A media player on the session bus, as MPRIS describes one, that plays a
# stream from a child process, as a browser does. PlayPause flips its
# status and says so.
MEDIA_PLAYER = r'''
import subprocess, sys
from gi.repository import Gio, GLib

XML = """<node>
<interface name="org.mpris.MediaPlayer2"><property name="Identity" type="s" access="read"/></interface>
<interface name="org.mpris.MediaPlayer2.Player">
<method name="PlayPause"/>
<property name="PlaybackStatus" type="s" access="read"/>
<property name="Metadata" type="a{sv}" access="read"/>
</interface></node>"""
state = {'status': 'Playing'}
metadata = GLib.Variant('a{sv}', {'xesam:title': GLib.Variant('s', 'Faixa de teste'),
                                  'xesam:artist': GLib.Variant('as', ['Banda'])})
child = subprocess.Popen(sys.argv[1:])


def get(connection, sender, path, interface, name):
    if name == 'PlaybackStatus':
        return GLib.Variant('s', state['status'])
    if name == 'Metadata':
        return metadata
    return GLib.Variant('s', 'Rádio')


def call(connection, sender, path, interface, method, parameters, invocation):
    state['status'] = 'Paused' if state['status'] == 'Playing' else 'Playing'
    invocation.return_value(None)
    connection.emit_signal(None, path, 'org.freedesktop.DBus.Properties', 'PropertiesChanged',
                           GLib.Variant('(sa{sv}as)', ('org.mpris.MediaPlayer2.Player',
                                                       {'PlaybackStatus': GLib.Variant('s', state['status'])}, [])))


bus = Gio.bus_get_sync(Gio.BusType.SESSION)
for interface in Gio.DBusNodeInfo.new_for_xml(XML).interfaces:
    bus.register_object('/org/mpris/MediaPlayer2', interface, call, get, None)
Gio.bus_own_name_on_connection(bus, 'org.mpris.MediaPlayer2.radio', Gio.BusNameOwnerFlags.NONE, None, None)
loop = GLib.MainLoop()
GLib.child_watch_add(GLib.PRIORITY_DEFAULT, child.pid, lambda *_: loop.quit())
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, 15, lambda: child.terminate() or False)
loop.run()
'''


def stand_in_microphone(routing, work):
    """The microphone app's command line, as the routing test fakes it: its
    output filter is a null sink, and nothing reaches the person's own."""
    bin_dir = work / 'bin'
    bin_dir.mkdir()
    (work / 'microphone').mkdir()
    cli = bin_dir / 'biglinux-microphone-cli'
    cli.write_text(routing.MICROPHONE_CLI.format(python=sys.executable, state=str(work / 'microphone/state.json'),
                                                 log=str(work / 'microphone/calls.log'), real=None))
    cli.chmod(0o755)
    return bin_dir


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


CONTROL_ROLES = {'button', 'toggle button', 'check box', 'radio button', 'switch', 'slider', 'spin button',
                 'combo box', 'text', 'entry', 'link', 'menu item'}


def unnamed_controls():
    """The controls on screen that a screen reader would announce without a
    name."""
    found = []
    for role in CONTROL_ROLES:
        for node in accessibles('', role):
            parent = node.get_parent()
            found.append(f'{role} in {parent.get_role_name()} {parent.get_name()!r}' if parent else role)
    return found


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

    tv = 'TU116 High Definition Audio Controller'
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


def programs_page(run, view, shot, start, work):
    """Programas: programs playing and recording, each action the person
    takes on them, and what it did to the private graph."""
    def objects():
        return json.loads(run(['pw-dump']))

    def node(name, key='node.name'):
        return next(o for o in objects() if o['type'].endswith('Node')
                    and o['info']['props'].get(key) == name)

    def target(stream):
        """Where the default metadata tells `stream` to play or record."""
        found = objects()
        stream_id = node(stream, 'application.name')['id']
        for o in found:
            if o['type'].endswith('Metadata') and o['props'].get('metadata.name') == 'default':
                for entry in o.get('metadata') or []:
                    if entry['subject'] == stream_id and entry['key'] == 'target.object':
                        return str(entry['value'])
        return None

    def serial_of(name):
        return str(node(name)['info']['props']['object.serial'])

    def tv():
        """The graphics card's output, in whichever profile it is."""
        return next(o['info']['props']['node.name'] for o in objects() if o['type'].endswith('Node')
                    and o['info']['props'].get('node.name', '').startswith('alsa_output.fake_hdmi'))

    def linked_to(stream, sink):
        found = objects()
        names = {o['id']: o['info']['props'] for o in found if o['type'].endswith('Node')}
        return any(o['type'].endswith('Link')
                   and names.get(o['info']['output-node-id'], {}).get('application.name') == stream
                   and names.get(o['info']['input-node-id'], {}).get('node.name') == sink for o in found)

    def records_from(stream, device):
        found = objects()
        names = {o['id']: o['info']['props'] for o in found if o['type'].endswith('Node')}
        return any(o['type'].endswith('Link')
                   and names.get(o['info']['output-node-id'], {}).get('node.name') == device
                   and names.get(o['info']['input-node-id'], {}).get('application.name') == stream for o in found)

    def system_sounds():
        for o in objects():
            if o['type'].endswith('Metadata') and o['props'].get('metadata.name') == 'route-settings':
                for entry in o.get('metadata') or []:
                    if entry['key'] == 'restore.stream.Output/Audio.media.role:Notification':
                        return entry['value']
        return None

    def named_like(prefix, role):
        def found():
            desktop = Atspi.get_desktop(0)
            stack = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
            while stack:
                each = stack.pop()
                if each is None:
                    continue
                if each.get_role_name() == role and (each.get_name() or '').startswith(prefix):
                    return each.get_name()
                stack.extend(each.get_child_at_index(i) for i in range(each.get_child_count()))
            return None
        return wait_for(found, prefix)

    def choose(button, item):
        press(button, 'toggle button')
        press(item, 'radio menu item')

    # A player whose stream plays from its child, a game with no player and
    # a program recording the microphone.
    player = work / 'media-player.py'
    player.write_text(MEDIA_PLAYER)
    zero = ['--raw', '--rate', '48000', '--channels', '2', '/dev/zero']
    start([sys.executable, '-I', str(player), 'pw-cat', '--playback', '-P',
           '{ application.name = "Rádio" application.process.binary = "radio" media.name = "Rádio ao vivo" }'] + zero,
          'player')
    start(['pw-cat', '--playback', '-P',
           '{ application.name = "Jogo" application.process.binary = "jogo" media.name = "Fase 1" }'] + zero, 'game')
    start(['pw-cat', '--record', '--raw', '-P', '{ application.name = "Gravador" }', '/dev/null'], 'recorder')
    view('programs-view')
    wait_for(lambda: accessible('Volume de Jogo', 'slider') and accessible('Volume de Rádio', 'slider')
             and accessible('Volume de gravação do Gravador', 'slider'), 'program strips')
    wait_for(lambda: accessible('Pausar Rádio', 'button'), 'the player matched to its stream')
    assert accessible('Volume de Sons do sistema', 'slider')
    captures = [shot('programs')]

    # A program's volume and mute land on its stream.
    accessible('Volume de Jogo', 'slider').get_value_iface().set_current_value(50)
    wait_for(lambda: all(abs(level - 0.125) < 0.01 for level in
                         node('Jogo', 'application.name')['info']['params']['Props'][0]['channelVolumes']), 'game at 50%')
    press('Silenciar Jogo', 'toggle button')
    wait_for(lambda: node('Jogo', 'application.name')['info']['params']['Props'][0]['mute'], 'game muted')
    press('Silenciar Jogo', 'toggle button')
    # Sons do sistema: the level WirePlumber gives every notification.
    accessible('Volume de Sons do sistema', 'slider').get_value_iface().set_current_value(40)
    wait_for(lambda: (system_sounds() or {}).get('volumes') and all(
        abs(level - 0.064) < 0.01 for level in system_sounds()['volumes']), 'system sounds at 40%')

    # Where a program plays, and where a recording records from.
    choose(named_like('Saída de Jogo:', 'toggle button'), 'TV ou monitor')
    wait_for(lambda: target('Jogo') == serial_of(tv()) and linked_to('Jogo', tv()), 'game on the TV')
    wait_for(lambda: accessible('Saída de Jogo: TV ou monitor, escolhido para o Jogo', 'toggle button'),
             'the button names the TV')
    captures.append(shot('programs-route'))
    choose('Saída de Jogo: TV ou monitor, escolhido para o Jogo', 'Sempre o dispositivo em uso (agora Alto-falantes)')
    wait_for(lambda: target('Jogo') == '-1' and linked_to('Jogo', SINK), 'game following the device in use')
    choose(named_like('Entrada de Gravador', 'toggle button'), 'O que toca em Alto-falantes')
    wait_for(lambda: target('Gravador') == serial_of(SINK) and records_from('Gravador', SINK),
             'recording what the speakers play')

    # MPRIS: pausing the player from its strip.
    press('Pausar Rádio', 'button')
    wait_for(lambda: accessible('Tocar Rádio', 'button'), 'the player paused')

    # Voz: the game through the voice filter, the filter's settings, and Undo.
    press('Destacar a voz em Jogo', 'toggle button')
    wait_for(lambda: linked_to('Jogo', 'output-biglinux'), 'the game in the voice filter')
    wait_for(lambda: accessible('Sempre no Jogo', 'check box'), 'the mark that remembers Voz')
    wait_for(lambda: accessible('Ajustes do destaque de voz dos programas', 'list'), 'the filter settings')
    press('Máxima', 'radio button')
    state = work / 'microphone/state.json'
    wait_for(lambda: json.loads(state.read_text())['model'] == 'dpdfnet', 'the filter at Máxima')
    # What the microphone app reports comes back to the page.
    wait_for(lambda: accessible('Máxima', 'radio button').get_state_set().contains(Atspi.StateType.CHECKED),
             'Máxima shown')
    captures.append(shot('programs-voice'))
    press('Destacar a voz em Jogo', 'toggle button')
    press('Desfazer', 'button')
    wait_for(lambda: pressed('Destacar a voz em Jogo', 'toggle button'), 'Voz back on')
    press('Destacar a voz em Jogo', 'toggle button')
    wait_for(lambda: not linked_to('Jogo', 'output-biglinux'), 'the game out of the filter')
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
        spec = importlib.util.spec_from_file_location('test_routing', source / 'scripts/test-routing.py')
        routing = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(routing)
        env['PATH'] = f"{stand_in_microphone(routing, work)}:{env['PATH']}"
        profiles = work /'config/bigsound/profiles'
        profiles.mkdir(parents=True)
        for f in (source / 'crates/daemon/data/profiles').glob('*.json'):
            shutil.copyfile(f, profiles / f.name)
        routing.write_dropin(work / 'config', work / 'data', target, source)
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
            unnamed = unnamed_controls()
            assert not unnamed, (name, unnamed)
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
            # Modelo de cabeça shows the model the daemon plays.
            assert accessible('Modelo de cabeça (HRTF)', 'combo box')
            cli('head-model', 'KEMAR')
            wait_for(lambda: accessible('KEMAR', 'label'), 'KEMAR shown')
            cli('head-model', 'Neumann KU100')
            wait_for(lambda: accessible('Neumann KU100 (padrão)', 'label'), 'KU100 shown')
            # A SOFA file loaded is a model of its own, here SADIE II D2 when
            # BIGSOUND_SADIE_DIR holds it (36 MB, not in the repository).
            d2 = Path(os.environ.get('BIGSOUND_SADIE_DIR', '/nonexistent')) / 'D2_48K_24bit_256tap_FIR_SOFA.sofa'
            if d2.is_file():
                mine = work / 'minha-cabeca.sofa'
                shutil.copyfile(d2, mine)
                run(['gdbus', 'call', '--session', '--dest', 'com.bigcommunity.BigSound1',
                     '--object-path', '/com/bigcommunity/BigSound1',
                     '--method', 'com.bigcommunity.BigSound1.LoadHeadModel', str(mine)])
                wait_for(lambda: accessible('Arquivo próprio: minha-cabeca.sofa', 'label'), 'SOFA model shown')
                assert '(adjusted)' in cli('status')
                cli('head-model', 'Neumann KU100')
                wait_for(lambda: accessible('Neumann KU100 (padrão)', 'label'), 'KU100 shown again')
            else:
                print('SOFA model skipped: BIGSOUND_SADIE_DIR names no folder with D2_48K_24bit_256tap_FIR_SOFA.sofa',
                      flush=True)
            view('equalizer-view')
            captures.append(shot('equalizer'))
            view('processing-view')
            cli('profile', 'apply', 'Laptop Speaker')
            time.sleep(3)
            captures.append(shot('profile'))
            # Names are text, not Pango markup.
            cli('profile', 'save', 'Rock & Roll')
            cli('profile', 'apply', 'Rock & Roll')
            wait_for(lambda: any(accessibles('Rock & Roll', 'label')), 'a preset name with an ampersand')
            cli('profile', 'apply', 'BigSound')
            cli('profile', 'delete', 'Rock & Roll')
            time.sleep(1)
            captures += mixer_pages(run, view, shot)
            captures += programs_page(run, view, shot, start, work)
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
            # GDK's frame clock warns when a compositor's presentation
            # feedback is late, whatever the app does.
            assert not any(level in text for level in ('CRITICAL', 'ERROR', 'Gtk-WARNING', 'Adwaita-WARNING')), text[-1000:]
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
