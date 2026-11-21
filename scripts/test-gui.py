#!/usr/bin/env python3
"""Capture the real GTK pages with a private PipeWire session.

Runs inside a hidden Wayland session at least 1200x1000 logical pixels, with
a private compositor, session bus and accessibility bus; docs/VALIDATION.md
(Native high-resolution GUI captures) says how to start one. The harness
adds test-routing.py's private audio session and XDG directories, so nothing
reaches the person's display or audio. The window does everything itself,
Voz included: no BigSound program runs beside it.
"""
import argparse
import fcntl
import hashlib
import json
import math
import os
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import wave
import zlib
from pathlib import Path

import gi

gi.require_version('Atspi', '2.0')
from gi.repository import Atspi, GLib
from gui_atspi import (
    accessible,
    accessibles,
    click,
    eis_input,
    press,
    pressed,
    routing,
    sensitive,
    unnamed_controls,
    wait_for,
)

APP_ID = 'com.bigcommunity.BigSound'
SINK = 'alsa_output.fake_internal.analog-stereo'
SOURCE = 'alsa_input.fake_internal.analog-stereo'
HDMI = 'alsa_output.fake_hdmi.hdmi-stereo'
BLUETOOTH = 'bluez_output.fake_bluetooth.1'
TONE = 'alsa_input.fake_tone'


HDMI_SURROUND = 'alsa_output.fake_hdmi.hdmi-surround'
# The desktop entry of Plasma's Bluetooth settings, which the session installs as a
# launcher that leaves this file.
BLUETOOTH_SETTINGS = 'kcm_bluetooth.desktop'
BLUETOOTH_OPENED = 'bluetooth-opened'


def write_cover(path):
    """A 64x64 PNG, an orange-to-violet diagonal, as an album cover."""
    side = 64
    rows = b''.join(b'\x00' + b''.join(bytes((240 - (x + y), 120, 60 + (x + y))) for x in range(side))
                    for y in range(side))

    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', side, side, 8, 2, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(rows)) + chunk(b'IEND', b''))


def mixer_pages(run, view, shot):
    """Saída, Entrada and Dispositivos: each action the person takes, and
    what it did to the private graph."""
    def objects():
        return json.loads(run(['pw-dump']))

    def card(description):
        return next(o for o in objects() if o['type'].endswith('Device')
                    and o['info']['props'].get('device.description') == description)

    def route(description, socket):
        routes = card(description)['info']['params'].get('Route', [])
        return next(r['props'] for r in routes if r['name'] == socket)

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
    def checked(name):
        return accessible(name, 'radio button').get_state_set().contains(Atspi.StateType.CHECKED)

    run(['pactl', 'set-default-sink', HDMI])
    wait_for(lambda: checked('Usar TV ou monitor') and not checked('Usar Alto-falantes'), 'TV in use')
    run(['pactl', 'set-default-sink', SINK])
    wait_for(lambda: checked('Usar Alto-falantes'), 'speakers in use')
    # The volume and the mute land on the card's socket.
    accessible('Volume de TV ou monitor', 'slider').get_value_iface().set_current_value(120)
    wait_for(lambda: all(abs(level - 1.2 ** 3) < 0.01 for level in route(tv, 'hdmi-output-0')['channelVolumes']), 'TV at 120%')
    wait_for(lambda: accessible('Proteção contra estouro', 'button')
             and accessible('Acima de 100%, o som pode distorcer.', 'label'), 'the note above 100%')
    press('Silenciar TV ou monitor', 'toggle button')
    wait_for(lambda: route(tv, 'hdmi-output-0')['mute'], 'TV muted')
    press('Silenciar TV ou monitor', 'toggle button')
    wait_for(lambda: not route(tv, 'hdmi-output-0')['mute'], 'TV unmuted')
    accessible('Volume de TV ou monitor', 'slider').get_value_iface().set_current_value(100)
    # Mais ajustes: the volume of each side, first, the formats the receiver
    # decodes and the extra delay. The strip keeps one button.
    each_side = 'Volume de cada lado de TV ou monitor'
    assert accessible(each_side, 'switch') is None, 'each side shows before Mais ajustes'
    press('Mais ajustes de TV ou monitor', 'toggle button')
    wait_for(lambda: accessible(each_side, 'switch'), 'each side in Mais ajustes')
    assert accessible('Volume de cada lado', 'list item'), 'the section named by the channels'
    assert accessible(each_side, 'toggle button', showing=False) is None, 'a channels tool on the strip'
    # A check box has no accessible action either: the receiver's formats are
    # set from outside and read back.
    run(['pw-cli', 'set-param', str(card(tv)['id']), 'Route',
         '{ index: 0, device: 0, props: { iec958Codecs: [ PCM AC3 DTS ] }, save: true }'])
    wait_for(lambda: accessible('DTS', 'check box').get_state_set().contains(Atspi.StateType.CHECKED), 'DTS shown')
    # The delay says what it is for in words, not in a tooltip.
    assert accessible('Atrasa ou adianta o som para acompanhar a imagem', 'label')
    for delay in (10_000_000, 20_000_000):
        press('Aumentar o atraso', 'button')
        wait_for(lambda delay=delay: route(tv, 'hdmi-output-0')['latencyOffsetNsec'] == delay, 'delay of 10 ms more')
    captures.append(shot('output-more'))
    press('Mais ajustes de TV ou monitor', 'toggle button')

    # Another program puts the receiver in 5.1; its link in Dispositivos
    # opens Mais ajustes and the six channels, and each channel plays a tone.
    tv_card = card(tv)['id']
    run(['pw-cli', 'set-param', str(tv_card), 'Profile', '{ index: 2 }'])
    wait_for(lambda: any(o['type'].endswith('Node') and o['info']['props'].get('node.name') == HDMI_SURROUND
                         for o in objects()), '5.1 output')
    view('cards-view')
    wait_for(lambda: accessible('Modo de TV ou monitor: Surround 5.1 digital (HDMI)', 'combo box'), '5.1 mode shown')
    captures.append(shot('cards'))
    press('Formatos do dispositivo e teste das caixas, em Saídas de som', 'button')
    wait_for(lambda: accessible('Volume de cada caixa de TV ou monitor', 'switch').get_state_set()
             .contains(Atspi.StateType.CHECKED), 'channels split')
    assert pressed('Mais ajustes de TV ou monitor', 'toggle button')
    press('Testar Traseiro esquerdo de TV ou monitor', 'button')
    wait_for(lambda: tone() == {('RL', HDMI_SURROUND)}, 'tone on the rear left only')
    captures.append(shot('output-test'))
    wait_for(lambda: not tone(), 'tone over')
    return captures


def wheel_over_slider():
    """The mouse wheel over a volume in Saída, tall with the TV's channels
    open: it scrolls the page and leaves the volume, until a click gives the
    slider the focus; then it moves the volume and not the page."""
    page = next(node for node in accessibles('', 'scroll bar')
                if node.get_value_iface().get_maximum_value() > 0).get_value_iface()
    frame = next(accessibles(None, 'frame')).get_extents(Atspi.CoordType.WINDOW)

    def volume_in_view():
        for node in accessibles(None, 'slider'):
            box = node.get_extents(Atspi.CoordType.WINDOW)
            if node.get_name().startswith('Volume de') and box.y > 80 and box.y + box.height < frame.height - 20:
                return node
        return None

    def value(name):
        return accessible(name, 'slider').get_value_iface().get_current_value()

    with eis_input().Keyboard() as keys:
        # The compositor centres the window; the click below lands on the
        # slider only if it does, which the focus it takes proves.
        width, height = keys.screen()
        left, top = (width - frame.width) // 2, (height - frame.height) // 2

        def centre(node):
            box = node.get_extents(Atspi.CoordType.WINDOW)
            return left + box.x + box.width // 2, top + box.y + box.height // 2

        # A device's volume near the top: the TV's channels can fill the view.
        scroll_to(next(node for node in accessibles(None, 'slider') if node.get_name().startswith('Volume de')))
        name = wait_for(volume_in_view, 'a volume in view').get_name()
        volume, scrolled = value(name), page.get_current_value()
        keys.move(*centre(accessible(name, 'slider')))
        keys.scroll(1 if scrolled < page.get_maximum_value() else -1)
        wait_for(lambda: page.get_current_value() != scrolled, 'the page scrolled by the wheel')
        assert value(name) == volume, (name, volume, value(name))

        def settled():
            """The page has stopped: the wheel scrolls it smoothly, and a
            slider read while it moves has moved on by the time it is clicked."""
            before = page.get_current_value()
            time.sleep(.3)
            return page.get_current_value() == before
        wait_for(settled, 'the page at rest')

        # Back where the first volume was in view. GTK 4.24 reports a
        # channel's slider in Mais ajustes about 100 px left of where it is
        # drawn, so the pointer goes to a device's volume.
        page.set_current_value(scrolled)
        wait_for(settled, 'the page at rest')
        name = wait_for(volume_in_view, 'a volume in view').get_name()
        volume = value(name)
        keys.click(*centre(accessible(name, 'slider')))
        wait_for(lambda: accessible(name, 'slider').get_state_set().contains(Atspi.StateType.FOCUSED),
                 'the slider focused by the click')
        clicked, scrolled = value(name), page.get_current_value()
        keys.scroll(-1 if clicked < 100 else 1)
        wait_for(lambda: value(name) != clicked, 'the focused volume moved by the wheel')
        assert page.get_current_value() == scrolled, ('the page scrolled', scrolled, page.get_current_value())
        accessible(name, 'slider').get_value_iface().set_current_value(volume)


def no_sound_fix(run, view, shot):
    """The internal card turned off from outside: Saída says why and offers
    the card's best profile, and Ligar brings its output back. Microfones
    offers the microphone of the Bluetooth headphones, off while they play
    music."""
    def sinks():
        return run(['pactl', 'list', 'short', 'sinks'])

    internal = next(o['id'] for o in json.loads(run(['pw-dump'])) if o['type'].endswith('Device')
                    and o['info']['props'].get('device.description') == 'Áudio interno')
    run(['pw-cli', 'set-param', str(internal), 'Profile', '{ index: 0 }'])
    view('output-view')
    cause = 'Esta saída de som está desligada.'
    wait_for(lambda: SINK not in sinks() and accessible(cause, 'label'), 'why the speakers are gone')
    # A page shown with the focus in the one it replaces gives the focus to
    # its first focusable widget, and a focused selectable label shows its
    # whole text selected: the cause stays out of the focus chain.
    focusable = accessible(cause, 'label').get_state_set().contains(Atspi.StateType.FOCUSABLE)
    assert not focusable, 'the cause can take the focus'
    captures = [shot('output-no-sound')]
    # The duplex profile ranks above the output-only one.
    press('Ligar Áudio interno', 'button')
    wait_for(lambda: SINK in sinks(), 'the speakers back')
    wait_for(lambda: accessible(cause, 'label') is None, 'the cause gone')
    run(['pactl', 'set-default-sink', SINK])
    run(['pactl', 'set-default-source', SOURCE])
    view('microphones-view')
    # The Bluetooth headphones play music with their microphone off:
    # Microfones offers it among the inputs, not as a card to check.
    headphones = next(o['id'] for o in json.loads(run(['pw-dump'])) if o['type'].endswith('Device')
                      and o['info']['props'].get('device.description') == 'WH-1000XM4')

    def profile():
        found = next(o for o in json.loads(run(['pw-dump'])) if o['id'] == headphones)
        return found['info']['params']['Profile'][0]['index']

    offered = 'Usar o microfone do WH-1000XM4'
    wait_for(lambda: accessible('Microfone do WH-1000XM4', 'list item') and accessible(offered, 'button'),
             'the headphone microphone offered')
    assert accessible('Desligado para a música tocar melhor', 'label'), 'why it is off'
    assert accessible('Placas a conferir', 'label') is None, 'the headphones as a card to check'
    captures.append(shot('input-microphone-off'))
    press(offered, 'button')
    wait_for(lambda: profile() == 2 and accessible(offered, 'button') is None, 'the microphone on')
    run(['pw-cli', 'set-param', str(headphones), 'Profile', '{ index: 1 }'])
    wait_for(lambda: profile() == 1 and accessible(offered, 'button'), 'the headphones back on music')
    return captures


def settings_and_input(run, view, shot):
    """Dispositivos' settings of WirePlumber, written to WirePlumber's
    own, and Microfones."""
    def setting(key):
        for o in json.loads(run(['pw-dump'])):
            if o['type'].endswith('Metadata') and o['props'].get('metadata.name') == 'sm-settings':
                for entry in o.get('metadata') or []:
                    if entry['key'] == key:
                        return entry['value']
        return None

    view('cards-view')
    assert accessible('Os dois lados tocam o mesmo som; útil para quem ouve de um ouvido só', 'label')
    # Modes named by what they are for; the technical name stays in the list.
    for profile in ('Modo de Áudio interno: Alto-falantes e microfone',
                    'Modo de Fone Bluetooth: Só para ouvir'):
        wait_for(lambda profile=profile: accessible(profile, 'combo box'), profile)
    for key, name in [('node.features.audio.mono', 'Todas as saídas em mono'),
                      ('bluetooth.autoswitch-to-headset-profile', 'Ligar o microfone do fone sozinho')]:
        before = setting(key)
        press(name, 'switch')
        wait_for(lambda key=key, before=before: setting(key) is (not before), name)
        press(name, 'switch')
        wait_for(lambda key=key, before=before: setting(key) is before, name + ' back')

    # Microfones. What each output plays sits in a collapsed expander, which
    # offers a screen reader no action; its strips are checked by hand.
    view('microphones-view')
    wait_for(lambda: accessible('Usar Microfone interno', 'radio button'), 'microphone strip')
    # A recorder of the speakers hears them before BigSound processes them.
    # Under the microphones, below the window's first view.
    outputs = wait_for(lambda: accessible('O som que toca, para gravação', 'label'), 'what the outputs play')
    scroll_to(outputs)
    click(outputs)
    wait_for(lambda: accessible('Alto-falantes · sem os ajustes do BigSound', 'label'),
             'the speakers recorded without the adjustments')
    return [shot('input')]


def devices_tab_order():
    """From the mode of the first card, Tab reaches every control of
    Dispositivos: the cards in reading order, though their heights differ,
    a card's mode before what is under it, Conectar um fone Bluetooth…
    after the cards and Todas as saídas em mono last."""
    def top_left(node):
        box = node.get_extents(Atspi.CoordType.WINDOW)
        return box.y, box.x

    modes = [node for node in accessibles(None, 'toggle button') if node.get_name().startswith('Modo de ')]
    reading = [node.get_name() for node in sorted(modes, key=top_left)]
    first = reading[0]
    with eis_input().Keyboard() as keys:
        # A list closed with Escape leaves the focus on its button.
        press(first, 'toggle button')
        wait_for(lambda: accessible('Desligada (sem som)', 'list item'), 'the list of modes')
        keys.press('Escape')
        wait_for(lambda: accessible('Desligada (sem som)', 'list item') is None, 'the list closed')
        reached = [first] + [name for _, name in focused_controls(keys, 7)]
    print(f'ok - Tab reached on Dispositivos: {reached}', flush=True)

    def place(control):
        found = [index for index, name in enumerate(reached) if name.startswith(control)]
        assert found, (control, reached)
        return found[0]

    assert [name for name in reached if name.startswith('Modo de ')] == reading, (reading, reached)
    assert (place('Modo de Fone Bluetooth') < place('Codec de Fone Bluetooth')
            < place('Ligar o microfone do fone sozinho')), reached
    assert place('Modo de TV ou monitor') < place('Formatos do dispositivo e teste das caixas'), reached
    last = max(place('Modo de Áudio interno'), place('Ligar o microfone do fone sozinho'),
               place('Formatos do dispositivo e teste das caixas'))
    assert last < place('Conectar um fone Bluetooth…') < place('Todas as saídas em mono'), reached


def devices_page(gui):
    """Dispositivos: a card per sound card, counted in the sidebar, each
    named with its model. The headphones' modes read by what they are for
    and what they cost, and one chosen from the list changes the card's
    profile (oracle: pw-dump). The receiver's 5.1, which fake-card's SIGUSR1
    makes unavailable, warns inside its card while it is the mode in use.
    The last card starts the Bluetooth launcher `prepare` installed.
    Returns the captures."""
    run, session = gui.run, gui.session

    def device(description):
        return next(o for o in json.loads(run(['pw-dump'])) if o['type'].endswith('Device')
                    and o['info']['props'].get('device.description') == description)

    def profile(description):
        return device(description)['info']['params']['Profile'][0]['index']

    def choose(shown, mode):
        """Open the headphones' list of modes, which shows `shown`, and
        pick `mode` with the pointer: the action a list item offers a
        screen reader chooses nothing."""
        press(f'Modo de Fone Bluetooth: {shown}', 'toggle button')
        item = wait_for(lambda: accessible(mode, 'list item'), mode)
        time.sleep(.5)
        click(item)

    gui.view('cards-view')
    assert accessible('Dispositivos', 'list item').get_description() == '3 conectados'
    for name, model in [('Áudio interno', 'Realtek ALC257'), ('Fone Bluetooth', 'WH-1000XM4'),
                        ('TV ou monitor', 'AVR-X1700H · HDMI / DisplayPort')]:
        wait_for(lambda name=name, model=model: accessible(name, 'grouping').get_description() == model, name)
    assert all(accessible(caption, 'label') for caption in ('Modo · Perfil da placa', 'Codec do Bluetooth'))

    headphones = 'WH-1000XM4'
    wait_for(lambda: profile(headphones) == 1 and accessible('Melhor som, sem microfone', 'label'),
             'what Só para ouvir gives')
    choose('Só para ouvir', 'Ouvir e falar')
    wait_for(lambda: profile(headphones) == 2, 'Ouvir e falar chosen from the list')
    wait_for(lambda: accessible('Modo de Fone Bluetooth: Ouvir e falar', 'combo box')
             and accessible('A música perde qualidade enquanto o microfone dele grava', 'label'),
             'what Ouvir e falar costs')
    assert accessible('Melhor som, sem microfone', 'label') is None, 'the line of the other mode'
    captures = [gui.shot('devices-speaking')]
    choose('Ouvir e falar', 'Só para ouvir')
    wait_for(lambda: profile(headphones) == 1 and accessible('Modo de Fone Bluetooth: Só para ouvir', 'combo box'),
             'Só para ouvir chosen from the list')
    # One Bluetooth card: the switch's line names no other.
    assert accessible('Quando um programa pedir. A música perde qualidade enquanto ele grava', 'label')
    devices_tab_order()

    tv = 'TU116 High Definition Audio Controller'
    before = profile(tv)
    receiver = next(child for child in session.children if child.args[1:] == ['hdmi'] and child.poll() is None)
    warning = 'Este modo não está disponível agora. Ligue a TV ou o receiver e confira o cabo HDMI.'
    assert accessible(warning, 'label') is None, 'the warning over a mode the card can use'

    def settled():
        """The receiver's profile at rest: WirePlumber may choose another
        when the list of profiles changes."""
        first = profile(tv)
        time.sleep(1)
        return profile(tv) == first

    receiver.send_signal(signal.SIGUSR1)
    wait_for(settled, 'the receiver\'s profile at rest with its 5.1 unavailable')
    run(['pw-cli', 'set-param', str(device(tv)['id']), 'Profile', '{ index: 2 }'])
    wait_for(lambda: accessible('Modo de TV ou monitor: Surround 5.1 digital (HDMI) (indisponível)', 'combo box')
             and accessible(warning, 'label'), 'the unavailable mode warned')
    captures.append(gui.shot('devices-unavailable'))
    receiver.send_signal(signal.SIGUSR1)
    wait_for(lambda: accessible(warning, 'label') is None, 'the warning gone with the mode available again')
    assert not any('(indisponível)' in node.get_name() for node in accessibles(None, 'combo box'))
    wait_for(settled, 'the receiver\'s profile at rest with its 5.1 back')
    run(['pw-cli', 'set-param', str(device(tv)['id']), 'Profile', f'{{ index: {before} }}'])
    wait_for(lambda: profile(tv) == before and settled(), 'the receiver as it was')

    connect = wait_for(lambda: accessible('Conectar um fone Bluetooth…', 'button'), 'the Bluetooth card')
    assert connect.get_description() == 'Abre o Bluetooth do sistema', connect.get_description()
    press('Conectar um fone Bluetooth…', 'button')
    wait_for(lambda: (session.tmp / BLUETOOTH_OPENED).exists(), 'the Bluetooth settings started')
    print('ok - Dispositivos: the modes of the headphones, the unavailable mode and the Bluetooth settings',
          flush=True)
    return captures


