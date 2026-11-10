#!/usr/bin/env python3
"""Integration tests in private D-Bus/PipeWire instances; no physical device monitors.

Requires pipewire, pipewire-pulse, pactl, pw-cli/pw-link/pw-dump/pw-cat,
pw-metadata, stdbuf, dbus-run-session, gdbus,
Python 3 with PyGObject (scripts/fake-systemd.py runs the engine unit).
Optional GTK smoke test uses gtk4-broadwayd (no desktop session needed).
"""
import array
from concurrent.futures import ThreadPoolExecutor
import json
import math
import os
import re
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import wave


# A private config name: PipeWire also merges `<name>.conf.d` drop-ins from
# every config directory, and an installed package owns the stock name.
CHAIN_CONFIG = 'bigsound-test-chain.conf'
UNIT_PATH = '/org/freedesktop/systemd1/unit/bigsound_2dfilter_2dchain_2eservice'


def write_chain_config(config_home, target, root):
    text = (root / 'configs/pipewire/bigsound-filter-chain.conf.template').read_text()
    for name in ('bass', 'clarity', 'space', 'cross', 'eq', 'loud'):
        text = text.replace('__BIG_' + name.upper() + '_SO_PATH__', str(target / f'libbig_{name}.so'))
    text = text.replace('__BIGSOUND_HRIR_DIR__', str(root / 'data/hrir'))
    (config_home / 'pipewire').mkdir(parents=True, exist_ok=True)
    (config_home / 'pipewire' / CHAIN_CONFIG).write_text(text)


