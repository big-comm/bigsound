#!/usr/bin/env python3
"""The microphone chain and the output filter with a real session manager, in a
private D-Bus/PipeWire session.

This test starts PipeWire, WirePlumber (hardware monitors disabled) and
pipewire-pulse with this package's WirePlumber policy installed in the private
XDG_CONFIG_HOME and XDG_DATA_HOME, then fake devices whose names and APIs match
what WirePlumber gives real hardware:

    built-in microphone   alsa_input.pci-0000_00_1f.3.analog-stereo   2009
    USB microphone        alsa_input.usb-Generic_USB_Microphone-00.mono 2109
    laptop speakers       alsa_output.pci-0000_00_1f.3.analog-stereo  1009

The microphones are pipe sources fed with a synthetic voice and -60 dBFS
noise; the speakers are a null sink. The microphone chain and the echo
canceller run in the package's loader, from the arguments the package's
command line renders, and an application records from the default source.

It checks that the application reads `mic-biglinux`, that the canceller sits
between the chain and the selected microphone with the speakers as reference,
that a new default microphone and the canceller coming and going move only
links, that a live setting change keeps the stream, and measures the floor,
peak and full-scale samples the application receives.

In a second session it loads the output filter as its unit does, moves a
player into `output-biglinux` the way a sound menu does, and checks that the
player is denoised while another one bypasses the filter, that the sink never
becomes the default even when chosen in the sound menu, that live controls and
26 chain reloads keep the player connected, and that stopping the filter
returns the player to the speakers.

Requires pipewire, pipewire-pulse, wireplumber, pactl, pw-cli, pw-dump,
pw-play, pw-record, wpctl, dbus-daemon, the speech-enhancement-native,
GTCRN-AEC and SWH plugins, and the built binaries (default target/debug). No
physical device is touched.
"""
import array
import json
import math
import os
import random
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

BUILT_IN = 'alsa_input.pci-0000_00_1f.3.analog-stereo'
USB = 'alsa_input.usb-Generic_USB_Microphone-00.mono'
SPEAKERS = 'alsa_output.pci-0000_00_1f.3.analog-stereo'
RATE = 48000
NOISE_DB = -60
CEILING_DB = -1.0


def voice(seconds, peak_db, noise_db=NOISE_DB):
    """A vowel-like buzz in 2 s bursts with 2 s gaps, under constant noise."""
    rng = random.Random(7)
    noise = 10 ** (noise_db / 20) * math.sqrt(3)
    peak = 10 ** (peak_db / 20)
    out = array.array('f')
    for n in range(int(seconds * RATE)):
        t = n / RATE
        sample = rng.uniform(-noise, noise)
        if t % 4 < 2:
            envelope = 0.5 - 0.5 * math.cos(2 * math.pi * 4 * t)
            buzz = sum(math.sin(2 * math.pi * 150 * k * t) / k for k in (1, 2, 3, 5, 7))
            sample += peak * envelope * buzz / 1.9
        out.append(sample)
    return out


def level_db(samples):
    return 10 * math.log10(max(sum(x * x for x in samples) / max(len(samples), 1), 1e-20))


