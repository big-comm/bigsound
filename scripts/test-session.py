#!/usr/bin/env python3
"""Integration tests in private D-Bus/PipeWire/WirePlumber instances; no hardware monitors.

BigSound's graph runs inside two fake devices: a null sink whose graph
controls are read back from its Props, and a pipe sink whose processed
output the test reads. The private session itself is test-routing.py's
AudioSession.

Requires pipewire, pipewire-pulse, wireplumber, pactl, pw-cli/pw-dump/pw-cat
and dbus-run-session. Optional GTK smoke test uses gtk4-broadwayd (no desktop
session needed).
"""
import array
import base64
import fcntl
from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import wave


spec = importlib.util.spec_from_file_location('test_routing', Path(__file__).with_name('test-routing.py'))
routing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(routing)
wait_for = routing.wait_for

NULL = 'alsa_output.qa-null'
PIPE = 'alsa_output.qa-pipe'
BLUETOOTH = 'bluez_output.qa-bluetooth'
# Original sound: no BigSound graph on the device.
ORIGINAL = 'original'
# What BigSound's programs tell processing.lua, kept by WirePlumber across its restarts.
DEVICES = 'bigsound-devices'
BANDS = ('low', '300', '1k', '3k', '6k', 'high')
# The sharpest bend, in full scale, a move of the amount may give the tone of
# check_amount_crossfade: a step of processing.lua's crossfade bends it by
# less than half of this, gains set at once by more than twice.
CROSSFADE_BEND = .08


class Pipe:
    """Everything a pipe sink plays, as interleaved stereo floats."""

    def __init__(self, path):
        self.path, self.data, self.lock = path, bytearray(), threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        while not self.path.exists():
            time.sleep(.05)
        with open(self.path, 'rb') as fifo:
            while chunk := fifo.read(8 * 1024):
                with self.lock:
                    self.data += chunk

    def mark(self):
        with self.lock:
            return len(self.data) // 8 * 8

    def since(self, mark):
        with self.lock:
            end = len(self.data) // 8 * 8
            samples = array.array('f')
            samples.frombytes(bytes(self.data[mark:end]))
        return samples


def read_float_wav(path):
    """Channels of a 32-bit float WAV, as lists."""
    data = path.read_bytes()
    channels = int.from_bytes(data[22:24], 'little')
    start = data.index(b'data') + 8
    samples = array.array('f')
    samples.frombytes(data[start:start + int.from_bytes(data[start - 4:start], 'little')])
    return [list(samples[c::channels]) for c in range(channels)]


def write_wav(path, frames):
    """16-bit stereo at 48 kHz from interleaved `frames` bytes."""
    with wave.open(str(path), 'wb') as wav:
        wav.setnchannels(2)
        wav.setsampwidth(2)
        wav.setframerate(48000)
        wav.writeframes(frames)
    return path


NOTIFICATIONS = 'org.freedesktop.Notifications'
NOTIFICATIONS_PATH = '/org/freedesktop/Notifications'
APP_ID = 'com.bigcommunity.BigSound'


class Notifications:
    """A desktop's notification server on the private bus: it keeps what it is
    sent and answers as the specification says. Needs PyGObject."""

    XML = ('<node><interface name="org.freedesktop.Notifications">'
           '<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>'
           '<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>'
           '<arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>'
           '<arg type="u" direction="out"/></method>'
           '<method name="CloseNotification"><arg type="u" direction="in"/></method>'
           '</interface></node>')

    def __init__(self, gio, glib):
        self.gio, self.glib = gio, glib
        self.sent, self.closed, self.lock = [], [], threading.Lock()
        ready = threading.Event()
        threading.Thread(target=self.serve, args=(ready,), daemon=True).start()
        assert ready.wait(5), 'notification server'

    def serve(self, ready):
        context = self.glib.MainContext.new()
        context.push_thread_default()
        self.bus = self.gio.bus_get_sync(self.gio.BusType.SESSION)
        interface = self.gio.DBusNodeInfo.new_for_xml(self.XML).interfaces[0]
        self.bus.register_object(NOTIFICATIONS_PATH, interface, self.called, None, None)
        self.own(NOTIFICATIONS)
        ready.set()
        self.glib.MainLoop.new(context, False).run()

    def own(self, name, release=False):
        """Own `name` on the bus, or with `release` let it go."""
        method, args = ('ReleaseName', ('(s)', (name,))) if release else ('RequestName', ('(su)', (name, 4)))
        self.bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus', method,
                           self.glib.Variant(*args), None, self.gio.DBusCallFlags.NONE, 2000, None)

    def called(self, _bus, _sender, _path, _interface, method, params, invocation):
        with self.lock:
            if method == 'Notify':
                self.sent.append(params.unpack())
                reply = self.glib.Variant('(u)', (len(self.sent),))
            else:
                self.closed.append(params.unpack()[0])
                reply = None
        invocation.return_value(reply)

    def click(self, notification, token):
        """What a desktop sends when the person clicks the notification."""
        self.emit('ActivationToken', notification, token)
        self.emit('ActionInvoked', notification, 'default')

    def emit(self, signal, notification, text):
        """Send `signal` of the server about `notification`, with `text`: an
        action's key, or a token."""
        self.bus.emit_signal(None, NOTIFICATIONS_PATH, NOTIFICATIONS, signal,
                             self.glib.Variant('(us)', (notification, text)))

    def counts(self):
        with self.lock:
            return len(self.sent), list(self.closed)


