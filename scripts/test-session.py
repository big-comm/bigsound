#!/usr/bin/env python3
"""Integration tests in private D-Bus/PipeWire/WirePlumber instances; no hardware monitors.

BigSound's graph runs inside two fake devices: a null sink whose graph
controls are read back from its Props, and a pipe sink whose processed
output the test reads.

Requires pipewire, pipewire-pulse, wireplumber, pactl, pw-cli/pw-dump/pw-cat
and dbus-run-session. Optional GTK smoke test uses gtk4-broadwayd (no desktop
session needed).
"""
import array
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import wave


NULL = 'alsa_output.qa-null'
PIPE = 'alsa_output.qa-pipe'


def write_dropin(config_home, data_home, target, root):
    text = (root / 'configs/wireplumber/80-bigsound.conf.in').read_text()
    for name in ('bass', 'clarity', 'space', 'cross', 'eq', 'loud'):
        text = text.replace('__BIG_' + name.upper() + '_SO_PATH__', str(target / f'libbig_{name}.so'))
    text = text.replace('__BIGSOUND_HRIR_DIR__', str(root / 'data/hrir'))
    dropins = config_home / 'wireplumber/wireplumber.conf.d'
    dropins.mkdir(parents=True, exist_ok=True)
    (dropins / '80-bigsound.conf').write_text(text)
    scripts = data_home / 'wireplumber/scripts/bigsound'
    scripts.mkdir(parents=True)
    for script in (root / 'configs/wireplumber/scripts/bigsound').glob('*.lua'):
        shutil.copy(script, scripts)
    (dropins / '90-no-hardware.conf').write_text(
        'wireplumber.profiles = { main = { monitor.alsa = disabled monitor.bluez = disabled '
        'monitor.bluez-midi = disabled monitor.alsa-midi = disabled monitor.v4l2 = disabled '
        'monitor.libcamera = disabled } }\n')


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


# Inputs of the hrtf_l/hrtf_r mixers per mode: dry, natural from the left
# and right speaker, intense from the left and right speaker.
MODE_GAINS = ((1, 0, 0, 0, 0), (0, 1, 1, 0, 0), (0, 0, 0, 1, 1))


def internal_controls(key, value):
    """The engine controls a public parameter sets, with their values."""
    module, control = key.split(':')
    if key == 'bighrtf:mode':
        return {f'hrtf_{side}:Gain {i + 1}': gain for side in 'lr' for i, gain in enumerate(MODE_GAINS[int(value)])}
    if module in ('bigbass', 'bigclarity'):
        return {f'{module}_{side}:{control}': value for side in 'lr'}
    return {key: value}


def read_float_wav(path):
    """Channels of a 32-bit float WAV, as lists."""
    data = path.read_bytes()
    channels = int.from_bytes(data[22:24], 'little')
    start = data.index(b'data') + 8
    samples = array.array('f')
    samples.frombytes(data[start:start + int.from_bytes(data[start - 4:start], 'little')])
    return [list(samples[c::channels]) for c in range(channels)]


