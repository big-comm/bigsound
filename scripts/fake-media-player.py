#!/usr/bin/env python3
"""A media player on the session bus, as MPRIS describes one, that plays a
stream from a child process, as a browser does. Its first track's cover is
a local file, its second's a web address; PlayPause flips its status,
Previous and Next move between the tracks, and each says so and writes its
name to a log. Arguments: the cover, the log, then the child's command.

The GUI test (test-gui.py) runs it in its private session."""
import subprocess
import sys
from pathlib import Path

from gi.repository import Gio, GLib

XML = """<node>
<interface name="org.mpris.MediaPlayer2">
<property name="Identity" type="s" access="read"/>
<property name="DesktopEntry" type="s" access="read"/>
</interface>
<interface name="org.mpris.MediaPlayer2.Player">
<method name="PlayPause"/>
<method name="Previous"/>
<method name="Next"/>
<property name="PlaybackStatus" type="s" access="read"/>
<property name="Metadata" type="a{sv}" access="read"/>
<property name="CanGoPrevious" type="b" access="read"/>
<property name="CanGoNext" type="b" access="read"/>
</interface></node>"""
cover, log = Path(sys.argv[1]), Path(sys.argv[2])
tracks = [('Faixa de teste', 'Álbum de teste', cover.as_uri()),
          ('Segunda faixa', 'Ao vivo', 'https://example.com/capa.png')]
state = {'status': 'Playing', 'track': 0}
child = subprocess.Popen(sys.argv[3:])


def player():
    title, album, art = tracks[state['track']]
    return {'PlaybackStatus': GLib.Variant('s', state['status']),
            'Metadata': GLib.Variant('a{sv}', {'xesam:title': GLib.Variant('s', title),
                                               'xesam:artist': GLib.Variant('as', ['Banda']),
                                               'xesam:album': GLib.Variant('s', album),
                                               'mpris:artUrl': GLib.Variant('s', art)}),
            'CanGoPrevious': GLib.Variant('b', state['track'] > 0),
            'CanGoNext': GLib.Variant('b', state['track'] < len(tracks) - 1)}


def get(connection, sender, path, interface, name):
    if interface == 'org.mpris.MediaPlayer2':
        return GLib.Variant('s', 'Rádio' if name == 'Identity' else 'radio-player')
    return player()[name]


def call(connection, sender, path, interface, method, parameters, invocation):
    with log.open('a', encoding='utf-8') as calls:
        calls.write(method + '\n')
    if method == 'PlayPause':
        state['status'] = 'Paused' if state['status'] == 'Playing' else 'Playing'
    else:
        state['track'] = max(0, min(len(tracks) - 1, state['track'] + (1 if method == 'Next' else -1)))
    invocation.return_value(None)
    connection.emit_signal(None, path, 'org.freedesktop.DBus.Properties', 'PropertiesChanged',
                           GLib.Variant('(sa{sv}as)', ('org.mpris.MediaPlayer2.Player', player(), [])))


bus = Gio.bus_get_sync(Gio.BusType.SESSION)
for interface in Gio.DBusNodeInfo.new_for_xml(XML).interfaces:
    bus.register_object('/org/mpris/MediaPlayer2', interface, call, get, None)
Gio.bus_own_name_on_connection(bus, 'org.mpris.MediaPlayer2.radio', Gio.BusNameOwnerFlags.NONE, None, None)
loop = GLib.MainLoop()
GLib.child_watch_add(GLib.PRIORITY_DEFAULT, child.pid, lambda *_: loop.quit())
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, 15, lambda: child.terminate() or False)
loop.run()