class Session(routing.AudioSession):
    """The session test's devices and the readings it checks."""

    def __init__(self, target, root, tmp):
        super().__init__(target, root, tmp, GSETTINGS_BACKEND='memory', GTK_A11Y='none', GTK_USE_PORTAL='0',
                         GIO_USE_VFS='local')
        self.profiles = self.config / 'bigsound/profiles'
        self.profiles.mkdir(parents=True)
        for profile in (root / 'crates/core/data/profiles').glob('*.json'):
            shutil.copy(profile, self.profiles)
        self.adjusted = self.config / 'bigsound/device-controls.json'
        # Set by boot and check_profiles.
        self.pipewire = self.pipe = self.pipe_module = self.expected = None
        # An impulse on the left at 0.5 s, one on the right at 1 s, of
        # 8192/32768 each.
        impulses = array.array('h', bytes(4 * 72000))
        impulses[2 * 24000] = impulses[2 * 48000 + 1] = 8192
        self.impulses = write_wav(tmp / 'impulses.wav', impulses.tobytes())
        tools = tmp / 'tools'
        tools.mkdir()
        # The user manager `bigsound notify-faults` asks to open the window:
        # it refuses, saying what it was asked, which notify-faults logs.
        # Its sandbox leaves no file it could write.
        launcher = tools / 'systemd-run'
        launcher.write_text('#!/bin/sh\necho "asked: $*" >&2\nexit 1\n')
        launcher.chmod(0o755)
        self.env['PATH'] = str(tools) + os.pathsep + self.env.get('PATH', os.defpath)

    @contextlib.contextmanager
    def hold_lock(self):
        """Hold the lock every writer of the files under ~/.config/bigsound
        takes, as another program changing them would."""
        with open(self.config / 'bigsound/.lock', 'a', encoding='utf-8') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def cli(self, *args, ok=True):
        """The output of `bigsound args`; with `ok` false, the check that it refuses them."""
        if not ok:
            assert self.call(str(self.target / 'bigsound'), *args).returncode != 0, args
            return None
        return self.run(str(self.target / 'bigsound'), *args).strip()

    def node(self, name):
        return next((o['id'] for o in self.node_objects() if o['info']['props'].get('node.name') == name), None)

    def live_controls(self, name):
        return next((routing.controls_of(o) for o in self.node_objects()
                     if o['info']['props'].get('node.name') == name), {})

    def profile_is_live(self, params):
        actual = self.live_controls(NULL)
        if 'bighrtf:mode' in params and 'bighrtf:amount' not in params:
            # The HRTF gains follow the mode and the amount together.
            params = dict(params, **{'bighrtf:amount': float(self.cli('get', 'bighrtf:amount'))})
        for internal, expected in routing.internal_controls(params).items():
            live = actual.get(internal)
            if live is None or not math.isfinite(live) or abs(live - expected) > 1e-5 * max(1, abs(expected)):
                return False
        return True

    def null_sink(self):
        self.run('pw-cli', 'create-node', 'adapter',
                 '{ factory.name = support.null-audio-sink node.name = ' + NULL + ' media.class = Audio/Sink '
                 'audio.position = [ FL FR ] object.linger = true device.api = alsa priority.driver = 1000 }')
        wait_for(lambda: self.node(NULL), 'null device')

    def silence(self, seconds):
        # Written once: rewriting it truncates the file under a player still
        # reading it, which then ends and leaves its output suspended.
        path = self.tmp / f'silence-{seconds}.wav'
        return path if path.exists() else write_wav(path, bytes(4 * 48000 * seconds))

    def pipe_device(self):
        """The pipe device, whose processed output `pipe` reads."""
        fifo = self.tmp / 'device.fifo'
        self.pipe_module = self.run('pactl', 'load-module', 'module-pipe-sink', f'file={fifo}', f'sink_name={PIPE}',
                                    'format=float32le', 'rate=48000', 'channels=2',
                                    'sink_properties=device.api=alsa').strip()
        self.pipe = Pipe(fifo)
        wait_for(lambda: self.node(PIPE), 'pipe device')

    def reconnect_pipe(self):
        """The pipe device goes away and comes back: a new node."""
        self.run('pactl', 'unload-module', self.pipe_module)
        wait_for(lambda: not self.node(PIPE), 'pipe device gone')
        self.pipe_device()

    def entry(self, key, prefix='device.'):
        """The entry of device `key` in bigsound-devices, or with prefix 'output.'
        what the person said of output `key`, as a dict; None without one."""
        value = self.metadata(DEVICES).get(prefix + key)
        return json.loads(value) if isinstance(value, str) else value

    def listening(self):
        """What processing.lua says of the default output: its key, description and graph."""
        return self.metadata().get('listening') or {}

    def holds_entry(self, name, key=None):
        """`name`'s graph reports the controls of its entry, that of device `key` (by default its own)."""
        entry = self.entry(key or name) or {}
        live = self.live_controls(name)
        return bool(entry.get('params')) and all(
            abs(live.get(control, math.nan) - value) <= 1e-5 * max(1, abs(value))
            for control, value in entry['params'].items())

    def graph_voicing(self):
        """The voicing whose set the graph of the output in use holds, None
        for none."""
        _, _, voicing = self.listening().get('graph', '').partition('/')
        return voicing or None

    def head_model_loaded(self, model, azimuth=47, elevation=0, voicing='separated'):
        """The pipe device, in use, holds `model`'s set of `voicing` at the
        angle and the controls of its entry."""
        return (self.listening().get('graph') == f'{model}@{azimuth},{elevation}/{voicing}'
                and self.listening().get('key') == PIPE and self.holds_entry(PIPE))

    def neutral_modules(self):
        """Every module but the HRTF passes the sound unchanged."""
        for name, value in [('bigbass:mix', 0), ('bigbass:loudness_db', 0), ('bigclarity:mix', 0),
                            ('bigspace:width', 1), ('bigcross:amount', 0), ('bigloud:amount', 0)]:
            self.cli('set', name, str(value))
        for band in BANDS:
            self.cli('set', 'bigeq:' + band, '0')

    def capture_impulses(self, name):
        mark = self.pipe.mark()
        self.start(['pw-cat', '--playback', '--target', PIPE, str(self.impulses)], f'ir-source-{name}').wait(timeout=10)
        time.sleep(.3)
        captured = self.pipe.since(mark)
        return captured[0::2], captured[1::2]

    def plays_unchanged(self, name):
        """The impulses come out of the pipe device bit-exact: no graph in its
        converter. `name` names the player's log."""
        left, right = self.capture_impulses(name)
        return [x for x in left if x != 0.0] == [.25] and [x for x in right if x != 0.0] == [.25]

    def set_on_pipe(self, name, value):
        """Set control `name` with the pipe device in use, once its graph
        holds its entry: processing.lua applies it after the command answers."""
        self.cli('set', name, str(value))
        wait_for(lambda: self.holds_entry(PIPE), f'{name} {value} on the pipe device')

    def impulse_errors(self, log, voicing, sets, built=None):
        """Capture the impulses through the pipe device: how far, in dB, the
        capture is from each of `sets`, (subject, angle) pairs, in `voicing`
        (None for the dry path alone). The first subject's responses come
        from folder `built` when given. `log` names the player's log."""
        left, right = self.capture_impulses(log)
        errors = {}
        for files, at in sets:
            path = (built / f'hrir-{at}-{voicing}.wav' if built and files == sets[0][0]
                    else self.root / f'data/hrir/sadie-{files}-{at}-{voicing}.wav')
            ll, rl, lr, rr = [[1.0], [0.0], [0.0], [1.0]] if voicing is None else read_float_wav(path)
            expected_left = [0.0] * (24000 + len(ll))
            expected_right = list(expected_left)
            for i in range(len(ll)):
                expected_left[i] += .25 * ll[i]
                expected_left[24000 + i] += .25 * rl[i]
                expected_right[i] += .25 * lr[i]
                expected_right[24000 + i] += .25 * rr[i]
            # The capture starts at an arbitrary frame: align the largest peaks.
            offset = max(range(len(left)), key=lambda i: abs(left[i])) - max(range(len(expected_left)), key=lambda i: abs(expected_left[i]))
            assert 0 <= offset and offset + len(expected_left) <= len(left), offset
            error = sum((left[offset + i] - expected_left[i]) ** 2 + (right[offset + i] - expected_right[i]) ** 2 for i in range(len(expected_left)))
            energy = sum(x * x for x in expected_left + expected_right)
            errors[files, at] = 10 * math.log10(max(error, 1e-30) / energy)
        return errors

    def check_impulses(self, subject, built=None, angle='az47-el0'):
        """Every mode plays the responses of SADIE II `subject` at `angle`, or
        those built from its SOFA file into folder `built`, and not the other
        head's, nor its own at the default angle. The whole HRTF path
        plays while it listens; the amount comes back after."""
        amount = self.cli('get', 'bighrtf:amount')
        self.set_on_pipe('bighrtf:amount', 1)
        others = {'d1': 'd2', 'd2': 'd1'}
        unlike = [(others[subject], angle)] + ([(subject, 'az47-el0')] if angle != 'az47-el0' else [])
        for mode, name in ((0, None), (1, 'natural'), (2, 'intense'), (3, 'separated')):
            self.set_on_pipe('bighrtf:mode', mode)
            # Each mode loads the graph again with its voicing's set, none
            # for 0; at the whole amount every voicing has the same gains.
            wait_for(lambda name=name: self.graph_voicing() == name and self.holds_entry(PIPE), f'the graph of mode {mode}')
            errors = self.impulse_errors(f'hrtf-{subject}-{mode}', name, [(subject, angle)] + unlike, built)
            assert errors[subject, angle] < -40, (subject, mode, errors)
            if name is not None:
                assert all(errors[other] > -20 for other in unlike), (subject, mode, errors)
            missed = ', '.join(f'{files} {at}: {errors[files, at]:.0f} dB' for files, at in unlike)
            print(f'HRTF {subject} {angle} mode {mode}: captured left and right impulse responses match the '
                  f'{"built" if built else "shipped"} ones within {errors[subject, angle]:.0f} dB '
                  f'(the others: {missed})')
        self.set_on_pipe('bighrtf:amount', amount)

    def check_blend(self, subject, angle):
        """Intense and separated at half the amount play the dry impulse 99
        samples (DRY_DELAY) after the start of the set, both with the gains
        the graph reports: the dry path is aligned in the live graph."""
        amount = self.cli('get', 'bighrtf:amount')
        for mode, voicing in ((2, 'intense'), (3, 'separated')):
            self.check_blend_voicing(subject, angle, mode, voicing)
        self.set_on_pipe('bighrtf:amount', amount)

    def check_blend_voicing(self, subject, angle, mode, voicing):
        """check_blend for `mode`, whose `voicing` set plays through mixer inputs 2 and 3."""
        self.set_on_pipe('bighrtf:mode', mode)
        self.set_on_pipe('bighrtf:amount', 0.5)
        live = self.live_controls(PIPE)
        dry_gain, wet_gain = live['hrtf_l:Gain 1'], live['hrtf_l:Gain 2']
        assert dry_gain > 0 and abs(wet_gain / dry_gain - 1) < 1e-6, live
        left, right = self.capture_impulses(f'blend-{subject}-{voicing}')
        ll, rl, lr, rr = read_float_wav(self.root / f'data/hrir/sadie-{subject}-{angle}-{voicing}.wav')
        errors = {}
        for dry_delay in (98, 99, 100):
            expected_left = [0.0] * (24000 + len(ll))
            expected_right = list(expected_left)
            for i in range(len(ll)):
                expected_left[i] += .25 * wet_gain * ll[i]
                expected_left[24000 + i] += .25 * wet_gain * rl[i]
                expected_right[i] += .25 * wet_gain * lr[i]
                expected_right[24000 + i] += .25 * wet_gain * rr[i]
            expected_left[dry_delay] += .25 * dry_gain
            expected_right[24000 + dry_delay] += .25 * dry_gain
            # The capture starts at an arbitrary frame: align the largest
            # peaks, then take the best of the frames around.
            peak = (max(range(len(left)), key=lambda i: abs(left[i]))
                    - max(range(len(expected_left)), key=lambda i: abs(expected_left[i])))
            energy = sum(x * x for x in expected_left + expected_right)
            errors[dry_delay] = min(
                10 * math.log10(max(sum((left[offset + i] - expected_left[i]) ** 2
                                        + (right[offset + i] - expected_right[i]) ** 2
                                        for i in range(len(expected_left))), 1e-30) / energy)
                for offset in range(max(peak - 3, 0), peak + 4))
        assert errors[99] < -40 and errors[98] > -30 and errors[100] > -30, errors
        print(f'HRTF blend {subject} {angle} {voicing} at 50 %: the capture matches the set and a dry impulse '
              f'99 samples in within {errors[99]:.0f} dB (98: {errors[98]:.0f} dB, 100: {errors[100]:.0f} dB)')

    def dump_state(self):
        print(self.run('pactl', 'list', 'short', 'sinks', ok=False), file=sys.stderr)
        print(self.run('pw-link', '-l', ok=False), file=sys.stderr)
        print('Live controls at failure: ' + json.dumps(self.live_controls(NULL), sort_keys=True), file=sys.stderr)
        if self.expected is not None:
            print('Expected profile controls: ' + json.dumps(self.expected, sort_keys=True), file=sys.stderr)
        for log in self.tmp.glob('*.log'):
            text = log.read_text(errors='replace')
            print(log.name + ':\n' + text[-2000:], file=sys.stderr)


def boot(s):
    """Both devices, processing turned on, and a live graph in the null
    device."""
    s.pipewire = s.start_audio()
    s.null_sink()
    s.pipe_device()
    # The selection is refused until WirePlumber publishes `default` and
    # Pulse lists the sink.
    wait_for(lambda: 'Found' in s.run('pw-metadata', '-n', 'default', ok=False), 'default metadata')
    wait_for(lambda: NULL in s.run('pactl', 'list', 'short', 'sinks', ok=False), 'the null device in Pulse')
    s.run('pactl', 'set-default-sink', NULL)
    # A WirePlumber with no state holds no on/off choice, which is off
    # until a writer publishes the files.
    wait_for(lambda: 'Found' in s.run('pw-metadata', '-n', DEVICES, ok=False), 'bigsound-devices')
    s.cli('enable')
    # A graph reports its controls once it has run.
    s.start(['pw-cat', '--playback', '--target', NULL, str(s.silence(600))], 'null-player')
    wait_for(lambda: 'bigbass:mix' in s.live_controls(NULL), 'BigSound graph in the null device')
    wait_for(lambda: 'graph: live' in s.cli('status'), 'live graph reported')


PORTS = 'alsa_output.fake_ports.analog-stereo'


def check_device_key(s):
    """A card whose output has a socket named as ALSA's profiles name ports
    and one named as UCM does: after each switch, processing.lua names the
    default output by the key a Pulse client builds, and a control changed
    there is remembered under it."""
    fake_card = s.tmp / 'fake-card'
    s.run('cc', '-std=gnu11', '-O1', '-o', str(fake_card), str(s.root / 'scripts/fake-card.c'),
          *s.run('pkg-config', '--cflags', '--libs', 'libpipewire-0.3').split(), timeout=60)
    s.start([str(fake_card), 'ports'], 'card-ports')
    wait_for(lambda: PORTS in s.run('pactl', 'list', 'short', 'sinks'), 'the card with two sockets')
    s.run('pactl', 'set-default-sink', PORTS)

    def pulse_key():
        sink = next(sink for sink in json.loads(s.run('pactl', '-f', 'json', 'list', 'sinks')) if sink['name'] == PORTS)
        return f'{sink["name"]}::{sink["active_port"]}'

    def listening_key():
        return (s.metadata().get('listening') or {}).get('key')

    for port in ('[Out] Headphones', 'analog-output-headphones', '[Out] Headphones'):
        s.run('pactl', 'set-sink-port', PORTS, port)
        wait_for(lambda port=port: pulse_key() == f'{PORTS}::{port}', f'pipewire-pulse on {port}')
        wait_for(lambda: listening_key() == pulse_key(), f'listening names {port}')
    wait_for(lambda: f'[{PORTS}]' in s.cli('status'), 'the card in use')
    s.cli('set', 'bigbass:mix', '0.2')
    wait_for(lambda: s.adjusted.exists() and f'{PORTS}::[Out] Headphones' in s.adjusted.read_text(),
             'the control remembered under the UCM key')
    print('Device key: listening names the default output <sink>::<active port> across switches between '
          'an ALSA-profile and a UCM socket, and a control is remembered under it')
    check_socket_entries(s)
    s.run('pactl', 'set-default-sink', NULL)
    wait_for(lambda: f'[{NULL}]' in s.cli('status'), 'the null device in use again')


def check_socket_entries(s):
    """Each socket of the card in use has an entry of its own, the chain
    with a control on one and Original sound on the other; a switch between
    them gives the output the entry of the socket it plays through, with
    no BigSound program running."""
    player = s.start(['pw-cat', '--playback', '--target', PORTS, str(s.silence(600))], 'ports-player')

    def plays(port, mix):
        """The output's graph holds `mix` on its BigBass, or no graph for None."""
        live = s.live_controls(PORTS)
        held = live.get('bigbass:mix') == mix if mix is not None else not live
        return s.listening().get('key') == f'{PORTS}::{port}' and held

    # The command reads each socket's controls once processing.lua tells
    # of the switch: none changed on the ALSA one, BigBass at 0.2 on the UCM one.
    s.run('pactl', 'set-sink-port', PORTS, 'analog-output-headphones')
    wait_for(lambda: '(adjusted)' not in s.cli('status'), 'the command on the ALSA socket')
    s.cli('set', 'bigbass:mix', '0.125')
    s.run('pactl', 'set-sink-port', PORTS, '[Out] Headphones')
    wait_for(lambda: float(s.cli('get', 'bigbass:mix')) == .2, 'the command on the UCM socket')
    s.cli('profile', 'apply', ORIGINAL)
    wait_for(lambda: plays('[Out] Headphones', None), 'Original sound on the UCM socket')
    for port, mix in (('analog-output-headphones', .125), ('[Out] Headphones', None),
                      ('analog-output-headphones', .125)):
        s.run('pactl', 'set-sink-port', PORTS, port)
        wait_for(lambda port=port, mix=mix: plays(port, mix), f'{port} plays its own entry')
    player.terminate()
    player.wait(timeout=5)
    print('Ports: switching sockets on the output in use gives each its own entry, '
          'the chain with its control on one and no graph in Original sound on the other')