def devices_empty(gui, work):
    """No sound card left: "Nenhum conectado" in the sidebar and the card
    "Nenhum dispositivo de som", with its Bluetooth button only where a
    launcher is installed. The second window finds none: the session's own
    is removed, and its system data directory is /usr/share without
    `applications`."""
    session = gui.session
    for card in [child for child in session.children
                 if child.args[0].endswith('fake-card') and child.poll() is None]:
        card.terminate()
        card.wait(timeout=5)

    def window(env):
        """A window on Dispositivos; returns whether the empty card offers
        Bluetooth, the window closed again."""
        app = session.start([str(session.target / 'bigsound-app')], 'app-empty', env)
        wait_for(lambda: gui.run(['gapplication', 'action', APP_ID, 'cards-view']) == ''
                 and accessible('Nenhum dispositivo de som', 'label'), 'the empty card')
        assert accessible('Dispositivos', 'list item').get_description() == 'Nenhum conectado'
        assert accessible('O computador não encontrou placa de som, caixa nem fone. '
                          'Conecte caixas, fones ou um fone Bluetooth.', 'label')
        gui.shot('devices-empty' if env is None else 'devices-empty-no-bluetooth')
        offered = accessible('Conectar um fone Bluetooth…', 'button') is not None
        press('Fechar', 'button')
        app.wait(timeout=30)
        return offered

    assert window(None), 'the Bluetooth button with a launcher installed'
    (work / 'data/applications' / BLUETOOTH_SETTINGS).unlink()
    shared = work / 'share'
    shared.mkdir()
    for entry in Path('/usr/share').iterdir():
        if entry.name != 'applications':
            (shared / entry.name).symlink_to(entry)
    assert not window(dict(session.env, XDG_DATA_DIRS=str(shared))), 'the Bluetooth button without a launcher'
    text = (work / 'app-empty.log').read_text(errors='replace')
    assert not any(level in text for level in ('CRITICAL', 'ERROR', 'Gtk-WARNING', 'Adwaita-WARNING')), text[-1000:]
    print('ok - no sound card: the empty card, with Bluetooth only where a launcher is installed', flush=True)


def switched_on(name):
    node = accessible(name, 'switch')
    return node is not None and node.get_state_set().contains(Atspi.StateType.CHECKED)


def programs_page(gui, work):
    """Programas: "Nada tocando" with nothing playing or recording, then a
    card per program, each action the person takes on them, and what it did
    to the private graph. Returns the captures."""
    run, view, shot, start = gui.run, gui.view, gui.shot, gui.session.start

    def objects():
        return json.loads(run(['pw-dump']))

    def node(name, key='node.name'):
        return next(o for o in objects() if o['type'].endswith('Node')
                    and o['info']['props'].get(key) == name)

    def levels(stream):
        return node(stream, 'application.name')['info']['params']['Props'][0]['channelVolumes']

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

    def choose(button, item):
        press(button, 'toggle button')
        press(item, 'radio menu item')

    def subtitle():
        return accessible('Programas', 'list item').get_description()

    def away():
        """What the destination buttons of the closed cards say."""
        return [button.get_name() for button in accessibles(None, 'toggle button')
                if (button.get_name() or '').startswith('Tocar em: ')]

    def level(name):
        return accessible(f'Nível do som de {name}', 'level bar').get_description()

    # Nothing plays or records: the empty card, and the alerts' volume kept.
    view('programs-view')
    nothing = 'Os programas aparecem aqui quando tocam ou gravam som, cada um com seu volume e onde ele toca.'
    wait_for(lambda: accessible(nothing, 'label'), 'the empty card')
    wait_for(lambda: subtitle() == 'Nada tocando', 'the programs row with nothing playing')
    assert accessible('Tocando', 'label') is None and accessible('Gravando', 'label') is None, 'a section with no program'
    assert accessible('Volume de Avisos do computador', 'slider'), 'the alerts with nothing playing'
    captures = [shot('programs-empty')]

    # A player whose stream plays from its child, a game with no player and
    # a program recording the microphone. The stream names itself after its
    # binary, so the card takes the player's own name, Rádio.
    player = Path(__file__).with_name('fake-media-player.py')
    cover, calls = work / 'capa.png', work / 'player-calls.log'
    write_cover(cover)
    zero = ['--raw', '--rate', '48000', '--channels', '2', '/dev/zero']
    start([sys.executable, '-I', str(player), str(cover), str(calls), 'pw-cat', '--playback', '-P',
           '{ application.name = "radio" application.process.binary = "radio" media.name = "Rádio ao vivo" }'] + zero,
          'player')
    start(['pw-cat', '--playback', '-P',
           '{ application.name = "Jogo" application.process.binary = "jogo" media.name = "Fase 1" }'] + zero, 'game')
    start(['pw-cat', '--record', '--raw', '-P', '{ application.name = "Gravador" }', '/dev/null'], 'recorder')
    wait_for(lambda: accessible('Volume de Jogo', 'slider') and accessible('Volume de Rádio', 'slider')
             and accessible('Volume de gravação do Gravador', 'slider'), 'program cards')
    assert accessible(nothing, 'label') is None, 'the empty card with programs playing'
    # Gravando names its section and marks the recording's card.
    assert accessible('Tocando', 'label') and len(list(accessibles('Gravando', 'label'))) == 2
    # What plays beside the name, and the local cover in place of the icon.
    wait_for(lambda: accessible('Rádio · Faixa de teste — Banda · Álbum de teste', 'label'), 'what the player plays')
    wait_for(lambda: accessible('Capa de Álbum de teste', 'image'), 'the local cover')
    assert accessible('Jogo · Fase 1', 'label'), 'what the game plays'
    # The page widens with the window past the 600 px of a settings page.
    card = accessible('Rádio', 'grouping').get_extents(Atspi.CoordType.WINDOW)
    assert card.width > 640, ('card width', card.width)
    # A recording says what it listens to, never the file it writes.
    wait_for(lambda: accessible('Ouvindo o Microfone interno', 'label'), 'what the recorder listens to')
    assert not any('/dev/null' in (label.get_name() or '') for label in accessibles(None, 'label'))
    assert accessible('Volume desta gravação · Quanto o Gravador ouve de você', 'label'), 'what the recording volume is for'
    wait_for(lambda: subtitle() == '2 tocando · 1 gravando', 'the programs row counts who plays and who records')
    captures.append(shot('programs'))

    # A card's meter: silence at rest, a tone near full scale, and muted.
    wait_for(lambda: level('Jogo') == 'Em silêncio' and level('Avisos do computador') == 'Em silêncio',
             'the meters of what plays nothing')
    tone = work / 'program-tone.wav'
    write_tone(tone)
    bell = start(['pw-cat', '--playback', '-P', '{ application.name = "Sino" }', str(tone)], 'bell')
    wait_for(lambda: level('Sino') in ('Alto demais', 'Quase alto demais'), 'the tone on its card\'s meter')
    wait_for(lambda: subtitle() == '3 tocando · 1 gravando', 'the programs row counts the third')
    press('Silenciar Sino', 'toggle button')
    wait_for(lambda: level('Sino') == 'No mudo', 'a muted program\'s meter')
    bell.terminate()
    bell.wait(timeout=5)
    wait_for(lambda: accessible('Volume de Sino', 'slider') is None and subtitle() == '2 tocando · 1 gravando',
             'the card gone with its program')

    # A program's volume and mute land on its stream.
    accessible('Volume de Jogo', 'slider').get_value_iface().set_current_value(50)
    wait_for(lambda: all(abs(each - 0.125) < 0.01 for each in levels('Jogo')), 'game at 50%')
    press('Silenciar Jogo', 'toggle button')
    wait_for(lambda: node('Jogo', 'application.name')['info']['params']['Props'][0]['mute'], 'game muted')
    press('Silenciar Jogo', 'toggle button')
    # Avisos do computador: the level WirePlumber gives every notification.
    accessible('Volume de Avisos do computador', 'slider').get_value_iface().set_current_value(40)
    wait_for(lambda: (system_sounds() or {}).get('volumes') and all(
        abs(each - 0.064) < 0.01 for each in system_sounds()['volumes']), 'the alerts at 40%')

    # Where a program plays. On the output in use the closed card shows no
    # destination; the open card says where, and Trocar sends it elsewhere.
    assert away() == [], away()
    assert accessible('Destacar a voz em Jogo', 'switch') is None, 'the card open at first'
    press('Abrir: Jogo', 'button')
    wait_for(lambda: accessible('Tocando em: Alto-falantes', 'label'), 'the open card says where it plays')
    choose('Trocar onde Jogo toca', 'TV ou monitor')
    wait_for(lambda: target('Jogo') == serial_of(tv()) and linked_to('Jogo', tv()), 'game on the TV')
    wait_for(lambda: away() == ['Tocar em: TV ou monitor'] and accessible('Tocando em: TV ou monitor', 'label'),
             'the closed card names the TV')
    captures.append(shot('programs-route'))
    choose('Tocar em: TV ou monitor', 'Sempre o dispositivo em uso (agora Alto-falantes)')
    wait_for(lambda: target('Jogo') == '-1' and linked_to('Jogo', SINK), 'game following the device in use')
    wait_for(lambda: away() == [], 'no destination on the output in use')

    # The open card's switches: Sempre neste programa waits for Destacar a voz.
    for said in ('Tira ruído e música de fundo · Filtro de voz', 'Destaca a voz sempre que ele tocar'):
        assert accessible(said, 'label'), said
    assert accessible('Destacar a voz em Jogo', 'switch') and not switched_on('Destacar a voz em Jogo')
    assert accessible('Sempre destacar a voz no Jogo', 'switch') and not sensitive('Sempre destacar a voz no Jogo', 'switch')
    # Volume de cada lado: one volume per side, on the stream.
    press('Volume de cada lado de Jogo', 'switch')
    wait_for(lambda: accessible('Esquerdo: Jogo', 'slider') and accessible('Direito: Jogo', 'slider'), 'a volume per side')
    accessible('Esquerdo: Jogo', 'slider').get_value_iface().set_current_value(20)
    wait_for(lambda: abs(levels('Jogo')[0] - 0.008) < 0.002 and abs(levels('Jogo')[1] - 0.125) < 0.01,
             'the left side at 20%')
    accessible('Esquerdo: Jogo', 'slider').get_value_iface().set_current_value(50)
    wait_for(lambda: all(abs(each - 0.125) < 0.01 for each in levels('Jogo')), 'both sides at 50% again')
    press('Volume de cada lado de Jogo', 'switch')
    wait_for(lambda: accessible('Esquerdo: Jogo', 'slider') is None, 'the sides closed')
    programs_tab_order(lambda: levels('radio'))
    press('Recolher: Jogo', 'button')
    wait_for(lambda: accessible('Destacar a voz em Jogo', 'switch') is None and accessible('Abrir: Jogo', 'button'),
             'the card closed')

    # Where a recording records from, and how much it hears.
    choose('Gravar de: Microfone interno', 'O que toca em Alto-falantes (sem os ajustes do BigSound)')
    wait_for(lambda: target('Gravador') == serial_of(SINK) and records_from('Gravador', SINK),
             'recording what the speakers play')
    wait_for(lambda: accessible('Gravando o que toca em Alto-falantes', 'label')
             and accessible('Gravar de: O que toca em Alto-falantes', 'toggle button')
             and accessible('Volume desta gravação · Quanto o Gravador ouve do que toca', 'label'),
             'the recording\'s card follows')
    accessible('Volume de gravação do Gravador', 'slider').get_value_iface().set_current_value(50)
    wait_for(lambda: all(abs(each - 0.125) < 0.01 for each in levels('Gravador')), 'the recording at 50%')
    assert subtitle() == '2 tocando · 1 gravando', subtitle()

    media_player_controls(calls)
    return captures


def programs_tab_order(radio_levels):
    """From Trocar in the open card of Jogo, Tab reaches every control under
    it in the order they show, and the arrows move the volume it stops on:
    Rádio's, read with `radio_levels`."""
    order = ['Destacar a voz em Jogo', 'Volume de cada lado de Jogo', 'Silenciar Rádio', 'Volume de Rádio',
             'Abrir: Rádio', 'Silenciar Avisos do computador', 'Volume de Avisos do computador',
             'Abrir: Avisos do computador', 'Gravar de: Microfone interno', 'Silenciar gravação do Gravador',
             'Volume de gravação do Gravador', 'Volume de cada lado de gravação do Gravador']
    reached = []
    with eis_input().Keyboard() as keys:
        press('Trocar onde Jogo toca', 'toggle button')
        wait_for(lambda: accessible('TV ou monitor', 'radio menu item'), 'the list of outputs')
        keys.press('Escape')
        wait_for(lambda: accessible('TV ou monitor', 'radio menu item') is None, 'the list closed')
        for _ in range(len(order) + 2):
            reached += [name for _, name in focused_controls(keys, 1)]
            if reached[-1:] == ['Volume de Rádio']:
                keys.press('Right')
                wait_for(lambda: all(abs(each - 1.01 ** 3) < 0.005 for each in radio_levels()), 'Right raises the volume')
                keys.press('Left')
                wait_for(lambda: all(abs(each - 1) < 0.005 for each in radio_levels()), 'Left lowers it back')
    print(f'ok - Tab reached on Programas: {reached}', flush=True)
    assert [name for name in reached if name in order] == order, reached


def media_player_controls(calls):
    """MPRIS in the open card of Rádio: the next track, whose cover is on
    the web and is not fetched, and back; then pausing the player. `calls`
    is the fake player's log of the methods called."""
    assert accessible('Pausar Rádio', 'button') is None, 'the media buttons on the closed card'
    press('Abrir: Rádio', 'button')
    wait_for(lambda: accessible('Pausar Rádio', 'button'), 'the player matched to its stream')
    assert not accessible('Faixa anterior em Rádio', 'button').get_state_set().contains(Atspi.StateType.SENSITIVE)
    press('Próxima faixa em Rádio', 'button')
    wait_for(lambda: accessible('Rádio · Segunda faixa — Banda · Ao vivo', 'label'), 'the next track')
    assert calls.read_text(encoding='utf-8').split() == ['Next']
    wait_for(lambda: accessible('Capa de Álbum de teste', 'image') is None, 'the icon for a web cover')
    assert accessible('Capa de Ao vivo', 'image') is None
    press('Faixa anterior em Rádio', 'button')
    wait_for(lambda: accessible('Capa de Álbum de teste', 'image'), 'the local cover again')
    press('Pausar Rádio', 'button')
    wait_for(lambda: accessible('Tocar Rádio', 'button'), 'the player paused')
    wait_for(lambda: accessible('Rádio · Faixa de teste — Banda · Álbum de teste · Pausado', 'label'),
             'paused beside the name')
    assert calls.read_text(encoding='utf-8').split() == ['Next', 'Previous', 'PlayPause']
    press('Recolher: Rádio', 'button')
    wait_for(lambda: accessible('Tocar Rádio', 'button') is None, 'the card of Rádio closed')


def linked_to(run, stream, sink):
    """pw-dump shows a link from the stream of application `stream` into node `sink`."""
    found = json.loads(run(['pw-dump']))
    names = {o['id']: o['info']['props'] for o in found if o['type'].endswith('Node')}
    return any(o['type'].endswith('Link')
               and names.get(o['info']['output-node-id'], {}).get('application.name') == stream
               and names.get(o['info']['input-node-id'], {}).get('node.name') == sink for o in found)


def told(session, metadata, key):
    """Entry `key` of `metadata` as JSON: pw-dump shows an untyped entry as text."""
    value = session.metadata(metadata).get(key)
    return json.loads(value) if isinstance(value, str) else value


def filter_loaded(session):
    """Whether processing.lua tells the Voz filter loaded, and its sink is in the graph."""
    return ((told(session, 'bigsound', 'cleaning') or {}).get('loaded') is True
            and 'output-biglinux' in {o['info']['props'].get('node.name') for o in session.node_objects()})


def game_serial(run):
    return next(str(o['info']['props']['object.serial']) for o in json.loads(run(['pw-dump']))
                if o['type'].endswith('Node') and o.get('info')
                and o['info']['props'].get('application.name') == 'Jogo')


def voice_on_program(gui, work):
    """Destacar a voz in the open card of the game: the game through the
    voice filter, the filter's settings in their card, the program
    remembered and forgotten, and the voice turned off, on and off again.
    The oracles are what processing.lua tells, pw-dump's metadata and links,
    and the files."""
    run, shot, session = gui.run, gui.shot, gui.session
    programs = work / 'config/bigsound/voice-programs.json'
    # The microphone app's request for the filter, as each start of
    # WirePlumber publishes it.
    gui.cli('sync')
    highlight, always = 'Destacar a voz em Jogo', 'Sempre destacar a voz no Jogo'
    settings = 'Ajustes do destaque de voz dos programas'
    press('Abrir: Jogo', 'button')
    # The filter's settings show only while a program has its voice highlighted.
    assert accessible(settings, 'grouping') is None, 'the filter settings with no voice highlighted'
    wait_for(lambda: sensitive(highlight, 'switch'), 'Destacar a voz offered')
    press(highlight, 'switch')
    wait_for(lambda: linked_to(run, 'Jogo', 'output-biglinux'), 'the game in the voice filter')
    stream = f'voice.stream.{game_serial(run)}'
    wait_for(lambda: gui.session.voice_entries('bigsound') == {stream: '1'}, 'the window\'s choice for the game')
    wait_for(lambda: filter_loaded(session), 'the filter loaded for the game')
    wait_for(lambda: switched_on(highlight) and sensitive(always, 'switch'), 'Sempre neste programa offered')
    # Trocar waits while the filter plays the game, and the card says why.
    wait_for(lambda: accessible('Com a voz destacada, toca na saída em uso', 'label'), 'why Trocar waits')
    assert not sensitive('Trocar onde Jogo toca', 'toggle button'), 'Trocar with the voice highlighted'
    wait_for(lambda: accessible(settings, 'grouping'), 'the filter settings')
    assert accessible('Juntar os dois lados no filtro', 'switch'), 'the filter in mono, in plain words'
    assert accessible('Reduz ruído e sons de fundo em Jogo', 'label'), 'the programs the filter cleans'
    assert accessible('Intensidade do destaque de voz dos programas', 'slider'), 'the intensity of the filter'
    press('Alta qualidade', 'radio button')
    wait_for(lambda: (told(session, 'bigsound-devices', 'voice-filter') or {}).get('model') == 'dpdfnet',
             'the filter at Alta qualidade')
    # What the microphone app publishes comes back to the page.
    wait_for(lambda: accessible('Alta qualidade', 'radio button').get_state_set().contains(Atspi.StateType.CHECKED),
             'Alta qualidade shown')
    scroll_to(accessible(settings, 'grouping'))
    captures = [shot('programs-voice')]

    # Remembered: saved, in the mirror for voice-cleanup.lua; forgotten: gone
    # from both, the filter kept for the game's own choice.
    press(always, 'switch')
    wait_for(lambda: json.loads(programs.read_text())['programs'] == ['jogo']
             and gui.session.voice_entries('bigsound-devices') == {'voice.program.jogo': '1'}, 'the game remembered')
    wait_for(lambda: switched_on(always), 'Sempre neste programa on')
    press(always, 'switch')
    wait_for(lambda: json.loads(programs.read_text())['programs'] == []
             and gui.session.voice_entries('bigsound-devices') == {}, 'the game forgotten')
    assert filter_loaded(session) and linked_to(run, 'Jogo', 'output-biglinux')

    # Voz off: nothing wants the filter, and WirePlumber unloads it.
    press(highlight, 'switch')
    wait_for(lambda: not switched_on(highlight), 'Voz off')
    wait_for(lambda: not filter_loaded(session)
             and gui.session.voice_entries('bigsound') == {stream: '0'}, 'the filter unloaded with Voz off')
    wait_for(lambda: accessible(settings, 'grouping') is None and not sensitive(always, 'switch'),
             'the settings gone and Sempre neste programa waiting')
    press(highlight, 'switch')
    wait_for(lambda: switched_on(highlight), 'Voz back on')
    wait_for(lambda: filter_loaded(session) and linked_to(run, 'Jogo', 'output-biglinux'), 'Voz back on')
    press(highlight, 'switch')
    wait_for(lambda: not linked_to(run, 'Jogo', 'output-biglinux'), 'the game out of the filter')
    press(highlight, 'switch')
    wait_for(lambda: linked_to(run, 'Jogo', 'output-biglinux'), 'the game in the filter, to close the window with')
    return captures


