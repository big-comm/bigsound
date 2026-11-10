#!/usr/bin/env python3
"""Stand-in for the systemd user manager on a private test session bus.

Serves the one unit the daemon follows, bigsound-filter-chain.service, with
the D-Bus calls and signals the daemon uses. StartUnit runs the command
given after `--`, StopUnit terminates it, and the unit fails when the
command exits by itself.

    fake-systemd.py [--start] [--masked] -- pipewire -c bigsound-test-chain.conf

--start starts the unit at once, as pipewire.service.wants/ does on login.
"""
import argparse
import os
import signal

import gi

gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

UNIT = 'bigsound-filter-chain.service'
UNIT_PATH = '/org/freedesktop/systemd1/unit/bigsound_2dfilter_2dchain_2eservice'
JOB_PATH = '/org/freedesktop/systemd1/job/1'
MANAGER_XML = '''<node><interface name="org.freedesktop.systemd1.Manager">
  <method name="Subscribe"/>
  <method name="LoadUnit"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="GetUnit"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="StartUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="StopUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="ResetFailedUnit"><arg type="s" direction="in"/></method>
</interface></node>'''
UNIT_XML = '''<node>
<interface name="org.freedesktop.systemd1.Unit">
  <property name="LoadState" type="s" access="read"/>
  <property name="ActiveState" type="s" access="read"/>
</interface>
<interface name="org.freedesktop.systemd1.Service">
  <property name="Result" type="s" access="read"/>
  <property name="MainPID" type="u" access="read"/>
</interface>
</node>'''


class Unit:
    def __init__(self, command, masked):
        self.command = command
        self.load_state = 'masked' if masked else 'loaded'
        self.active_state = 'inactive'
        self.result = 'success'
        self.pid = None
        self.stopping = False
        self.bus = None

    def properties(self):
        return {
            'org.freedesktop.systemd1.Unit': {'LoadState': GLib.Variant('s', self.load_state),
                                              'ActiveState': GLib.Variant('s', self.active_state)},
            'org.freedesktop.systemd1.Service': {'Result': GLib.Variant('s', self.result),
                                                 'MainPID': GLib.Variant('u', self.pid or 0)},
        }

    def changed(self, active_state, result):
        self.active_state, self.result = active_state, result
        for interface, values in self.properties().items():
            self.bus.emit_signal(None, UNIT_PATH, 'org.freedesktop.DBus.Properties', 'PropertiesChanged',
                                 GLib.Variant('(sa{sv}as)', (interface, values, [])))

    def start(self):
        if self.pid is None:
            self.stopping = False
            self.pid, *_ = GLib.spawn_async(
                self.command, flags=GLib.SpawnFlags.SEARCH_PATH | GLib.SpawnFlags.DO_NOT_REAP_CHILD)
            GLib.child_watch_add(GLib.PRIORITY_DEFAULT, self.pid, self.exited)
            self.changed('active', 'success')

    def stop(self):
        if self.pid is not None:
            self.stopping = True
            os.kill(self.pid, signal.SIGTERM)

    def exited(self, pid, status):
        GLib.spawn_close_pid(pid)
        self.pid = None
        if self.stopping:
            self.changed('inactive', 'success')
        else:
            self.changed('failed', 'signal' if os.WIFSIGNALED(status) else 'exit-code')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--start', action='store_true')
    parser.add_argument('--masked', action='store_true')
    parser.add_argument('command', nargs='+')
    args = parser.parse_args()
    unit = Unit(args.command, args.masked)
    loop = GLib.MainLoop()

    def manager_call(_bus, _sender, _path, _interface, method, parameters, invocation):
        name = parameters.unpack()[0] if parameters.n_children() else None
        if name is not None and name != UNIT:
            invocation.return_dbus_error('org.freedesktop.systemd1.NoSuchUnit', f'Unit {name} not found.')
        elif method in ('LoadUnit', 'GetUnit'):
            invocation.return_value(GLib.Variant('(o)', (UNIT_PATH,)))
        elif method == 'StartUnit' and unit.load_state == 'masked':
            invocation.return_dbus_error('org.freedesktop.systemd1.UnitMasked', f'Unit {UNIT} is masked.')
        elif method in ('StartUnit', 'StopUnit'):
            unit.start() if method == 'StartUnit' else unit.stop()
            invocation.return_value(GLib.Variant('(o)', (JOB_PATH,)))
        else:
            if method == 'ResetFailedUnit' and unit.active_state == 'failed':
                unit.changed('inactive', 'success')
            invocation.return_value(None)

    def unit_property(_bus, _sender, _path, interface, name):
        return unit.properties()[interface][name]

    def acquired(bus, _name):
        unit.bus = bus
        if args.start:
            unit.start()

    def stop_everything():
        unit.stop()
        loop.quit()
        return GLib.SOURCE_REMOVE

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    bus.register_object(
        '/org/freedesktop/systemd1', Gio.DBusNodeInfo.new_for_xml(MANAGER_XML).interfaces[0], manager_call)
    for interface in Gio.DBusNodeInfo.new_for_xml(UNIT_XML).interfaces:
        bus.register_object(UNIT_PATH, interface, None, unit_property)
    Gio.bus_own_name_on_connection(bus, 'org.freedesktop.systemd1', Gio.BusNameOwnerFlags.NONE, acquired, None)
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, stop_everything)
    loop.run()
    if unit.pid is not None:
        os.waitpid(unit.pid, 0)


if __name__ == '__main__':
    main()