def main(target):
    root = Path(__file__).resolve().parents[1]
    children = []
    files = []
    with tempfile.TemporaryDirectory(prefix='bigsound-session-') as temporary:
        tmp = Path(temporary)
        runtime = tmp / 'runtime'
        runtime.mkdir(mode=0o700)
        # pipewire-pulse stats, then creates, runtime/pulse: a pactl creating it
        # in between makes the server fail with EEXIST.
        (runtime / 'pulse').mkdir(mode=0o700)
        config = tmp / 'config'
        # PipeWire loads the plugins of a converter graph only from its
        # LADSPA search path.
        env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), PIPEWIRE_RUNTIME_DIR=str(runtime),
                   XDG_CONFIG_HOME=str(config), XDG_DATA_HOME=str(tmp / 'data'), XDG_STATE_HOME=str(tmp / 'state'),
                   LADSPA_PATH=str(target),
                   LC_ALL='C', GSETTINGS_BACKEND='memory', GTK_A11Y='none', GTK_USE_PORTAL='0',
                   GIO_USE_VFS='local', DBUS_SYSTEM_BUS_ADDRESS='unix:path=' + str(runtime / 'unavailable-system-bus'))
        # The private pipewire-pulse listens in the private runtime directory.
        env.pop('PULSE_SERVER', None)
        profiles = config / 'bigsound/profiles'
        profiles.mkdir(parents=True)
        for profile in (root / 'crates/daemon/data/profiles').glob('*.json'):
            shutil.copy(profile, profiles)
        write_dropin(config, tmp / 'data', target, root)

        # Fail the next control write while the flag exists, then delegate
        # every other command to the real tool.
        real_pw_cli = shutil.which('pw-cli')
        assert real_pw_cli
        tools = tmp / 'tools'
        tools.mkdir()
        fail_write = tmp / 'fail-next-write'
        wrapper = tools / 'pw-cli'
        wrapper.write_text('#!' + sys.executable + '\n' +
            'import os,sys\nfrom pathlib import Path\n' +
            'flag=Path(' + repr(str(fail_write)) + ')\n' +
            "if len(sys.argv)>4 and sys.argv[1]=='set-param' and sys.argv[3]=='Props' and flag.exists():\n" +
            "    flag.unlink()\n    sys.stderr.write('Error: injected write failure\\n')\n    sys.exit(1)\n" +
            'os.execv(' + repr(real_pw_cli) + ',[' + repr(real_pw_cli) + ']+sys.argv[1:])\n')
        wrapper.chmod(0o755)
        env['PATH'] = str(tools) + os.pathsep + env.get('PATH', os.defpath)

        def start(args, name, **kwargs):
            log = open(tmp / (name + '.log'), 'wb')
            files.append(log)
            proc = subprocess.Popen(args, env=env, stdout=log, stderr=log, **kwargs)
            children.append(proc)
            return proc

        def run(args, ok=True, timeout=15):
            result = subprocess.run(args, env=env, capture_output=True, text=True, timeout=timeout)
            if ok and result.returncode:
                raise AssertionError(f'{args[0]} failed: {result.stderr[-1500:]}')
            if not ok:
                assert result.returncode != 0, args
            return result.stdout.strip()

        def cli(*args, **kwargs):
            return run([str(target / 'bigsound'), *args], **kwargs)

        def node_objects():
            try:
                dump = json.loads(run(['pw-dump'], timeout=3))
            except (AssertionError, subprocess.TimeoutExpired, json.JSONDecodeError):
                return []
            return [o for o in dump if o.get('type') == 'PipeWire:Interface:Node' and o.get('info')]

        def node(name):
            return next((o['id'] for o in node_objects() if o['info']['props'].get('node.name') == name), None)

        def live_controls(name):
            for o in node_objects():
                if o['info']['props'].get('node.name') == name:
                    controls = {}
                    for props in o['info'].get('params', {}).get('Props', []):
                        values = props.get('params', [])
                        for key, value in zip(values[0::2], values[1::2]):
                            if isinstance(key, str) and ':' in key:
                                controls[key] = float(value)
                    return controls
            return {}

        def wait_for(predicate, what):
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                result = predicate()
                if result:
                    return result
                time.sleep(.05)
            raise AssertionError('timed out: ' + what)

        def null_sink():
            run(['pw-cli', 'create-node', 'adapter',
                 '{ factory.name = support.null-audio-sink node.name = ' + NULL + ' media.class = Audio/Sink '
                 'audio.position = [ FL FR ] object.linger = true device.api = alsa priority.driver = 1000 }'])
            wait_for(lambda: node(NULL), 'null device')

        def silence(seconds):
            path = tmp / f'silence-{seconds}.wav'
            with wave.open(str(path), 'wb') as wav:
                wav.setnchannels(2)
                wav.setsampwidth(2)
                wav.setframerate(48000)
                wav.writeframes(bytes(4 * 48000 * seconds))
            return path

        try:
            pipewire = start(['pipewire'], 'pipewire')
            wait_for(lambda: (runtime / 'pipewire-0').exists(), 'private PipeWire socket')
            start(['wireplumber'], 'wireplumber')
            start(['pipewire-pulse'], 'pipewire-pulse')
            wait_for(lambda: subprocess.run(['pactl', 'info'], env=env, capture_output=True).returncode == 0, 'pipewire-pulse')
            null_sink()
            fifo = tmp / 'device.fifo'
            run(['pactl', 'load-module', 'module-pipe-sink', f'file={fifo}', f'sink_name={PIPE}', 'format=float32le',
                 'rate=48000', 'channels=2', 'sink_properties=device.api=alsa'])
            pipe = Pipe(fifo)
            wait_for(lambda: node(PIPE), 'pipe device')
            run(['pactl', 'set-default-sink', NULL])
            # The daemon serves D-Bus at once.
            launched = time.monotonic()
            daemon = start([str(target / 'bigsound-daemon')], 'daemon')
            wait_for(lambda: subprocess.run([str(target / 'bigsound'), 'status'], env=env, capture_output=True).returncode == 0,
                     'D-Bus daemon')
            answered = time.monotonic() - launched
            assert answered < 1, answered
            # A graph reports its controls once it has run.
            start(['pw-cat', '--playback', '--target', NULL, str(silence(600))], 'null-player')
            wait_for(lambda: 'bigbass_l:mix' in live_controls(NULL), 'BigSound graph in the null device')
            wait_for(lambda: 'graph: live' in cli('status'), 'live graph reported')
            # 26 controls and the depth alias.
            assert len(cli('list').splitlines()) == 27
            # Profiles installed on the host (/usr/share/bigsound/profiles)
            # are listed too.
            bundle = {json.loads(p.read_text())['name'] for p in (root / 'crates/daemon/data/profiles').glob('*.json')}
            assert len(bundle) == 6 and bundle <= set(cli('profile', 'list').splitlines())

            cli('set', 'bigbass:mix', '0.25')
            assert float(cli('get', 'bigbass:mix')) == .25
            wait_for(lambda: live_controls(NULL).get('bigbass_l:mix') == .25 and live_controls(NULL).get('bigbass_r:mix') == .25,
                     'live control update on both channels')
            for value in ('nan', 'inf', '-0.1', '1.1'):
                cli('set', 'bigbass:mix', value, ok=False)
            for name in (' ', ' lead', 'x' * 65, 'tab\there'):
                cli('profile', 'save', name, ok=False)

            def profile_is_live(params):
                actual = live_controls(NULL)
                for key, value in params.items():
                    for internal, expected in internal_controls(key, value).items():
                        live = actual.get(internal)
                        if live is None or not math.isfinite(live) or abs(live - expected) > 1e-5 * max(1, abs(expected)):
                            return False
                return True

            # Depth: Suave is the crossfeed, Natural and Intensa the HRTF modes.
            assert float(cli('get', 'depth')) == 3
            for depth, controls in ((1, {'bigcross:amount': .4, 'bigcross:cutoff_hz': 720, 'bigcross:delay_us': 69,
                                         'bighrtf:mode': 0}),
                                    (2, {'bigcross:amount': 0, 'bighrtf:mode': 1}),
                                    (3, {'bigcross:amount': 0, 'bighrtf:mode': 2}),
                                    (0, {'bigcross:amount': 0, 'bighrtf:mode': 0})):
                cli('set', 'depth', str(depth))
                assert float(cli('get', 'depth')) == depth
                wait_for(lambda: profile_is_live(controls), f'depth {depth} live')
            for value in ('4', '-1', 'nan'):
                cli('set', 'depth', value, ok=False)
            print('Depth: off, Suave, Natural and Intensa set the crossfeed and HRTF controls live')

            # Automático and the person's choice; the null device declares no
            # form factor, so Automático plays BigSound on it.
            assert 'choice: automatic' in cli('status')
            cli('profile', 'apply', 'Headphones')
            assert 'choice: chosen; automatic would play BigSound' in cli('status')
            cli('profile', 'auto')
            assert cli('profile', 'active') == 'BigSound' and 'choice: automatic' in cli('status')
            cli('device', 'headphone', NULL)
            assert cli('profile', 'active') == 'Headphones' and 'choice: automatic' in cli('status')
            cli('device', 'unset', NULL)
            assert cli('profile', 'active') == 'BigSound'
            for args in (('headphone', 'a\nb'), ('dismiss', '')):
                cli('device', *args, ok=False)
            print('Automático: a chosen profile, back to automatic, and an output taken for a headphone')

            for name in cli('profile', 'list').splitlines():
                cli('profile', 'apply', name)
                params = json.loads(cli('profile', 'show', name))['params']
                wait_for(lambda: profile_is_live(params), 'all live controls for profile ' + name)
            # A failed plugin instance leaves a file named after its process
            # until its graph reloads; one of a process that is gone counts not.
            faults = runtime / 'bigsound/faults'
            fault = faults / f'{pipewire.pid}-7f00aa'
            fault.write_bytes(b'big_loud')
            (faults / '4194304-1').write_bytes(b'big_eq')
            wait_for(lambda: 'fault: big_loud failed' in cli('status'), 'fault reported')
            assert 'big_eq' not in cli('status')
            doctor = subprocess.run([str(target / 'bigsound'), 'doctor'], env=env, capture_output=True, text=True, timeout=30)
            assert 'problem  fault: big_loud failed' in doctor.stdout, doctor.stdout
            fault.unlink()
            wait_for(lambda: 'fault:' not in cli('status'), 'fault cleared')
            # A packaged copy of the drop-in or script on this host is shadowed
            # by the private one, and the doctor says so.
            doctor = subprocess.run([str(target / 'bigsound'), 'doctor'], env=env, capture_output=True, text=True, timeout=30)
            packaged = any(Path('/usr/share', name).exists() for name in (
                'wireplumber/wireplumber.conf.d/80-bigsound.conf', 'wireplumber/scripts/bigsound/processing.lua',
                'wireplumber/scripts/bigsound/voice-cleanup.lua'))
            for line in ('ok       plugins: 6 load and describe their labels',
                         'ok       PipeWire finds the plugins on its LADSPA path',
                         'ok       WirePlumber finds the plugins on its LADSPA path',
                         f'[{NULL}]: graph live with the controls of'):
                assert line in doctor.stdout, doctor.stdout
            assert ('shadows' in doctor.stdout) == packaged and doctor.returncode == int(packaged), doctor.stdout
            print('Doctor:\n' + doctor.stdout.rstrip())
            # Presets: any name, in a file named after it, with the target in
            # use as base; renaming rewrites that file, and an imported copy
            # takes a free name.
            last = cli('profile', 'active')
            cli('profile', 'apply', 'Headphones')
            cli('profile', 'save', 'QA Mix')
            saved = profiles / '99-user-qa-mix.json'
            assert json.loads(saved.read_text())['name'] == 'QA Mix'
            cli('profile', 'rename', 'QA Mix', 'Filmes no sofá')
            assert json.loads(saved.read_text())['name'] == 'Filmes no sofá'
            listed = cli('profile', 'list').splitlines()
            assert 'Filmes no sofá' in listed and 'QA Mix' not in listed
            exported = tmp / 'filmes.bigsound.json'
            exported.write_text(cli('profile', 'show', 'Filmes no sofá'))
            assert json.loads(exported.read_text())['base'] == 'fones'
            assert cli('profile', 'import', str(exported)) == 'Filmes no sofá (2)'
            broken = tmp / 'broken.bigsound.json'
            broken.write_text(exported.read_text().replace('"bigloud:release_ms": 10.0', '"bigloud:release_ms": 900.0'))
            assert broken.read_text() != exported.read_text()
            cli('profile', 'import', str(broken), ok=False)
            cli('profile', 'save', '../private')
            assert (profiles / '99-user-private.json').is_file()
            cli('profile', 'delete', 'BigSound', ok=False)
            for preset in ('Filmes no sofá', 'Filmes no sofá (2)', '../private'):
                cli('profile', 'delete', preset)
            listed = cli('profile', 'list').splitlines()
            assert not list(profiles.glob('99-user-*')) and not any('Filmes' in n or 'private' in n for n in listed)
            cli('profile', 'apply', last)
            wait_for(lambda: profile_is_live(params), 'the last profile live again')
            with ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(lambda i: cli('set', 'bigbass:mix', str(i / 100)), range(40)))
            cli('set', 'bigbass:mix', '0.31')
            assert float(cli('get', 'bigbass:mix')) == .31
            previous = dict(params, **{'bigbass:mix': .31})
            previous_profile = cli('profile', 'active')
            fail_write.write_text('fail once')
            cli('set', 'bigbass:mix', '0.73', ok=False)
            assert not fail_write.exists(), 'the write must have been attempted'
            assert float(cli('get', 'bigbass:mix')) == .31
            fail_write.write_text('fail once')
            cli('profile', 'apply', 'BigSound', ok=False)
            assert cli('profile', 'active') == previous_profile
            assert float(cli('get', 'bigbass:mix')) == .31
            wait_for(lambda: profile_is_live(previous), 'live controls unchanged after failed writes')
            # The device goes away and comes back, as a Bluetooth device
            # reconnecting does: each new graph starts from the template, and
            # the daemon gives it the controls again. WirePlumber reuses
            # proxy addresses and node ids across these recreations.
            for _ in range(26):
                run(['pw-cli', 'destroy', str(node(NULL))])
                wait_for(lambda: not node(NULL), 'device removal')
                null_sink()
                player = start(['pw-cat', '--playback', '--target', NULL, str(silence(5))], 'null-player-again')
                wait_for(lambda: profile_is_live(previous), 'restored live tuning in the new graph')
                player.terminate()
                player.wait(timeout=5)
            print('D-Bus/PipeWire: 26 controls and depth, the 6 bundled profiles, invalid input, presets, 40 concurrent writes, '
                  'failed-write rollback, plugin faults and a device coming back 26 times OK')

            # Real processed audio, read from the pipe device.
            run(['pactl', 'set-default-sink', PIPE])
            wait_for(lambda: f'[{PIPE}]' in cli('status'), 'pipe device processed')
            stimulus = array.array('h', (int(26000 * math.sin(i // 2 * 2 * math.pi * 220 / 48000)) for i in range(48000 * 2 * 20)))
            input_file = tmp / 'input.wav'
            with wave.open(str(input_file), 'wb') as wav:
                wav.setnchannels(2)
                wav.setsampwidth(2)
                wav.setframerate(48000)
                wav.writeframes(stimulus.tobytes())
            mark = pipe.mark()
            source = start(['pw-cat', '--playback', '--target', PIPE, str(input_file)], 'source')
            time.sleep(1)
            for name in cli('profile', 'list').splitlines():
                cli('profile', 'apply', name)
                time.sleep(.3)
            cli('profile', 'apply', 'BigSound')
            time.sleep(1)
            source.terminate()
            source.wait(timeout=5)
            output = pipe.since(mark)
            assert len(output) > 48000 and all(math.isfinite(x) for x in output)
            peak = max(abs(x) for x in output)
            assert .01 < peak <= 1.000002, peak
            print(f'Device graph audio: {len(output)//2} stereo frames captured, finite samples, peak {peak:.7f} <= 0 dBFS across changing profiles')

            # Impulses through the device with every other module neutral
            # come out as the shipped HRTF responses: LL and LR from the left
            # impulse, RL and RR from the right one half a second later.
            for name, value in [('bigbass:mix', 0), ('bigbass:loudness_db', 0), ('bigclarity:mix', 0), ('bigspace:width', 1), ('bigcross:amount', 0), ('bigloud:amount', 0)]:
                cli('set', name, str(value))
            for band in ('low', '300', '1k', '3k', '6k', 'high'):
                cli('set', 'bigeq:' + band, '0')
            impulses = array.array('h', bytes(4 * 72000))
            impulses[2 * 24000] = impulses[2 * 48000 + 1] = 8192
            impulse_file = tmp / 'impulses.wav'
            with wave.open(str(impulse_file), 'wb') as wav:
                wav.setnchannels(2)
                wav.setsampwidth(2)
                wav.setframerate(48000)
                wav.writeframes(impulses.tobytes())
            def capture_impulses(name):
                mark = pipe.mark()
                start(['pw-cat', '--playback', '--target', PIPE, str(impulse_file)], f'ir-source-{name}').wait(timeout=10)
                time.sleep(.3)
                captured = pipe.since(mark)
                return captured[0::2], captured[1::2]

            def check_impulses(subject, built=None):
                """Every mode plays the responses of SADIE II `subject`, or those
                built from its SOFA file into folder `built`, and no other's."""
                others = {'d1': 'd2', 'd2': 'd1'}
                for mode, name in ((0, None), (1, 'natural'), (2, 'intense')):
                    cli('set', 'bighrtf:mode', str(mode))
                    left, right = capture_impulses(f'hrtf-{subject}-{mode}')
                    errors = {}
                    for files in (subject, others[subject]):
                        path = (built / f'hrir-{name}.wav' if built and files == subject
                                else root / f'data/hrir/sadie-{files}-{name}.wav')
                        ll, rl, lr, rr = [[1.0], [0.0], [0.0], [1.0]] if name is None else read_float_wav(path)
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
                        errors[files] = 10 * math.log10(max(error, 1e-30) / energy)
                    assert errors[subject] < -40, (subject, mode, errors)
                    if name is not None:
                        assert errors[others[subject]] > -20, (subject, mode, errors)
                    print(f'HRTF {subject} mode {mode}: captured left and right impulse responses match the '
                          f'{"built" if built else "shipped"} ones within {errors[subject]:.0f} dB '
                          f'(the other head: {errors[others[subject]]:.0f} dB)')

            def metadata():
                dump = json.loads(run(['pw-dump'], timeout=3))
                return next(({e['key']: e['value'] for e in o.get('metadata', []) if e['subject'] == 0} for o in dump
                             if o.get('type') == 'PipeWire:Interface:Metadata'
                             and o.get('props', {}).get('metadata.name') == 'bigsound'), {})

            def serial(name):
                return next(o['info']['props']['object.serial'] for o in node_objects()
                            if o['info']['props'].get('node.name') == name)

            def head_model_loaded(model):
                entries, key = metadata(), serial(PIPE)
                return (entries.get(f'hrtf.loaded.{key}') == model
                        and entries.get(f'hrtf.model.{key}') == (None if model == 'Neumann KU100' else model))

            check_impulses('d1')
            # KEMAR: the device's graph loads again with the D2 responses and
            # takes its controls back.
            assert cli('head-model') == 'Neumann KU100'
            before = live_controls(PIPE)
            cli('head-model', 'KEMAR')
            assert cli('head-model') == 'KEMAR'
            assert head_model_loaded('KEMAR'), metadata()
            assert live_controls(PIPE) == before, (before, live_controls(PIPE))
            cli('head-model', 'Mine', ok=False)
            check_impulses('d2')
            # The device remembers it across a daemon restart.
            adjusted = config / 'bigsound/device-controls.json'
            wait_for(lambda: adjusted.exists() and 'KEMAR' in adjusted.read_text(), 'head model remembered')
            daemon.terminate()
            daemon.wait(timeout=5)
            daemon = start([str(target / 'bigsound-daemon')], 'daemon-again')
            wait_for(lambda: f'[{PIPE}]' in subprocess.run([str(target / 'bigsound'), 'status'], env=env,
                                                           capture_output=True, text=True).stdout, 'daemon back')
            assert cli('head-model') == 'KEMAR' and head_model_loaded('KEMAR'), metadata()
            # A preset keeps it: applying one saved with KEMAR loads KEMAR.
            cli('profile', 'save', 'QA KEMAR')
            saved = profiles / '99-user-qa-kemar.json'
            assert json.loads(saved.read_text())['hrtf'] == {'model': 'KEMAR'}
            cli('head-model', 'Neumann KU100')
            assert head_model_loaded('Neumann KU100'), metadata()
            cli('profile', 'apply', 'QA KEMAR')
            assert cli('head-model') == 'KEMAR' and head_model_loaded('KEMAR'), metadata()
            check_impulses('d2')
            cli('profile', 'apply', 'BigSound')
            assert cli('head-model') == 'Neumann KU100' and head_model_loaded('Neumann KU100'), metadata()
            # Another head model is a change to the profile, like a control.
            assert '(adjusted)' not in cli('status')
            cli('head-model', 'KEMAR')
            assert '(adjusted)' in cli('status')
            cli('head-model', 'Neumann KU100')
            assert '(adjusted)' not in cli('status')
            cli('profile', 'delete', 'QA KEMAR')
            print('Head model: KEMAR loads the D2 responses, keeps the controls, survives a daemon restart and travels in a preset')
            for name, value in [('bigbass:mix', 0), ('bigbass:loudness_db', 0), ('bigclarity:mix', 0), ('bigspace:width', 1), ('bigcross:amount', 0), ('bigloud:amount', 0)]:
                cli('set', name, str(value))
            for band in ('low', '300', '1k', '3k', '6k', 'high'):
                cli('set', 'bigeq:' + band, '0')

            # A SOFA file the person loads: the daemon builds its impulse
            # responses into the data folder and the device plays them. SADIE
            # II D2 is the file the bundled KEMAR is built from; it is 36 MB
            # and is not in the repository.
            d2 = Path(os.environ.get('BIGSOUND_SADIE_DIR', '/nonexistent')) / 'D2_48K_24bit_256tap_FIR_SOFA.sofa'
            if d2.is_file():
                def bus(method, *args):
                    result = subprocess.run(
                        ['gdbus', 'call', '--session', '--timeout', '150', '--dest', 'com.bigcommunity.BigSound1',
                         '--object-path', '/com/bigcommunity/BigSound1', '--method', 'com.bigcommunity.BigSound1.' + method,
                         *args], env=env, capture_output=True, text=True, timeout=160)
                    return result.returncode, result.stdout.strip(), result.stderr.strip()

                def restart_daemon(name):
                    daemon.terminate()
                    daemon.wait(timeout=5)
                    restarted = start([str(target / 'bigsound-daemon')], name)
                    wait_for(lambda: f'[{PIPE}]' in subprocess.run([str(target / 'bigsound'), 'status'], env=env,
                                                                   capture_output=True, text=True).stdout, 'daemon back')
                    return restarted

                mine = tmp / 'minha-cabeça.sofa'
                shutil.copyfile(d2, mine)
                sofa = mine.read_bytes()
                sha = hashlib.sha256(sofa).hexdigest()
                model = 'sofa:' + sha
                store = tmp / 'data/bigsound/hrtf'
                before = live_controls(PIPE)
                started = time.monotonic()
                code, out, err = bus('LoadHeadModel', str(mine))
                assert code == 0 and out == f"('{model}',)", (out, err)
                print(f'SOFA: {mine.name} built and playing {time.monotonic() - started:.1f} s after LoadHeadModel')
                built = store / sha
                assert sorted(p.name for p in built.iterdir()) == ['head.sofa', 'hrir-intense.wav', 'hrir-natural.wav', 'name']
                assert (built / 'name').read_text() == mine.name and (built / 'head.sofa').read_bytes() == sofa
                assert cli('head-model') == model and head_model_loaded(model), metadata()
                assert live_controls(PIPE) == before, (before, live_controls(PIPE))
                assert '(adjusted)' in cli('status')
                check_impulses('d2', built)
                # The file goes out as a descriptor: it does not fit a message.
                code, out, err = bus('GetHeadModelFile', model)
                assert code == 0 and out == '(handle 0,)', (out, err)
                code, out, err = bus('GetHeadModelFile', 'sofa:' + '0' * 64)
                assert code and 'org.freedesktop.DBus.Error.Failed' in err, (out, err)
                # Damaged files are refused with the reason, and nothing changes.
                truncated = tmp / 'truncated.sofa'
                truncated.write_bytes(sofa[:1 << 20])
                malformed = tmp / 'malformed.sofa'
                malformed.write_bytes(bytes(range(256)) * 4096)
                for path in (truncated, malformed, tmp / 'missing.sofa', 'relative.sofa'):
                    code, out, err = bus('LoadHeadModel', str(path))
                    assert code and 'org.freedesktop.DBus.Error.InvalidArgs' in err, (path, out, err)
                    print(f'SOFA: {Path(path).name} refused: {err.split("InvalidArgs: ")[-1]}')
                assert cli('head-model') == model and daemon.poll() is None
                assert [p.name for p in store.iterdir()] == [sha]
                # The device remembers it across a daemon restart.
                wait_for(lambda: adjusted.exists() and sha in adjusted.read_text(), 'SOFA head model remembered')
                daemon = restart_daemon('daemon-sofa')
                assert cli('head-model') == model and head_model_loaded(model), metadata()
                # A preset names the stored file; an exported one carries it,
                # and imports where it is not stored.
                cli('profile', 'save', 'QA SOFA')
                saved = json.loads((profiles / '99-user-qa-sofa.json').read_text())
                assert saved['hrtf'] == {'sofa': {'name': mine.name, 'sha256': sha}}, saved['hrtf']
                exported = json.loads(cli('profile', 'show', 'QA SOFA'))
                exported['hrtf']['sofa']['data'] = base64.b64encode(sofa).decode()
                exported_file = tmp / 'qa-sofa.bigsound.json'
                exported_file.write_text(json.dumps(exported))
                cli('profile', 'delete', 'QA SOFA')
                cli('head-model', 'Neumann KU100')
                store.rename(tmp / 'hrtf-before-import')
                daemon = restart_daemon('daemon-clean')
                assert cli('head-model') == 'Neumann KU100'
                cli('head-model', model, ok=False)
                assert cli('profile', 'import', str(exported_file)) == 'QA SOFA'
                assert (store / sha / 'head.sofa').read_bytes() == sofa
                cli('profile', 'apply', 'QA SOFA')
                assert cli('head-model') == model and head_model_loaded(model), metadata()
                check_impulses('d2', store / sha)
                cli('profile', 'delete', 'QA SOFA')
                cli('head-model', 'Neumann KU100')
                print('SOFA head model: the device plays the responses built from the file, damaged files are refused, '
                      'and it survives a daemon restart and an export imported on a clean data folder')
            else:
                print('SOFA head model skipped: BIGSOUND_SADIE_DIR names no folder with D2_48K_24bit_256tap_FIR_SOFA.sofa')

            # BigEq with the Headphones gains, HRTF off: the left impulse
            # response has the cookbook magnitude of the six bands (float64
            # evaluation outside BigSound) within 0.1 dB.
            cli('set', 'bighrtf:mode', '0')
            for band, gain in zip(('low', '300', '1k', '3k', '6k', 'high'), (-3, 2, 4, 1.5, 0, -1.5)):
                cli('set', 'bigeq:' + band, str(gain))
            left, _ = capture_impulses('eq')
            start_at = next(i for i, x in enumerate(left) if abs(x) > 1e-6)
            response = [x / .25 for x in left[start_at:start_at + 24000]]
            for freq, want in zip((50, 100, 300, 1000, 3000, 6000, 12000, 16000), (-2.752, -1.209, 2.379, 4.377, 2.01, 0.489, -0.669, -1.323)):
                w = 2 * math.pi * freq / 48000
                real = sum(x * math.cos(w * n) for n, x in enumerate(response))
                imag = sum(x * math.sin(w * n) for n, x in enumerate(response))
                got = 10 * math.log10(real * real + imag * imag)
                assert abs(got - want) < .1, (freq, got, want)
            print('BigEq: live impulse response matches the cookbook bands within 0.1 dB from 50 Hz to 16 kHz')
            if shutil.which('gtk4-broadwayd'):
                broadway = start(['gtk4-broadwayd', ':5'], 'broadway')
                time.sleep(.2)
                app_env = dict(env, GDK_BACKEND='broadway', BROADWAY_DISPLAY=':5')
                app_log = open(tmp / 'app.log', 'wb')
                files.append(app_log)
                app = subprocess.Popen([str(target / 'bigsound-app')], env=app_env, stdout=app_log, stderr=app_log)
                children.append(app)
                time.sleep(2)
                assert app.poll() is None, (tmp / 'app.log').read_text()
                app.terminate()
                app.wait(timeout=5)
                text = (tmp / 'app.log').read_text()
                assert 'CRITICAL' not in text and 'ERROR' not in text, text
                print('GTK/Broadway: application starts and remains alive without critical errors (smoke test)')
            else:
                print('GTK smoke test skipped: gtk4-broadwayd missing')
            assert daemon.poll() is None
            wireplumber = (tmp / 'wireplumber.log').read_text(errors='replace')
            assert 'wplua' not in wireplumber, wireplumber
        except Exception:
            print(run(['pactl', 'list', 'short', 'sinks']), file=sys.stderr)
            print(run(['pw-link', '-l']), file=sys.stderr)
            print('Live controls at failure: ' + json.dumps(live_controls(NULL), sort_keys=True), file=sys.stderr)
            if 'params' in locals():
                print('Expected profile controls: ' + json.dumps(params, sort_keys=True), file=sys.stderr)
            for log in tmp.glob('*.log'):
                text = log.read_text(errors='replace')
                print(log.name + ':\n' + text[-2000:], file=sys.stderr)
            raise
        finally:
            for proc in reversed(children):
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
            for file in files:
                file.close()


if __name__ == '__main__':
    if '--private-bus' not in sys.argv:
        target = str(Path(sys.argv[1] if len(sys.argv) > 1 else 'target/release').resolve())
        with tempfile.TemporaryDirectory(prefix='bigsound-bus-') as bus_tmp:
            bus_config = Path(bus_tmp) / 'session.conf'
            # No service directories: never activate desktop portals, keyrings,
            # or other host services from this deliberately private bus.
            bus_config.write_text('<busconfig><type>session</type><listen>unix:tmpdir=' + bus_tmp + '</listen>'
                                  '<policy context="default"><allow send_destination="*"/>'
                                  '<allow receive_sender="*"/><allow own="*"/></policy></busconfig>')
            raise SystemExit(subprocess.call(['dbus-run-session', '--config-file', str(bus_config), '--', sys.executable, str(Path(__file__).resolve()), target, '--private-bus']))
    main(Path(sys.argv[1]))