def voice_on_leaving(gui, work, app):
    """The window closed normally removes its choices, and WirePlumber
    unloads the filter; a window killed leaves its choice until the game's stream ends,
    when voice-cleanup.lua drops it. The new window starts with --input, as
    the microphone applet starts it, and opens on Falar."""
    run = gui.run
    press('Fechar', 'button')
    app.wait(timeout=30)
    wait_for(lambda: gui.session.voice_entries('bigsound') == {} and not filter_loaded(gui.session)
             and not linked_to(run, 'Jogo', 'output-biglinux'), 'the window closed: its choice and the filter gone')
    print('ok - the window closed removes its choice per stream and the filter unloads', flush=True)

    killed = gui.session.start([str(gui.session.target / 'bigsound-app'), '--input'], 'app-killed')
    wait_for(lambda: accessible('Remover eco', 'switch'), 'the new window on Falar')
    print('ok - bigsound-app --input opens the window on Falar', flush=True)
    # The views act once the window has read the state: ask until Programas shows.
    wait_for(lambda: run(['gapplication', 'action', APP_ID, 'programs-view']) == ''
             and accessible('Abrir: Jogo', 'button'), 'Programas in the window again')
    press('Abrir: Jogo', 'button')
    wait_for(lambda: sensitive('Destacar a voz em Jogo', 'switch'), 'Voz offered again')
    press('Destacar a voz em Jogo', 'switch')
    stream = f'voice.stream.{game_serial(run)}'
    wait_for(lambda: gui.session.voice_entries('bigsound') == {stream: '1'}, 'the new window\'s choice')
    killed.kill()
    killed.wait(timeout=5)
    time.sleep(1)
    assert gui.session.voice_entries('bigsound') == {stream: '1'}, 'a killed window leaves its choice'
    game = next(p for p in gui.session.children if 'application.name = "Jogo"' in ' '.join(p.args))
    game.terminate()
    game.wait(timeout=5)
    wait_for(lambda: gui.session.voice_entries('bigsound') == {}, 'the game ended: its choice dropped')
    print('ok - a killed window leaves its choice until the stream ends, then voice-cleanup.lua drops it',
          flush=True)


def focused_controls(keys, steps, hold=None):
    """The role and name of each control Tab, with `hold` held, reaches in `steps` presses."""
    reached = []
    for _ in range(steps):
        keys.press('Tab', hold=hold)
        node = next((node for role in ('switch', 'slider', 'toggle button', 'radio button', 'button', 'text', 'list item')
                     for node in accessibles(None, role)
                     if node.get_state_set().contains(Atspi.StateType.FOCUSED)), None)
        if node is not None:
            reached.append((node.get_role_name(), node.get_name()))
    return reached


def topmost(name, role, showing=True):
    """The element named `name` with `role` highest on the page, on screen
    unless `showing` is false: a microphone's ⌄ comes above the filters of
    every microphone, whose controls have the same names."""
    return min(accessibles(name, role, showing), key=lambda node: node.get_extents(Atspi.CoordType.WINDOW).y,
               default=None)


def microphone_chain(gui, work):
    """Microfones' ⌄ of the internal microphone: its filters follow the
    microphone app until one changes, which gives it its own (oracle:
    BigSound's microphone-chains.json and the microphone's capture entry in
    bigsound-devices); a slider moves the entry while dragged and the file
    once it rests; Voltar ao padrão drops them; Tab reaches each control.
    Returns the captures."""
    session, view, shot = gui.session, gui.view, gui.shot
    chains = work / 'config/bigsound/microphone-chains.json'

    def kept():
        return set(json.loads(chains.read_text())['microphones']) if chains.exists() else set()

    def entry():
        value = session.metadata('bigsound-devices').get(f'capture.{key}')
        return json.loads(value) if isinstance(value, str) else value

    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'microphone', '1')
    key = wait_for(lambda: next(k for k in session.metadata().get('capturing') or {} if k.startswith(SOURCE)),
                   'the microphone told')
    view('microphones-view')
    press('Mais ajustes de Microfone interno', 'toggle button')
    wait_for(lambda: accessible('Segue os filtros de todos os microfones', 'label'), 'following the app')
    assert accessible('Voltar ao padrão de Microfone interno', 'button') is None
    # An expander offers a screen reader no action; Enter opens it from the keyboard.
    scroll_to(wait_for(lambda: topmost('Mais filtros', 'label'), 'the further filters'))
    click(topmost('Mais filtros', 'label'))
    wait_for(lambda: accessible('Compressor', 'switch'), 'the compressor in the further filters')
    captures = [shot('microphone-chain-follows')]

    press('Compressor', 'switch')
    wait_for(lambda: accessible('Ajustes próprios deste microfone', 'label'), 'its own settings')
    assert kept() == {key}, kept()
    wait_for(lambda: entry()['params']['bigloud:amount'] > 0, 'the compressor in its entry')
    # The de-esser's 50 % is -30 dBFS at 5.5:1 and its 100 % -40 dBFS at
    # 8:1 (biglinux-microphone's pipeline::capture).
    scroll_to(wait_for(lambda: topmost('Suavizar o chiado do S', 'switch', showing=False), 'the de-esser'))
    press('Suavizar o chiado do S', 'switch')
    wait_for(lambda: entry()['params']['deesser:ratio'] == 5.5, 'the de-esser in its entry')
    deesser = wait_for(lambda: topmost('Intensidade do de-esser', 'slider'), 'the de-esser intensity')
    for percent in (70, 100):
        deesser.get_value_iface().set_current_value(percent)
    wait_for(lambda: (entry()['params']['deesser:threshold_db'], entry()['params']['deesser:ratio']) == (-40, 8),
             'the de-esser drag in its entry')
    wait_for(lambda: json.loads(chains.read_text())['microphones'][key]['deesser'] == {'enabled': True,
                                                                                       'intensity': 1.0},
             'the de-esser in the file once it rests')
    captures.append(shot('microphone-chain-deesser'))
    scroll_to(wait_for(lambda: topmost('Intensidade', 'slider', showing=False), 'the noise filter intensity'))
    slider = wait_for(lambda: topmost('Intensidade', 'slider'), 'the noise filter intensity')
    for percent in (80, 60, 40):
        slider.get_value_iface().set_current_value(percent)
    # 40 % of DFN3's 30 dB is 10 log2(1 / (1 - 0.4 (1 - 2^-3))) = 6.2 dB.
    wait_for(lambda: abs(entry()['params']['voice:Attenuation Limit (dB)'] - 6.2) < .1, 'the drag in its entry')
    wait_for(lambda: abs(json.loads(chains.read_text())['microphones'][key]['noise_reduction']['strength'] - .4) < 1e-6,
             'the drag in the file once it rests')
    captures.append(shot('microphone-chain-own'))

    with eis_input().Keyboard() as keys:
        press('Voltar ao padrão de Microfone interno', 'button')
        wait_for(lambda: accessible('Segue os filtros de todos os microfones', 'label'), 'following the app again')
        assert kept() == set() and entry() is None, (kept(), entry())
        reached = focused_controls(keys, 44)
    print(f'ok - Tab reached {len(reached)} controls in the microphone\'s filters: {reached}', flush=True)
    for control in [('switch', 'Filtro de ruído'), ('slider', 'Intensidade'), ('switch', 'Compressor'),
                    ('slider', 'Intensidade do compressor'), ('switch', 'Suavizar o chiado do S'),
                    ('slider', 'Intensidade do de-esser'), ('switch', 'Equalizador')]:
        assert control in reached, (control, reached)
    assert any(name in ('Leve', 'Alta qualidade') for _, name in reached), reached
    session.run('pw-metadata', '-n', 'bigsound-devices', '-d', '0', 'microphone')
    wait_for(lambda: 'capturing' not in session.metadata(), 'the microphone switch off')
    return captures


def microphone_calibration(gui, work):
    """Ajustar volume in the internal microphone's ⌄ on Microfones, the
    same dialog Falar's Ajustar volume para minha voz opens. The dialog prepares;
    the fake card's microphone never delivers sound, so the real pass ends
    in Não foi possível ajustar with the command line's own cause (oracle:
    the same command run alone) and Tentar de novo. With the stand-in's
    pass that hears speech, the dialog listens, counting the seconds, with
    Cancelar, which ends the pass and closes it; run again, it shows the
    microphone adjusted, and so does the ⌄. Returns the captures."""
    shot = gui.shot
    alone = gui.session.call(str(gui.session.target / 'biglinux-microphone-cli'), 'calibrate', 'quick', SOURCE,
                             timeout=40)
    assert alone.returncode == 1, (alone.stdout, alone.stderr)
    # How the fake card's pass fails depends on how busy the session is, so
    # the journey checks the dialog shows the command line's own cause.
    causes = ('no speech was heard; nothing was saved', 'the microphone sent no audio',
              'microphone or meter changed during calibration', 'microphone audio stalled for 3 seconds')
    assert alone.stderr.strip().removeprefix('error: ') in causes, alone.stderr
    gui.view('microphones-view')
    if not pressed('Mais ajustes de Microfone interno', 'toggle button'):
        press('Mais ajustes de Microfone interno', 'toggle button')
    wait_for(lambda: accessible('Ainda não ajustado: faça uma medição para este microfone', 'label'),
             'the microphone not adjusted yet')
    scroll_to(wait_for(lambda: accessible('Ajustar o volume de Microfone interno', 'button'), 'Ajustar volume'))
    assert accessible('Ajuste o volume primeiro', 'label'), 'Seguir minha voz waiting for a pass'
    assert accessible('Seguir minha voz', 'switch') and not sensitive('Seguir minha voz', 'switch')
    press('Ajustar o volume de Microfone interno', 'button')
    wait_for(lambda: accessible('Ajuste o volume para sua voz', 'label'), 'the dialog prepared')
    captures = [shot('calibration-prepare')]
    press('Começar', 'button')
    wait_for(lambda: accessible('Não foi possível ajustar o microfone', 'label'), 'the pass failed', seconds=40)
    cause = next((cause for cause in causes if accessible(cause, 'label')), None)
    assert cause, causes
    print(f'ok - Ajustar volume could not adjust the fake microphone: {cause}', flush=True)
    captures.append(shot('calibration-failed'))
    (work / 'heard').touch()
    press('Tentar de novo', 'button')
    wait_for(lambda: accessible('1 de 8 segundos', 'label'), 'the seconds counted')
    captures.append(shot('calibration-listening'))
    press('Cancelar', 'button')
    wait_for(lambda: accessible('Fale normalmente', 'label') is None, 'the cancelled pass closed')
    press('Ajustar o volume de Microfone interno', 'button')
    press('Começar', 'button')
    wait_for(lambda: accessible('Seu microfone está ajustado', 'label'), 'the microphone adjusted', seconds=40)
    captures.append(shot('calibration-adjusted'))
    press('Concluir', 'button')
    wait_for(lambda: accessible('Ajustado para sua voz', 'label'), 'the ⌄ reading the pass')
    return captures


def follow_my_voice(gui, work):
    """Seguir minha voz in the internal microphone's ⌄, usable once a pass
    adjusted it: on, it keeps a range 20 % around the volume in use (oracle:
    the microphone app's settings file), and the strip reads Automático with
    it; Aplicar limites de volume keeps the limits typed; off drops the
    range and the strip shows its volume again. Returns the captures."""
    settings = work / 'config/biglinux-microphone/settings.json'

    def kept():
        entry = json.loads(settings.read_text())['mic_calibration']['devices'].get(SOURCE, {})
        return entry.get('min_volume'), entry.get('max_volume')

    def near(found, low, high):
        return None not in found and abs(found[0] - low) < 1e-6 and abs(found[1] - high) < 1e-6

    wait_for(lambda: sensitive('Seguir minha voz', 'switch'), 'Seguir minha voz usable')
    press('Seguir minha voz', 'switch')
    wait_for(lambda: near(kept(), .8, 1.2), 'the range around 100 % kept')
    scroll_to(wait_for(lambda: accessible('Automático, 80–120%', 'label', showing=False),
                       'the strip following the voice'))
    assert accessible('Segue sua voz entre 80% e 120%', 'label'), 'the ⌄ saying the range'
    captures = [gui.shot('follow-my-voice')]
    highest = wait_for(lambda: accessible('Volume máximo (%)', 'spin button'), 'the highest volume')
    highest.get_value_iface().set_current_value(150)
    press('Aplicar limites de volume', 'button')
    wait_for(lambda: near(kept(), .8, 1.5), 'the limits applied')
    wait_for(lambda: accessible('Automático, 80–150%', 'label'), 'the strip with the new limits')
    press('Seguir minha voz', 'switch')
    wait_for(lambda: kept() == (None, None), 'the range dropped')
    wait_for(lambda: accessible('Automático, 80–150%', 'label') is None, 'the strip with its volume again')
    press('Mais ajustes de Microfone interno', 'toggle button')
    return captures


def listen_back(gui):
    """Ouvir o microfone in the internal microphone's ⌄ on Microfones: on, the microphone
    app's listen-back delays the microphone into the speakers (oracle: the
    links pw-dump shows); off, its nodes go. On again, the microphone going
    away takes them with it. Returns the captures."""
    session = gui.session
    every = {'biglinux-mic-monitor-capture', 'biglinux-mic-monitor', 'biglinux-mic-monitor-reader'}

    def graph():
        dump = json.loads(gui.run(['pw-dump']))
        names = {o['id']: o['info']['props'].get('node.name') for o in dump
                 if o.get('type') == 'PipeWire:Interface:Node' and o.get('info')}
        links = {(names.get(o['info']['output-node-id']), names.get(o['info']['input-node-id'])) for o in dump
                 if o.get('type') == 'PipeWire:Interface:Link' and o.get('info')}
        return set(names.values()) & every, links

    gui.view('microphones-view')
    if not pressed('Mais ajustes de Microfone interno', 'toggle button'):
        press('Mais ajustes de Microfone interno', 'toggle button')
    scroll_to(wait_for(lambda: accessible('Ouvir Microfone interno', 'switch', showing=False), 'Ouvir o microfone'))
    press('Ouvir Microfone interno', 'switch')
    wait_for(lambda: graph()[0] == every, 'the listen-back nodes')
    # While the echo canceller holds the microphone, its recorders record
    # the canceller's source.
    heard = (SOURCE, 'echo-cancel-source')

    def delayed():
        links = graph()[1]
        return (any((source, 'biglinux-mic-monitor-capture') in links for source in heard)
                and any((source, 'biglinux-mic-monitor-reader') in links for source in heard)
                and ('biglinux-mic-monitor', SINK) in links)
    try:
        wait_for(delayed, 'the microphone delayed into the speakers')
    except AssertionError:
        print('listen-back links:', sorted(link for link in graph()[1] if 'monitor' in str(link)), flush=True)
        raise
    captures = [gui.shot('listen-back')]
    press('Ouvir Microfone interno', 'switch')
    wait_for(lambda: not graph()[0], 'the listen-back gone when turned off')
    press('Ouvir Microfone interno', 'switch')
    wait_for(lambda: graph()[0] == every, 'the listen-back again')
    card = next(child for child in session.children if child.args[1:] == ['internal'] and child.poll() is None)
    card.terminate()
    card.wait(timeout=5)
    wait_for(lambda: not graph()[0], 'the listen-back gone with the microphone')
    session.start([card.args[0], 'internal'], 'card-internal')
    wait_for(lambda: gui.run(['pactl', 'set-default-source', SOURCE]) == '', 'the microphone back')
    wait_for(lambda: accessible('Volume de Microfone interno', 'slider'), 'its strip back')
    assert not graph()[0], 'the listen-back stays off'
    return captures


def open_on_input(gui):
    """`bigsound-app --input`, which the microphone applet's "Abrir
    configurações…" runs, turns the window already open to Falar."""
    gui.view('listen-view')
    wait_for(lambda: accessible('Remover eco', 'switch') is None, 'Falar out of sight')
    gui.run([str(gui.session.target / 'bigsound-app'), '--input'])
    wait_for(lambda: accessible('Remover eco', 'switch'), 'Falar from --input')
    print('ok - bigsound-app --input turns the open window to Falar', flush=True)


def listening_back(run):
    """Whether the microphone app's listen-back plays a microphone (oracle:
    pw-dump's nodes)."""
    dump = json.loads(run(['pw-dump']))
    return any(o.get('type') == 'PipeWire:Interface:Node' and o.get('info')
               and o['info']['props'].get('node.name') == 'biglinux-mic-monitor' for o in dump)


def start_test_microphone(gui):
    """A source playing a tone, as a microphone a program records: returns
    the recorder."""
    run = gui.run
    # A device id is what makes a source a microphone a recorder records
    # from; no card has this one, so BigSound's script leaves the source be.
    props = {'factory.name': 'audiotestsrc', 'node.name': TONE, 'node.description': 'Microfone de teste',
             'media.class': 'Audio/Source', 'node.driver': True, 'audio.position': '[ MONO ]', 'device.id': 9999}
    text = ' '.join(f'{key} = {json.dumps(value)}' for key, value in props.items())
    run(['pw-cli', 'create-node', 'adapter', '{ ' + text + ' object.linger = true }'])
    wait_for(lambda: TONE in run(['pactl', 'list', 'short', 'sources']), 'the tone source')
    # WirePlumber restores the volume an earlier source of this name had.
    run(['pactl', 'set-source-volume', TONE, '100%'])
    return gui.session.start(['pw-cat', '--record', '--raw', '--target', TONE,
                              '-P', '{ application.name = "Gravador de teste" }', '/dev/null'], 'tone-recorder')


def stop_test_microphone(gui, recorder):
    """The recorder of the test microphone stopped, and the source gone."""
    run = gui.run
    recorder.terminate()
    recorder.wait(timeout=5)
    node = next(o['id'] for o in json.loads(run(['pw-dump'])) if o.get('type') == 'PipeWire:Interface:Node'
                and (o.get('info') or {}).get('props', {}).get('node.name') == TONE)
    run(['pw-cli', 'destroy', str(node)])
    wait_for(lambda: TONE not in run(['pactl', 'list', 'short', 'sources']), 'the tone source gone')


def speak_view(gui, row=None):
    """Falar, or its subpage behind the row `row`."""
    gui.view('input-view')
    if row:
        open_row(row)


def speak_tab_order():
    """From Trocar, Tab reaches every control of Falar in the order they
    show, Mais opções last."""
    with eis_input().Keyboard() as keys:
        press('Trocar o microfone', 'toggle button')
        wait_for(lambda: accessible('Falar por', 'label'), 'the list of microphones')
        keys.press('Escape')
        wait_for(lambda: accessible('Falar por', 'label') is None, 'the list closed')
        reached = [name for _, name in focused_controls(keys, 13)]
    print(f'ok - Tab reached on Falar: {reached}', flush=True)
    order = ['Mostrar os detalhes do analisador: dB, régua e frequências', 'Silenciar Microfone interno',
             'Volume de Microfone interno', 'Ajustar volume para minha voz', 'Ouvir Microfone interno',
             'Tirar ruído de fundo', 'O que é Leve, Alta qualidade e Só a minha voz', 'Intensidade do filtro de ruído',
             'Remover eco', 'Som da voz', 'Mais opções']
    assert [name for name in reached if name in order] == order, reached
    assert any(name in ('Leve', 'Alta qualidade') for name in reached), reached