# The units of systemd's own a user manager needs to start BigSound's,
# without any of the host's.
MANAGER_UNITS = {
    'basic.target': '[Unit]\nDescription=Basic System\n',
    'default.target': '[Unit]\nDescription=Main User Target\n',
    'shutdown.target': '[Unit]\nDescription=Shutdown\nDefaultDependencies=no\n',
    'exit.target': ('[Unit]\nDescription=Exit the Session\nDefaultDependencies=no\n'
                    'Requires=systemd-exit.service\nAfter=systemd-exit.service\n'),
    # Every unit stops before it: its slice is not one shutdown.target stops.
    'systemd-exit.service': ('[Unit]\nDescription=Exit the Session\nDefaultDependencies=no\n'
                             'Requires=shutdown.target\nAfter=shutdown.target\nSuccessAction=exit-force\n'
                             '[Service]\nType=oneshot\nExecStart=/usr/bin/true\nSlice=-.slice\n'),
}
SYSTEMD = Path('/usr/lib/systemd/systemd')


class SessionSystemd:
    """A systemd user manager of the session's own, on its runtime directory
    and bus, that loads BigSound's units as shipped (ExecStart pointed at
    the build), a wireplumber.service that runs the session's WirePlumber,
    and the few of systemd's a manager needs, nothing of the host's. Its
    output and its units' go to user-manager.log."""

    def __init__(self, s):
        self.s = s
        units = s.tmp / 'units'
        units.mkdir()
        for name, unit in MANAGER_UNITS.items():
            (units / name).write_text(unit)
        (units / 'wireplumber.service').write_text(
            '[Unit]\nDescription=WirePlumber of the test session\n[Service]\n'
            f'ExecStart={shutil.which("wireplumber", path=s.env["PATH"])}\n'
            f'StandardOutput=append:{s.tmp / "wireplumber.log"}\nStandardError=inherit\n')
        self.shipped = []
        for unit in sorted((s.root / 'crates/cli/data').iterdir()):
            copy = units / unit.name
            copy.write_text(unit.read_text().replace('ExecStart=/usr/bin/bigsound ',
                                                     f'ExecStart={s.target / "bigsound"} '))
            self.shipped.append(copy)
        # `systemctl --user enable` links in the configuration directory,
        # searched first.
        self.env = dict(s.env, SYSTEMD_UNIT_PATH=f'{s.config / "systemd/user"}:{units}')
        # The units' output goes to the manager's, never to the host's
        # journal; the manager reads this again at each reload.
        (s.config / 'systemd').mkdir(parents=True, exist_ok=True)
        (s.config / 'systemd/user.conf').write_text(
            '[Manager]\nDefaultStandardOutput=inherit\nDefaultStandardError=inherit\n')
        self.log = s.tmp / 'user-manager.log'
        self.process = s.start([str(SYSTEMD), '--user', '--unit=basic.target', '--log-target=console'],
                               'user-manager', self.env)
        wait_for(lambda: self.call('is-system-running').stdout.strip() in ('running', 'degraded'), 'user manager')
        # The manager gives its units a PATH of its own.
        self.run('set-environment', 'PATH=' + s.env['PATH'])

    def call(self, *args):
        # Callers read the exit status themselves.
        return subprocess.run(['systemctl', '--user', *args], check=False, env=self.env, capture_output=True,
                              text=True, timeout=15)

    def run(self, *args):
        result = self.call(*args)
        assert result.returncode == 0, (args, result.stderr)
        return result.stdout.strip()

    def show(self, unit, *names):
        """Properties of `unit`, by name."""
        lines = self.run('show', unit, '-p', ','.join(names)).splitlines()
        return dict(line.split('=', 1) for line in lines)

    def ran(self, unit, after=None):
        """`unit` ran to its end with success, in an invocation other than `after`."""
        shown = self.show(unit, 'InvocationID', 'ActiveState', 'Result', 'ExecMainExitTimestampMonotonic')
        done = shown['ActiveState'] == 'inactive' and shown['ExecMainExitTimestampMonotonic'] != '0'
        return done and shown['Result'] == 'success' and shown['InvocationID'] not in ('', after)

    def close(self):
        """Stop every unit, WirePlumber's included, and the manager."""
        wireplumber = int(self.show('wireplumber.service', 'MainPID')['MainPID'])
        self.run('exit')
        self.process.wait(timeout=15)
        assert wireplumber == 0 or not Path(f'/proc/{wireplumber}').exists(), 'WirePlumber outlived its manager'


def check_units(s):
    """BigSound's units as shipped. bigsound-sync.service runs `bigsound
    sync` at each start of WirePlumber: it publishes a mirror WirePlumber
    lost and a bundled profile the package changed. bigsound-faults.path
    keeps `bigsound notify-faults` running while a plugin fault stands; it
    notifies once per module, removes the file of a process that is gone,
    and exits once the faults end. They run in a user manager of the
    session's own; without systemd, `bigsound sync` runs alone."""
    cli = s.cli
    cli('profile', 'apply', 'Headphones')
    wait_for(lambda: (s.entry(NULL) or {}).get('chosen') is True, 'Headphones chosen for the null device')
    # The mirror as sync leaves it: the microphones' entries, from the
    # microphone app's settings, come with it.
    cli('sync')
    before = {key: value for key, value in s.metadata(DEVICES).items() if key != 'revision'}
    assert before.get(routing.MICROPHONE_SWITCH) == 1 and routing.EVERY_MICROPHONE in before, before
    s.stop_wireplumber()
    # WirePlumber starts without its state, as after losing it.
    (s.tmp / 'state/wireplumber' / DEVICES).unlink(missing_ok=True)
    if not SYSTEMD.exists() or not shutil.which('systemctl'):
        s.start_wireplumber()
        cli('sync')
        assert {key: value for key, value in s.metadata(DEVICES).items() if key != 'revision'} == before
        cli('profile', 'auto')
        print('Units skipped: no systemd user manager here; bigsound sync, run alone, publishes the mirror '
              'WirePlumber lost')
        return
    manager = SessionSystemd(s)
    verified = subprocess.run(['systemd-analyze', '--user', 'verify', *map(str, manager.shipped)], check=False,
                              env=manager.env, capture_output=True, text=True, timeout=30)
    assert verified.returncode == 0 and not verified.stderr.strip(), verified.stderr
    manager.run('enable', 'bigsound-sync.service', 'bigsound-faults.path')
    links = s.config / 'systemd/user'
    assert (links / 'wireplumber.service.wants/bigsound-sync.service').is_symlink()
    assert (links / 'default.target.wants/bigsound-faults.path').is_symlink()
    manager.run('daemon-reload')
    manager.run('start', 'default.target', 'wireplumber.service')
    wait_for(lambda: manager.ran('bigsound-sync.service'), 'bigsound-sync.service run as WirePlumber starts')
    published = s.metadata(DEVICES)
    assert {key: value for key, value in published.items() if key != 'revision'} == before, published
    print('Units: bigsound-sync.service ran in the user manager once WirePlumber started, and published again '
          'the mirror WirePlumber lost')

    check_changed_profile_synced(s, manager)
    check_faults_path(s, manager)
    manager.close()
    s.start_wireplumber()
    # A change needs the device in use, which WirePlumber names a moment
    # after it starts.
    wait_for(lambda: f'[{NULL}]' in cli('status'), 'null device in use')
    cli('profile', 'auto')


def check_changed_profile_synced(s, manager):
    """The package changes a bundled profile while WirePlumber keeps the
    entry it rendered before, once its state holds it: a WirePlumber restart
    runs bigsound-sync.service again, which publishes the changed one."""
    state = s.tmp / 'state/wireplumber' / DEVICES
    wait_for(lambda: state.is_file() and 'revision=' in state.read_text(), 'the mirror kept by WirePlumber')
    headphones = next(p for p in s.profiles.glob('*.json') if json.loads(p.read_text())['name'] == 'Headphones')
    shipped = headphones.read_text()
    profile = json.loads(shipped)
    assert profile['params']['bigeq:1k'] == 4, profile['params']
    profile['params']['bigeq:1k'] = 5
    headphones.write_text(json.dumps(profile))
    first = manager.show('bigsound-sync.service', 'InvocationID')['InvocationID']
    revision = int(s.metadata(DEVICES)['revision'])
    manager.run('restart', 'wireplumber.service')
    wait_for(lambda: manager.ran('bigsound-sync.service', after=first), 'bigsound-sync.service run again')
    entry = s.entry(NULL)
    assert entry['params']['bigeq:1k'] == 5, entry
    assert int(s.metadata(DEVICES)['revision']) == revision + 1, (revision, s.metadata(DEVICES))
    wait_for(lambda: s.live_controls(NULL).get('bigeq:1k') == 5, 'the changed profile in the null device')
    headphones.write_text(shipped)
    s.cli('sync')
    assert s.entry(NULL)['params']['bigeq:1k'] == 4
    print('Units: a WirePlumber restart runs bigsound-sync.service again, which publishes a bundled profile '
          'the package changed, its revision one up, and the graph plays it')


def check_faults_path(s, manager):
    """bigsound-faults.path watches the faults directory, the user's alone:
    a fault of a process that is gone is removed and nothing told, and a
    live one is notified (see check_fault_notification)."""
    path = manager.show('bigsound-faults.path', 'ActiveState')
    faults = s.runtime / 'bigsound/faults'
    assert path['ActiveState'] == 'active' and faults.is_dir() and faults.stat().st_mode & 0o777 == 0o700, path
    stale = faults / '4194304-1'
    stale.write_bytes(b'big_eq')
    wait_for(lambda: not stale.exists() and manager.ran('bigsound-faults.service'), 'the stale fault removed')
    try:
        import gi
        gi.require_version('Gio', '2.0')
        from gi.repository import Gio, GLib
    except (ImportError, ValueError):
        print('Units: fault notification skipped: install python-gobject to serve notifications on the '
              'private bus')
        gi = None
    if gi:
        check_fault_notification(s, manager, Notifications(Gio, GLib), faults)
    else:
        live = faults / f'{s.pipewire.pid}-7f00dd'
        live.write_bytes(b'big_loud')
        wait_for(lambda: 'fault.big_loud' in s.metadata(DEVICES), 'the plugin marked')
        live.unlink()
    assert manager.show('bigsound-faults.path', 'Result')['Result'] == 'success'
    # The live fault marked BigLoud from its sandbox: the output in use
    # plays without the chain until the mark is reset.
    wait_for(lambda: s.listening().get('fault') == 'big_loud', 'the chain kept out of the output')
    assert s.listening().get('graph') == ORIGINAL, s.listening()
    assert s.cli('reset-faults') == 'big_loud'
    wait_for(lambda: 'bigbass:mix' in s.live_controls(NULL), 'the chain back after reset-faults')
    # WirePlumber saves the mirror a second after a change, before it stops.
    state = s.tmp / 'state/wireplumber' / DEVICES
    wait_for(lambda: 'fault.' not in state.read_text(encoding='utf-8'), 'the reset saved')