class Machine:
    """One private audio session: D-Bus, PipeWire, WirePlumber, our loaders."""

    def __init__(self, target, root, tmp):
        self.target, self.root, self.tmp = target, root, tmp
        self.children, self.loaders = [], {}
        self.runtime = tmp / 'runtime'
        self.runtime.mkdir(mode=0o700)
        config, data = tmp / 'config', tmp / 'data'
        dropins = config / 'wireplumber/wireplumber.conf.d'
        dropins.mkdir(parents=True)
        for conf in (root / 'wireplumber/wireplumber.conf.d').glob('*.conf'):
            shutil.copy(conf, dropins)
        (dropins / '90-no-hardware.conf').write_text(
            'wireplumber.profiles = { main = { monitor.alsa = disabled monitor.bluez = disabled '
            'monitor.bluez-midi = disabled monitor.alsa-midi = disabled monitor.v4l2 = disabled '
            'monitor.libcamera = disabled } }\n')
        scripts = data / 'wireplumber/scripts/biglinux'
        scripts.mkdir(parents=True)
        for script in (root / 'wireplumber/scripts/biglinux').glob('*.lua'):
            shutil.copy(script, scripts)
        self.settings_path = config / 'biglinux-microphone/settings.json'
        self.settings_path.parent.mkdir(parents=True)
        bus = self.runtime / 'bus'
        # A bus with no service directories: nothing is activated behind our back.
        (tmp / 'bus.conf').write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" '
            '"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd"><busconfig>'
            f'<type>session</type><listen>unix:path={bus}</listen><auth>EXTERNAL</auth>'
            '<policy context="default"><allow send_destination="*" eavesdrop="true"/>'
            '<allow eavesdrop="true"/><allow own="*"/></policy></busconfig>')
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith(('PULSE', 'PIPEWIRE', 'DBUS', 'WAYLAND', 'DISPLAY'))}
        self.env.update(XDG_RUNTIME_DIR=str(self.runtime), PIPEWIRE_RUNTIME_DIR=str(self.runtime),
                        XDG_CONFIG_HOME=str(config), XDG_DATA_HOME=str(data),
                        XDG_STATE_HOME=str(tmp / 'state'), LC_ALL='C',
                        DBUS_SESSION_BUS_ADDRESS=f'unix:path={bus}',
                        DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={self.runtime / "unavailable-system-bus"}')

    # -- processes -----------------------------------------------------------
    def start(self, args, name, stdin=None):
        # The child keeps its own copy of the descriptor.
        with open(self.tmp / (name + '.log'), 'ab') as log:
            proc = subprocess.Popen(args, env=self.env, stdin=stdin, stdout=log, stderr=log)
        self.children.append(proc)
        return proc

    def run(self, *args, ok=True):
        result = subprocess.run(args, env=self.env, capture_output=True, text=True, timeout=15, check=False)
        if ok and result.returncode:
            raise AssertionError(f'{args} failed: {result.stderr[-1500:]}')
        return result

    def cli(self, *args, ok=True):
        return self.run(str(self.target / 'biglinux-microphone-cli'), *args, ok=ok)

    def wait_for(self, predicate, what, seconds=15):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            result = predicate()
            if result:
                return result
            time.sleep(.1)
        raise AssertionError('timed out: ' + what)

    def objects(self, kind):
        try:
            dump = json.loads(self.run('pw-dump', ok=False).stdout or '[]')
        except json.JSONDecodeError:
            return []
        return [o for o in dump if o.get('type') == f'PipeWire:Interface:{kind}' and o.get('info')]

    def node(self, name):
        found = [o for o in self.objects('Node') if o['info']['props'].get('node.name') == name]
        return found[0] if len(found) == 1 else None

    def node_id(self, name):
        node = self.node(name)
        return node and node['id']

    def feeds(self, name):
        """The nodes linked into `name`'s inputs."""
        names = {o['id']: o['info']['props'].get('node.name') for o in self.objects('Node')}
        target = self.node_id(name)
        return {names.get(link['info']['output-node-id']) for link in self.objects('Link')
                if link['info']['input-node-id'] == target}

    def control(self, node, key):
        for props in (self.node(node) or {'info': {}})['info'].get('params', {}).get('Props', []):
            values = props.get('params', [])
            for name, value in zip(values[0::2], values[1::2]):
                if name == key:
                    return value
        return None

    def boot(self):
        bus = self.start(['dbus-daemon', f'--config-file={self.tmp / "bus.conf"}', '--nofork', '--nopidfile'], 'dbus')
        self.wait_for(lambda: bus.poll() is None and (self.runtime / 'bus').exists(), 'private D-Bus')
        self.start(['pipewire'], 'pipewire')
        self.wait_for(lambda: (self.runtime / 'pipewire-0').exists(), 'private PipeWire socket')
        self.start(['wireplumber'], 'wireplumber')
        self.wait_for(lambda: self.run('wpctl', 'status', ok=False).returncode == 0, 'WirePlumber')
        self.start(['pipewire-pulse'], 'pipewire-pulse')
        self.wait_for(lambda: self.run('pactl', 'info', ok=False).returncode == 0, 'pipewire-pulse')
        self.run('pw-cli', 'create-node', 'adapter',
                 f'{{ factory.name = support.null-audio-sink node.name = {SPEAKERS} node.description = Speakers '
                 'media.class = Audio/Sink audio.position = [ FL FR ] object.linger = true '
                 'device.api = alsa priority.session = 1009 priority.driver = 1009 }')
        speech = voice(8, -12).tobytes()
        for name, description, priority in ((BUILT_IN, 'Built-in microphone', 2009), (USB, 'USB microphone', 2109)):
            self.microphone(name, description, priority, speech)
        self.wait_for(lambda: all(self.node(n) for n in (SPEAKERS, BUILT_IN, USB)), 'fake devices')
        self.run('wpctl', 'set-default', str(self.node_id(SPEAKERS)))
        self.run('wpctl', 'set-default', str(self.node_id(BUILT_IN)))

    def microphone(self, name, description, priority, signal_in):
        """A pipe source WirePlumber takes for an ALSA microphone, fed in real time."""
        fifo = self.tmp / f'{name}.fifo'
        os.mkfifo(fifo)
        args = self.tmp / f'{name}.args'
        args.write_text(
            f'{{ tunnel.mode = source pipe.filename = "{fifo}" audio.format = F32 audio.rate = {RATE} '
            f'audio.channels = 1 audio.position = [ MONO ] node.name = "{name}" node.virtual = false '
            f'stream.props = {{ node.description = "{description}" device.api = alsa node.virtual = false '
            f'priority.session = {priority} priority.driver = {priority} }} }}')
        self.start([str(self.target / 'biglinux-microphone-pwloader'), 'libpipewire-module-pipe-tunnel', str(args)], name)
        block = RATE // 100 * 4

        def feed():
            try:
                with open(fifo, 'wb') as out:
                    start, n = time.monotonic(), 0
                    while True:
                        offset = n * block % (len(signal_in) - block)
                        out.write(signal_in[offset:offset + block])
                        out.flush()
                        n += 1
                        time.sleep(max(0, start + n / 100 - time.monotonic()))
            except BrokenPipeError:
                return  # the session ended
        threading.Thread(target=feed, daemon=True).start()

    def load(self, kind):
        if kind == 'output':
            # As biglinux-microphone-output.service: the sink, then the chain.
            sink, chain = self.tmp / 'output-sink.args', self.tmp / 'output.args'
            sink.write_text(self.cli('output-sink-conf').stdout)
            chain.write_text(self.cli('output-conf').stdout)
            self.loaders[kind] = self.start(
                [str(self.target / 'biglinux-microphone-pwloader'), '--node', str(sink),
                 'libpipewire-module-filter-chain', str(chain)], kind)
            self.wait_for(lambda: self.node('output-biglinux') and self.node('output-biglinux-capture'),
                          'the output filter appears')
            return
        verb, module, name = {
            'mic': ('mic-conf', 'libpipewire-module-filter-chain', 'mic-biglinux'),
            'aec': ('aec-conf', 'libpipewire-module-echo-cancel', 'echo-cancel-source'),
        }[kind]
        args = self.tmp / f'{kind}.args'
        args.write_text(self.cli(verb).stdout)
        self.loaders[kind] = self.start(
            [str(self.target / 'biglinux-microphone-pwloader'), module, str(args)], kind)
        self.wait_for(lambda: self.node(name), name + ' appears')

    def reload_output(self):
        """As `systemctl reload`: new chain args, then SIGHUP to the loader."""
        serial = self.node('output-biglinux-capture')['info']['props']['object.serial']
        (self.tmp / 'output.args').write_text(self.cli('output-conf').stdout)
        self.loaders['output'].send_signal(signal.SIGHUP)
        self.wait_for(lambda: (self.node('output-biglinux-capture') or {'info': {'props': {}}})
                      ['info']['props'].get('object.serial') not in (None, serial),
                      'the output chain reloads')

    def player(self, name, samples):
        """A program playing `samples` in a loop, in real time, to the default sink."""
        # Its own application: WirePlumber remembers a move per application.
        player = self.start(['pw-play', '--raw', '-P', f'{{ node.name = {name} application.name = {name} }}',
                             '--rate', str(RATE),
                             '--channels', '1', '--format', 'f32', '-'], name, stdin=subprocess.PIPE)
        block = RATE // 100 * 4

        def feed():
            try:
                start, n = time.monotonic(), 0
                while True:
                    offset = n * block % (len(samples) - block)
                    player.stdin.write(samples[offset:offset + block])
                    player.stdin.flush()
                    n += 1
                    time.sleep(max(0, start + n / 100 - time.monotonic()))
            except (BrokenPipeError, ValueError):
                return  # the player or the session ended
        threading.Thread(target=feed, daemon=True).start()
        self.wait_for(lambda: self.node(name), name + ' appears')
        return player

    def unload(self, kind):
        loader = self.loaders.pop(kind)
        loader.terminate()
        loader.wait(timeout=5)

    def write_settings(self, settings):
        self.settings_path.write_text(json.dumps(settings))

    def record(self, seconds, path, target='mic-biglinux'):
        # A sink is recorded from its monitor.
        monitor = ['-P', '{ stream.capture.sink = true }'] if target == SPEAKERS else []
        recorder = self.start(['pw-record', '--target', target, *monitor, '--rate', str(RATE),
                               '--channels', '1', '--format', 'f32', str(path)], 'level-recorder')
        time.sleep(seconds)
        recorder.send_signal(signal.SIGINT)
        recorder.wait(timeout=5)
        data = path.read_bytes()
        start = data.index(b'data') + 8
        samples = array.array('f')
        samples.frombytes(data[start:start + (len(data) - start) // 4 * 4])
        return samples[RATE * 2:]

    def close(self):
        for proc in reversed(self.children):
            if proc.stdin:
                try:
                    proc.stdin.close()
                except BrokenPipeError:
                    pass  # the player's feed was mid-write
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()

    def dump_logs(self):
        print(self.run('pw-link', '-l', ok=False).stdout, file=sys.stderr)
        for log in sorted(self.tmp.glob('*.log')):
            print(f'--- {log.name}:\n' + log.read_text(errors='replace')[-3000:], file=sys.stderr)


def expect(m, condition, why, seconds=10):
    m.wait_for(condition, why, seconds)
    print('ok - ' + why)


def measure(m, why):
    samples = m.record(8, m.tmp / 'level.wav')
    frames = [samples[i:i + 4800] for i in range(0, len(samples) - 4800, 4800)]
    levels = sorted(level_db(frame) for frame in frames)
    floor = levels[len(levels) // 4]
    peak = 20 * math.log10(max(max(abs(x) for x in samples), 1e-10))
    full_scale = sum(1 for x in samples if abs(x) >= 0.999)
    print(f'ok - {why}: floor {floor:.1f} dBFS, peak {peak:.2f} dBFS, {full_scale} full-scale samples')
    return floor, peak, full_scale


def scenario(m):
    m.boot()
    m.write_settings({'echo_cancel': {'mode': 'on', 'enabled': True}})
    m.load('aec')
    m.load('mic')
    m.start(['pw-record', '-P', '{ node.name = app }', '--rate', str(RATE), str(m.tmp / 'app.wav')], 'app')
    expect(m, lambda: m.feeds('app') == {'mic-biglinux'},
           'an application recording from the default microphone reads mic-biglinux')
    chain = m.node_id('mic-biglinux')
    expect(m, lambda: m.feeds('mic-biglinux-capture') == {'echo-cancel-source'},
           'the chain reads the echo canceller')
    expect(m, lambda: m.feeds('echo-cancel-capture') == {BUILT_IN},
           'the canceller reads the default microphone')
    expect(m, lambda: m.feeds('echo-cancel-sink') == {SPEAKERS},
           'the canceller hears the speakers as its reference')

    m.run('wpctl', 'set-default', str(m.node_id(USB)))
    expect(m, lambda: m.feeds('echo-cancel-capture') == {USB},
           'a new default microphone feeds the canceller')
    assert m.node_id('mic-biglinux') == chain and m.feeds('app') == {'mic-biglinux'}

    m.write_settings({'echo_cancel': {'mode': 'off', 'enabled': False}})
    m.unload('aec')
    expect(m, lambda: m.feeds('mic-biglinux-capture') == {USB},
           'without the canceller the chain reads the default microphone')
    m.write_settings({'echo_cancel': {'mode': 'on', 'enabled': True}})
    m.load('aec')
    expect(m, lambda: m.feeds('mic-biglinux-capture') == {'echo-cancel-source'},
           'the canceller back: the chain reads it again')
    assert m.node_id('mic-biglinux') == chain and m.feeds('app') == {'mic-biglinux'}
    print('ok - the canceller came and went under the same mic-biglinux and recording')

    floor, peak, full_scale = measure(m, 'defaults')
    assert floor < NOISE_DB - 10, f'the -60 dBFS noise floor reached the application at {floor:.1f} dBFS'
    assert peak <= CEILING_DB + 0.1 and full_scale == 0, (peak, full_scale)

    # A +20 dB equalizer band on a -12 dBFS voice, with nothing removed by the
    # denoiser or the canceller, drives the peaks into the limiter.
    m.unload('aec')
    m.write_settings({'echo_cancel': {'mode': 'off', 'enabled': False},
                      'noise_reduction': {'enabled': False},
                      'equalizer': {'enabled': True, 'preset': 'voice_boost',
                                    'bands': [-10, -5, 0, 5, 15, 20, 15, 10, 5, 0]}})
    m.cli('live-update')
    expect(m, lambda: m.control('mic-biglinux-capture', 'ai:Attenuation Limit (dB)') == 0.0,
           'switching the denoiser off is a live control change')
    assert m.node_id('mic-biglinux') == chain and m.feeds('app') == {'mic-biglinux'}
    floor, peak, full_scale = measure(m, 'boosted')
    assert CEILING_DB - 1 < peak <= CEILING_DB + 0.1 and full_scale == 0, \
        f'peak {peak:.2f} dBFS, {full_scale} full-scale samples'

    m.load('aec')
    expect(m, lambda: m.feeds('mic-biglinux-capture') == {'echo-cancel-source'},
           'the canceller starts under a running chain')
    assert m.control('mic-biglinux-capture', 'ai:Attenuation Limit (dB)') == 0.0
    print('ok - a live control survives the chain changing its input')


def speakers_level(m):
    """The quiet and the loud end of what reaches the speakers: gaps and voice."""
    samples = m.record(8, m.tmp / 'speakers.wav', SPEAKERS)
    frames = [samples[i:i + 4800] for i in range(0, len(samples) - 4800, 4800)]
    levels = sorted(level_db(frame) for frame in frames)
    return levels[len(levels) // 4], levels[len(levels) * 9 // 10]


def output_scenario(m):
    """The output filter alone: the microphone chain is off in this session."""
    m.boot()
    m.write_settings({'mic_bypass': True, 'output_filter': {'requested': True,
                                        'noise_reduction': {'enabled': True, 'model': 11, 'strength': 1.0}}})
    m.load('output')
    expect(m, lambda: m.feeds('output-biglinux-capture') == {'output-biglinux'},
           'the output chain reads the sink')
    expect(m, lambda: m.feeds(SPEAKERS) == {'output-biglinux-out'},
           'the output chain plays on the default device')
    sink = m.node_id('output-biglinux')

    # A voice under -35 dBFS noise, the kind of call the filter is for.
    m.player('call', voice(8, -12, -35).tobytes())
    expect(m, lambda: m.feeds(SPEAKERS) == {'output-biglinux-out', 'call'},
           'a new program plays straight to the speakers')
    dry_floor, dry_voice = speakers_level(m)
    index = next(entry.split()[0] for entry in m.run('pactl', 'list', 'sink-inputs').stdout.split('Sink Input #')
                 if f'object.id = "{m.node_id("call")}"' in entry)
    m.run('pactl', 'move-sink-input', index, 'output-biglinux')
    expect(m, lambda: m.feeds('output-biglinux') == {'call'},
           'the program moved in the sound menu plays into output-biglinux')
    music = m.player('music', voice(8, -12, -35).tobytes())
    expect(m, lambda: m.feeds(SPEAKERS) == {'output-biglinux-out', 'music'},
           'another program bypasses the filter')
    music.terminate()
    music.wait(timeout=5)
    expect(m, lambda: m.feeds(SPEAKERS) == {'output-biglinux-out'}, 'the other program stopped')
    floor, loud = speakers_level(m)
    print(f'ok - noisy voice at the speakers: dry floor {dry_floor:.1f} dBFS, voice {dry_voice:.1f} dBFS; '
          f'filtered floor {floor:.1f} dBFS, voice {loud:.1f} dBFS')
    assert floor < dry_floor - 15, f'the filter removed {dry_floor - floor:.1f} dB of noise'
    assert loud > dry_voice - 6, f'the voice lost {dry_voice - loud:.1f} dB'

    speakers = m.node_id(SPEAKERS)
    m.run('pactl', 'set-default-sink', 'output-biglinux')
    m.run('wpctl', 'set-default', str(sink))
    time.sleep(1)
    assert m.run('pactl', 'get-default-sink').stdout.strip() == SPEAKERS
    assert 'output-biglinux' not in m.feeds(SPEAKERS) and m.feeds(SPEAKERS) == {'output-biglinux-out'}
    assert m.feeds('output-biglinux') == {'call'}
    print('ok - output-biglinux chosen in the sound menu and by wpctl: the speakers stay the default')
    assert m.node_id(SPEAKERS) == speakers

    m.write_settings({'mic_bypass': True, 'output_filter': {'requested': True,
                                        'noise_reduction': {'enabled': True, 'model': 11, 'strength': 0.25}}})
    m.cli('live-update')
    expect(m, lambda: m.control('output-biglinux-capture', 'ai:Attenuation Limit (dB)') == 6.0,
           'a new intensity reaches the running chain as a live control')
    assert m.feeds('output-biglinux') == {'call'} and m.node_id('output-biglinux') == sink

    call = m.node_id('call')
    for n in range(26):
        model = (11, 13)[n % 2]
        channels = ('stereo', 'mono')[n // 2 % 2]
        m.write_settings({'mic_bypass': True, 'output_filter': {'requested': True, 'channel_mode': channels,
                                            'noise_reduction': {'enabled': True, 'model': model}}})
        m.reload_output()
        m.wait_for(lambda: m.feeds('output-biglinux-capture') == {'output-biglinux'}
                   and m.feeds(SPEAKERS) == {'output-biglinux-out'}, f'reload {n + 1} relinks the chain')
        assert m.node_id('output-biglinux') == sink and m.node_id('call') == call
        assert m.feeds('output-biglinux') == {'call'}, f'reload {n + 1}: {m.feeds("output-biglinux")}'
    print('ok - 26 model and channel reloads kept the program in output-biglinux')
    floor, loud = speakers_level(m)
    print(f'ok - after the reloads: filtered floor {floor:.1f} dBFS, voice {loud:.1f} dBFS')
    assert floor < dry_floor - 15 and loud > dry_voice - 6

    m.unload('output')
    expect(m, lambda: m.feeds(SPEAKERS) == {'call'} and not m.node('output-biglinux'),
           'turning the filter off returns the program to the speakers')
    assert m.node_id('call') == call


def main(target):
    # The microphone filter's WirePlumber policy, as the package installs it.
    root = Path(__file__).resolve().parents[2] / 'crates/biglinux-microphone/data'
    for run in (scenario, output_scenario):
        with tempfile.TemporaryDirectory(prefix='biglinux-microphone-routing-') as temporary:
            machine = Machine(target.resolve(), root, Path(temporary))
            try:
                run(machine)
                wireplumber = (machine.tmp / 'wireplumber.log').read_text(errors='replace')
                assert 'wplua' not in wireplumber, wireplumber
            except Exception:
                machine.dump_logs()
                raise
            finally:
                machine.close()
    print('Routing: smart-filter microphone, default changes, echo canceller routing, '
          'live changes, levels and the output filter OK')


if __name__ == '__main__':
    main(Path(sys.argv[1] if len(sys.argv) > 1 else 'target/debug'))