def speak_page(gui, work):
    """Falar, which holds what Entrada held. Its first card names the
    microphone in use (oracle: pactl's default source); Trocar changes it
    and leads to Microfones; the meter reads a recorded tone at 50 %
    (PipeWire's cubic volume, −18 dBFS: Bom nível) and Detalhes opens the
    analyzer. The cleaning card's noise switch, Leve and Alta qualidade,
    intensity and Remover eco reach the microphone app (oracle: its
    settings.json, its `show` and the shared capture entry of
    bigsound-devices, read as in microphone_chain); Ajustar volume para
    minha voz opens the calibration and Ouvir como estou soando plays the
    microphone back. Som da voz sets the equalizer as the microphone app
    does, and Mais opções reaches the compressor and the filters' master
    switch. Every control is named and Tab reaches each. Returns the
    captures."""
    session, run, view, shot = gui.session, gui.run, gui.view, gui.shot
    settings = work / 'config/biglinux-microphone/settings.json'
    microphone_app = str(session.target / 'biglinux-microphone-cli')
    # The owner's words for what processing.lua tells of the canceller.
    outcomes = {(True, 'on'): 'Funcionando agora',
                (True, 'speakers'): 'Funcionando: o microfone pode ouvir os alto-falantes',
                (False, 'off'): 'Parado', (False, 'headphones'): 'Desligado com fones',
                (False, 'no-microphone'): 'Parado: nenhum microfone em uso',
                (False, 'fault'): 'Falhou: tente de novo em Ouvir',
                (False, 'failed'): 'Não conseguiu iniciar'}

    def saved(*path):
        value = json.loads(settings.read_text()) if settings.exists() else {}
        for key in path:
            value = value.get(key, {})
        return value

    def every():
        value = session.metadata('bigsound-devices').get('capture')
        return json.loads(value) if isinstance(value, str) else value

    def model():
        return json.loads(run([microphone_app, 'show']))['chain']['model']

    def echo_said():
        return accessible('Remover eco', 'switch').get_description()

    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'microphone', '1')
    wait_for(lambda: any(key.startswith(SOURCE) for key in session.metadata().get('capturing') or {}),
             'the microphone told')
    view('input-view')
    assert run(['pactl', 'get-default-source']) == SOURCE
    wait_for(lambda: accessible('Falar', 'list item').get_description().startswith('Mic. interno · '),
             'the Falar row names the microphone in use')
    for name in ('Microfone interno', 'Você fala por este microfone · Realtek ALC257'):
        assert accessible(name, 'label'), name
    meter = accessible('Nível do som de Microfone interno', 'level bar')
    assert meter.get_description() == 'Microfone sem uso agora', meter.get_description()
    assert accessible('Analisador do som do microfone', 'image') is None, 'Detalhes starts closed'
    wait_for(lambda: accessible('Natural: sua voz como ela é', 'label'), 'Som da voz says the sound')
    captures = [shot('speak')]
    speak_tab_order()
    press('O que é Leve, Alta qualidade e Só a minha voz', 'toggle button')
    wait_for(lambda: accessible('Qual escolher?', 'label'), 'the ? in plain words')
    assert accessible('Detalhes técnicos', 'label', showing=False) is None, 'the models named in their own line'
    captures.append(shot('speak-help'))
    with eis_input().Keyboard() as keys:
        keys.press('Escape')
    wait_for(lambda: accessible('Qual escolher?', 'label') is None, 'the ? closed')

    # Trocar: the microphones, the way to Microfones, and a change pactl sees.
    recorder = start_test_microphone(gui)
    run(['pactl', 'set-source-volume', TONE, '50%'])
    press('Trocar o microfone', 'toggle button')
    wait_for(lambda: accessible('Microfone de teste', 'radio menu item'), 'the test microphone offered')
    assert accessible('Usar vários microfones juntos…', 'button'), 'the way to several microphones'
    captures.append(shot('speak-change'))
    press('Microfone de teste', 'radio menu item')
    wait_for(lambda: run(['pactl', 'get-default-source']) == TONE, 'Trocar made the test microphone the one in use')
    wait_for(lambda: accessible('Nível do som de Microfone de teste', 'level bar').get_description() == 'Bom nível',
             'the recorded tone metered')
    press('Mostrar os detalhes do analisador: dB, régua e frequências', 'toggle button')
    wait_for(lambda: accessible('Analisador do som do microfone', 'image'), 'Detalhes opens the analyzer')
    captures.append(shot('speak-details'))
    press('Esconder os detalhes do analisador', 'toggle button')
    wait_for(lambda: accessible('Analisador do som do microfone', 'image') is None, 'Detalhes closes it')
    press('Trocar o microfone', 'toggle button')
    press('Usar vários microfones juntos…', 'button')
    wait_for(lambda: accessible('Usar Microfone de teste', 'radio button')
             and accessible('Usar Microfone interno', 'radio button'), 'Microfones with every microphone')
    view('input-view')
    press('Trocar o microfone', 'toggle button')
    press('Microfone interno', 'radio menu item')
    wait_for(lambda: run(['pactl', 'get-default-source']) == SOURCE, 'the internal microphone again')
    stop_test_microphone(gui, recorder)

    # The cleaning card.
    press('Tirar ruído de fundo', 'switch')
    wait_for(lambda: saved('noise_reduction', 'enabled') is False, 'the noise filter off in the settings')
    wait_for(lambda: not sensitive('Intensidade do filtro de ruído', 'slider'), 'the intensity waits for the filter')
    press('Tirar ruído de fundo', 'switch')
    wait_for(lambda: saved('noise_reduction', 'enabled') is True, 'the noise filter on again')
    press('Alta qualidade', 'radio button')
    wait_for(lambda: model() == 'dpdfnet', 'Alta qualidade is DPDFNet')
    press('Leve', 'radio button')
    wait_for(lambda: model() == 'dfn3', 'Leve is DFN3')
    slider = wait_for(lambda: sensitive('Intensidade do filtro de ruído', 'slider')
                      and accessible('Intensidade do filtro de ruído', 'slider'), 'the intensity')
    for percent in (80, 60):
        slider.get_value_iface().set_current_value(percent)
    # 60 % of DFN3's 30 dB is 10 log2(1 / (1 - 0.6 (1 - 2^-3))) = 10.7 dB.
    wait_for(lambda: abs(every()['params']['voice:Attenuation Limit (dB)'] - 10.7) < .1, 'the drag in the shared entry')
    wait_for(lambda: abs(saved('noise_reduction', 'strength') - .6) < 1e-6, 'the drag in the settings once it rests')
    slider.get_value_iface().set_current_value(100)
    wait_for(lambda: saved('noise_reduction', 'strength') == 1, 'full strength again')
    press('Remover eco', 'switch')
    wait_for(lambda: saved('echo_cancel', 'mode') == 'off', 'echo removal off in the settings')
    wait_for(lambda: echo_said() == 'Desligado', 'Remover eco says it is off')
    press('Remover eco', 'switch')
    wait_for(lambda: saved('echo_cancel', 'mode') == 'auto', 'echo removal automatic in the settings')
    # Automatic never tells `off` while the filters are on: it judges the output.
    wait_for(lambda: (session.metadata().get('canceller') or {}).get('reason') not in (None, 'off'),
             'the canceller judged for automatic')

    def canceller_said():
        told = session.metadata().get('canceller') or {}
        return echo_said() == outcomes[(told.get('loaded'), told.get('reason'))]
    wait_for(canceller_said, 'Remover eco reading what the canceller does')

    # The first card's actions.
    press('Ajustar volume para minha voz', 'button')
    wait_for(lambda: accessible('Ajuste o volume para sua voz', 'label'), 'Ajustar volume from Falar')
    with eis_input().Keyboard() as keys:
        keys.press('Escape')
    wait_for(lambda: accessible('Ajuste o volume para sua voz', 'label') is None, 'the dialog closed')
    press('Ouvir Microfone interno', 'toggle button')
    wait_for(lambda: listening_back(run), 'the listen-back running from Falar')
    press('Ouvir Microfone interno', 'toggle button')
    wait_for(lambda: not listening_back(run), 'the listen-back stopped')

    # Som da voz.
    open_row('Som da voz')
    wait_for(lambda: accessible('Sua voz como ela é', 'label'), 'Som da voz')
    press('Podcast', 'radio button')
    wait_for(lambda: (saved('equalizer', 'preset'), saved('equalizer', 'enabled')) == ('podcast', True),
             'Podcast in the settings')
    # The engine's podcast curve gives the 2 kHz band 10 dB.
    wait_for(lambda: every()['params']['eq7:Gain'] == 10, 'the podcast curve in the shared entry')
    press('Personalizado', 'radio button')
    wait_for(lambda: accessible('Equalizador, 1 kHz', 'slider'), 'the bands in Personalizado')
    captures.append(shot('speak-voice-sound'))
    press('Natural', 'radio button')
    wait_for(lambda: (saved('equalizer', 'preset'), saved('equalizer', 'enabled')) == ('flat', False),
             'Natural in the settings')

    # Mais opções.
    speak_view(gui, 'Mais opções')
    press('Igualar voz alta e baixa', 'switch')
    wait_for(lambda: saved('compressor', 'enabled') is True, 'the compressor on in the settings')
    wait_for(lambda: every()['params']['bigloud:amount'] > 0, 'the compressor in the shared entry')
    press('Igualar voz alta e baixa', 'switch')
    wait_for(lambda: saved('compressor', 'enabled') is False, 'the compressor off again')
    assert accessible('Quando remover o eco', 'combo box'), 'when to remove the echo'
    captures.append(shot('speak-more'))
    scroll_to(wait_for(lambda: accessible('Filtros dos microfones', 'switch', showing=False), 'the master switch'))
    press('Filtros dos microfones', 'switch')
    wait_for(lambda: saved('mic_bypass') is True, 'every microphone unfiltered in the settings')
    wait_for(lambda: every()['graph'] == 'original', 'no filter in the shared entry')
    press('Filtros dos microfones', 'switch')
    wait_for(lambda: saved('mic_bypass') is False, 'the filters on again')
    open_row('Microfones')
    wait_for(lambda: accessible('Usar Microfone interno', 'radio button'), 'Microfones from Mais opções')
    session.run('pw-metadata', '-n', 'bigsound-devices', '-d', '0', 'microphone')
    wait_for(lambda: 'capturing' not in session.metadata(), 'the microphone switch off')
    return captures


def recording_runs():
    """Whether a `voice-print record` runs, by the command lines in /proc."""
    for entry in Path('/proc').iterdir():
        try:
            argv = (entry / 'cmdline').read_bytes().split(b'\0')
        except OSError:
            continue
        if b'voice-print' in argv and b'record' in argv:
            return True
    return False


def falar_again(gui):
    """Falar shown anew, which asks again whether VoxLock can be chosen."""
    gui.view('home-view')
    speak_view(gui)


def only_my_voice(gui, work):
    """Só a minha voz, the third noise choice on Falar, with VoxLock's words
    from the stand-in (see VOXLOCK_STAND_IN). Not installed and not real
    time leave it insensitive with the reason. Chosen without a voice, it
    opens Gravar a sua voz: Fale um pouco mais alto while too quiet, Ouvindo
    sua voz… after, and Cancelar ends the command (oracle: its own record of
    the end, and /proc) and closes the dialog. Again, it records the voice;
    Usar asks the command line for `set model voxlock` (oracle: the
    stand-in's record of it), and Falar shows what VoxLock keeps without
    Intensidade. A voice too short fails with Tentar de novo. A `fallback`
    in the microphone's capture entry, which processing.lua passes on, says
    the microphone uses Leve and offers Gravar a sua voz. Apagar minha voz
    asks first: Cancelar keeps the voice, Apagar forgets it and Leve is
    chosen again (oracle: the microphone app's `show`). Returns the
    captures."""
    session, run, shot = gui.session, gui.run, gui.shot
    standing_file, chosen = work / 'voice-print.json', work / 'voxlock-chosen'
    microphone_app = str(session.target / 'biglinux-microphone-cli')

    def standing(**changes):
        standing_file.write_text(json.dumps({**VOICE_PRINT, **changes}), encoding='utf-8')

    def flag(name, on):
        path = work / name
        if on:
            path.touch()
        else:
            path.unlink(missing_ok=True)

    def ended():
        path = work / 'record-ended'
        return path.read_text(encoding='utf-8') if path.exists() else None

    def offered():
        return sensitive('Só a minha voz', 'radio button')

    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'microphone', '1')
    key = wait_for(lambda: next(k for k in session.metadata().get('capturing') or {} if k.startswith(SOURCE)),
                   'the microphone told')
    speak_view(gui)
    wait_for(offered, 'Só a minha voz offered')
    assert accessible('Só a minha voz', 'radio button').get_description() != '', 'its tooltip read as its description'

    unavailable = [({'installed': False, 'realtime': None}, 'Não instalado', 'speak-voice-missing'),
                   ({'realtime': False}, 'Este computador não consegue usar isto sem atrasar o som',
                    'speak-voice-slow')]
    gui.view('microphones-view')
    if not pressed('Mais ajustes de Microfone interno', 'toggle button'):
        press('Mais ajustes de Microfone interno', 'toggle button')
    scroll_to(wait_for(lambda: accessible('Qualidade', 'label', showing=False), 'the quality of the ⌄'))
    assert {node.get_name() for node in accessibles(None, 'radio button')} >= {'Leve', 'Alta qualidade',
                                                                                'Só a minha voz'}
    captures = [shot('microphone-quality')]
    press('Mais ajustes de Microfone interno', 'toggle button')
    speak_view(gui)
    for changes, reason, name in unavailable:
        standing(**changes)
        falar_again(gui)
        said = f'Só a minha voz: {reason}.'
        wait_for(lambda said=said: accessible(said, 'label'), f'the reason: {reason}')
        assert not offered(), f'Só a minha voz insensitive: {reason}'
        captures.append(shot(name))
    standing()
    falar_again(gui)
    wait_for(offered, 'Só a minha voz offered again')

    # Recording, too quiet, then hearing a voice, cancelled.
    flag('quiet', True)
    flag('hold', True)
    press('Só a minha voz', 'radio button')
    wait_for(lambda: accessible('Fale um pouco mais alto', 'status bar'), 'too quiet said')
    assert accessible('Voz gravada', 'progress bar'), 'the voice held as a progress bar'
    captures.append(shot('voice-record-quiet'))
    flag('quiet', False)
    wait_for(lambda: accessible('Ouvindo sua voz…', 'status bar'), 'the voice heard')
    wait_for(lambda: accessible('Voz gravada', 'progress bar').get_value_iface().get_current_value() > .5,
             'the voice held filling the bar')
    captures.append(shot('voice-record-listening'))
    press('Cancelar', 'button')
    wait_for(lambda: accessible('Gravar a sua voz', 'label') is None, 'the cancelled recording closed')
    wait_for(lambda: ended() == 'cancelled' and not recording_runs(), 'the command cancelled and gone')
    assert not chosen.exists() and not json.loads(standing_file.read_text())['voice']
    assert accessible('Leve', 'radio button').get_state_set().contains(Atspi.StateType.CHECKED), 'Leve kept'

    # Recorded, then used.
    flag('hold', False)
    press('Só a minha voz', 'radio button')
    wait_for(lambda: accessible('Sua voz foi gravada', 'label'), 'the voice recorded')
    # A dialog animates to the height of its new page.
    time.sleep(1)
    captures.append(shot('voice-recorded'))
    press('Usar Só a minha voz', 'button')
    wait_for(lambda: chosen.exists(), 'Usar asked for VoxLock')
    keeps = 'Mantém só a sua voz: outras vozes perto de você e a TV são removidas.'
    wait_for(lambda: accessible(keeps, 'label'), 'what VoxLock keeps said')
    assert accessible('Intensidade do filtro de ruído', 'slider') is None, 'no intensity for VoxLock'
    wait_for(lambda: accessible('Só a minha voz', 'radio button').get_state_set().contains(Atspi.StateType.CHECKED),
             'Só a minha voz chosen')
    captures.append(shot('speak-voice-on'))

    # Too short, then again.
    flag('short', True)
    press('Gravar a sua voz de novo', 'button')
    wait_for(lambda: accessible('Sua voz não foi gravada', 'label'), 'the voice too short')
    assert ended() == 'voice-too-short'
    time.sleep(1)
    captures.append(shot('voice-record-short'))
    flag('short', False)
    press('Tentar de novo', 'button')
    wait_for(lambda: accessible('Sua voz foi gravada', 'label'), 'recorded on trying again')
    with eis_input().Keyboard() as keys:
        keys.press('Escape')
    wait_for(lambda: accessible('Sua voz foi gravada', 'label') is None, 'the dialog closed')

    # Leve in place of VoxLock, as the engine says it.
    def entry():
        value = session.metadata('bigsound-devices').get('capture')
        return json.loads(value) if isinstance(value, str) else value

    def told():
        return (session.metadata().get('capturing') or {}).get(key, {}).get('fallback')

    rendered = wait_for(entry, 'the shared capture entry')
    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'capture',
                json.dumps({**rendered, 'fallback': 'voxlock-voice-missing'}))
    wait_for(lambda: told() == 'voxlock-voice-missing', 'processing.lua passing the fallback on')
    said = 'O microfone está usando Leve: não há voz gravada para Só a minha voz.'
    wait_for(lambda: accessible(said, 'label'), 'the fallback said')
    assert accessible('Gravar a sua voz', 'button'), 'the action that fixes it'
    assert accessible(keeps, 'label') is None, 'no claim that VoxLock runs'
    captures.append(shot('speak-voice-fallback'))
    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'capture', json.dumps(rendered))
    wait_for(lambda: told() is None and accessible(keeps, 'label'), 'the fallback gone')

    # Apagar minha voz, cancelled, then confirmed.
    press('Apagar a gravação da sua voz', 'button')
    wait_for(lambda: accessible('Apagar a sua voz?', 'label'), 'the confirmation')
    captures.append(shot('voice-delete'))
    answer_alert('Apagar a sua voz?', 'Cancelar')
    wait_for(lambda: accessible('Apagar a sua voz?', 'label') is None, 'the confirmation closed')
    assert chosen.exists() and json.loads(standing_file.read_text())['voice'], 'Cancelar keeps the voice'
    press('Apagar a gravação da sua voz', 'button')
    answer_alert('Apagar a sua voz?', 'Apagar')
    wait_for(lambda: not chosen.exists() and not json.loads(standing_file.read_text())['voice'], 'the voice forgotten')
    wait_for(lambda: accessible('Leve', 'radio button').get_state_set().contains(Atspi.StateType.CHECKED),
             'Leve chosen again')
    assert json.loads(run([microphone_app, 'show']))['chain']['model'] == 'dfn3'
    wait_for(lambda: accessible('Intensidade do filtro de ruído', 'slider'), 'the intensity back')
    session.run('pw-metadata', '-n', 'bigsound-devices', '-d', '0', 'microphone')
    print('ok - Só a minha voz: unavailable, recorded, cancelled, used, too short, fallback and deleted', flush=True)
    return captures


def voice_gate(gui, work):
    """Silenciar quando não falo in Falar's Mais opções: the switch reaches
    the model's voice gate in the settings and Detecção de voz, offered only
    while the gate is on, its sensitivity, by drag in the shared capture
    entry first (oracle: the file and the entry); both wait while Tirar
    ruído de fundo is off. Returns the captures."""
    session = gui.session
    settings = work / 'config/biglinux-microphone/settings.json'
    sensitivity = 'voice:Voice sensitivity (1 sensitive, 3 normal, 5 strict)'

    def saved(key):
        nr = json.loads(settings.read_text()).get('noise_reduction', {}) if settings.exists() else {}
        return nr.get(key)

    def every():
        value = session.metadata('bigsound-devices').get('capture')
        return json.loads(value) if isinstance(value, str) else value

    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'microphone', '1')
    speak_view(gui, 'Mais opções')
    scroll_to(wait_for(lambda: accessible('Silenciar quando não falo', 'switch', showing=False), 'the voice gate'))
    press('Silenciar quando não falo', 'switch')
    wait_for(lambda: saved('voice_gate') is False, 'the voice gate off in the settings')
    wait_for(lambda: not sensitive('Detecção de voz', 'slider'), 'voice detection waits for the gate')
    press('Silenciar quando não falo', 'switch')
    wait_for(lambda: saved('voice_gate') is True, 'the voice gate on again')
    slider = wait_for(lambda: sensitive('Detecção de voz', 'slider') and accessible('Detecção de voz', 'slider'),
                      'voice detection offered')
    for level in (4, 5):
        slider.get_value_iface().set_current_value(level)
    wait_for(lambda: every()['params'][sensitivity] == 5, 'the drag in the shared entry')
    wait_for(lambda: saved('voice_sensitivity') == 5, 'the sensitivity in the settings once it rests')
    wait_for(lambda: accessible('Muito rigorosa', 'label'), 'the strictest named')
    captures = [gui.shot('voice-gate')]
    slider.get_value_iface().set_current_value(3)
    wait_for(lambda: saved('voice_sensitivity') == 3, 'normal again')
    speak_view(gui)
    press('Tirar ruído de fundo', 'switch')
    open_row('Mais opções')
    wait_for(lambda: not sensitive('Silenciar quando não falo', 'switch'), 'the gate waits for the noise filter')
    speak_view(gui)
    press('Tirar ruído de fundo', 'switch')
    open_row('Mais opções')
    wait_for(lambda: sensitive('Silenciar quando não falo', 'switch'), 'the gate offered again')
    session.run('pw-metadata', '-n', 'bigsound-devices', '-d', '0', 'microphone')
    print('ok - Silenciar quando não falo and Detecção de voz reach the settings and the shared entry', flush=True)
    return captures


def dfn3_tunings(gui, work):
    """A DFN3 tuning set on the command line shows its note in Falar's Mais
    opções; Voltar ao padrão there puts every tuning back to the settings'
    defaults (oracle: the file) and the note goes."""
    settings = work / 'config/biglinux-microphone/settings.json'
    note = 'Valores definidos pela linha de comando substituem os recomendados para o DFN3.'

    def tunings():
        nr = json.loads(settings.read_text()).get('noise_reduction', {})
        return nr.get('min_snr_override_db'), nr.get('post_filter_beta'), nr.get('startup_mute_ms')

    gui.run([str(gui.session.target / 'biglinux-microphone-cli'), 'set', 'dfn-post-filter', '0.02',
             'dfn-startup-mute', '0'])
    speak_view(gui, 'Mais opções')
    scroll_to(wait_for(lambda: accessible(note, 'label', showing=False), 'the note of the tunings'))
    captures = [gui.shot('dfn3-tunings')]
    press('Voltar ao padrão', 'button')
    wait_for(lambda: tunings() == (None, 0, 1000), 'the recommended tunings in the settings')
    wait_for(lambda: accessible(note, 'label', showing=False) is None, 'the note gone')
    print('ok - Voltar ao padrão puts the DFN3 tunings back', flush=True)
    return captures