def check_fault_notification(s, manager, server, faults):
    """One notification per module that fails, from the notify-faults the
    path unit starts; it stands while the mark does, after the failed
    instances are gone, and its Try again removes the mark, withdraws it,
    and lets notify-faults exit; none while the window is open; a click
    opens the window."""
    first = manager.show('bigsound-faults.service', 'InvocationID')['InvocationID']
    loud = faults / f'{s.pipewire.pid}-7f00bb'
    loud.write_bytes(b'big_loud')
    wait_for(lambda: server.counts()[0] == 1, 'failure notification')
    assert manager.show('bigsound-faults.service', 'ActiveState')['ActiveState'] == 'active'
    app_name, replaces, icon, _summary, body, actions, hints, _timeout = server.sent[0]
    assert (app_name, replaces, icon, actions[0]) == ('BigSound', 0, APP_ID, 'default'), server.sent
    # The test session runs in the C locale: the window's own words.
    assert actions[2:] == ['reset-faults', 'Try again'], server.sent
    assert hints == {'desktop-entry': APP_ID} and body, server.sent
    # The same module failing in another graph while the fault stands, and
    # the file of a process that is gone: no second notification.
    other = faults / f'{s.pipewire.pid}-7f00cc'
    other.write_bytes(b'big_loud')
    stale = faults / '4194304-2'
    stale.write_bytes(b'big_eq')
    wait_for(lambda: not stale.exists(), 'the stale fault removed while one stands')
    assert not routing.holds_for(lambda: server.counts()[0] > 1, 0, 1.5), server.sent
    server.click(1, 'token-for-the-window')
    # The launcher's words come through notify-faults' redacted warning, where
    # a home folder reads as ~ (core's redact.rs).
    window = re.sub(r'^(/home/[^/]+|' + re.escape(str(Path.home())) + r')(?=/)', '~', str(s.target / 'bigsound-app'))
    asked = 'asked: --user --collect --quiet --setenv=XDG_ACTIVATION_TOKEN=token-for-the-window -- ' + window
    wait_for(lambda: asked in manager.log.read_text(errors='replace'), 'window opened')
    wait_for(lambda: 'fault.big_loud' in s.metadata(DEVICES), 'the plugin marked')
    # The failed instances go with their graph; the mark keeps the chain
    # out, so the notification stands.
    loud.unlink()
    other.unlink()
    assert not routing.holds_for(lambda: server.counts()[1], 0, 1.5), server.counts()
    assert manager.show('bigsound-faults.service', 'ActiveState')['ActiveState'] == 'active'
    server.emit('ActionInvoked', 1, 'reset-faults')
    wait_for(lambda: 'fault.big_loud' not in s.metadata(DEVICES), 'Try again removed the mark')
    wait_for(lambda: server.counts()[1] == [1], 'notification withdrawn')
    wait_for(lambda: manager.ran('bigsound-faults.service', after=first), 'notify-faults exits')
    # With the window open, it shows the failure itself.
    first = manager.show('bigsound-faults.service', 'InvocationID')['InvocationID']
    server.own(APP_ID)
    loud.write_bytes(b'big_loud')
    wait_for(lambda: manager.show('bigsound-faults.service', 'ActiveState')['ActiveState'] == 'active',
             'notify-faults started with the window open')
    assert not routing.holds_for(lambda: server.counts()[0] > 1, 0, 1.5), server.sent
    loud.unlink()
    server.own(APP_ID, release=True)
    wait_for(lambda: manager.ran('bigsound-faults.service', after=first), 'notify-faults exits again')
    print('Units: bigsound-faults.path starts notify-faults with a fault: one notification per failing module, '
          'standing with the mark, whose Try again removes the mark and withdraws it; none with the window open, '
          'a click opens the window; the file of a process that is gone removed, and notify-faults exits once '
          'no fault and no notification stands')


def check_controls_and_depth(s):
    cli = s.cli
    # 29 controls and the depth alias.
    assert len(cli('list').splitlines()) == 30
    # Profiles installed on the host (/usr/share/bigsound/profiles)
    # are listed too.
    bundle = {json.loads(p.read_text())['name'] for p in (s.root / 'crates/core/data/profiles').glob('*.json')}
    assert len(bundle) == 6 and bundle <= set(cli('profile', 'list').splitlines())

    cli('set', 'bigbass:mix', '0.25')
    assert float(cli('get', 'bigbass:mix')) == .25
    wait_for(lambda: s.live_controls(NULL).get('bigbass:mix') == .25, 'live control update')
    for value in ('nan', 'inf', '-0.1', '1.1'):
        cli('set', 'bigbass:mix', value, ok=False)
    for name in (' ', ' lead', 'x' * 65, 'tab\there'):
        cli('profile', 'save', name, ok=False)

    # Depth: Soft, Natural and Intense are the natural, separated and intense
    # voicings at 30°, 47° and 47°; every depth turns the crossfeed off, the
    # elevation stays, and an amount of 0 becomes the default, 0.5.
    assert float(cli('get', 'depth')) == 2
    cli('set', 'bighrtf:elevation', '15')
    cli('set', 'bighrtf:amount', '0')
    cli('set', 'bigcross:amount', '0.4')
    for depth, controls, azimuth in ((1, {'bigcross:amount': 0, 'bighrtf:mode': 1}, 30),
                                     (2, {'bigcross:amount': 0, 'bighrtf:mode': 3}, 47),
                                     (3, {'bigcross:amount': 0, 'bighrtf:mode': 2}, 47),
                                     (0, {'bigcross:amount': 0, 'bighrtf:mode': 0}, 47)):
        cli('set', 'depth', str(depth))
        assert float(cli('get', 'depth')) == depth
        assert (float(cli('get', 'bighrtf:azimuth')), float(cli('get', 'bighrtf:elevation'))) == (azimuth, 15)
        # Soft brings the amount from 0 to 0.5, which stays.
        assert float(cli('get', 'bighrtf:amount')) == .5
        wait_for(lambda: s.profile_is_live(controls), f'depth {depth} live')
    for value in ('4', '-1', 'nan'):
        cli('set', 'depth', value, ok=False)
    # The angle snaps to the grid; outside its range it is refused.
    for name, value, snapped in (('bighrtf:azimuth', '46', 45), ('bighrtf:azimuth', '48.6', 50),
                                 ('bighrtf:elevation', '-8', -15), ('bighrtf:elevation', '0', 0)):
        cli('set', name, value)
        assert float(cli('get', name)) == snapped, (name, value)
    for name, value in (('bighrtf:azimuth', '14'), ('bighrtf:azimuth', '91'), ('bighrtf:elevation', '31'),
                        ('bighrtf:amount', '1.1'), ('bighrtf:azimuth', 'nan')):
        cli('set', name, value, ok=False)
    cli('set', 'bighrtf:azimuth', '47')
    print('Depth: off, Soft, Natural and Intense set the HRTF voicing, angle and amount live; '
          'the angle snaps to the grid')


# Outputs as PipeWire 1.6 names them, what else their node says, and the
# profile Automatic plays on them, from the specification of each bundled
# profile's devices. USB_RECORDING is answered "recording" first.
USB_RECORDING = 'alsa_output.usb-Generic_USB_Microphone-00.analog-stereo'
AUTOMATIC = (
    ('alsa_output.pci-0000_00_1f.3-platform-skl_hda_dsp_generic.HiFi__Speaker__sink', 'device.api = alsa',
     'Laptop Speaker'),
    ('alsa_output.pci-0000_01_00.1.hdmi-stereo', 'device.api = alsa', 'HDMI / TV'),
    ('bluez_output.00_1A_7D_DA_71_13.1', 'device.api = bluez5 device.form-factor = speaker', 'Bluetooth'),
    ('bluez_output.00_1B_66_A1_B2_C3.1', 'device.api = bluez5 device.form-factor = headphone', 'Headphones'),
    ('alsa_output.usb-Focusrite_Scarlett_2i2_USB-00.pro-output-0',
     'device.api = alsa device.bus = usb device.profile.name = pro-output-0 device.profile.pro = true', ORIGINAL),
    (USB_RECORDING, 'device.api = alsa device.bus = usb', ORIGINAL),
    ('alsa_output.platform-qa.analog-stereo', 'device.api = alsa', 'BigSound'),
)


def check_automatic(s):
    """processing.lua picks the profile of each output by the rules of its
    configuration, the person's answer and the socket in use included, and
    plays it from the profiles the configuration holds; an answer changes
    what it plays."""
    cli = s.cli
    bundled = {json.loads(p.read_text())['name']: p for p in (s.root / 'crates/core/data/profiles').glob('*.json')}
    players = []
    for name, props, _ in AUTOMATIC:
        s.run('pw-cli', 'create-node', 'adapter',
              '{ factory.name = support.null-audio-sink node.name = ' + name + ' media.class = Audio/Sink '
              'audio.position = [ FL FR ] object.linger = true ' + props + ' }')
        wait_for(lambda name=name: name in s.run('pactl', 'list', 'short', 'sinks'), name)
        players.append(s.start(['pw-cat', '--playback', '--target', name, str(s.silence(600))], 'automatic-player'))
    cli('device', 'recording', USB_RECORDING)
    wait_for(lambda: s.entry(USB_RECORDING, 'output.') == {'headphone': False, 'recording': True},
             'the answer written for processing.lua')
    # The card with two sockets plays through its ALSA headphone socket
    # since check_socket_entries.
    for name, props, expected in (*AUTOMATIC, (PORTS, '', 'Headphones')):
        s.run('pactl', 'set-default-sink', name)
        wait_for(lambda name=name, expected=expected: s.listening().get('key', '').split('::')[0] == name
                 and s.listening().get('automatic') == expected, f'Automatic picks {expected} for {name}')
        if expected == ORIGINAL:
            # PipeWire 1.6 reports the controls of a graph taken out of a
            # converter until its next Props change.
            assert s.listening().get('graph') == ORIGINAL, s.listening()
        elif name != PORTS:
            params = json.loads(bundled[expected].read_text())['params']
            if 'bluez5' in props:
                # Bluetooth codecs clip above -1.5 dBTP (AAC): the limiter
                # stays on, its ceiling at most there.
                params = dict(params, **{'bigloud:ceiling_db': min(params['bigloud:ceiling_db'], -1.5),
                                         'bigloud:limiter': 1})
            wait_for(lambda name=name, params=params: all(
                abs(s.live_controls(name).get(internal, math.nan) - value) <= 1e-5 * max(1, abs(value))
                for internal, value in routing.internal_controls(params).items()), f'{expected} on {name}')
    for player in players:
        player.terminate()
        player.wait(timeout=5)
    s.run('pactl', 'set-default-sink', NULL)
    wait_for(lambda: f'[{NULL}]' in cli('status'), 'null device in use')
    print(f'Automatic: {len(AUTOMATIC) + 1} outputs (laptop speaker, HDMI, Bluetooth speaker '
          'and headphone, pro-audio interface, an output answered "recording", an unknown one, a headphone '
          'socket) play the profile the rules pick')

    # Automatic and the person's choice; the null device declares no
    # form factor, so Automatic plays BigSound on it.
    assert 'choice: automatic' in cli('status')
    cli('profile', 'apply', 'Headphones')
    assert 'choice: chosen; automatic would play BigSound' in cli('status')
    cli('profile', 'auto')
    assert cli('profile', 'active') == 'BigSound' and 'choice: automatic' in cli('status')
    cli('device', 'headphone', NULL)
    wait_for(lambda: cli('profile', 'active') == 'Headphones', 'Headphones on the output taken for a headphone')
    assert 'choice: automatic' in cli('status') and s.listening().get('automatic') == 'Headphones'
    cli('device', 'unset', NULL)
    wait_for(lambda: cli('profile', 'active') == 'BigSound', 'BigSound once the answer is gone')
    for args in (('headphone', 'a\nb'), ('dismiss', '')):
        cli('device', *args, ok=False)
    cli('device', 'unset', USB_RECORDING)
    for name, _, _ in AUTOMATIC:
        s.run('pw-cli', 'destroy', str(s.node(name)))
    print('Automatic: a chosen profile, back to automatic, and an output taken for a headphone')