def parse_live_controls(props):
    """Read numeric SPA values across PipeWire debug-output versions."""
    actual = {}
    pattern = r'String "([^"\n]+)"\n\s+(Float|Double|Int|Long|Bool) ([^\n]+)'
    for key, kind, value in re.findall(pattern, props):
        value = value.strip()
        if kind == 'Bool':
            if value not in ('true', 'false', '0', '1'):
                raise ValueError('Unknown SPA boolean representation')
            actual[key] = float(value in ('true', '1'))
        else:
            actual[key] = float(value)
    return actual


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
        config = tmp / 'config'
        env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), PIPEWIRE_RUNTIME_DIR=str(runtime),
                   XDG_CONFIG_HOME=str(config),
                   LC_ALL='C', GSETTINGS_BACKEND='memory', GTK_A11Y='none', GTK_USE_PORTAL='0',
                   GIO_USE_VFS='local', DBUS_SYSTEM_BUS_ADDRESS='unix:path=' + str(runtime / 'unavailable-system-bus'))
        # The private pipewire-pulse listens in the private runtime directory.
        env.pop('PULSE_SERVER', None)
        profiles = config / 'bigsound/profiles'
        profiles.mkdir(parents=True)
        for profile in (root / 'crates/daemon/data/profiles').glob('*.json'):
            shutil.copy(profile, profiles)
        write_chain_config(config, target, root)

        # Inject one second-batch failure, then delegate every other command
        # to the real tool. All state belongs to this private test fixture.
        real_pw_cli = shutil.which('pw-cli')
        assert real_pw_cli
        tools = tmp / 'tools'
        tools.mkdir()
        fail_batch = tmp / 'fail-second-batch'
        wrapper = tools / 'pw-cli'
        wrapper.write_text('#!' + sys.executable + '\n' +
            'import os,sys\nfrom pathlib import Path\n' +
            'flag=Path(' + repr(str(fail_batch)) + ')\n' +
            "if len(sys.argv)>4 and sys.argv[1]=='set-param' and sys.argv[3]=='Props' and flag.exists() and '\"bigspace:width\"' in sys.argv[4] and '\"bigbass_l:' not in sys.argv[4]:\n" +
            "    flag.unlink()\n    sys.stderr.write('Error: injected second-batch failure\\n')\n    sys.exit(1)\n" +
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

        def graph():
            try:
                return json.loads(run(['pw-dump'], timeout=3))
            except (AssertionError, subprocess.TimeoutExpired):
                return []

        def node(name):
            for item in graph():
                if item.get('type') == 'PipeWire:Interface:Node' and item.get('info', {}).get('props', {}).get('node.name') == name:
                    return item['id']
            return None

        def connect(source, recorder, engine):
            # A session manager normally negotiates adapter ports. Configure
            # them explicitly here so the test never needs hardware policy;
            # the engine's ports once after it starts.
            nodes = [(source, 'Output'), (recorder, 'Input')]
            if engine:
                nodes += [('BigSound', 'Input'), ('BigSound.output', 'Output')]
            for name, direction in nodes:
                config_pod = '{ direction = "' + direction + '" mode = "dsp" format = { mediaType = "audio" mediaSubtype = "raw" format = "F32P" rate = 48000 channels = 2 position = [ FL FR ] } }'
                result = run(['pw-cli', 'set-param', str(node(name)), 'PortConfig', config_pod])
                assert 'Error:' not in result, result
            for channel in ('FL', 'FR'):
                run(['pw-link', f'BigSound.output:output_{channel}', f'{recorder}:input_{channel}'])
                run(['pw-link', f'{source}:output_{channel}', f'BigSound:playback_{channel}'])

        def wait_for(predicate, what):
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                result = predicate()
                if result:
                    return result
                time.sleep(.05)
            raise AssertionError('timed out: ' + what)

        try:
            # The PipeWire core does not discover hardware. No WirePlumber is started.
            start(['pipewire'], 'pipewire')
            wait_for(lambda: (runtime / 'pipewire-0').exists(), 'private PipeWire socket')
            # The daemon follows the graph through Pulse events.
            start(['pipewire-pulse'], 'pipewire-pulse')
            wait_for(lambda: subprocess.run(['pactl', 'info'], env=env, capture_output=True).returncode == 0, 'pipewire-pulse')
            start([sys.executable, str(root / 'scripts/fake-systemd.py'), '--', 'pipewire', '-c', CHAIN_CONFIG], 'engine')
            run(['gdbus', 'wait', '--session', '--timeout', '10', 'org.freedesktop.systemd1'])
            # Without the engine the daemon serves D-Bus at once and says so.
            launched = time.monotonic()
            daemon = start([str(target / 'bigsound-daemon')], 'daemon')
            wait_for(lambda: 'engine: failed (inactive)' in subprocess.run([str(target / 'bigsound'), 'status'], env=env, capture_output=True, text=True).stdout,
                     'engine state from the D-Bus daemon')
            answered = time.monotonic() - launched
            assert answered < 1, answered
            cli('engine', 'start')
            old_id = wait_for(lambda: node('BigSound'), 'full LADSPA chain')
            wait_for(lambda: 'engine: running' in cli('status'), 'engine running')
            assert len(cli('list').splitlines()) == 24
            assert len(cli('profile', 'list').splitlines()) == 15
            # Drive the REAL graph and capture actual processed samples with manual links.
            stimulus = array.array('h', (int(26000 * math.sin(i // 2 * 2 * math.pi * 220 / 48000)) for i in range(48000 * 2 * 60)))
            input_file = tmp / 'input.wav'
            with wave.open(str(input_file), 'wb') as wav:
                wav.setnchannels(2)
                wav.setsampwidth(2)
                wav.setframerate(48000)
                wav.writeframes(stimulus.tobytes())
            capture_file = tmp / 'capture.raw'
            record_output = open(capture_file, 'wb')
            files += [record_output]
            source = start(['pw-cat', '--playback', '--target', '0', '--rate', '48000', '--channels', '2', '--format', 'f32', '--properties', '{ node.name = qa-source }', str(input_file)], 'source')
            record_log = open(tmp / 'record.log', 'wb')
            files.append(record_log)
            raw_flag = ['--raw'] if '--raw' in run(['pw-cat', '--help']) else []
            recorder = subprocess.Popen(['pw-cat', *raw_flag, '--record', '--target', '0', '--rate', '48000', '--channels', '2', '--format', 'f32', '--properties', '{ node.name = qa-record }', '-'], env=env, stdout=record_output, stderr=record_log)
            children.append(recorder)
            wait_for(lambda: node('qa-source') and node('qa-record'), 'audio clients')
            connect('qa-source', 'qa-record', engine=True)

            cli('set', 'bigbass:mix', '0.25')
            assert float(cli('get', 'bigbass:mix')) == .25
            wait_for(lambda: '0.250000' in run(['pw-cli', 'enum-params', str(old_id), 'Props']), 'live control update')
            props = run(['pw-cli', 'enum-params', str(old_id), 'Props'])
            assert 'bigbass_l:mix' in props and 'bigbass_r:mix' in props
            # Validate the controls really changed, not merely the daemon cache.
            lines = props.splitlines()
            for name in ('bigbass_l:mix', 'bigbass_r:mix'):
                index = next(i for i, line in enumerate(lines) if name in line)
                assert '0.250000' in lines[index + 1], props
            for value in ('nan', 'inf', '-0.1', '1.1'):
                cli('set', 'bigbass:mix', value, ok=False)
            for name in ('../private', 'a/b', ' ', 'x' * 65):
                cli('profile', 'save', name, ok=False)
            def profile_is_live(params):
                props = run(['pw-cli', 'enum-params', str(old_id), 'Props'])
                actual = parse_live_controls(props)
                for key, value in params.items():
                    for internal, expected in internal_controls(key, value).items():
                        if internal not in actual:
                            return False
                        live = actual[internal]
                        if not math.isfinite(live) or abs(live - expected) > 1e-5:
                            return False
                return True
            for name in cli('profile', 'list').splitlines():
                cli('profile', 'apply', name)
                params = json.loads(cli('profile', 'show', name))['params']
                wait_for(lambda: profile_is_live(params), 'all live controls for profile ' + name)
            cli('profile', 'save', 'QA Mix')
            assert (profiles / '99-user-QA Mix.json').is_file()
            cli('profile', 'delete', 'QA Mix')
            assert not (profiles / '99-user-QA Mix.json').exists()
            with ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(lambda i: cli('set', 'bigbass:mix', str(i / 100)), range(40)))
            cli('set', 'bigbass:mix', '0.31')
            assert float(cli('get', 'bigbass:mix')) == .31
            previous = dict(params)
            previous['bigbass:mix'] = .31
            previous_profile = cli('profile', 'active')
            fail_batch.write_text('fail once')
            cli('profile', 'apply', 'BigSound', ok=False)
            assert not fail_batch.exists(), 'The second batch must have been attempted'
            assert cli('profile', 'active') == previous_profile
            assert float(cli('get', 'bigbass:mix')) == .31
            wait_for(lambda: profile_is_live(previous), 'live rollback after second profile batch failed')
            # The engine crashes: systemd marks it failed, StartEngine restarts it.
            engine_pid = run(['gdbus', 'call', '--session', '--dest', 'org.freedesktop.systemd1', '--object-path', UNIT_PATH,
                              '--method', 'org.freedesktop.DBus.Properties.Get', 'org.freedesktop.systemd1.Service', 'MainPID'])
            os.kill(int(re.search(r'uint32 (\d+)', engine_pid).group(1)), signal.SIGKILL)
            wait_for(lambda: not node('BigSound'), 'engine removal')
            wait_for(lambda: 'engine: failed (signal)' in cli('status'), 'engine failure reported')
            active = cli('profile', 'active')
            cli('set', 'bigbass:mix', '0.73', ok=False)
            assert float(cli('get', 'bigbass:mix')) == .31
            cli('profile', 'apply', 'BigSound', ok=False)
            assert float(cli('get', 'bigbass:mix')) == .31
            assert cli('profile', 'active') == active
            cli('engine', 'start')
            fresh_id = wait_for(lambda: node('BigSound'), 'engine restart')
            connect('qa-source', 'qa-record', engine=True)
            wait_for(lambda: '0.310000' in run(['pw-cli', 'enum-params', str(fresh_id), 'Props']), 'restored live tuning')
            print('D-Bus/PipeWire: 24 controls, 15 profiles, invalid input, persistence, 40 concurrent writes, failed-write/partial-profile rollback, engine state and engine restart OK')

            cli('profile', 'apply', 'BigSound')
            time.sleep(1)
            source.terminate()
            source.wait(timeout=5)
            time.sleep(.2)
            recorder.terminate()
            recorder.wait(timeout=5)
            record_output.flush()
            output = array.array('f')
            output.frombytes(capture_file.read_bytes())
            assert len(output) > 48000 and all(math.isfinite(x) for x in output)
            peak = max(abs(x) for x in output)
            assert .01 < peak <= 1.000002, peak
            print(f'Real filter-chain audio: {len(output)//2} stereo frames captured, finite samples, peak {peak:.7f} <= 0 dBFS across changing profiles')

            # Impulses through BigSound with every other module neutral come
            # out as the shipped HRTF responses: LL and LR from the left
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
            responses = {0: [[1.0], [0.0], [0.0], [1.0]]}
            for mode, name in ((1, 'natural'), (2, 'intense')):
                responses[mode] = read_float_wav(root / f'data/hrir/sadie-d1-30deg-{name}.wav')
            def capture_impulses(name):
                ir_file = tmp / f'ir-{name}.raw'
                with open(ir_file, 'wb') as ir_output:
                    ir_recorder = subprocess.Popen(['pw-cat', *raw_flag, '--record', '--target', '0', '--rate', '48000', '--channels', '2', '--format', 'f32', '--properties', '{ node.name = qa-ir-record }', '-'], env=env, stdout=ir_output, stderr=record_log)
                    children.append(ir_recorder)
                    ir_source = start(['pw-cat', '--playback', '--target', '0', '--rate', '48000', '--channels', '2', '--format', 'f32', '--properties', '{ node.name = qa-ir-source }', str(impulse_file)], f'ir-source-{name}')
                    wait_for(lambda: node('qa-ir-source') and node('qa-ir-record'), 'impulse clients')
                    connect('qa-ir-source', 'qa-ir-record', engine=False)
                    ir_source.wait(timeout=10)
                    time.sleep(.3)
                    ir_recorder.terminate()
                    ir_recorder.wait(timeout=5)
                captured = array.array('f')
                captured.frombytes(ir_file.read_bytes())
                return captured[0::2], captured[1::2]

            for mode, (ll, rl, lr, rr) in responses.items():
                cli('set', 'bighrtf:mode', str(mode))
                left, right = capture_impulses(f'hrtf-{mode}')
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
                error_db = 10 * math.log10(max(error, 1e-30) / energy)
                assert error_db < -40, (mode, error_db)
                print(f'HRTF mode {mode}: captured left and right impulse responses match the shipped ones within {error_db:.0f} dB')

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
        except Exception:
            if 'old_id' in locals() and old_id is not None:
                try:
                    print('Live Props at failure:\n' + run(['pw-cli', 'enum-params', str(old_id), 'Props']), file=sys.stderr)
                    if 'params' in locals():
                        print('Expected profile controls: ' + json.dumps(params, sort_keys=True), file=sys.stderr)
                except (AssertionError, subprocess.TimeoutExpired):
                    pass
            print(run(['pw-link', '-io']), file=sys.stderr)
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