def level_words(gui):
    """A microphone's strip says what its level means while a program
    records it: a full-scale tone is near the limit, at 50 % (PipeWire's
    cubic volume, 0.125, −18 dBFS) a good level, at 20 % (−42 dBFS) sound
    detected; muted, or once nothing records it, it says nothing. Oracle: the
    thresholds of the microphone app's meter. Returns the captures."""
    run = gui.run
    words = ('Sem som', 'Som detectado: fale normalmente', 'Bom nível',
             'Perto do limite: diminua o volume do microfone')

    def said():
        return next((word for word in words if accessible(word, 'label')), None)

    recorder = start_test_microphone(gui)
    gui.view('microphones-view')
    scroll_to(wait_for(lambda: accessible('Volume de Microfone de teste', 'slider', showing=False), 'its strip'))
    wait_for(lambda: said() == words[3], 'a full-scale tone near the limit')
    run(['pactl', 'set-source-volume', TONE, '50%'])
    wait_for(lambda: said() == words[2], 'a good level at 50 %')
    captures = [gui.shot('level-words')]
    run(['pactl', 'set-source-volume', TONE, '20%'])
    wait_for(lambda: said() == words[1], 'sound detected at 20 %')
    run(['pactl', 'set-source-mute', TONE, '1'])
    wait_for(lambda: said() is None, 'no words while muted')
    run(['pactl', 'set-source-mute', TONE, '0'])
    wait_for(lambda: said() == words[1], 'the words back unmuted')
    recorder.terminate()
    recorder.wait(timeout=5)
    wait_for(lambda: said() is None, 'no words once nothing records')
    stop_test_microphone(gui, recorder)
    print('ok - a microphone strip words its level as the microphone app did', flush=True)
    return captures


def device_format(run, view):
    """Mais ajustes of the speakers, which the programs play on, reads the
    format the private session runs them at, as pw-dump has it."""
    def shown():
        node = next(o for o in json.loads(run(['pw-dump'])) if o['type'].endswith('Node')
                    and o['info']['props'].get('node.name') == SINK)
        found = (node['info']['params'].get('Format') or [None])[0]
        if not found:
            return 'nenhum, nada tocando'
        channels = found['channels']
        parts = [f"{channels} {'canal' if channels == 1 else 'canais'}"]
        if found.get('rate'):
            parts.append(f"{found['rate'] / 1000:.3f}".rstrip('0').rstrip('.').replace('.', ',') + ' kHz')
        return ', '.join([*parts, found['format']])

    def matched():
        text = shown()
        return text if accessible(f'Formato em uso em Alto-falantes: {text}', 'label') else None

    view('output-view')
    press('Mais ajustes de Alto-falantes', 'toggle button')
    expected = wait_for(matched, "the speakers' format")
    assert expected != 'nenhum, nada tocando', 'the speakers play, so they run at a format'
    press('Mais ajustes de Alto-falantes', 'toggle button')


def headphone_correction(gui, work):
    """Corrigir meu fone in Mais ajustes of the speakers, the output in use:
    a correction imported for them shows what it applies, its switch keeps
    it without playing it, and its button removes it, each in the files."""
    def kept():
        files = json.loads((work / 'config/bigsound/device-controls.json').read_text())
        entry = next((d for d in files['devices'] if d['device'].startswith(SINK)), {})
        return entry.get('corrections', {}).get('headphone')

    gui.view('output-view')
    press('Mais ajustes de Alto-falantes', 'toggle button')
    invitation = 'Importe o arquivo ParametricEQ.txt que o autoeq.app gera para o modelo do seu fone'
    wait_for(lambda: accessible('Corrigir meu fone', 'label') and accessible(invitation, 'label'),
             'Corrigir meu fone in Mais ajustes')
    assert accessible('Importar uma correção de fone para Alto-falantes', 'button')
    apo = work / 'Test Phones ParametricEQ.txt'
    apo.write_text('Preamp: -6 dB\nFilter 1: ON LSC Fc 105 Hz Gain 6 dB Q 0.7\n'
                   'Filter 2: ON PK Fc 1000 Hz Gain -3 dB Q 1.41\n')
    gui.cli('headphone-correction', 'import', str(apo))
    wait_for(lambda: accessible('Correção para Test Phones aplicada · 2 filtros', 'label'), 'the correction shown')
    captures = [gui.shot('output-headphone-correction')]
    press('Tocar a correção de fone em Alto-falantes', 'switch')
    wait_for(lambda: (kept() or {}).get('off') is True
             and accessible('Correção para Test Phones guardada, desligada', 'label'), 'the correction turned off')
    press('Remover a correção de fone de Alto-falantes', 'button')
    wait_for(lambda: kept() is None and accessible(invitation, 'label'), 'the correction removed')
    press('Mais ajustes de Alto-falantes', 'toggle button')
    return captures


def hearing_test(gui, work):
    """Ajustar à minha audição on the speakers, the output in use: each tone
    plays on one channel, quiet first, through a neutral chain; the twelve
    thresholds become the output's hearing correction, in the files and in
    its graph. A change of the volume stops a test and plays the output as
    its files hold it again."""
    session = gui.session

    def entry():
        devices = session.metadata('bigsound-devices')
        key = next(k for k in devices if k.startswith('device.' + SINK))
        return told(session, 'bigsound-devices', key)

    def kept():
        files = json.loads((work / 'config/bigsound/device-controls.json').read_text())
        found = next((d for d in files['devices'] if d['device'].startswith(SINK)), {})
        return found.get('corrections', {}).get('hearing')

    def tone_on(channel):
        found = json.loads(gui.run(['pw-dump']))
        names = {o['id']: o['info']['props'].get('node.name') for o in found if o['type'].endswith('Node')}
        channels = {o['id']: o['info']['props'].get('audio.channel') for o in found if o['type'].endswith('Port')}
        return any(o['type'].endswith('Link') and names.get(o['info']['output-node-id']) == 'bigsound.test-tone'
                   and names.get(o['info']['input-node-id']) == SINK
                   and channels.get(o['info']['input-port-id']) == channel for o in found)

    played = entry()['params']['hrtf_l:Gain 1']
    gui.view('output-view')
    press('Mais ajustes de Alto-falantes', 'toggle button')
    wait_for(lambda: accessible('Ajustar à minha audição', 'label'), 'Ajustar à minha audição in Mais ajustes')
    press('Testar minha audição com Alto-falantes', 'button')
    wait_for(lambda: accessible('Começar o teste', 'button'), 'the test dialog')
    assert accessible('Isto não é um exame médico: equilibra o que cada ouvido escuta com estes fones '
                      'e não mede a sua audição.', 'label')
    captures = [gui.shot('hearing-test-intro')]
    press('Começar o teste', 'button')
    wait_for(lambda: entry()['params']['hrtf_l:Gain 1'] == 1.0 and entry()['params']['bigloud:amount'] == 0,
             'the neutral chain during the test')
    wait_for(lambda: tone_on('FL'), 'the first tone on the left channel alone')
    assert accessible('Nível do tom: −80,0 dB', 'label'), 'the first tone starts at the quietest'
    press('Mais alto', 'button')
    wait_for(lambda: accessible('Nível do tom: −78,0 dB', 'label'), 'the tone 2 dB louder')
    captures.append(gui.shot('hearing-test-tone'))
    for number in range(2, 13):
        press('Estou ouvindo', 'button')
        wait_for(lambda number=number: accessible(f'Tom {number} de 12', 'label'), f'tone {number}')
    wait_for(lambda: tone_on('FR'), 'the right ear on the right channel')
    press('Estou ouvindo', 'button')
    wait_for(lambda: kept() is not None, 'the thresholds kept')
    assert kept()['left_db'][0] == -78.0, kept()
    wait_for(lambda: entry()['params'].get('correction_l:1 kind') == 1.0
             and entry()['params']['hrtf_l:Gain 1'] == played, 'the correction in the graph, the chain as before')
    # Left -78 dB at 250 Hz, every other tone heard at once at -80: half the
    # 2 dB on the left, nothing on the right.
    wait_for(lambda: accessible('Ajustado à sua audição · até +1,0 dB à esquerda, 0,0 dB à direita', 'label'),
             'the row says what the test found')
    # A volume change stops a test and plays the output as its files hold it.
    press('Testar minha audição com Alto-falantes', 'button')
    wait_for(lambda: accessible('Começar o teste', 'button'), 'the test dialog again')
    press('Começar o teste', 'button')
    wait_for(lambda: entry()['params']['hrtf_l:Gain 1'] == 1.0, 'the neutral chain again')
    gui.run(['pactl', 'set-sink-volume', SINK, '-5%'])
    wait_for(lambda: accessible('O teste de audição parou', 'label'), 'the test stopped by the volume')
    press('Fechar', 'button')
    wait_for(lambda: entry()['params']['hrtf_l:Gain 1'] == played, 'the chain as the files hold it')
    press('Remover o ajuste à audição de Alto-falantes', 'button')
    wait_for(lambda: kept() is None, 'the hearing correction removed')
    press('Mais ajustes de Alto-falantes', 'toggle button')
    return captures


def play_together(gui, work):
    """Tocar em mais de um lugar ao mesmo tempo, at the end of Trocar on
    Ouvir: check boxes with the speakers, the output in use, checked and the
    focus on the first output not in use; Space checks it, and Tocar nos 2
    plays the radio on both (oracle: pw-dump's links). The card then says how many
    places, with a volume for each, and Acertar a sincronia keeps its value
    in the files; Voltar a um lugar só plays on the speakers alone."""
    def kept():
        files = json.loads((work / 'config/bigsound/device-controls.json').read_text())
        return files.get('multi_output', {})

    def checked(name):
        found = accessible(name, 'check box')
        return found is not None and found.get_state_set().contains(Atspi.StateType.CHECKED)

    gui.view('listen-view')
    press('Trocar onde o som toca', 'toggle button')
    press('Tocar em mais de um lugar ao mesmo tempo…', 'button')
    wait_for(lambda: checked('Alto-falantes') and not checked('TV ou monitor') and not checked('Fone Bluetooth')
             and accessible('Escolha 2 ou mais lugares', 'label'), 'check boxes, the speakers checked')
    assert not sensitive('Tocar em 1 lugar', 'button'), 'one place is not several'
    assert not kept().get('outputs'), 'opening the check boxes changes nothing yet'
    captures = [gui.shot('listen-several-choose')]
    name = wait_for(lambda: next((node.get_name() for node in accessibles(None, 'check box')
                                  if node.get_state_set().contains(Atspi.StateType.FOCUSED)), None),
                    'the focus on a check box')
    assert name != 'Alto-falantes', 'the focus on an output not in use'
    with eis_input().Keyboard() as keys:
        keys.press('Space')
    wait_for(lambda: checked(name) and sensitive('Tocar nos 2', 'button'), 'Space checks it')
    press('Tocar nos 2', 'button')
    outputs = wait_for(lambda: len(kept().get('outputs') or []) == 2 and kept()['outputs'], 'two outputs in the files')
    # The TV's name follows its card's profile: the other output is the one
    # pactl lists beside the speakers.
    other = next(output for output in outputs if output != SINK)
    assert SINK in outputs and other in gui.run(['pactl', 'list', 'short', 'sinks']), outputs
    wait_for(lambda: linked_to(gui.run, 'radio', SINK) and linked_to(gui.run, 'radio', other), 'the radio plays on both')
    wait_for(lambda: accessible('Tocando em 2 lugares', 'label')
             and any(node.get_name().endswith(', ao mesmo tempo') for node in accessibles(None, 'label'))
             and accessible(f'Volume de {name}', 'slider') and accessible('Acertar a sincronia', 'slider'),
             'a volume for each place and the sync')
    wait_for(lambda: accessible('Ouvir', 'list item').get_description() == '2 lugares', 'the sidebar says 2 places')
    captures.append(gui.shot('listen-several'))
    accessible('Acertar a sincronia', 'slider').get_value_iface().set_current_value(40)
    wait_for(lambda: kept().get('sync_ms') == 40 and accessible('+40 ms', 'label'), 'the sync kept')
    press('Trocar onde o som toca', 'toggle button')
    press('Voltar a um lugar só', 'button')
    wait_for(lambda: not kept().get('outputs') and accessible('Tocando em 2 lugares', 'label') is None
             and accessible('Tocando em:', 'label'), 'one place again')
    wait_for(lambda: linked_to(gui.run, 'radio', SINK) and not linked_to(gui.run, 'radio', other),
             'the radio on the speakers alone')
    assert kept().get('sync_ms') == 40, 'the sync kept for the next time'
    return captures


def app_connections(gui, app):
    """The app's own connections to the private PipeWire."""
    dump = json.loads(gui.run(['pw-dump']))
    return sum(1 for item in dump if item['type'] == 'PipeWire:Interface:Client'
               and str(item['info']['props'].get('application.process.id')) == str(app.pid))


def report_page(title):
    """Open the report's page `title` from Mais verificações; a row that
    opens a page offers a screen reader no action, so the pointer does."""
    click(wait_for(lambda: accessible(title, 'list item'), title))
    wait_for(lambda: accessible(title, 'label') and accessible('Voltar', 'button'), title)


def stutter_page(gui, app):
    """Quando o som falha: its watch opens a connection of its own while the
    page is shown, Voltar closes it at once, and a full window says what was
    late with the evidence under it."""
    assert app_connections(gui, app) == 1, 'the window alone'
    report_page('Quando o som falha')
    wait_for(lambda: app_connections(gui, app) == 2, 'the watch connecting')
    press('Voltar', 'button')
    # Well inside the five seconds the watch would otherwise run.
    left = time.monotonic()
    wait_for(lambda: app_connections(gui, app) == 1, 'the watch stopping on Voltar')
    assert time.monotonic() - left < 3, 'the watch outlived its page'
    report_page('Quando o som falha')
    wait_for(lambda: accessible('Medir de novo', 'button'), 'a finding', seconds=20)
    assert accessible('O que o teste mediu', 'label'), 'the evidence under the finding'
    assert app_connections(gui, app) == 1, 'the watch closes when its window ends'
    captures = [gui.shot('report-stutter')]
    press('Voltar', 'button')
    return captures


def paths_page(gui):
    """Por onde o som passa: the window's own reading in words, a sink
    with what plays into it and the names the server uses; it opens no
    connection of its own."""
    report_page('Por onde o som passa')
    wait_for(lambda: accessible('O que você ouve', 'label') and accessible('Atualizar', 'button'), 'the paths')
    assert accessible('Os nomes que o servidor de som usa', 'label'), 'the identifiers'
    captures = [gui.shot('report-paths')]
    press('Atualizar', 'button')
    wait_for(lambda: accessible('O que você ouve', 'label'), 'the paths again')
    press('Voltar', 'button')
    return captures


def answer_alert(heading, response):
    """Press `response` in the alert headed `heading`: the report under it
    has a button of the same name."""
    node = wait_for(lambda: accessible(heading, 'label'), heading)
    while node is not None:
        found = next((button for button in accessibles(response, 'button') if is_inside(button, node)), None)
        if found:
            assert found.get_action_iface().do_action(0), response
            return
        node = node.get_parent()
    raise AssertionError(f'no {response} in the alert {heading}')


def is_inside(node, ancestor):
    while node is not None:
        if node == ancestor:
            return True
        node = node.get_parent()
    return False


def rule_offered(gui):
    """A clean watch on a sound chip that powers down offers to keep the
    output in use awake: Experimentar asks first, then writes one rule file,
    Desfazer undoes it, and the summary lists it under Regras que o BigSound
    escreveu with Remover. The private session has no systemd, so each
    restart is said to have failed and the file stays as changed."""
    run = gui.run
    sink = run(['pactl', 'get-default-sink']).strip()
    rule = gui.session.config / 'wireplumber/wireplumber.conf.d' / f'52-bigsound-awake-{sink}.conf'
    restart_failed = 'Não deu para reiniciar o WirePlumber'
    report_page('Quando o som falha')
    wait_for(lambda: accessible('Medir de novo', 'button'), 'a finding', seconds=20)
    if accessible('Nada foi interrompido enquanto observávamos', 'label') is None:
        print('Rule journey not run: this watch did not end on a sleeping sound chip', flush=True)
        press('Voltar', 'button')
        return []
    assert accessible('Manter este dispositivo acordado', 'label'), 'the rule offered'
    press('Experimentar', 'button')
    wait_for(lambda: accessible('Reiniciar o WirePlumber?', 'label'), 'the question first')
    assert not rule.exists(), 'written before the answer'
    captures = [gui.shot('report-rule-ask')]
    press('Escrever e reiniciar', 'button')
    answer_alert(restart_failed, 'Fechar')
    assert f'node.name = "{sink}"' in rule.read_text(encoding='utf-8'), 'the rule for the output in use'
    wait_for(lambda: accessible('Desfazer', 'button'), 'the rule in force')
    captures.append(gui.shot('report-rule-written'))
    press('Voltar', 'button')

    def remove_button():
        return next((node for node in accessibles(None, 'button')
                     if node.get_name().startswith('Remover a regra de ')), None)

    wait_for(lambda: accessible('Regras que o BigSound escreveu', 'label') and remove_button(), 'the rule listed')
    captures.append(gui.shot('report-rules'))
    assert remove_button().get_action_iface().do_action(0), 'Remover'
    press('Remover e reiniciar', 'button')
    answer_alert(restart_failed, 'Fechar')
    wait_for(lambda: not rule.exists() and accessible('Regras que o BigSound escreveu', 'label') is None,
             'the rule removed')
    return captures


def trouble_page(gui, app):
    """Algo soa errado: the microphone in use muted from outside is said
    under its symptom with Tirar do mudo, which unmutes it, and the finding
    follows the window's reading; the page opens no connection of its own."""
    run = gui.run
    microphone = run(['pactl', 'get-default-source']).strip()

    def muted():
        return run(['pactl', 'get-source-mute', microphone]).strip() == 'Mute: yes'

    def unmute_button():
        return next((node for node in accessibles(None, 'button')
                     if node.get_name().startswith('Tirar ') and node.get_name().endswith(' do mudo')), None)

    connections = app_connections(gui, app)
    run(['pactl', 'set-source-mute', microphone, '1'])
    report_page('Algo soa errado')
    click(wait_for(lambda: accessible('Meu microfone não funciona', 'list item'), 'the symptom'))
    wait_for(unmute_button, 'the muted microphone said')
    captures = [gui.shot('report-trouble-muted')]
    assert unmute_button().get_action_iface().do_action(0), 'Tirar do mudo'
    wait_for(lambda: not muted() and unmute_button() is None, 'the microphone unmuted')
    wait_for(lambda: any(node.get_name().endswith(' está ouvindo') for node in accessibles(None, 'label')),
             'the finding following the unmute')
    captures.append(gui.shot('report-trouble'))
    assert app_connections(gui, app) == connections, 'the page reads the window\'s own graph'
    press('Voltar', 'button')
    return captures


def trouble_leads_out(gui):
    """A way out of a symptom opens the window's page and closes the report."""
    press('Menu principal', 'toggle button')
    press('Relatório de diagnóstico…', 'button')
    report_page('Algo soa errado')
    click(wait_for(lambda: accessible('Meu microfone não funciona', 'list item'), 'the symptom'))
    click(wait_for(lambda: accessible('Qual microfone, e com que volume', 'list item'), 'the way to Falar'))
    wait_for(lambda: accessible('Relatório de diagnóstico', 'label') is None, 'the report closed')
    wait_for(lambda: accessible('Remover eco', 'switch'), 'Falar shown')