# The fake card's Bluetooth headphone, as BlueZ names its output.
BLUETOOTH_HEADPHONE = 'bluez_output.fake_bluetooth.1'


def check_bluetooth_caps(s):
    """A Bluetooth headphone never seen before plays Headphones, whose limiter ceiling is 0 dB, with the limiter on
    and its ceiling at -1.5 dB, below where AAC clips."""
    card = s.start([str(s.tmp / 'fake-card'), 'bluetooth'], 'card-bluetooth')
    wait_for(lambda: BLUETOOTH_HEADPHONE in s.run('pactl', 'list', 'short', 'sinks'), 'the Bluetooth headphone')
    player = s.start(['pw-cat', '--playback', '--target', BLUETOOTH_HEADPHONE, str(s.silence(600))], 'caps-player')

    def held():
        live = s.live_controls(BLUETOOTH_HEADPHONE)
        # The Headphones profile's equalizer at 1 kHz.
        return (live.get('bigeq:1k') == 4 and live.get('bigloud:ceiling_db') == -1.5
                and live.get('bigloud:limiter') == 1)
    wait_for(held, 'Headphones on the Bluetooth headphone, its limiter on at -1.5 dB')
    player.terminate()
    player.wait(timeout=5)
    card.terminate()
    card.wait(timeout=5)
    # The null device's player is left without a link once the headphone
    # goes, at times: another one plays there.
    s.start(['pw-cat', '--playback', '--target', NULL, str(s.silence(600))], 'null-player-after-caps')
    wait_for(lambda: s.node_state(NULL) == 'running', 'the null device playing')
    wait_for(lambda: f'[{NULL}]' in s.cli('status'), 'null device in use')
    print('Bluetooth: a headphone never seen plays Headphones with the limiter on at -1.5 dB')


# The fake card's built-in output.
INTERNAL = 'alsa_output.fake_internal.analog-stereo'


def check_reopen_chosen(s):
    """The chosen output's node comes without ports, as a card the login
    screen's PipeWire held makes it: once WirePlumber starts, it switches
    the card off and back to its profile, once, and stores neither; at the
    next start the output, healthy, is left alone."""
    log = s.tmp / 'card-portless.log'

    def input_ports():
        node = str(s.node(INTERNAL))
        return [o for o in json.loads(s.run('pw-dump', timeout=3))
                if o.get('type') == 'PipeWire:Interface:Port' and o.get('info')
                and str(o['info']['props'].get('node.id')) == node and o['info'].get('direction') == 'input']

    def profiles_set():
        return [line.split()[-1] for line in log.read_text().splitlines() if ': profile ' in line]

    card = s.start([str(s.tmp / 'fake-card'), 'internal', 'portless'], 'card-portless')
    wait_for(lambda: s.node(INTERNAL), 'the output without ports')
    assert not input_ports()
    s.run('pw-metadata', '-n', 'default', '0', 'default.configured.audio.sink', json.dumps({'name': INTERNAL}),
          'Spa:String:JSON')
    chosen = s.tmp / 'state/wireplumber/default-nodes'
    wait_for(lambda: chosen.is_file() and INTERNAL in chosen.read_text(), 'the choice kept by WirePlumber')
    s.stop_wireplumber()
    s.start_wireplumber()
    wait_for(input_ports, 'the chosen output with its ports again')
    # Off, then the profile it was on: the card's first, of index 1.
    assert profiles_set() == ['0', '1'], profiles_set()
    stored = s.tmp / 'state/wireplumber/default-profile'
    assert not stored.is_file() or 'fake_card.internal=off' not in stored.read_text(), stored.read_text()
    s.stop_wireplumber()
    s.start_wireplumber()
    assert not routing.holds_for(lambda: len(profiles_set()) > 2, 0, 4), profiles_set()
    card.terminate()
    card.wait(timeout=5)
    s.run('pw-metadata', '-n', 'default', '0', 'default.configured.audio.sink', json.dumps({'name': NULL}),
          'Spa:String:JSON')
    s.run('pactl', 'set-default-sink', NULL)
    wait_for(lambda: f'[{NULL}]' in s.cli('status'), 'null device in use')
    print('Chosen output without ports: WirePlumber reopens its card once at start, off and back to its '
          'profile, storing neither, and leaves it alone at the next start once it has ports')


def check_switch(s):
    """Processing off and on: the command writes the choice into the
    bigsound-devices metadata, and every output's graph follows it."""
    s.cli('disable')
    assert s.metadata(DEVICES).get('enabled') is False, s.metadata(DEVICES)
    # PipeWire 1.6.10 keeps reporting the controls of a graph taken out of a
    # converter until its next Props change: the sound says it is gone.
    wait_for(lambda: s.plays_unchanged('switch-off'), 'off takes the graph out of the pipe device')
    s.cli('enable')
    assert s.metadata(DEVICES).get('enabled') is True, s.metadata(DEVICES)
    wait_for(lambda: 'bigbass:mix' in s.live_controls(NULL), 'on puts the graph back')
    print('Switch: off and on go through the enabled key of bigsound-devices and the graphs follow it')


# processing.lua's LEGACY_GRAPH_KEY and multi-output.lua's LEGACY_SLOT.
LEGACY_CHAIN_GRAPH = 'audioconvert.filter-graph.100'
LEGACY_SYNC_GRAPH = 'audioconvert.filter-graph.101'


def load_stale_graph(s, slot):
    """Load a graph at half the gain, which WirePlumber did not load, into
    `slot` of the pipe device's converter."""
    s.run('pw-cli', 'set-param', str(s.node(PIPE)), 'Props',
          f'{{ params = [ "{slot}" "{{ nodes = [ {{ type = builtin name = stale '
          'label = mixer control = { \\"Gain 1\\" = 0.5 } } ] inputs = [ \\"stale:In 1\\" ] '
          'outputs = [ \\"stale:Out\\" ] }" ] }')


def check_restart_while_off(s):
    """WirePlumber comes back with processing off: the pipe device keeps no
    graph PipeWire held on to while it was down, whoever put it there."""
    assert not s.plays_unchanged('restart-on'), 'the pipe device plays through its graph'
    # WirePlumber's metadata is gone with it: nothing could carry the choice
    # to the graphs, so it is refused and the files keep what they held.
    enabled = s.config / 'bigsound/enabled'
    before = enabled.read_text() if enabled.exists() else None
    s.stop_wireplumber()
    s.cli('disable', ok=False)
    assert (enabled.read_text() if enabled.exists() else None) == before, enabled.read_text()
    s.start_wireplumber()
    s.cli('disable')
    state = s.tmp / 'state/wireplumber' / DEVICES
    wait_for(lambda: state.is_file() and 'enabled=false' in state.read_text(), 'off kept by WirePlumber')
    s.stop_wireplumber()
    s.start_wireplumber()
    wait_for(lambda: s.plays_unchanged('restart-off'), 'no graph once WirePlumber is back with processing off')
    load_stale_graph(s, routing.CHAIN_GRAPH)
    assert not s.plays_unchanged('restart-stale-in'), 'a graph WirePlumber did not load plays'
    s.stop_wireplumber()
    s.start_wireplumber()
    assert s.plays_unchanged('restart-stale-out'), 'that graph is taken out once WirePlumber is back'

    def impulses(name):
        left, right = s.capture_impulses(name)
        return [x for x in left + right if x != 0.0]
    for slot in (LEGACY_CHAIN_GRAPH, LEGACY_SYNC_GRAPH, routing.CHAIN_GRAPH):
        load_stale_graph(s, slot)
    heard = impulses('legacy-in')
    assert heard == [.03125, .03125], ('the three half-gain graphs play', heard)
    s.stop_wireplumber()
    s.start_wireplumber()
    wait_for(lambda: impulses('legacy-kept') == [.0625, .0625], 'the graph at the current slot taken out')
    heard = impulses('legacy-still')
    assert heard == [.0625, .0625], ('a run after one that saved its slot keeps the legacy ones', heard)
    s.stop_wireplumber()
    pipewire_state = s.tmp / 'state/wireplumber/bigsound-pipewire'
    lines = pipewire_state.read_text().splitlines(keepends=True)
    assert any(line.startswith('graph=') and routing.CHAIN_GRAPH in line for line in lines), lines
    # As an earlier release leaves it: the cookie alone.
    pipewire_state.write_text(''.join(line for line in lines if not line.startswith('graph=')))
    s.start_wireplumber()
    wait_for(lambda: s.plays_unchanged('legacy-out'), 'the legacy graphs taken out after an earlier release ran')
    # The state keeps the mark while this PipeWire runs.
    load_stale_graph(s, LEGACY_SYNC_GRAPH)
    s.stop_wireplumber()
    s.start_wireplumber()
    wait_for(lambda: s.plays_unchanged('legacy-again'), 'a legacy graph taken out at every start in that PipeWire')
    s.cli('enable')
    wait_for(lambda: 'bigbass:mix' in s.live_controls(NULL), 'processing on again')
    print('WirePlumber restart with processing off: the pipe device keeps no graph from before, and loses '
          'those at the legacy slots after a release that loaded there')


def check_profiles(s):
    """Every listed profile live in the graph but Original sound, which has
    none (check_original); returns the controls of the last one."""
    for name in s.cli('profile', 'list').splitlines():
        if name == ORIGINAL:
            continue
        s.cli('profile', 'apply', name)
        params = json.loads(s.cli('profile', 'show', name))['params']
        s.expected = params
        wait_for(lambda: s.profile_is_live(params), 'all live controls for profile ' + name)
    return params


def check_faults_and_doctor(s):
    # A failed plugin instance leaves a file named after its process
    # until its graph reloads; one of a process that is gone counts not.
    faults = s.runtime / 'bigsound/faults'
    # A failing plugin makes the folder, as bigsound-faults.path does.
    faults.mkdir(mode=0o700, parents=True, exist_ok=True)
    fault = faults / f'{s.pipewire.pid}-7f00aa'
    fault.write_bytes(b'big_loud')
    (faults / '4194304-1').write_bytes(b'big_eq')
    wait_for(lambda: 'fault: big_loud failed' in s.cli('status'), 'fault reported')
    assert 'big_eq' not in s.cli('status')
    doctor = s.call(str(s.target / 'bigsound'), 'doctor', timeout=30)
    assert 'problem  fault: big_loud failed' in doctor.stdout, doctor.stdout
    fault.unlink()
    wait_for(lambda: 'fault:' not in s.cli('status'), 'fault cleared')
    # A packaged copy of the drop-in or script on this host is shadowed
    # by the private one, and the doctor says so.
    doctor = s.call(str(s.target / 'bigsound'), 'doctor', timeout=30)
    packaged = any(Path('/usr/share', name).exists() for name in (
        'wireplumber/wireplumber.conf.d/80-bigsound.conf', 'wireplumber/scripts/bigsound/processing.lua',
        'wireplumber/scripts/bigsound/voice-cleanup.lua'))
    # The private server's version, as the header names it.
    pipewire = s.run('pipewire', '--version').split()[-1]
    assert doctor.stdout.startswith('version  BigSound '), doctor.stdout
    # VoxLock's plugin comes from an optional package: it counts only where installed.
    plugins = 10 + Path('/usr/lib/ladspa/libvoxlock.so').exists()
    # The noise filters come from BigLinux's packages, which a plain Arch host
    # (the CI container) lacks: the doctor names each one missing.
    missing = [plugin for plugin in ('/usr/lib/ladspa/libdfn3_ladspa.so', '/usr/lib/ladspa/libdpdfnet_native.so')
               if not Path(plugin).exists()]
    verdicts = [f'problem  plugin {plugin}: ' for plugin in missing] or [
        f'ok       plugins: {plugins} load and describe their labels']
    for line in (f', PipeWire {pipewire}, WirePlumber ',
                 '\nsystem   ',
                 *verdicts,
                 'ok       PipeWire finds the plugins on its LADSPA path',
                 'ok       WirePlumber finds the plugins on its LADSPA path',
                 'ok       PipeWire can load LADSPA plugins: ',
                 'ok       WirePlumber can load LADSPA plugins: ',
                 f'[{NULL}]: graph live with the controls of',
                 # The null device plays silence, and pw-top measures it.
                 (f'[{NULL}]: F32P, 2 channels, 48000 Hz; 0 dropouts since it started, none during the check; '
                  'DSP load ')):
        assert line in doctor.stdout, doctor.stdout
    assert ('shadows' in doctor.stdout) == packaged, doctor.stdout
    assert doctor.returncode == int(packaged or bool(missing)), doctor.stdout
    print('Doctor:\n' + doctor.stdout.rstrip())