def diagnostic_report(gui, app):
    """Relatório de diagnóstico in the main menu: bigsound doctor --json said
    in plain words, its summary counting the problems, a row per point to
    check, the microphone in use, and the doctor's text report behind Ver
    detalhes técnicos, which Copiar copies; then each of Mais verificações."""
    shot = gui.shot
    press('Menu principal', 'toggle button')
    press('Relatório de diagnóstico…', 'button')

    def summary():
        for label in accessibles(None, 'label'):
            name = label.get_name()
            if name == 'Tudo certo com o som' or name.endswith((' ponto para conferir', ' pontos para conferir')):
                return name
        return None

    def details():
        return next((node for role in ('button', 'toggle button')
                     for node in accessibles('Ver detalhes técnicos', role)), None)

    def report_text():
        text = accessible('Relatório de diagnóstico', 'text').get_text_iface()
        shown = Atspi.Text.get_text(text, 0, Atspi.Text.get_character_count(text))
        return shown if shown.startswith('version') else None

    # The doctor takes a few seconds, up to about eleven.
    said = routing.wait_for(summary, 'the summary', seconds=30, transient=(AttributeError, GLib.Error))
    # The text report waits behind its expander.
    assert accessible('Relatório de diagnóstico', 'text') is None, 'the details open at first'
    assert wait_for(details, 'Ver detalhes técnicos').get_action_iface().do_action(0), 'Ver detalhes técnicos'
    text = wait_for(report_text, 'the details open')
    lines = text.splitlines()
    assert lines[1].startswith('system   ') and all(line.startswith(('ok       ', 'problem  ')) for line in lines[2:])
    problems = sum(line.startswith('problem  ') for line in lines)
    expected = ('Tudo certo com o som' if problems == 0 else
                f"{problems} {'ponto para conferir' if problems == 1 else 'pontos para conferir'}")
    assert said == expected, (said, text)
    rows = accessible('Pontos para conferir', 'list')
    assert (rows.get_child_count() if rows and problems else 0) == problems, (problems, text)
    assert accessible('Qualidade do filtro de ruído escolhida', 'list item'), 'the microphone group'
    captures = [shot('report')]
    captures += stutter_page(gui, app)
    connections = app_connections(gui, app)
    captures += paths_page(gui)
    assert app_connections(gui, app) == connections, 'the paths read the window\'s own graph'
    captures += trouble_page(gui, app)
    captures += rule_offered(gui)
    press('Copiar', 'button')
    wait_for(lambda: accessible('Copiado', 'button'), 'Copiar done')
    press('Fechar', 'button')
    wait_for(lambda: accessible('Relatório de diagnóstico', 'text', showing=False) is None, 'the report closed')
    trouble_leads_out(gui)
    return captures


class Gui:
    """The app in the private session: commands, page views and captures."""

    def __init__(self, session, capture, theme):
        self.session, self.capture, self.theme = session, capture, theme

    def run(self, argv):
        return self.session.run(*argv).strip()

    def cli(self, *arguments):
        return self.run([str(self.session.target / 'bigsound'), *arguments])

    def view(self, action):
        self.run(['gapplication', 'action', APP_ID, action])
        time.sleep(.8)

    def shot(self, name):
        path = self.capture / f'{name}-{self.theme}.png'
        self.run(['big-shot', '--fullscreen', '--no-pointer', '-o', str(path)])
        unnamed = unnamed_controls()
        assert not unnamed, (name, unnamed)
        return path


def prepare(source, target, work, theme):
    """The private session for the app: audio, XDG directories, BigSound's
    profiles, its catalog and its icons, and a launcher under the desktop
    entry of Plasma's Bluetooth settings. Its
    file dialogs open in `work/Downloads`."""
    for d in ('config', 'data', 'cache', 'state', 'Downloads'):
        (work / d).mkdir(mode=0o700)
    (work / 'config/user-dirs.dirs').write_text(f'XDG_DOWNLOAD_DIR="{work / "Downloads"}"\n', encoding='utf-8')
    # The compositor's socket lives in the session's own runtime directory.
    wayland = Path(os.environ['WAYLAND_DISPLAY'])
    if not wayland.is_absolute():
        wayland = Path(os.environ['XDG_RUNTIME_DIR']) / wayland
    session = routing.AudioSession(target, source, work, XDG_CACHE_HOME=str(work / 'cache'),
                                   LC_ALL='pt_BR.UTF-8', LANGUAGE='pt_BR', ADW_DEBUG_COLOR_SCHEME='prefer-' + theme,
                                   GSETTINGS_BACKEND='memory', GTK_USE_PORTAL='0', GIO_USE_VFS='local',
                                   WAYLAND_DISPLAY=str(wayland))
    # PipeWire maps no factory name to audiotestsrc by itself; level_words makes one.
    pipewire_dropins = work / 'config/pipewire/pipewire.conf.d'
    pipewire_dropins.mkdir(parents=True)
    (pipewire_dropins / '50-test-libs.conf').write_text(
        'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }\n', encoding='utf-8')
    profiles = work / 'config/bigsound/profiles'
    profiles.mkdir(parents=True)
    for f in (source / 'crates/core/data/profiles').glob('*.json'):
        shutil.copyfile(f, profiles / f.name)
    launcher = work / 'data/applications' / BLUETOOTH_SETTINGS
    launcher.parent.mkdir(parents=True, exist_ok=True)
    launcher.write_text('[Desktop Entry]\nType=Application\nName=Bluetooth\nNoDisplay=true\n'
                        f'Exec=touch {work / BLUETOOTH_OPENED}\n', encoding='utf-8')
    catalog = work / 'data/locale/pt_BR/LC_MESSAGES/bigsound.mo'
    catalog.parent.mkdir(parents=True)
    subprocess.run(['msgfmt', '--check', '-o', str(catalog), str(source / 'crates/gtk-app/po/pt_BR.po')], check=True)
    for kind, file in [('scalable', 'com.bigcommunity.BigSound.svg'), ('symbolic', 'com.bigcommunity.BigSound-symbolic.svg')]:
        dest = work / 'data/icons/hicolor' / kind / 'apps' / file
        dest.parent.mkdir(parents=True)
        shutil.copyfile(source / 'crates/gtk-app/data/icons' / file, dest)
    (work / 'data/icons/hicolor/index.theme').write_text('[Icon Theme]\nName=BigSound test\nDirectories=scalable/apps,symbolic/apps\n[scalable/apps]\nSize=128\nType=Scalable\nMinSize=16\nMaxSize=512\nContext=Applications\n[symbolic/apps]\nSize=16\nType=Scalable\nMinSize=16\nMaxSize=512\nContext=Applications\n')
    return session


# What `voice-print show` prints on a computer that runs VoxLock, no voice
# recorded yet.
VOICE_PRINT = {'installed': True, 'realtime': True, 'cpu_seconds_per_minute': 24.0, 'realtime_limit': 48.0,
               'voice': False, 'error': None}

# What the microphone app's command line prints for a pass that heard speech.
HEARD = json.dumps({'device': SOURCE, 'description': 'Microfone interno', 'volume': 1.2, 'speech_dbfs': -12.0,
                    'noise_dbfs': -70.0, 'heard_speech': True, 'volume_restored': False})


# The stand-in's VoxLock words, which answer from files in @WORK@ (the flags
# work/quiet, work/hold and work/short steer `record`) and leave the rest to @REAL@.
VOXLOCK_STAND_IN = r'''
WORK, REAL = '@WORK@', '@REAL@'
standing_file, chosen = os.path.join(WORK, 'voice-print.json'), os.path.join(WORK, 'voxlock-chosen')
args = sys.argv[1:]


def keep(standing):
    json.dump(standing, open(standing_file + '.new', 'w'))
    os.replace(standing_file + '.new', standing_file)


def record():
    import signal
    import threading
    stop = []
    signal.signal(signal.SIGTERM, lambda *_: stop.append('signal'))
    threading.Thread(target=lambda: (sys.stdin.read(), stop.append('input')), daemon=True).start()

    def step(**line):
        print(json.dumps(line), flush=True)

    def ended(cause, code):
        open(os.path.join(WORK, 'record-ended'), 'w').write(cause)
        sys.exit(code)

    step(step='preparing')
    voice = 0.0
    for line in range(120):
        if stop:
            step(step='failed', cause='cancelled')
            ended('cancelled', 14)
        quiet = os.path.exists(os.path.join(WORK, 'quiet'))
        held = os.path.exists(os.path.join(WORK, 'hold')) and voice >= 4
        if not quiet and not held:
            voice += 0.5
        step(step='listening', voice_seconds=voice, wanted_seconds=6.0, elapsed_seconds=line / 2,
             limit_seconds=20.0, too_quiet=quiet)
        if os.path.exists(os.path.join(WORK, 'short')) and voice >= 2:
            step(step='failed', cause='voice-too-short', voice_seconds=voice)
            ended('voice-too-short', 13)
        if voice >= 6:
            standing = json.load(open(standing_file))
            standing['voice'] = True
            keep(standing)
            step(step='saved', voice_seconds=voice)
            ended('saved', 0)
        time.sleep(.5)
    ended('timeout', 1)


if os.path.exists(standing_file):
    if args == ['voice-print', 'show']:
        print(open(standing_file).read())
        sys.exit(0)
    if args[:2] == ['voice-print', 'record'] and len(args) == 3:
        record()
    if args == ['voice-print', 'delete']:
        standing = json.load(open(standing_file))
        standing['voice'] = False
        keep(standing)
        if os.path.exists(chosen):
            os.remove(chosen)
    if args[:2] == ['set', 'model'] and len(args) == 3:
        if args[2] == 'voxlock':
            open(chosen, 'w').write('every')
            sys.exit(0)
        if os.path.exists(chosen):
            os.remove(chosen)
    if args == ['show'] and os.path.exists(chosen):
        shown = json.loads(subprocess.run([REAL, 'show'], capture_output=True, text=True, check=True).stdout)
        shown['chain']['model'] = 'voxlock'
        print(json.dumps(shown))
        sys.exit(0)
'''


def app_beside_stand_in(target, work):
    """A copy of the window in `work/bin`, beside every program of `target`
    but the microphone app's command line, whose stand-in runs the real one
    unless `work/heard` exists: then `calibrate` listens 20 s and saves a pass
    that heard speech, as the real one does, which no fake microphone can
    give it. VoxLock's words take their answers from `work` (see
    VOXLOCK_STAND_IN): no fake microphone holds a voice, and the plugin may
    not be installed. Returns the window's path."""
    bin_dir = work / 'bin'
    bin_dir.mkdir()
    for program in target.iterdir():
        if program.name not in ('bigsound-app', 'biglinux-microphone-cli'):
            (bin_dir / program.name).symlink_to(program)
    shutil.copy2(target / 'bigsound-app', bin_dir / 'bigsound-app')
    settings = work / 'config/biglinux-microphone/settings.json'
    stand_in = bin_dir / 'biglinux-microphone-cli'
    voxlock = VOXLOCK_STAND_IN.replace('@WORK@', str(work)).replace('@REAL@', str(target / 'biglinux-microphone-cli'))
    (work / 'voice-print.json').write_text(json.dumps(VOICE_PRINT), encoding='utf-8')
    stand_in.write_text(f'''#!/usr/bin/env python3
import json, os, subprocess, sys, time
{voxlock}
if sys.argv[1:2] == ['calibrate'] and os.path.exists({str(work / 'heard')!r}):
    time.sleep(20)
    saved = json.load(open({str(settings)!r})) if os.path.exists({str(settings)!r}) else {{}}
    saved.setdefault('mic_calibration', {{}}).setdefault('devices', {{}})[sys.argv[3]] = {{'volume': 1.2}}
    json.dump(saved, open({str(settings)!r}, 'w'))
    print({HEARD!r})
    sys.exit(0)
os.execv({str(target / 'biglinux-microphone-cli')!r}, [sys.argv[0], *sys.argv[1:]])
''', encoding='utf-8')
    stand_in.chmod(0o755)
    return bin_dir / 'bigsound-app'


def start_app(gui, source, work):
    """Audio with three fake sound cards and the window; returns the app."""
    session, run = gui.session, gui.run
    session.start_audio()
    # Sound cards with profiles and sockets: an internal card, a
    # graphics card's HDMI and a Bluetooth headphone.
    fake_card = work / 'fake-card'
    subprocess.run(['cc', '-std=gnu11', '-O1', '-o', str(fake_card), str(source / 'scripts/fake-card.c')]
                   + run(['pkg-config', '--cflags', '--libs', 'libpipewire-0.3']).split(), check=True)
    for kind in ('internal', 'hdmi', 'bluetooth'):
        session.start([str(fake_card), kind], 'card-' + kind)
    wait_for(lambda: all(name in run(['pactl', 'list', 'short', 'sinks']) for name in (SINK, HDMI, BLUETOOTH)), 'output devices')
    # WirePlumber takes the default only once its metadata exists.
    wait_for(lambda: run(['pactl', 'set-default-sink', SINK]) == '', 'default output')
    wait_for(lambda: run(['pactl', 'set-default-source', SOURCE]) == '', 'default input')
    wait_for(lambda: 'listening' in session.metadata(), 'BigSound\'s WirePlumber script')
    gui.cli('profile', 'apply', 'BigSound')
    app = session.start([str(app_beside_stand_in(session.target, work))], 'app')
    # Ready once the sidebar shows, with no page asked for: it opens on its own.
    wait_for(lambda: accessible('Início', 'list item'), 'GTK window')
    time.sleep(2)
    return app


def home_failure(gui):
    """A plugin marked failed on Início: the chain kept out, the
    enhancements said stopped; Tentar de novo removes the mark and the chain
    loads again (oracle: bigsound-devices and BigSound's runtime metadata),
    as plugin_faults needs it later. Returns the capture."""
    session = gui.session
    chain = wait_for(lambda: loaded_graph(gui), 'the speakers\' chain')
    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'fault.big_loud', '1')
    wait_for(lambda: accessible('As melhorias do som pararam', 'label'), 'the failure said')
    assert accessible('Início', 'list item').get_description() == 'Melhorias paradas'
    capture = gui.shot('home-fault')
    press('Tentar de novo', 'button')
    wait_for(lambda: 'fault.big_loud' not in session.metadata('bigsound-devices'), 'the mark removed')
    wait_for(lambda: loaded_graph(gui) == chain and 'fault' not in session.metadata()['listening'],
             'the chain back in the speakers')
    wait_for(lambda: accessible('Tudo certo com o som', 'label'), 'all good after Tentar de novo')
    return capture