def check_presets(s, params):
    """Presets: any name, in a file named after it, with the target in use
    as base; renaming rewrites that file, and an imported copy takes a free
    name. `params` are the controls of the active profile."""
    cli, profiles = s.cli, s.profiles
    last = cli('profile', 'active')
    cli('profile', 'apply', 'Headphones')
    cli('profile', 'save', 'QA Mix')
    saved = profiles / '99-user-qa-mix.json'
    assert json.loads(saved.read_text())['name'] == 'QA Mix'
    cli('profile', 'rename', 'QA Mix', 'Filmes no sofá')
    assert json.loads(saved.read_text())['name'] == 'Filmes no sofá'
    listed = cli('profile', 'list').splitlines()
    assert 'Filmes no sofá' in listed and 'QA Mix' not in listed
    exported = s.tmp / 'filmes.bigsound.json'
    exported.write_text(cli('profile', 'show', 'Filmes no sofá'))
    assert json.loads(exported.read_text())['base'] == 'fones'
    assert cli('profile', 'import', str(exported)) == 'Filmes no sofá (2)'
    broken = s.tmp / 'broken.bigsound.json'
    broken.write_text(exported.read_text().replace('"bigloud:release_ms": 10.0', '"bigloud:release_ms": 900.0'))
    assert broken.read_text() != exported.read_text()
    cli('profile', 'import', str(broken), ok=False)
    # The settings in use take the name the client gives them.
    current = s.tmp / 'current.bigsound.json'
    cli('profile', 'export', '--current', str(current))
    assert json.loads(current.read_text())['name'] == 'Current settings'
    cli('profile', 'export', '--current', '--name', 'Meu som', str(current), '--force')
    assert json.loads(current.read_text())['name'] == 'Meu som'
    cli('profile', 'export', '--current', '--name', ' Meu som', str(current), '--force', ok=False)
    assert json.loads(current.read_text())['name'] == 'Meu som'
    cli('profile', 'save', '../private')
    assert (profiles / '99-user-private.json').is_file()
    cli('profile', 'delete', 'BigSound', ok=False)
    for preset in ('Filmes no sofá', 'Filmes no sofá (2)', '../private'):
        cli('profile', 'delete', preset)
    listed = cli('profile', 'list').splitlines()
    assert not list(profiles.glob('99-user-*')) and not any('Filmes' in n or 'private' in n for n in listed)
    cli('profile', 'apply', last)
    wait_for(lambda: s.profile_is_live(params), 'the last profile live again')


def check_write_rollback(s, params):
    """Concurrent writes, then writes that fail while another program holds
    the files and leave the confirmed controls; returns the controls live
    afterwards."""
    cli = s.cli
    with ThreadPoolExecutor(max_workers=8) as pool:
        list(pool.map(lambda i: cli('set', 'bigbass:mix', str(i / 100)), range(40)))
    cli('set', 'bigbass:mix', '0.31')
    assert float(cli('get', 'bigbass:mix')) == .31
    previous = dict(params, **{'bigbass:mix': .31})
    previous_profile = cli('profile', 'active')
    with s.hold_lock():
        cli('set', 'bigbass:mix', '0.73', ok=False)
        assert float(cli('get', 'bigbass:mix')) == .31
        cli('profile', 'apply', 'BigSound', ok=False)
    assert cli('profile', 'active') == previous_profile
    assert float(cli('get', 'bigbass:mix')) == .31
    wait_for(lambda: s.profile_is_live(previous), 'live controls unchanged after failed writes')
    return previous


def check_reconnects(s, previous):
    # The device goes away and comes back, as a Bluetooth device
    # reconnecting does: each new graph starts from the template, and
    # processing.lua gives it the controls of its entry again. WirePlumber reuses
    # proxy addresses and node ids across these recreations.
    for _ in range(26):
        s.run('pw-cli', 'destroy', str(s.node(NULL)))
        wait_for(lambda: not s.node(NULL), 'device removal')
        s.null_sink()
        player = s.start(['pw-cat', '--playback', '--target', NULL, str(s.silence(5))], 'null-player-again')
        wait_for(lambda: s.profile_is_live(previous), 'restored live tuning in the new graph')
        player.terminate()
        player.wait(timeout=5)
    print('Commands and PipeWire: 29 controls and depth, the 6 bundled profiles, invalid input, presets, 40 concurrent writes, '
          'failed-write rollback, plugin faults and a device coming back 26 times OK')