def write_tone(path, seconds=40):
    """A 1 kHz sine at 0.9 of full scale (−0.9 dBFS), stereo, 48 kHz."""
    rate = 48_000
    period = [round(0.9 * 32767 * math.sin(2 * math.pi * 1000 * n / rate)) for n in range(48)]
    frames = b''.join(struct.pack('<hh', sample, sample) for sample in period)
    with wave.open(str(path), 'wb') as out:
        out.setnchannels(2)
        out.setsampwidth(2)
        out.setframerate(rate)
        out.writeframes(frames * (rate // 48 * seconds))


def output_level(gui, work):
    """The meters of the output in use, on Início and on Ouvir, read what
    plays out, after the output's volume: a tone near full scale is too
    loud, or almost, at 100 %, a good level at 30 % (PipeWire's cubic
    volume, about −32 dBFS), and the meters rest muted. Oracle: the meter's
    thresholds, −9 and −42 dBFS. Returns the captures of Ouvir playing
    loud, with Detalhes open, and quieter."""
    run = gui.run
    before = run(['pactl', 'get-sink-volume', SINK]).split('/')[1].strip()
    tone = work / 'tone.wav'
    write_tone(tone)
    player = gui.session.start(['pw-cat', '--playback', '--target', SINK, str(tone)], 'tone-player')

    def said(words):
        seen = []
        for view in ('home-view', 'listen-view'):
            gui.view(view)
            seen.append(accessible('Nível do som de Alto-falantes', 'level bar').get_description())
        return all(word in words for word in seen)

    details = 'Mostrar os detalhes do analisador: dB, régua e frequências'
    try:
        run(['pactl', 'set-sink-volume', SINK, '100%'])
        wait_for(lambda: said({'Alto demais', 'Quase alto demais'}), 'the tone loud at 100 %')
        captures = [gui.shot('listen-loud')]
        press(details, 'toggle button')
        wait_for(lambda: accessible('Analisador do som que toca', 'image'), 'the analyzer')
        captures.append(gui.shot('listen-details'))
        press('Esconder os detalhes do analisador', 'toggle button')
        run(['pactl', 'set-sink-volume', SINK, '30%'])
        wait_for(lambda: said({'Bom nível'}), 'a good level at 30 %')
        captures.append(gui.shot('listen-playing'))
        run(['pactl', 'set-sink-mute', SINK, '1'])
        wait_for(lambda: said({'No mudo'}), 'the meters at rest while muted')
    finally:
        run(['pactl', 'set-sink-mute', SINK, '0'])
        run(['pactl', 'set-sink-volume', SINK, before])
        player.terminate()
        player.wait(timeout=5)
    print('ok - the output meters read the sound after its volume', flush=True)
    return captures


def home_tab_order():
    """From Trocar, Tab reaches every control of Início's cards in order."""
    with eis_input().Keyboard() as keys:
        press('Trocar onde o som toca', 'toggle button')
        wait_for(lambda: accessible('Tocar em', 'label'), 'the list of outputs')
        keys.press('Escape')
        wait_for(lambda: accessible('Tocar em', 'label') is None, 'the list closed')
        reached = [name for _, name in focused_controls(keys, 12)]
    print(f'ok - Tab reached on Início: {reached}', flush=True)
    order = ['Silenciar Alto-falantes', 'Volume de Alto-falantes', 'Melhorar o som', 'Testar o som',
             'Trocar o microfone', 'Silenciar Microfone interno', 'Volume de Microfone interno',
             'Tirar ruído de fundo', 'Ouvir Microfone interno', 'Algo errado com o som?']
    assert [name for name in reached if name in order] == order, reached


def home_page(gui, work):
    """Início, the page the window opens on: the state sentence, the cards
    naming the devices in use (oracle: pactl's defaults), Trocar changing
    the output, a failed plugin and a muted output said with their fixes,
    Melhorar o som changing processing (oracle: the files), Algo errado
    opening the report on what sounds wrong, every control named and Tab
    reaching each. Returns the captures."""
    run, shot = gui.run, gui.shot
    wait_for(lambda: accessible('Tudo certo com o som', 'label'), 'the window opens on Início')
    assert accessible('Tocando em:', 'label') is None, 'Ouvir out of sight'
    wait_for(lambda: accessible('Início', 'list item').get_description() == 'Tudo certo', 'Início in the sidebar')
    wait_for(lambda: accessible('Pronto para tocar em Alto-falantes', 'label'), 'where the sound plays')
    # The cards name the devices in use, as the graph does.
    assert run(['pactl', 'get-default-sink']) == SINK and run(['pactl', 'get-default-source']) == SOURCE
    for name in ('Alto-falantes', 'Realtek ALC257', 'Microfone interno'):
        assert accessible(name, 'label'), name
    meter = accessible('Nível do som de Alto-falantes', 'level bar')
    assert meter.get_description() == 'Nada tocando', meter.get_description()
    assert accessible('Nível do som de Microfone interno', 'level bar')
    captures = [shot('home')]

    # Trocar sends the sound to another output, and back.
    press('Trocar onde o som toca', 'toggle button')
    press('TV ou monitor', 'radio menu item')
    wait_for(lambda: run(['pactl', 'get-default-sink']) == HDMI, 'Trocar made the TV the output')
    wait_for(lambda: accessible('Pronto para tocar em TV ou monitor', 'label'), 'the card follows')
    press('Trocar onde o som toca', 'toggle button')
    press('Alto-falantes', 'radio menu item')
    wait_for(lambda: run(['pactl', 'get-default-sink']) == SINK, 'the speakers again')
    captures.append(home_failure(gui))

    # Melhorar o som is processing on and off.
    press('Melhorar o som', 'switch')
    wait_for(lambda: not files(work)['enabled'], 'Melhorar o som turned processing off')
    wait_for(lambda: accessible('Melhorar o som', 'switch').get_description() == 'Desligado', 'said off')
    press('Melhorar o som', 'switch')
    wait_for(lambda: files(work)['enabled'], 'processing on again')

    # A muted output is said, with its fix in place of the sound test.
    run(['pactl', 'set-sink-mute', SINK, '1'])
    wait_for(lambda: accessible('Sem som: Alto-falantes está no mudo', 'label'), 'the muted output said')
    assert accessible('Início', 'list item').get_description() == 'Sem som: no mudo'
    assert accessible('Nível do som de Alto-falantes', 'level bar').get_description() == 'No mudo'
    captures.append(shot('home-muted'))
    press('Tirar Alto-falantes do mudo', 'button')
    wait_for(lambda: run(['pactl', 'get-sink-mute', SINK]).endswith('no'), 'Tirar do mudo unmuted them')
    wait_for(lambda: accessible('Tudo certo com o som', 'label'), 'all good again')

    # Testar o som plays the tone and asks.
    press('Testar o som', 'button')
    wait_for(lambda: accessible('Você ouviu o som?', 'label'), 'the question after the tone')
    press('Sim, ouvi o som', 'button')
    home_tab_order()

    # Algo errado opens the report on what sounds wrong.
    # A row offers a screen reader no action; the pointer opens it.
    click(wait_for(lambda: accessible('Algo errado com o som?', 'list item'), 'Algo errado'))
    wait_for(lambda: accessible('O que está acontecendo?', 'label'), 'Algo soa errado from Início')
    captures.append(shot('home-trouble'))
    press('Fechar', 'button')
    wait_for(lambda: accessible('O que está acontecendo?', 'label', showing=False) is None, 'the report closed')
    return captures


def home_microphone(gui, work):
    """Início's Falar card, after the microphone's own journeys, which leave
    the microphone app's settings as they find them: Tirar ruído de fundo is
    the app's noise filter, its filters turned on with it (oracle: the app's
    settings.json), and Ouvir como estou soando plays the microphone back
    until pressed again (oracle: pw-dump). The app's settings go back as
    the journey found them."""
    run = gui.run
    settings = work / 'config/biglinux-microphone/settings.json'
    microphone_app = str(gui.session.target / 'biglinux-microphone-cli')

    def noise():
        saved = json.loads(settings.read_text(encoding='utf-8')) if settings.exists() else {}
        return saved.get('noise_reduction', {}).get('enabled'), saved.get('enabled')

    def checked():
        return accessible('Tirar ruído de fundo', 'switch').get_state_set().contains(Atspi.StateType.CHECKED)

    gui.view('home-view')
    shared = json.loads(run([microphone_app, 'show']))
    switched = 'microphone' in gui.session.metadata('bigsound-devices')
    wait_for(lambda: sensitive('Tirar ruído de fundo', 'switch'), 'the noise switch')
    before = checked()
    press('Tirar ruído de fundo', 'switch')
    wait_for(lambda: noise()[0] is (not before) and (before or noise()[1] is True), 'the noise filter changed')
    wait_for(lambda: checked() is not before, 'the switch follows the file')
    press('Tirar ruído de fundo', 'switch')
    wait_for(lambda: noise()[0] is before, 'the noise filter back')
    run([microphone_app, 'set', 'mic', 'on' if shared['mic'] else 'off',
         'denoiser', 'on' if shared['chain']['denoiser'] else 'off'])
    wait_for(lambda: checked() is before, 'the switch as the journey found it')
    if not switched:
        gui.session.run('pw-metadata', '-n', 'bigsound-devices', '-d', '0', 'microphone')
        wait_for(lambda: 'capturing' not in gui.session.metadata(), 'the microphone switch off')

    press('Ouvir Microfone interno', 'toggle button')
    wait_for(lambda: listening_back(run), 'the listen-back running')
    wait_for(lambda: pressed('Ouvir Microfone interno', 'toggle button'), 'the button pressed')
    captures = [gui.shot('home-listen-back')]
    press('Ouvir Microfone interno', 'toggle button')
    wait_for(lambda: not listening_back(run), 'the listen-back stopped')
    return captures


def open_row(name):
    """Open the subpage of the row `name`: a row offers a screen reader no
    action, so the pointer opens it, once the page scrolls it into view."""
    row = wait_for(lambda: accessible(name, 'list item'), name)
    scroll_to(row)
    click(row)


def listen_card(gui):
    """Ouvir's first card: the output in use (oracle: pactl's default)
    with its model, the spectrum and the meter at rest, and Detalhes,
    closed, opening the analyzer and closing it again."""
    assert gui.run(['pactl', 'get-default-sink']) == SINK
    for name in ('Tocando em:', 'Alto-falantes', 'Realtek ALC257'):
        assert accessible(name, 'label'), name
    meter = accessible('Nível do som de Alto-falantes', 'level bar')
    assert meter.get_description() == 'Nada tocando', meter.get_description()
    assert accessible('Espectro do som que toca', 'image'), 'the spectrum'
    analyzer = 'Analisador do som que toca'
    assert accessible(analyzer, 'image') is None, 'Detalhes starts closed'
    opened = 'Esconder os detalhes do analisador'
    press('Mostrar os detalhes do analisador: dB, régua e frequências', 'toggle button')
    wait_for(lambda: accessible(analyzer, 'image') and pressed(opened, 'toggle button'), 'Detalhes opens it')
    press(opened, 'toggle button')
    wait_for(lambda: accessible(analyzer, 'image') is None, 'Detalhes closes it')
    assert accessible('Melhorar o som', 'switch') and accessible('Tipo de som', 'button')


def listen_tab_order():
    """From Trocar, Tab reaches every control of Ouvir in the order they
    show, Ajustar ao meu gosto last."""
    with eis_input().Keyboard() as keys:
        press('Trocar onde o som toca', 'toggle button')
        wait_for(lambda: accessible('Tocar em', 'label'), 'the list of outputs')
        keys.press('Escape')
        wait_for(lambda: accessible('Tocar em', 'label') is None, 'the list closed')
        reached = [name for _, name in focused_controls(keys, 10)]
    print(f'ok - Tab reached on Ouvir: {reached}', flush=True)
    order = ['Mostrar os detalhes do analisador: dB, régua e frequências', 'Silenciar Alto-falantes',
             'Volume de Alto-falantes', 'Testar o som', 'Melhorar o som', 'Tipo de som', 'Intensa',
             'Ajustar ao meu gosto']
    assert [name for name in reached if name in order] == order, reached


def listen_pages(gui):
    """Ouvir, which holds what Qualidade do som and Saída held: the
    sidebar's rows, the first card, Tipo de som, Ajustar ao meu gosto with
    its way to each output, Ajustes avançados with its head models,
    Equalizador and a chosen profile; returns the captures."""
    cli, view, shot = gui.cli, gui.view, gui.shot
    view('listen-view')
    # Each sidebar row is named after its page, with the page's state as
    # its description, for Tab into the sidebar.
    for page in ('Início', 'Ouvir', 'Falar', 'Programas', 'Dispositivos'):
        assert accessible(page, 'list item'), page
    for page in ('Qualidade do som', 'Saída', 'Entrada', 'Placas de som'):
        assert accessible(page, 'list item') is None, page
    wait_for(lambda: accessible('Dispositivos', 'list item').get_description() == '3 conectados', 'the cards counted')
    wait_for(lambda: accessible('Ouvir', 'list item').get_description().startswith('Alto-falantes · '),
             'the Ouvir row names the output in use')
    listen_card(gui)
    listen_tab_order()
    # Som envolvente is read with the line that describes the value chosen.
    wait_for(lambda: accessible('Som envolvente', 'grouping').get_description()
             == 'O som parece vir da frente, mais aberto', 'Som envolvente described')
    captures = [shot('listen')]
    press('Tipo de som', 'button')
    wait_for(lambda: accessible('Otimizado para', 'label'), 'Tipo de som opens the types')
    captures.append(shot('listen-kind'))
    view('listen-view')
    open_row('Ajustar ao meu gosto')
    wait_for(lambda: accessible('Ajustes rápidos', 'label'), 'Ajustar ao meu gosto')
    # Volume uniforme says what it does; "compressor" only in its tooltip.
    assert accessible('Deixa falas baixas e cenas altas num volume parecido', 'label', showing=False)
    for row in ('Equalizador', 'Ajustes avançados'):
        assert accessible(row, 'list item'), row
    captures.append(shot('listen-taste'))
    open_row('Saídas de som')
    wait_for(lambda: accessible('Usar Alto-falantes', 'radio button'), 'Saídas de som lists the outputs')
    view('advanced-view')
    # One name for the device: Ouvir's, not the card's profile.
    wait_for(lambda: accessible('Valem para Alto-falantes · Realtek ALC257. Os grupos seguem a ordem em que o som '
                                'passa por eles.', 'label'), 'the device named as Ouvir names it')
    captures.append(shot('advanced'))
    # Modelo de cabeça shows the model the device plays.
    assert accessible('Modelo de cabeça (HRTF)', 'combo box')
    cli('head-model', 'KEMAR')
    wait_for(lambda: accessible('KEMAR', 'label'), 'KEMAR shown')
    cli('head-model', 'Neumann KU100')
    wait_for(lambda: accessible('Neumann KU100 (padrão)', 'label'), 'KU100 shown')
    view('equalizer-view')
    assert accessible('Voltar ao padrão', 'button'), 'Voltar ao padrão on the equalizer'
    captures.append(shot('equalizer'))
    view('listen-view')
    press('Tipo de som', 'button')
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
    return captures


def choose_in_dialog(title, file):
    """In the open file dialog `title`, which shows `work/Downloads`, click
    `file` with the real pointer and press Abrir. The compositor centres
    the dialog."""
    dialog = wait_for(lambda: next(accessibles(title, 'dialog')), title)
    cell = wait_for(lambda: next(accessibles(file, 'table cell')), file)
    frame = dialog.get_extents(Atspi.CoordType.WINDOW)
    box = cell.get_extents(Atspi.CoordType.WINDOW)
    with eis_input().Keyboard() as keys:
        width, height = keys.screen()
        keys.click((width - frame.width) // 2 + box.x + box.width // 2,
                   (height - frame.height) // 2 + box.y + box.height // 2)
    wait_for(lambda: cell.get_state_set().contains(Atspi.StateType.SELECTED), f'{file} selected')
    press('Abrir', 'button')


def open_sofa_dialog():
    """Choose Carregar arquivo SOFA… in Modelo de cabeça, which opens the
    file dialog instead of being chosen."""
    combo = wait_for(lambda: accessible('Modelo de cabeça (HRTF)', 'combo box'), 'Modelo de cabeça')
    scroll_to(combo)
    click(combo)
    click(wait_for(lambda: next(accessibles('Carregar arquivo SOFA…', 'list item')), 'Carregar arquivo SOFA…'))


def sofa_in_window(gui, work):
    """A SOFA file chosen in Modelo de
    cabeça: a damaged one is refused in an alert that offers another, whose
    choice the row says it is building while the window keeps answering;
    then the model is in use, listed and stored whole, by the confined
    builder beside the app. SADIE II D2 when BIGSOUND_SADIE_DIR holds it
    (36 MB, not in the repository), else the MIT KEMAR file libmysofa
    ships. Returns the captures."""
    d2 = Path(os.environ.get('BIGSOUND_SADIE_DIR', '/nonexistent')) / 'D2_48K_24bit_256tap_FIR_SOFA.sofa'
    source = d2 if d2.is_file() else Path('/usr/share/libmysofa/MIT_KEMAR_normal_pinna.sofa')
    if not source.is_file():
        print(f'SOFA in the window skipped: neither {d2} nor {source} is here', flush=True)
        return []
    cli, view = gui.cli, gui.view
    mine = work / 'Downloads/minha-cabeca.sofa'
    shutil.copyfile(source, mine)
    sha = hashlib.sha256(mine.read_bytes()).hexdigest()
    (work / 'Downloads/danificado.sofa').write_bytes(bytes(range(256)) * 64)
    store = work / 'data/bigsound/hrtf'
    view('advanced-view')
    open_sofa_dialog()
    choose_in_dialog('Carregar arquivo SOFA', 'danificado.sofa')
    wait_for(lambda: accessible('“danificado.sofa” não é um arquivo SOFA de medições de cabeça que o BigSound '
                                'consiga usar.', 'label'), 'the damaged file refused')
    assert accessible('Não deu para carregar o arquivo SOFA', 'label'), 'the alert\'s title'
    captures = [gui.shot('sofa-refused')]
    assert not store.exists() or not any(store.iterdir()), sorted(store.iterdir())
    press('Escolher outro', 'button')
    choose_in_dialog('Carregar arquivo SOFA', 'minha-cabeca.sofa')
    building = 'Montando o modelo de cabeça a partir de “minha-cabeca.sofa”…'
    wait_for(lambda: accessible(building, 'label'), 'the row says it is building')
    # The window answers while the builder works: the row is read again.
    started = time.monotonic()
    assert accessible(building, 'label') and time.monotonic() - started < 1, 'the window answers while building'
    captures.append(gui.shot('sofa-building'))
    wait_for(lambda: accessible('Arquivo próprio: minha-cabeca.sofa', 'label'), 'the SOFA model in use', seconds=60)
    assert cli('head-model') == 'sofa:' + sha
    assert '(adjusted)' in cli('status')
    assert [p.name for p in store.iterdir()] == [sha]
    assert len(list((store / sha).iterdir())) == 2 + 17 * 4 * 2, 'the file, its name and every set of the grid'
    cli('head-model', 'Neumann KU100')
    wait_for(lambda: accessible('Neumann KU100 (padrão)', 'label'), 'KU100 shown again')
    print(f'SOFA in the window: {source.name} built and in use; a damaged file refused', flush=True)
    return captures


def som_original(gui):
    """Som original chosen for the speakers: Melhorar o som, Tipo de som
    with its tile, and the Saídas de som tag say it, and Som envolvente, the
    quick sliders and the advanced settings wait; then back to BigSound."""
    cli, view, shot = gui.cli, gui.view, gui.shot
    view('listen-view')
    cli('profile', 'apply', 'original')
    original = 'Sem ajustes neste dispositivo, por sua escolha.'
    wait_for(lambda: accessible(original, 'label')
             and accessible('Melhorar o som', 'switch').get_description() == original, 'Melhorar o som says it')
    assert not sensitive('Som envolvente', 'grouping'), 'Som envolvente waits'
    press('Tipo de som', 'button')
    waits = 'Este dispositivo toca o som original.'
    wait_for(lambda: accessible(waits, 'label'), 'why the settings wait')
    # The tile is chosen, with the words of a device that is not Bluetooth.
    tile = next(node for role in ('list item', 'grid cell', 'table cell')
                for node in accessibles('Som original (sem ajustes)', role, showing=False))
    assert tile.get_description() == 'O BigSound não mexe no som deste dispositivo; sem atraso', tile.get_description()
    assert tile.get_state_set().contains(Atspi.StateType.SELECTED), 'the tile chosen'
    captures = [shot('listen-original')]
    view('listen-view')
    open_row('Ajustar ao meu gosto')
    wait_for(lambda: accessible(waits, 'label'), 'why the sliders wait')
    for name in ('Grave', 'Clareza', 'Volume uniforme'):
        assert not sensitive(name, 'slider'), name
    assert not sensitive('Ajustes avançados', 'list item'), 'Ajustes avançados'
    # A preset keeps the adjustments, and Som original has none.
    assert not menu_offers('Salvar como preset…'), 'Salvar como preset… under Som original'
    view('output-view')
    wait_for(lambda: accessible('Em uso · Som original', 'label'), 'the Saídas de som tag')
    view('listen-view')
    cli('profile', 'apply', 'BigSound')
    wait_for(lambda: sensitive('Som envolvente', 'grouping') and accessible(original, 'label') is None,
             'Som envolvente back with BigSound')
    open_row('Ajustar ao meu gosto')
    wait_for(lambda: sensitive('Grave', 'slider') and accessible(waits, 'label') is None,
             'the sliders back with BigSound')
    assert menu_offers('Salvar como preset…'), 'Salvar como preset… back with BigSound'
    return captures


def menu_offers(item):
    """Whether the main menu's `item` can be chosen; the menu opens to
    look and closes again."""
    press('Menu principal', 'toggle button')
    wait_for(lambda: accessible(item, 'button'), 'the main menu')
    offered = sensitive(item, 'button')
    press('Menu principal', 'toggle button')
    wait_for(lambda: accessible(item, 'button') is None, 'the main menu closed')
    return offered


def no_sound_causes(gui):
    """The speakers muted and at 0 % from outside: Ouvir's first card says
    why there is no sound with its action, Tirar do mudo unmutes them, and
    Mostrar o volume gives the focus to their volume."""
    run, view, shot = gui.run, gui.view, gui.shot

    def muted():
        return run(['pactl', 'get-sink-mute', SINK]).endswith('yes')

    view('listen-view')
    run(['pactl', 'set-sink-mute', SINK, '1'])
    wait_for(lambda: accessible('Sem som: Alto-falantes está no mudo', 'label'), 'the speakers muted, said')
    assert accessible('Ouvir', 'list item').get_description() == 'Alto-falantes · sem som'
    assert accessible('Nível do som de Alto-falantes', 'level bar').get_description() == 'No mudo'
    assert accessible('Testar o som', 'button'), 'the sound test on the card'
    captures = [shot('listen-muted')]
    press('Tirar Alto-falantes do mudo', 'button')
    wait_for(lambda: not muted() and accessible('Sem som: Alto-falantes está no mudo', 'label') is None,
             'Tirar do mudo unmuted the speakers')
    before = run(['pactl', 'get-sink-volume', SINK]).split('/')[1].strip()
    run(['pactl', 'set-sink-volume', SINK, '0%'])
    # The number and its unit stay on one line.
    zero = 'Sem som: o volume está em 0\N{NO-BREAK SPACE}%'
    wait_for(lambda: accessible(zero, 'label'), 'the volume at 0 %, said')
    press('Mostrar o volume', 'button')
    wait_for(lambda: accessible('Volume de Alto-falantes', 'slider').get_state_set()
             .contains(Atspi.StateType.FOCUSED), 'Mostrar o volume focused the volume')
    run(['pactl', 'set-sink-volume', SINK, before])
    wait_for(lambda: accessible(zero, 'label') is None, 'the volume back')
    return captures


def sound_test(gui):
    """Testar o som on the speakers in Saídas de som: a tone stream plays on them,
    then "Você ouviu o som?". Sim puts the test back at rest; Não, with
    nothing in the graph to explain it, says what the computer does, and
    Tentar outro dispositivo opens Trocar on Ouvir."""
    run, view, shot = gui.run, gui.view, gui.shot

    def tone():
        found = json.loads(run(['pw-dump']))
        names = {o['id']: o['info']['props'].get('node.name') for o in found if o['type'].endswith('Node')}
        return any(o['type'].endswith('Link') and names.get(o['info']['output-node-id']) == 'bigsound.test-tone'
                   and names.get(o['info']['input-node-id']) == SINK for o in found)

    view('output-view')
    test = 'Testar o som em Alto-falantes'
    button = accessible(test, 'button')
    assert 'Toca um som curto, em volume moderado' in (button.get_description(), button.get_help_text()), test
    press(test, 'button')
    wait_for(tone, 'the tone plays on the speakers')
    wait_for(lambda: accessible('Você ouviu o som?', 'label'), 'the question after the tone')
    press('Sim, ouvi o som', 'button')
    wait_for(lambda: accessible('Você ouviu o som?', 'label') is None, 'Sim puts the test at rest')
    press(test, 'button')
    wait_for(lambda: accessible('Não, não ouvi o som', 'button'), 'the question again')
    press('Não, não ouvi o som', 'button')
    honest = 'Veja se a TV, a caixa ou o fone está ligado e com o volume aberto.'
    reply = wait_for(lambda: next((node for node in accessibles(None, 'label')
                                   if node.get_name().startswith('O computador está tocando em Alto-falantes a ')
                                   and node.get_name().endswith(honest)), None), 'the honest reply')
    assert reply
    captures = [shot('output-test-sound')]
    press('Tentar outro dispositivo', 'button')
    wait_for(lambda: accessible('TV ou monitor', 'radio menu item'), 'Trocar open on Ouvir, to try another output')
    press('Trocar onde o som toca', 'toggle button')
    wait_for(lambda: accessible('TV ou monitor', 'radio menu item') is None, 'Trocar closed')
    return captures


def recording_question(gui):
    """A USB output that declares nothing, in use: Ouvir asks whether it
    records, and Usar som original plays Som original on it."""
    run, view, shot, cli = gui.run, gui.view, gui.shot, gui.cli
    usb = routing.USB_MICROPHONE
    props = 'device.api = alsa device.bus = usb priority.session = 1109 priority.driver = 1109'
    spec = (f'{{ factory.name = support.null-audio-sink node.name = {usb} node.description = "Microfone USB" '
            f'media.class = Audio/Sink audio.position = [ FL FR ] object.linger = true {props} }}')
    run(['pw-cli', 'create-node', 'adapter', spec])
    wait_for(lambda: usb in run(['pactl', 'list', 'short', 'sinks']), 'the USB output')
    run(['pactl', 'set-default-sink', usb])
    view('listen-view')
    question = 'Você usa este dispositivo para gravar ou transmitir?'
    wait_for(lambda: accessible(question, 'label'), 'the recording question')
    captures = [shot('listen-recording')]
    press('Usar som original em Microfone USB', 'button')
    wait_for(lambda: 'profile: original' in cli('status') and accessible(question, 'label') is None,
             'the answer plays Som original')
    wait_for(lambda: accessible('Melhorar o som', 'switch').get_description()
             == 'Sem ajustes neste dispositivo, por sua escolha.', 'Melhorar o som says Som original')
    cli('device', 'unset', usb)
    run(['pactl', 'set-default-sink', SINK])
    node = next(o['id'] for o in json.loads(run(['pw-dump'])) if o['type'].endswith('Node')
                and o['info']['props'].get('node.name') == usb)
    run(['pw-cli', 'destroy', str(node)])
    wait_for(lambda: usb not in run(['pactl', 'list', 'short', 'sinks']), 'the USB output gone')
    return captures


AZIMUTHS = [15, 20, 25, 30, 35, 40, 45, 47, 50, 55, 60, 65, 70, 75, 80, 85, 90]
ELEVATIONS = [-15, 0, 15, 30]


def loaded_graph(gui):
    """The impulse responses the default device's graph holds, as
    processing.lua names them: `<model>@<azimuth>,<elevation>`."""
    listening = gui.session.metadata().get('listening') or {}
    return listening.get('graph') if listening.get('key', '').startswith(SINK) else None


def scroll_to(node):
    """Scroll the page so `node` sits near its top: GTK answers no AT-SPI
    ScrollTo, but a page's scroll bar takes a value. A page that fits has
    nothing to scroll."""
    bar = next((n for n in accessibles('', 'scroll bar') if n.get_value_iface().get_maximum_value() > 0), None)
    if bar is None:
        return
    value = bar.get_value_iface()
    target = value.get_current_value() + node.get_extents(Atspi.CoordType.WINDOW).y - 120
    value.set_current_value(min(max(target, 0), value.get_maximum_value()))
    time.sleep(.5)


def depth_controls(gui):
    """Som envolvente on the first page; Quantidade, Abertura and Altura in
    Ajustes avançados: each writes its control, an angle reloads the
    device's graph at that angle, the three wait for Natural or Intensa,
    and Voltar ao padrão brings all three back; returns the captures."""
    cli, view, shot = gui.cli, gui.view, gui.shot

    def control(name):
        return float(cli('get', name))

    def slider(name):
        return wait_for(lambda: accessible(name, 'slider'), name)

    def stop(name, grid, angle):
        """Move the slider `name` to `angle` as a screen reader does; its
        value is the stop's index, its text the angle."""
        slider(name).get_value_iface().set_current_value(grid.index(angle))
        shown = f'{angle}°'.replace('-', '\N{MINUS SIGN}')
        wait_for(lambda: Atspi.Value.get_text(slider(name).get_value_iface()) == shown, f'{name} at {shown}')

    def sensitive(name):
        return slider(name).get_state_set().contains(Atspi.StateType.SENSITIVE)

    view('listen-view')
    # The BigSound profile plays Intensa at half the amount; Ouvir keeps the
    # four buttons and the line about the one chosen.
    wait_for(lambda: accessible('Som envolvente', 'grouping').get_description()
             == 'O som parece vir da frente, mais aberto', 'the depth row described')
    assert accessible('Quantidade de profundidade', 'slider') is None, 'Quantidade on the first page'
    view('advanced-view')
    slider('Quantidade de profundidade').get_value_iface().set_current_value(75)
    wait_for(lambda: control('bighrtf:amount') == .75, 'Quantidade written')
    scroll_to(accessible('Modelo de cabeça (HRTF)', 'combo box'))
    captures = [shot('depth-amount')]
    view('listen-view')
    open_row('Ajustar ao meu gosto')
    wait_for(lambda: accessible('Você mudou estes ajustes.', 'label'), 'Você mudou estes ajustes.')
    view('listen-view')
    # Suave plays no HRTF: Quantidade and the angles wait for a voicing.
    cli('set', 'depth', '1')
    # The depth row is read with the line that describes Suave.
    wait_for(lambda: accessible('Som envolvente', 'grouping').get_description()
             == 'Mistura um pouco cada lado no outro, como em caixas de som', 'the depth row described')
    view('advanced-view')
    why = 'Quantidade, abertura e altura valem com a profundidade Natural ou Intensa'
    wait_for(lambda: accessible(why, 'label'), 'why the angles wait')
    for name in ('Quantidade de profundidade', 'Abertura', 'Altura'):
        assert not sensitive(name), name
    cli('set', 'depth', '3')
    wait_for(lambda: sensitive('Abertura') and sensitive('Quantidade de profundidade'), 'the depth with Intensa')
    assert accessible(why, 'label') is None
    stop('Abertura', AZIMUTHS, 60)
    wait_for(lambda: control('bighrtf:azimuth') == 60 and loaded_graph(gui) == 'Neumann KU100@60,0',
             'the graph at 60°')
    stop('Altura', ELEVATIONS, -15)
    wait_for(lambda: control('bighrtf:elevation') == -15 and loaded_graph(gui) == 'Neumann KU100@60,-15',
             'the graph at 60° and −15°')
    scroll_to(accessible('Modelo de cabeça (HRTF)', 'combo box'))
    captures.append(shot('advanced-angles'))
    view('listen-view')
    open_row('Ajustar ao meu gosto')
    restore = wait_for(lambda: next((node for node in accessibles(None, 'button')
                                     if node.get_name().startswith('Voltar ao padrão de ')), None),
                       'Voltar ao padrão named after the optimization')
    assert restore.get_action_iface().do_action(0), 'Voltar ao padrão'
    wait_for(lambda: [control(name) for name in ('bighrtf:amount', 'bighrtf:azimuth', 'bighrtf:elevation')]
             == [.5, 47, 0] and loaded_graph(gui) == 'Neumann KU100@47,0', 'Voltar ao padrão')
    wait_for(lambda: accessible('Você mudou estes ajustes.', 'label') is None, 'the profile as it is')
    return captures


def mirror(gui):
    """The `bigsound-devices` entries as pw-dump shows them, and the entry of
    the speakers in use, parsed: its writers give it no JSON type."""
    entries = gui.session.metadata('bigsound-devices')
    entry = next((value for key, value in entries.items() if key.startswith(f'device.{SINK}')), None)
    return entries, json.loads(entry) if isinstance(entry, str) else entry


def files(work):
    """What the files under ~/.config/bigsound hold: on/off, the speakers'
    adjustment and the presets by name."""
    config = work / 'config/bigsound'
    enabled = config / 'enabled'
    controls = config / 'device-controls.json'
    adjusted = json.loads(controls.read_text(encoding='utf-8')) if controls.exists() else {}
    speakers = next((device for device in adjusted.get('devices', [])
                     if device.get('device', '').startswith(SINK)), {})
    presets = {json.loads(path.read_text(encoding='utf-8'))['name']: path.name
               for path in (config / 'profiles').glob('99-user-*.json')}
    return {
        'enabled': not enabled.exists() or enabled.read_text(encoding='utf-8').strip() != '0',
        'speakers': speakers,
        'presets': presets,
    }


def set_text(name, text):
    """Type `text` into the field `name` as a screen reader does."""
    field = wait_for(lambda: accessible(name, 'text'), name)
    editable = field.get_editable_text_iface()
    assert editable.set_text_contents(text), name


def drag_bass(gui, work):
    """Drag the bass slider, in Ajustar ao meu gosto, to 37: the mirror and
    the speakers' Props follow at once, the files once it rests, with one
    revision for the whole drag. Prints how long the last step took."""
    wait_for(lambda: sensitive('Grave', 'slider'), 'the bass slider')
    start_revision = int(mirror(gui)[0].get('revision', 0))
    bass = accessible('Grave', 'slider').get_value_iface()
    for value in range(20, 37):
        bass.set_current_value(value)
        time.sleep(.03)
    started = time.monotonic()
    bass.set_current_value(37)
    wait_for(lambda: mirror(gui)[1]['params']['bigbass_l:mix'] == .37, 'the drag in the mirror', seconds=5)
    in_mirror = time.monotonic() - started
    wait_for(lambda: all(abs(control - .37) < 1e-6 for name, control in routing.controls_of(next(
        o for o in gui.session.node_objects() if o['info']['props'].get('node.name') == SINK)).items()
        if name.startswith('bigbass_') and name.endswith(':mix')), 'the drag in the speakers\' Props', seconds=5)
    in_props = time.monotonic() - started
    wait_for(lambda: files(work)['speakers'].get('changes', {}).get('bigbass:mix') == .37, 'the drag in the files')
    assert int(mirror(gui)[0]['revision']) == start_revision + 1, ('one write for the drag', mirror(gui)[0])
    assert float(gui.cli('get', 'bigbass:mix')) == .37
    print(json.dumps({'drag_last_step': {'mirror_s': round(in_mirror, 3), 'props_s': round(in_props, 3)}}),
          flush=True)


def preset_journey(gui, work):
    """A preset of the settings in use, saved and played, renamed, then
    deleted. Returns the capture of the page with it playing."""
    cli = gui.cli
    press('Salvar como preset…', 'button')
    set_text('Nome do preset', 'Meu teste')
    press('Salvar', 'button')
    wait_for(lambda: 'Meu teste' in files(work)['presets']
             and files(work)['speakers'].get('profile') == 'Meu teste'
             and mirror(gui)[1].get('chosen') is True, 'the preset saved and played')
    assert 'profile: Meu teste' in cli('status')
    capture = gui.shot('listen-preset')
    gui.view('listen-view')
    press('Tipo de som', 'button')
    press('Opções de Meu teste', 'toggle button')
    press('Renomear…', 'button')
    set_text('Nome do preset', 'Meu som')
    press('Renomear', 'button')
    wait_for(lambda: list(files(work)['presets']) == ['Meu som']
             and files(work)['speakers'].get('profile') == 'Meu som', 'the preset renamed')
    press('Opções de Meu som', 'toggle button')
    press('Excluir', 'button')
    wait_for(lambda: accessible('Excluir “Meu som”?', 'label'), 'the question before deleting')
    revision = int(mirror(gui)[0]['revision'])
    press('Excluir', 'button')
    wait_for(lambda: not files(work)['presets'] and int(mirror(gui)[0]['revision']) > revision, 'the preset deleted')
    assert 'Meu som' not in cli('profile', 'list').splitlines()
    return capture


def window_changes(gui, work):
    """The window changes BigSound as the
    command does: a slider drag reaches the speakers' entry in the mirror
    at once and the files once it rests, one revision for the whole drag;
    a preset is saved and played, renamed and deleted; processing turns off
    and on; a change the command makes shows in the window. The files and
    pw-dump's bigsound-devices are the oracle. Returns the captures."""
    cli = gui.cli
    gui.view('listen-view')
    open_row('Ajustar ao meu gosto')
    drag_bass(gui, work)
    captures = [preset_journey(gui, work)]

    # Another optimization, chosen in the window: the device plays one the
    # person chose, so Escolher shows.
    tile = wait_for(lambda: next(node for role in ('list item', 'grid cell', 'table cell')
                                 for node in accessibles('Fones de ouvido', role)), 'the headphones tile')
    click(tile)
    wait_for(lambda: files(work)['speakers'].get('profile') == 'Headphones'
             and mirror(gui)[1].get('chosen') is True, 'Headphones chosen in the window')

    # Processing off and on.
    gui.view('listen-view')
    press('Melhorar o som', 'switch')
    wait_for(lambda: not files(work)['enabled'] and str(mirror(gui)[0]['enabled']).lower() == 'false',
             'processing off')
    press('Melhorar o som', 'switch')
    wait_for(lambda: files(work)['enabled'] and str(mirror(gui)[0]['enabled']).lower() == 'true', 'processing on')

    # The command's change, followed through the revision.
    cli('profile', 'apply', 'BigSound')
    cli('set', 'bigbass:mix', '0.62')
    open_row('Ajustar ao meu gosto')
    wait_for(lambda: round(accessible('Grave', 'slider').get_value_iface().get_current_value(), 6) == 62,
             'the command\'s change in the window')
    return captures


def refusal(gui, work):
    """Another program holds the files' lock: a change from the window waits
    for it, then says so in an alert, and nothing changed in the files or the
    mirror. Returns the capture of the alert."""
    lock = work / 'config/bigsound/.lock'
    gui.view('listen-view')
    before = files(work), mirror(gui)[0]
    with lock.open('a', encoding='utf-8') as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        press('Melhorar o som', 'switch')
        said = 'Outro programa está alterando as configurações do BigSound há 5 segundos, então nada mudou. Tente de novo.'
        wait_for(lambda: accessible(said, 'label'), 'the refusal said')
        captures = [gui.shot('refusal-locked')]
        assert (files(work), mirror(gui)[0]) == before, 'nothing changed under another program\'s lock'
    press('Fechar', 'button')
    switch = accessible('Melhorar o som', 'switch')
    wait_for(lambda: switch.get_state_set().contains(Atspi.StateType.CHECKED), 'the switch back on')
    assert (files(work), mirror(gui)[0]) == before
    return captures


def plugin_faults(gui):
    """A plugin marked failed, as notify-faults marks it: the banner names
    the module, for the speakers and for the microphone, and its Tentar de
    novo removes the mark, after which the chain loads again. pw-dump's
    bigsound-devices and BigSound's runtime metadata are the oracle.
    Returns the captures."""
    session, view, shot = gui.session, gui.view, gui.shot
    view('listen-view')
    chain = wait_for(lambda: loaded_graph(gui), 'the speakers\' chain')
    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'fault.big_loud', '1')
    wait_for(lambda: session.metadata().get('listening', {}).get('fault') == 'big_loud', 'the chain kept out')
    said = ('Proteção contra estouro falhou, então o dispositivo em uso toca sem o processamento do BigSound '
            'até você tentar de novo.')
    wait_for(lambda: accessible(said, 'label'), 'the banner names the module')
    wait_for(lambda: accessible('Melhorar o som', 'switch').get_description() == 'Parado',
             'Melhorar o som says it stopped')
    # The banner slides in after its text is set.
    time.sleep(1)
    captures = [shot('fault-output')]
    press('Tentar de novo', 'button')
    wait_for(lambda: 'fault.big_loud' not in session.metadata('bigsound-devices'), 'Tentar de novo removed the mark')
    wait_for(lambda: loaded_graph(gui) == chain and 'fault' not in session.metadata()['listening'],
             'the chain back in the speakers')
    wait_for(lambda: accessible(said, 'label') is None, 'the banner gone')

    def microphone():
        capturing = session.metadata().get('capturing') or {}
        return next((value for key, value in capturing.items() if key.startswith(SOURCE)), None)

    noise_filter = 'deep_filter_net3_rs_mono'
    session.run('pw-metadata', '-n', 'bigsound-devices', '0', f'fault.{noise_filter}', '1')
    session.run('pw-metadata', '-n', 'bigsound-devices', '0', 'microphone', '1')
    wait_for(lambda: microphone() == {'graph': 'original', 'fault': noise_filter}, 'the microphone kept unfiltered')
    said = 'Filtro de ruído falhou, então o microfone grava sem os filtros até você tentar de novo.'
    wait_for(lambda: accessible(said, 'label'), 'the banner names the microphone\'s module')
    time.sleep(1)
    captures.append(shot('fault-microphone'))
    press('Tentar de novo', 'button')
    wait_for(lambda: f'fault.{noise_filter}' not in session.metadata('bigsound-devices'),
             'Tentar de novo removed the microphone\'s mark')
    wait_for(lambda: microphone() == {'graph': 'voice', 'model': 'dfn3'}, 'the noise filter back in the microphone')
    wait_for(lambda: accessible(said, 'label') is None, 'the microphone\'s banner gone')
    session.run('pw-metadata', '-n', 'bigsound-devices', '-d', '0', 'microphone')
    wait_for(lambda: 'capturing' not in session.metadata(), 'the microphone switch off')
    return captures


def fault_after_try_again(gui):
    """A plugin that fails again after Tentar de novo, as the faults unit
    tells it: `bigsound notify-faults` marks it from its fault file, the
    banner names the module, Tentar de novo in the window removes the mark
    and the chain loads again, and a second failure of the same plugin,
    the first file still standing, is marked and named again. pw-dump's
    bigsound-devices and BigSound's runtime metadata are the oracle."""
    session = gui.session
    gui.view('listen-view')
    chain = wait_for(lambda: loaded_graph(gui), 'the speakers\' chain')
    folder = session.runtime / 'bigsound/faults'
    folder.mkdir(parents=True, exist_ok=True)
    notifier = session.start([str(session.target / 'bigsound'), 'notify-faults'], 'notify-faults')
    said = ('Proteção contra estouro falhou, então o dispositivo em uso toca sem o processamento do BigSound '
            'até você tentar de novo.')
    try:
        for failure in (1, 2):
            # A file of a process that runs, as the plugin's wrapper writes it.
            (folder / f'{os.getpid()}-{failure}').write_text('big_loud', encoding='utf-8')
            wait_for(lambda: session.metadata().get('listening', {}).get('fault') == 'big_loud',
                     f'failure {failure} keeps the chain out')
            wait_for(lambda: accessible(said, 'label'), f'the banner names the module after failure {failure}')
            press('Tentar de novo', 'button')
            wait_for(lambda: 'fault.big_loud' not in session.metadata('bigsound-devices')
                     and loaded_graph(gui) == chain, f'the chain back after failure {failure}')
    finally:
        for file in folder.iterdir():
            file.unlink()
        notifier.terminate()
        notifier.wait(timeout=5)
    print('ok - the same plugin failing again after Tentar de novo is named again', flush=True)


def check_captures(gui, captures, app, work):
    """Every capture a distinct PNG of the size asked for, the app alive,
    and nothing critical in the app's log."""
    print(json.dumps({'captures': str(gui.capture), 'active': gui.cli('profile', 'active')}), flush=True)
    digests = []
    for path in captures:
        data = path.read_bytes()
        assert data[:8] == b'\x89PNG\r\n\x1a\n', path
        width, height = struct.unpack('>II', data[16:24])
        assert width >= 1200 and height >= 1000, (path, width, height)
        digests.append(hashlib.sha256(data).hexdigest())
    assert len(set(digests)) == len(digests), 'Pages and profiles must look different'
    assert gui.cli('profile', 'active') == 'BigSound'
    assert app.poll() is None
    text = (work / 'app.log').read_text(errors='replace')
    # GDK's frame clock warns when a compositor's presentation
    # feedback is late, whatever the app does.
    assert not any(level in text for level in ('CRITICAL', 'ERROR', 'Gtk-WARNING', 'Adwaita-WARNING')), text[-1000:]
    print('GTK/Wayland capture and page/profile synchronization completed.', flush=True)


def main(args):
    if not os.environ.get('WAYLAND_DISPLAY') or not os.environ.get('GUI_SESSION_RUNTIME'):
        raise SystemExit('Run inside a hidden Wayland session; see docs/VALIDATION.md, '
                         'Native high-resolution GUI captures')
    source = Path(args.source).resolve()
    target = Path(args.target).resolve()
    capture = Path(args.capture).resolve()
    capture.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='bigsound-gui-') as temporary:
        work = Path(temporary)
        session = prepare(source, target, work, args.theme)
        gui = Gui(session, capture, args.theme)
        try:
            app = start_app(gui, source, work)
            captures = home_page(gui, work)
            captures += output_level(gui, work)
            captures += listen_pages(gui)
            captures += som_original(gui)
            captures += no_sound_causes(gui)
            captures += depth_controls(gui)
            captures += window_changes(gui, work)
            captures += refusal(gui, work)
            captures += plugin_faults(gui)
            fault_after_try_again(gui)
            captures += sofa_in_window(gui, work)
            captures += mixer_pages(gui.run, gui.view, gui.shot)
            wheel_over_slider()
            captures += no_sound_fix(gui.run, gui.view, gui.shot)
            captures += sound_test(gui)
            captures += recording_question(gui)
            captures += settings_and_input(gui.run, gui.view, gui.shot)
            captures += devices_page(gui)
            captures += microphone_chain(gui, work)
            captures += microphone_calibration(gui, work)
            captures += follow_my_voice(gui, work)
            captures += listen_back(gui)
            captures += speak_page(gui, work)
            captures += only_my_voice(gui, work)
            captures += voice_gate(gui, work)
            captures += dfn3_tunings(gui, work)
            captures += level_words(gui)
            captures += home_microphone(gui, work)
            open_on_input(gui)
            captures += programs_page(gui, work)
            captures += voice_on_program(gui, work)
            device_format(gui.run, gui.view)
            captures += headphone_correction(gui, work)
            captures += hearing_test(gui, work)
            captures += play_together(gui, work)
            captures += diagnostic_report(gui, app)
            check_captures(gui, captures, app, work)
            voice_on_leaving(gui, work, app)
            devices_empty(gui, work)
        except Exception:
            for name in ['pipewire.log', 'wireplumber.log', 'pipewire-pulse.log', 'app.log', 'app-killed.log']:
                file = work / name
                if file.exists():
                    print(name + ': ' + file.read_text(errors='replace')[-2000:], flush=True)
            raise
        finally:
            session.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    root = Path(__file__).resolve().parents[1]
    parser.add_argument('--source', default=str(root))
    parser.add_argument('--target', default=str(root / 'target/release'))
    parser.add_argument('--capture', default=str(root / 'validation-output/gui'))
    parser.add_argument('--theme', choices=('light', 'dark'), default='light')
    main(parser.parse_args())