def check_processed_audio(s):
    # Real processed audio, read from the pipe device.
    s.run('pactl', 'set-default-sink', PIPE)
    wait_for(lambda: f'[{PIPE}]' in s.cli('status'), 'pipe device processed')
    stimulus = array.array('h', (int(26000 * math.sin(i // 2 * 2 * math.pi * 220 / 48000)) for i in range(48000 * 2 * 20)))
    input_file = write_wav(s.tmp / 'input.wav', stimulus.tobytes())
    mark = s.pipe.mark()
    source = s.start(['pw-cat', '--playback', '--target', PIPE, str(input_file)], 'source')
    time.sleep(1)
    for name in s.cli('profile', 'list').splitlines():
        s.cli('profile', 'apply', name)
        time.sleep(.3)
    s.cli('profile', 'apply', 'BigSound')
    time.sleep(1)
    source.terminate()
    source.wait(timeout=5)
    output = s.pipe.since(mark)
    assert len(output) > 48000 and all(math.isfinite(x) for x in output)
    peak = max(abs(x) for x in output)
    assert .01 < peak <= 1.000002, peak
    print(f'Device graph audio: {len(output)//2} stereo frames captured, finite samples, peak {peak:.7f} <= 0 dBFS across changing profiles')


def check_amount_crossfade(s):
    """A tone through the pipe device across moves of the HRTF amount, with
    every other module neutral: the mixers' gains move in steps, so the
    sound bends no more sharply than a step moves it. A mode change loads
    the graph again instead."""
    s.set_on_pipe('bighrtf:amount', 1)
    tone = array.array('h', (int(8000 * math.sin(2 * math.pi * 200 * (i // 2) / 48000))
                             for i in range(48000 * 2 * 10)))
    player = s.start(['pw-cat', '--playback', '--target', PIPE, str(write_wav(s.tmp / 'crossfade.wav', tone.tobytes()))],
                     'crossfade-tone')
    time.sleep(1)
    start = s.pipe.mark()
    for amount in (0.2, 1, 0, 1):
        s.cli('set', 'bighrtf:amount', str(amount))
        time.sleep(.6)
    end = s.pipe.mark()
    player.terminate()
    player.wait(timeout=5)
    left = s.pipe.since(start)[0:(end - start) // 4:2]
    # A 200 Hz tone bends by at most (2π·200/48000)² of its amplitude from
    # one sample to the next; a gain that jumps adds what it moves.
    bend = max(abs(left[i] - 2 * left[i - 1] + left[i - 2]) for i in range(2, len(left)))
    assert len(left) > 48000 and bend < CROSSFADE_BEND, bend
    print(f'HRTF amount moves under a tone: the sharpest bend of the sound is {bend:.4f} of full scale '
          f'(a jump of the gains bends it by more than {CROSSFADE_BEND})')


def check_head_models(s):
    """Impulses through the device with every other module neutral come out
    as the shipped HRTF responses: LL and LR from the left impulse, RL and
    RR from the right one half a second later."""
    cli = s.cli
    s.neutral_modules()
    s.check_impulses('d1')
    check_amount_crossfade(s)
    # Another angle: the graph loads the files of that angle, plays them,
    # and takes its controls back.
    before = s.live_controls(PIPE)
    cli('set', 'bighrtf:azimuth', '60')
    cli('set', 'bighrtf:elevation', '15')
    wait_for(lambda: s.head_model_loaded('Neumann KU100', 60, 15), 'KU100 at 60°, 15°')
    assert s.live_controls(PIPE) == before, (before, s.live_controls(PIPE))
    s.check_impulses('d1', angle='az60-el15')
    s.check_blend('d1', 'az60-el15')
    cli('set', 'bighrtf:azimuth', '47')
    cli('set', 'bighrtf:elevation', '0')
    wait_for(lambda: s.head_model_loaded('Neumann KU100'), 'KU100 at 47°, 0°')
    # KEMAR: the device's graph loads again with the D2 responses and
    # the controls of its entry, which the graph's text does not hold.
    assert cli('head-model') == 'Neumann KU100'
    before = s.live_controls(PIPE)
    cli('head-model', 'KEMAR')
    assert cli('head-model') == 'KEMAR'
    wait_for(lambda: s.head_model_loaded('KEMAR'), 'KEMAR with the controls of its entry')
    assert s.live_controls(PIPE) == before, (before, s.live_controls(PIPE))
    cli('head-model', 'Mine', ok=False)
    s.check_impulses('d2')
    # The pipe device comes back with no BigSound program running: what WirePlumber
    # keeps gives the new node KEMAR's whole separated path, the mode
    # check_impulses leaves.
    s.set_on_pipe('bighrtf:amount', 1)
    wait_for(lambda: s.adjusted.exists() and 'KEMAR' in s.adjusted.read_text(), 'head model remembered')
    s.reconnect_pipe()
    wait_for(lambda: s.listening().get('graph') == 'KEMAR@47,0/separated', 'KEMAR on the pipe device back')
    errors = s.impulse_errors('hrtf-kemar-alone', 'separated', [('d2', 'az47-el0'), ('d1', 'az47-el0')])
    assert errors['d2', 'az47-el0'] < -40 and errors['d1', 'az47-el0'] > -20, errors
    wait_for(lambda: s.head_model_loaded('KEMAR'), 'the controls of its entry on the new node')
    print(f'Head model: the pipe device comes back playing KEMAR within '
          f'{errors["d2", "az47-el0"]:.0f} dB (KU100: {errors["d1", "az47-el0"]:.0f} dB)')
    wait_for(lambda: f'[{PIPE}]' in cli('status'), 'pipe device in use')
    assert cli('head-model') == 'KEMAR' and s.head_model_loaded('KEMAR'), s.metadata()
    # A preset keeps it: applying one saved with KEMAR loads KEMAR.
    cli('profile', 'save', 'QA KEMAR')
    saved = s.profiles / '99-user-qa-kemar.json'
    assert json.loads(saved.read_text())['hrtf'] == {'model': 'KEMAR'}
    cli('head-model', 'Neumann KU100')
    wait_for(lambda: s.head_model_loaded('Neumann KU100'), 'KU100 again')
    cli('profile', 'apply', 'QA KEMAR')
    assert cli('head-model') == 'KEMAR'
    wait_for(lambda: s.head_model_loaded('KEMAR'), 'KEMAR from the preset')
    s.check_impulses('d2')
    cli('profile', 'apply', 'BigSound')
    assert cli('head-model') == 'Neumann KU100'
    wait_for(lambda: s.head_model_loaded('Neumann KU100'), 'KU100 from BigSound')
    # Another head model is a change to the profile, like a control.
    assert '(adjusted)' not in cli('status')
    cli('head-model', 'KEMAR')
    assert '(adjusted)' in cli('status')
    cli('head-model', 'Neumann KU100')
    assert '(adjusted)' not in cli('status')
    cli('profile', 'delete', 'QA KEMAR')
    print('Head model: KEMAR loads the D2 responses, keeps the controls, comes back with the device and travels in a preset')
    s.neutral_modules()


# What a SOFA model's folder holds: the file, its name, and the sets of
# every angle of the grid.
SOFA_MODEL_FILES = {'head.sofa', 'name'} | {
    f'hrir-az{azimuth}-el{elevation}-{voicing}.wav'
    for azimuth in (15, 20, 25, 30, 35, 40, 45, 47, 50, 55, 60, 65, 70, 75, 80, 85, 90)
    for elevation in (-15, 0, 15, 30) for voicing in ('natural', 'intense', 'separated')}


def check_sofa_loaded(s, d2):
    """SADIE II D2 as a SOFA file the person loads with `bigsound
    head-model load`: the confined builder writes its impulse responses
    into the data folder and the device plays them; damaged files are
    refused. Returns the file's bytes and its model."""
    mine = s.tmp / 'minha-cabeça.sofa'
    shutil.copyfile(d2, mine)
    sofa = mine.read_bytes()
    sha = hashlib.sha256(sofa).hexdigest()
    model = 'sofa:' + sha
    store = s.tmp / 'data/bigsound/hrtf'
    before = s.live_controls(PIPE)
    started = time.monotonic()
    assert s.cli('head-model', 'load', str(mine)) == model
    print(f'SOFA: {mine.name} built and playing {time.monotonic() - started:.1f} s after head-model load')
    built = store / sha
    assert {p.name for p in built.iterdir()} == SOFA_MODEL_FILES
    assert (built / 'name').read_text() == mine.name and (built / 'head.sofa').read_bytes() == sofa
    assert s.cli('head-model') == model
    wait_for(lambda: s.head_model_loaded(model), 'the SOFA model loaded')
    assert s.live_controls(PIPE) == before, (before, s.live_controls(PIPE))
    assert '(adjusted)' in s.cli('status')
    s.check_impulses('d2', built)
    # Damaged files are refused with the reason, and nothing changes.
    truncated = s.tmp / 'truncated.sofa'
    truncated.write_bytes(sofa[:1 << 20])
    malformed = s.tmp / 'malformed.sofa'
    malformed.write_bytes(bytes(range(256)) * 4096)
    for path in (truncated, malformed, s.tmp / 'missing.sofa'):
        result = s.call(str(s.target / 'bigsound'), 'head-model', 'load', str(path))
        assert result.returncode == 1 and result.stderr.startswith('bigsound: '), (path, result)
        print(f'SOFA: {path.name} refused: {result.stderr.strip().removeprefix("bigsound: ")}')
    assert s.cli('head-model') == model
    assert [p.name for p in store.iterdir()] == [sha]
    return mine, sofa, model


def check_sofa_kept(s, mine, sofa, model):
    """The SOFA model stays remembered, an exported preset carrying the file imports on a clean data folder, and
    `bigsound head-model` builds the grid of a model stored before it."""
    cli = s.cli
    sha = model.removeprefix('sofa:')
    store = s.tmp / 'data/bigsound/hrtf'
    wait_for(lambda: s.adjusted.exists() and sha in s.adjusted.read_text(), 'SOFA head model remembered')
    wait_for(lambda: f'[{PIPE}]' in s.cli('status'), 'pipe device in use')
    assert cli('head-model') == model
    wait_for(lambda: s.head_model_loaded(model), 'the SOFA model loaded')
    # A preset names the stored file; an exported one carries it, and
    # imports where it is not stored.
    cli('profile', 'save', 'QA SOFA')
    saved = json.loads((s.profiles / '99-user-qa-sofa.json').read_text())
    assert saved['hrtf'] == {'sofa': {'name': mine.name, 'sha256': sha}}, saved['hrtf']
    exported = json.loads(cli('profile', 'show', 'QA SOFA'))
    exported['hrtf']['sofa']['data'] = base64.b64encode(sofa).decode()
    exported_file = s.tmp / 'qa-sofa.bigsound.json'
    exported_file.write_text(json.dumps(exported))
    cli('profile', 'delete', 'QA SOFA')
    cli('head-model', 'Neumann KU100')
    store.rename(s.tmp / 'hrtf-before-import')
    wait_for(lambda: f'[{PIPE}]' in s.cli('status'), 'pipe device in use')
    assert cli('head-model') == 'Neumann KU100'
    cli('head-model', model, ok=False)
    assert cli('profile', 'import', str(exported_file)) == 'QA SOFA'
    assert (store / sha / 'head.sofa').read_bytes() == sofa
    cli('profile', 'apply', 'QA SOFA')
    assert cli('head-model') == model
    wait_for(lambda: s.head_model_loaded(model), 'the SOFA model loaded')
    s.check_impulses('d2', store / sha)
    cli('profile', 'delete', 'QA SOFA')
    # A model stored before the grid holds one natural and one intense set:
    # choosing it builds its grid from the stored file.
    cli('head-model', 'Neumann KU100')
    for path in (store / sha).glob('hrir-az*'):
        path.unlink()
    for former in ('hrir-natural.wav', 'hrir-intense.wav'):
        (store / sha / former).write_bytes(b'RIFF')
    wait_for(lambda: f'[{PIPE}]' in s.cli('status'), 'pipe device in use')
    cli('head-model', model)
    wait_for(lambda: s.head_model_loaded(model), 'the SOFA model loaded with its sets')
    assert {p.name for p in (store / sha).iterdir()} == SOFA_MODEL_FILES
    # The deleted preset's device plays the BigSound profile.
    s.neutral_modules()
    s.check_impulses('d2', store / sha)
    # A package that adds a voicing leaves the stored model without its
    # sets, and the session starts playing the graph of its entry, which
    # cannot load: `bigsound sync`, run at each start of WirePlumber, builds
    # them and has the device load the graph again.
    amount = cli('get', 'bighrtf:amount')
    s.set_on_pipe('bighrtf:amount', 1)
    for path in (store / sha).glob('hrir-*-separated.wav'):
        path.unlink()
    s.stop_wireplumber()
    s.reconnect_pipe()
    s.start_wireplumber()
    s.start(['pw-cat', '--playback', '--target', PIPE, str(s.silence(5))], 'sofa-before-sync')
    time.sleep(1)
    cli('sync')
    assert {p.name for p in (store / sha).iterdir()} == SOFA_MODEL_FILES
    wait_for(lambda: s.listening().get('graph') == model + '@47,0/separated',
             'the SOFA model named once sync built its sets')
    errors = s.impulse_errors('sofa-synced', 'separated', [('d2', 'az47-el0')], store / sha)
    assert errors['d2', 'az47-el0'] < -40, errors
    wait_for(lambda: s.head_model_loaded(model), 'the SOFA model loaded with the controls of its entry')
    s.set_on_pipe('bighrtf:amount', amount)
    cli('head-model', 'Neumann KU100')
    print('SOFA head model: the device plays the responses built from the file, damaged files are refused, '
          'it survives a restart and an export imported on a clean data folder, and a model stored '
          'before the grid, or without a voicing a package added, gets its sets once chosen or synced')


def check_bigeq(s):
    # BigEq with the Headphones gains, HRTF off: the left impulse
    # response has the cookbook magnitude of the six bands (float64
    # evaluation outside BigSound) within 0.1 dB. The SOFA steps end on a
    # deleted preset, whose device takes the BigSound profile back.
    s.neutral_modules()
    s.cli('set', 'bighrtf:mode', '0')
    for band, gain in zip(BANDS, (-3, 2, 4, 1.5, 0, -1.5)):
        s.cli('set', 'bigeq:' + band, str(gain))
    left, _ = s.capture_impulses('eq')
    start_at = next(i for i, x in enumerate(left) if abs(x) > 1e-6)
    response = [x / .25 for x in left[start_at:start_at + 24000]]
    for freq, want in zip((50, 100, 300, 1000, 3000, 6000, 12000, 16000), (-2.752, -1.209, 2.379, 4.377, 2.01, 0.489, -0.669, -1.323)):
        w = 2 * math.pi * freq / 48000
        real = sum(x * math.cos(w * n) for n, x in enumerate(response))
        imag = sum(x * math.sin(w * n) for n, x in enumerate(response))
        got = 10 * math.log10(real * real + imag * imag)
        assert abs(got - want) < .1, (freq, got, want)
    print('BigEq: live impulse response matches the cookbook bands within 0.1 dB from 50 Hz to 16 kHz')


def response_db(samples, freq):
    """The gain in dB at `freq` of an impulse response at 48 kHz, its
    impulse at 0.25."""
    start_at = next(i for i, x in enumerate(samples) if abs(x) > 1e-6)
    response = [x / .25 for x in samples[start_at:start_at + 24000]]
    w = 2 * math.pi * freq / 48000
    real = sum(x * math.cos(w * n) for n, x in enumerate(response))
    imag = sum(x * math.sin(w * n) for n, x in enumerate(response))
    return 10 * math.log10(real * real + imag * imag)


def check_headphone_correction(s):
    # An Equalizer APO file imported on the pipe device plays on both
    # channels with the cookbook magnitude of its filters and preamp
    # (float64 evaluation outside BigSound) within 0.1 dB; taken off, the
    # device's entry and graph are flat again.
    s.neutral_modules()
    s.cli('set', 'bighrtf:mode', '0')
    flat, _ = s.capture_impulses('flat')
    apo = s.tmp / 'Test Phones ParametricEQ.txt'
    apo.write_text('Preamp: -6 dB\r\n'
                   'Filter 1: ON LSC Fc 105 Hz Gain 6 dB Q 0.7\r\n'
                   'Filter 2: ON PK Fc 1000 Hz Gain -3 dB Q 1.41\r\n'
                   'Filter 3: ON PK Fc 3000 Hz Gain 5 dB Q 4\r\n'
                   'Filter 4: ON HSC Fc 10000 Hz Gain 4 dB Q 0.7\r\n')
    assert 'Test Phones' in s.cli('headphone-correction', 'import', str(apo))
    assert 'filter 4: HSC 10000 Hz' in s.cli('headphone-correction', 'show')
    wait_for(lambda: s.holds_entry(PIPE) and s.entry(PIPE)['params'].get('correction_r:4 kind') == 3,
             'the correction in the pipe device')
    left, right = s.capture_impulses('correction')
    wanted = {30: -0.054, 105: -3.017, 500: -6.525, 1000: -8.952, 3000: -1.172, 6000: -5.575,
              10000: -3.986, 16000: -2.165}
    for freq, want in wanted.items():
        for channel in (left, right):
            got = response_db(channel, freq)
            assert abs(got - want) < .1, (freq, got, want)
    bad = s.tmp / 'bad.txt'
    bad.write_text('Channel: L\nFilter 1: ON PK Fc 1000 Hz Gain 3 dB Q 1\n')
    s.cli('headphone-correction', 'import', str(bad), ok=False)
    s.cli('headphone-correction', 'off')
    assert '(off)' in s.cli('headphone-correction', 'show')
    wait_for(lambda: s.holds_entry(PIPE) and s.entry(PIPE)['params'].get('correction_r:4 gain') == 0,
             'the correction off the pipe device')
    s.cli('headphone-correction', 'remove')
    assert s.cli('headphone-correction', 'show') == 'headphone correction: none'
    s.cli('headphone-correction', 'on', ok=False)
    time.sleep(.1)
    after, _ = s.capture_impulses('off')
    start = next(i for i, x in enumerate(flat) if abs(x) > 1e-6)
    again = next(i for i, x in enumerate(after) if abs(x) > 1e-6)
    assert flat[start:start + 4800] == after[again:again + 4800], 'the graph is not flat again'
    print('Headphone correction: live response matches the cookbook within 0.1 dB on both channels; '
          'a Channel line is refused; off, the graph passes the flat impulse response again')


def silent_runs(samples, rate=48000):
    """The runs of exact zeros in `samples` longer than 1 ms, in ms: where a
    tone that never sits on zero for that long stopped."""
    runs = ''.join('0' if x == 0.0 else '1' for x in samples).split('1')
    return [1000 * len(run) / rate for run in runs if len(run) > rate // 1000]


def original_loaded(s, name):
    """`name`'s entry names no graph, its converter reports no graph
    controls, and while it is in use processing.lua says it holds none."""
    listening = s.listening()
    return ((s.entry(name) or {}).get('graph') == ORIGINAL and not s.live_controls(name)
            and (listening.get('key') != name or listening.get('graph') == ORIGINAL))


def check_original(s):
    """Original sound on the pipe device: the switches in and out, then the
    sound and the refusals with no graph, then Bluetooth's limiter."""
    s.run('pactl', 'set-default-sink', PIPE)
    wait_for(lambda: f'[{PIPE}]' in s.cli('status'), 'pipe device in use')
    check_original_switches(s)
    check_original_sound(s)
    check_original_restart(s)
    check_original_bluetooth(s)


def check_original_switches(s):
    """A tone through the switch to Original sound and back: each takes the
    graph out of the converter or puts it back once."""
    cli = s.cli
    tone = array.array('h', (int(16000 * math.sin(2 * math.pi * 441 * (i // 2) / 48000))
                             for i in range(48000 * 2 * 30)))
    mark = s.pipe.mark()
    player = s.start(['pw-cat', '--playback', '--target', PIPE, str(write_wav(s.tmp / 'tone.wav', tone.tobytes()))],
                     'original-tone')
    time.sleep(1)
    started = time.monotonic()
    cli('profile', 'apply', ORIGINAL)
    wait_for(lambda: original_loaded(s, PIPE), 'graph out of the pipe device')
    unloaded = time.monotonic() - started
    time.sleep(1)
    started = time.monotonic()
    cli('profile', 'apply', 'BigSound')
    wait_for(lambda: 'bigbass:mix' in s.live_controls(PIPE), 'graph back in the pipe device')
    loaded = time.monotonic() - started
    time.sleep(1)
    player.terminate()
    player.wait(timeout=5)
    gaps = silent_runs(s.pipe.since(mark)[0::2])
    assert len(gaps) <= 3 and all(gap < 300 for gap in gaps), gaps
    print(f'Original sound: the switch out of the graph answered in {unloaded:.2f} s and back in {loaded:.2f} s; '
          f'silences in the tone across both: {", ".join(f"{gap:.0f} ms" for gap in gaps) or "none"}')



def check_original_sound(s):
    """No BigSound node in the pipe device's converter: an impulse comes out
    bit-exact, nothing is there to adjust, and no graph comes back while
    another device's angle changes."""
    cli = s.cli
    cli('profile', 'apply', ORIGINAL)
    wait_for(lambda: original_loaded(s, PIPE), 'graph out of the pipe device again')
    status = cli('status')
    assert 'profile: original' in status and 'graph: none' in status, status
    # An impulse of the 16-bit file is 8192/32768: it comes out exactly so,
    # the right one 24000 frames after the left, every other sample zero.
    left, right = s.capture_impulses('original')
    hits = [(i, x) for i, x in enumerate(left) if x != 0.0], [(i, x) for i, x in enumerate(right) if x != 0.0]
    assert [x for _, x in hits[0]] == [.25] and [x for _, x in hits[1]] == [.25], hits
    assert hits[1][0][0] - hits[0][0][0] == 24000, hits
    print(f'Original sound: impulses come out bit-exact ({len(left)} frames captured, two samples of 0.25, '
          'every other one 0) with no BigSound node in the converter')
    for args in (('set', 'bigbass:mix', '0.1'), ('set', 'depth', '0'), ('head-model', 'KEMAR'),
                 ('profile', 'save', 'QA original')):
        cli(*args, ok=False)

    # The pipe device keeps Original sound while the null device in use
    # loads another angle: no graph comes back on it.
    s.run('pactl', 'set-default-sink', NULL)
    wait_for(lambda: f'[{NULL}]' in cli('status'), 'null device in use')
    cli('set', 'bighrtf:azimuth', '60')
    assert original_loaded(s, PIPE), s.metadata()
    cli('set', 'bighrtf:azimuth', '47')
    assert original_loaded(s, PIPE), s.metadata()


def check_original_restart(s):
    """With no BigSound program running, the pipe device in Original sound comes back,
    then WirePlumber restarts: from what WirePlumber kept alone, the
    converter gets no graph, and an impulse played right after each comes
    out bit-exact."""
    s.reconnect_pipe()
    assert s.plays_unchanged('original-back'), 'the pipe device back in Original sound plays through a graph'
    s.stop_wireplumber()
    s.start_wireplumber()
    assert s.plays_unchanged('original-restart'), 'the pipe device in Original sound plays through a graph'
    print('Original sound across the device coming back and a WirePlumber restart: '
          'an impulse comes out bit-exact')


def check_original_bluetooth(s):
    """A Bluetooth output in Original sound keeps the limiter alone, held at
    -1.5 dB by the configuration; then the pipe device gets BigSound back."""
    cli = s.cli

    def connect():
        s.run('pw-cli', 'create-node', 'adapter',
              '{ factory.name = support.null-audio-sink node.name = ' + BLUETOOTH + ' media.class = Audio/Sink '
              'audio.position = [ FL FR ] object.linger = true device.api = bluez5 }')
        wait_for(lambda: s.node(BLUETOOTH), 'Bluetooth device')

    def limiter_alone(why):
        player = s.start(['pw-cat', '--playback', '--target', BLUETOOTH, str(s.silence(5))], 'bluetooth-player')
        held = {'bigloud:amount': 0, 'bigloud:ceiling_db': -1.5, 'bigloud:limiter': 1, 'bigloud:mix': 1,
                'bigloud:release_ms': 10}
        wait_for(lambda: {k: v for k, v in s.live_controls(BLUETOOTH).items() if k in held} == held
                 and all(k.startswith('bigloud:') for k in s.live_controls(BLUETOOTH)), why)
        return player

    connect()
    s.run('pactl', 'set-default-sink', BLUETOOTH)
    wait_for(lambda: f'[{BLUETOOTH}]' in cli('status'), 'Bluetooth device in use')
    cli('profile', 'apply', ORIGINAL)
    player = limiter_alone('the limiter graph alone on the Bluetooth device')
    status = cli('status')
    assert 'graph: the limiter alone' in status and 'limiter: on, ceiling -1.5 dB' in status, status
    player.terminate()
    player.wait(timeout=5)
    # It reconnects with no BigSound program running: what WirePlumber keeps gives
    # the new node the limiter alone.
    s.run('pw-cli', 'destroy', str(s.node(BLUETOOTH)))
    wait_for(lambda: not s.node(BLUETOOTH), 'Bluetooth device gone')
    connect()
    player = limiter_alone('the limiter graph alone on the Bluetooth device back')
    player.terminate()
    player.wait(timeout=5)
    wait_for(lambda: f'[{BLUETOOTH}]' in cli('status'), 'Bluetooth device in use')
    print('Original sound on Bluetooth: BigLoud alone, the limiter on at -1.5 dB, also when it comes back '
          'with no BigSound program running; another device\'s angle change leaves a device in Original sound without a graph')
    cli('profile', 'auto')
    s.run('pw-cli', 'destroy', str(s.node(BLUETOOTH)))
    s.run('pactl', 'set-default-sink', PIPE)
    wait_for(lambda: f'[{PIPE}]' in cli('status'), 'pipe device in use again')
    cli('profile', 'apply', 'BigSound')
    wait_for(lambda: 'bigbass:mix' in s.live_controls(PIPE), 'graph back in the pipe device')


def check_gtk_smoke(s):
    if not shutil.which('gtk4-broadwayd'):
        print('GTK smoke test skipped: gtk4-broadwayd missing')
        return
    s.start(['gtk4-broadwayd', ':5'], 'broadway')
    time.sleep(.2)
    app_env = dict(s.env, GDK_BACKEND='broadway', BROADWAY_DISPLAY=':5')
    app_log = open(s.tmp / 'app.log', 'wb')
    s.logs.append(app_log)
    app = subprocess.Popen([str(s.target / 'bigsound-app')], env=app_env, stdout=app_log, stderr=app_log)
    s.children.append(app)
    time.sleep(2)
    assert app.poll() is None, (s.tmp / 'app.log').read_text()
    app.terminate()
    app.wait(timeout=5)
    text = (s.tmp / 'app.log').read_text()
    assert 'CRITICAL' not in text and 'ERROR' not in text, text
    print('GTK/Broadway: application starts and remains alive without critical errors (smoke test)')


def scenario(s):
    """Every check of the command and the WirePlumber script, with no
    BigSound program running in between."""
    boot(s)
    check_device_key(s)
    check_controls_and_depth(s)
    # A user manager starts only on a host systemd booted (sd_booted(3)),
    # which a CI container is not.
    if Path('/run/systemd/system').is_dir():
        check_units(s)
    else:
        print('Units: not run, the host was not booted with systemd')
    check_automatic(s)
    check_bluetooth_caps(s)
    check_switch(s)
    check_restart_while_off(s)
    params = check_profiles(s)
    check_faults_and_doctor(s)
    check_presets(s, params)
    check_reconnects(s, check_write_rollback(s, params))
    check_processed_audio(s)
    check_head_models(s)
    # SADIE II D2 is the file the bundled KEMAR is built from; it is 36 MB
    # and is not in the repository.
    d2 = Path(os.environ.get('BIGSOUND_SADIE_DIR', '/nonexistent')) / 'D2_48K_24bit_256tap_FIR_SOFA.sofa'
    if d2.is_file():
        check_sofa_kept(s, *check_sofa_loaded(s, d2))
    else:
        print('SOFA head model skipped: BIGSOUND_SADIE_DIR names no folder with D2_48K_24bit_256tap_FIR_SOFA.sofa')
    check_bigeq(s)
    check_headphone_correction(s)
    check_original(s)
    # Last: WirePlumber starts again with another output chosen, and the
    # players that follow the default output go there.
    check_reopen_chosen(s)
    check_gtk_smoke(s)
    wireplumber = (s.tmp / 'wireplumber.log').read_text(errors='replace')
    assert 'wplua' not in wireplumber, wireplumber


def main(target):
    """The scenario, every command on its own."""
    root = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix='bigsound-session-') as temporary:
        session = Session(target, root, Path(temporary))
        try:
            scenario(session)
        except Exception:
            session.dump_state()
            raise
        finally:
            session.close()


if __name__ == '__main__':
    if '--private-bus' not in sys.argv:
        raise SystemExit(routing.private_bus(__file__))
    main(Path(sys.argv[1]))
