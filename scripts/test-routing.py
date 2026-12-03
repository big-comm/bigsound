#!/usr/bin/env python3
"""Processing inside the device in use, with a real session manager, in private D-Bus/PipeWire.

This test starts PipeWire, WirePlumber (hardware monitors disabled) and
pipewire-pulse with BigSound's WirePlumber drop-in and script installed in
the private XDG_CONFIG_HOME and XDG_DATA_HOME, then `bigsound sync` as
bigsound-sync.service runs it once WirePlumber starts, an application
playing a tone, and fake output devices whose names, APIs and
priorities match what WirePlumber gives real hardware:

    laptop speakers (UCM)            alsa_output.pci-...HiFi__Speaker__sink   1009
    Bluetooth speaker                bluez_output.<address>.1                 1010
    USB microphone with a jack       alsa_output.usb-...analog-stereo         1109

The laptop speakers are a pipe sink whose output the test reads, so the
processed and the dry sound are measured. The other devices are null sinks;
their graphs are checked through the controls they report in Props.

Every check waits for the whole state and requires it to hold for a second,
long enough for processing.lua to settle: the application plays on the
default device, the profile for that kind of device is active, no BigSound
sink exists, and the devices' graphs hold each device's own controls. A
stream recording a device's monitor as an echo canceler's reference does
must hold that device's controls.

A second session checks Voice: processing.lua loads the filter's sink,
output-biglinux, and the chain behind it while a program or a tab is
chosen, as the microphone app's request that `bigsound sync` publishes asks,
and the session runs the microphone app's WirePlumber policy, which keeps
the sink from becoming the default.

A third session plays on two outputs at once: multi-output.lua links the
application's stream to both, delays the faster one by the difference of
the latencies their ports report, and moves the delays on a fine-tune
without loading a graph.

AudioSession, the private session itself, and wait_for are shared:
test-session.py and test-gui.py load this file and run in the same session.

Requires pipewire, pipewire-pulse, wireplumber, pactl, pw-cli/pw-link/
pw-dump/pw-cat and dbus-run-session. No physical device is touched.
"""
import array
import itertools
import json
import math
import os
import random
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import wave

LAPTOP = 'alsa_output.pci-0000_00_1f.3-platform-skl_hda_dsp_generic.HiFi__Speaker__sink'
SPEAKER = 'bluez_output.00_1A_7D_DA_71_13.1'
USB_MICROPHONE = 'alsa_output.usb-Generic_USB_Microphone-00.analog-stereo'
# An audio interface in its card's pro-audio profile, as PipeWire 1.6 names it.
INTERFACE = 'alsa_output.usb-Focusrite_Scarlett_2i2_USB-00.pro-output-0'
PRIORITY = {LAPTOP: 1009, SPEAKER: 1010, USB_MICROPHONE: 1109, INTERFACE: 1110}
API = {LAPTOP: 'alsa', SPEAKER: 'bluez5', USB_MICROPHONE: 'alsa', INTERFACE: 'alsa'}
# BlueZ always declares one; the ALSA devices here declare none.
FORM_FACTOR = {SPEAKER: 'speaker'}
# What udev and the ALSA plugin say of the USB cards.
CARD = {USB_MICROPHONE: {'device.bus': 'usb'},
        INTERFACE: {'device.bus': 'usb', 'device.profile.name': 'pro-output-0', 'device.profile.pro': 'true'}}
# Profiles auto-applied for these names (crates/core/data/profiles). The USB
# name carries no port, so it falls back to the BigSound profile; the
# pro-audio interface plays Original sound, without a graph.
PROFILE = {LAPTOP: 'Laptop Speaker', SPEAKER: 'Bluetooth', USB_MICROPHONE: 'BigSound', INTERFACE: 'original'}
RATE = 48000
TONE_DB = -23
# Mirror keys: the microphones' switch, and the entry every microphone without
# one of its own plays.
MICROPHONE_SWITCH = 'microphone'
EVERY_MICROPHONE = 'capture'
FILTER_SINK = 'output-biglinux'
# The Voice filter's chain, as bigsound.voice-filter names its streams.
FILTER_CAPTURE, FILTER_PLAYBACK = 'output-biglinux-capture', 'output-biglinux-out'
DFN3_LABEL, DPDFNET_LABEL = 'deep_filter_net3_rs_mono', 'dpdfnet_native_48hr'
# processing.lua's count of the Voice filter's starts in its canary.
VOICE_CANARY = 'voice-filter'
# The entry of bigsound-devices the Voice filter plays.
VOICE_FILTER_ENTRY = 'voice-filter'
REFERENCE = 'echo-cancel-sink'
# The converter slots of processing.lua's graph (GRAPH_KEY) and of
# multi-output.lua's delay (SLOT).
CHAIN_GRAPH = 'audioconvert.filter-graph.7'
SYNC_GRAPH = 'audioconvert.filter-graph.8'
# A voice: a buzz at -28 dBFS under noise at -45 dBFS.
VOICE_DB, NOISE_DB = -28, -45


def write_dropin(config_home, data_home, target, root):
    text = (root / 'configs/wireplumber/80-bigsound.conf.in').read_text()
    for name in ('bass', 'clarity', 'space', 'cross', 'eq', 'loud', 'deesser'):
        text = text.replace('__BIG_' + name.upper() + '_SO_PATH__', str(target / f'libbig_{name}.so'))
    text = text.replace('__BIGSOUND_HRIR_DIR__', str(root / 'data/hrir'))
    dropins = config_home / 'wireplumber/wireplumber.conf.d'
    dropins.mkdir(parents=True, exist_ok=True)
    (dropins / '80-bigsound.conf').write_text(text)
    scripts = data_home / 'wireplumber/scripts/bigsound'
    scripts.mkdir(parents=True)
    for script in (root / 'configs/wireplumber/scripts/bigsound').glob('*.lua'):
        shutil.copy(script, scripts)
    # CI runners have no sound hardware anyway.
    (dropins / '90-no-hardware.conf').write_text(
        'wireplumber.profiles = { main = { monitor.alsa = disabled monitor.bluez = disabled '
        'monitor.bluez-midi = disabled monitor.alsa-midi = disabled monitor.v4l2 = disabled '
        'monitor.libcamera = disabled } }\n')


def controls_of(node):
    """The BigSound controls the graph of a pw-dump node object reports."""
    controls = {}
    for props in node['info'].get('params', {}).get('Props', []):
        values = props.get('params', [])
        for name, value in zip(values[0::2], values[1::2]):
            if isinstance(name, str) and ':' in name:
                controls[name] = float(value)
    return controls


def private_bus(script):
    """Run `script` again on a private session bus, with the build directory it was given."""
    target = str(Path(sys.argv[1] if len(sys.argv) > 1 else 'target/release').resolve())
    with tempfile.TemporaryDirectory(prefix='bigsound-bus-') as bus_tmp:
        bus_config = Path(bus_tmp) / 'session.conf'
        # No service directories: never activate host services (gvfs,
        # portals, keyrings) from this private bus.
        bus_config.write_text('<busconfig><type>session</type><listen>unix:tmpdir=' + bus_tmp + '</listen>'
                              '<policy context="default"><allow send_destination="*"/>'
                              '<allow receive_sender="*"/><allow own="*"/></policy></busconfig>')
        return subprocess.call(['dbus-run-session', '--config-file', str(bus_config), '--',
                                sys.executable, str(Path(script).resolve()), target, '--private-bus'])


def voice_signal(seconds):
    """A vowel-like buzz at 150 Hz in 2 s bursts with 2 s gaps, under white
    noise, as float32 bytes: DFN3's voice gate takes a pure tone for noise."""
    rng = random.Random(7)
    noise = 10 ** (NOISE_DB / 20) * math.sqrt(3)
    peak = 10 ** (VOICE_DB / 20) * 2.2
    samples = array.array('f')
    for n in range(int(seconds * RATE)):
        t = n / RATE
        sample = rng.uniform(-noise, noise)
        if t % 4 < 2:
            envelope = 0.5 - 0.5 * math.cos(2 * math.pi * 4 * t)
            sample += peak * envelope * sum(math.sin(2 * math.pi * 150 * k * t) / k for k in (1, 2, 3, 5, 7)) / 1.9
        samples.append(sample)
    return samples.tobytes()


def floor_and_voice(samples):
    """The floor (lower quartile) and the voice (90th percentile) of the levels
    of `samples` over 100 ms windows every 10 ms, in dBFS. A window every 10 ms
    reads the voice's 250 ms envelope at any phase, so the voice level does not
    depend on where the recording started."""
    window, hop = RATE // 10, RATE // 100
    energy = array.array('d', itertools.accumulate((x * x for x in samples), initial=0.0))
    levels = sorted(10 * math.log10(max((energy[i + window] - energy[i]) / window, 1e-20))
                    for i in range(0, len(samples) - window + 1, hop))
    return levels[len(levels) // 4], levels[len(levels) * 9 // 10]


def level_db(samples):
    """RMS level of a sine, in dBFS."""
    return 10 * math.log10(max(sum(x * x for x in samples) / max(len(samples), 1), 1e-20) * 2)


def hrtf_gains(mode, amount):
    """The gains of the HRTF mixers' inputs (dry, then the set of the
    mode's voicing from the left and right speaker) at `mode` and `amount`,
    by `hrtf::blend_gains` in crates/big-bass/src/control.rs with its
    voicing constants."""
    source = (Path(__file__).resolve().parents[1] / 'crates/big-bass/src/control.rs').read_text(encoding='utf-8')
    name = {1: 'NATURAL', 2: 'INTENSE', 3: 'SEPARATED'}.get(mode)
    if name is None:
        return (1, 0, 0)
    voicing = source.split(f'pub const {name}: Voicing = Voicing {{', 1)[1].split('}', 1)[0]
    fields = dict(line.strip().rstrip(',').split(': ') for line in voicing.strip().splitlines())
    power, cross = float(fields['power']), float(fields['cross'])
    dry, wet = 1 - amount, amount
    scale = math.sqrt(power ** amount / (dry * dry + wet * wet * power + 2 * dry * wet * cross))
    return (dry * scale, wet * scale, wet * scale)


def internal_controls(params):
    """The graph controls a device entry sets for public parameters.

    The HRTF gains follow the mode and the amount, by the blend rule of
    `crates/big-bass/src/control.rs` (`hrtf::blend_gains`) with the
    voicing constants read from that file; the angle chooses files, no
    control."""
    controls = {}
    for key, value in params.items():
        if key == 'bighrtf:mode':
            gains = hrtf_gains(int(value), params['bighrtf:amount'])
            for side in 'lr':
                for i, gain in enumerate(gains):
                    controls[f'hrtf_{side}:Gain {i + 1}'] = gain
        elif key in ('bighrtf:amount', 'bighrtf:azimuth', 'bighrtf:elevation'):
            continue
        else:
            controls[key] = value
    return controls


class Pipe:
    """Reads a pipe sink's output and keeps its last half second, left channel."""

    def __init__(self, path):
        self.path, self.tail, self.lock = path, array.array('f'), threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        while not self.path.exists():
            time.sleep(.05)
        with open(self.path, 'rb') as fifo:
            while chunk := fifo.read(8 * 1024):
                samples = array.array('f')
                samples.frombytes(chunk[:len(chunk) // 8 * 8])
                with self.lock:
                    self.tail.extend(samples[0::2])
                    del self.tail[:-RATE // 2]

    def level(self):
        time.sleep(.6)
        with self.lock:
            return level_db(self.tail)


def wait_for(predicate, what, seconds=15, transient=()):
    """The first true result of `predicate`, polled every 0.1 s; an
    AssertionError after `seconds`. Exceptions in `transient` count as false."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            result = predicate()
            if result:
                return result
        except transient:
            pass
        time.sleep(.1)
    raise AssertionError('timed out: ' + what)


def holds_for(condition, settle, seconds):
    """Whether `condition` comes true within `seconds` and stays true for `settle` seconds."""
    deadline, since = time.monotonic() + seconds, None
    while time.monotonic() < deadline:
        if condition():
            since = since or time.monotonic()
            if time.monotonic() - since >= settle:
                return True
        else:
            since = None
        time.sleep(.1)
    return False


class AudioSession:
    """A private PipeWire, WirePlumber and pipewire-pulse under `tmp`, with
    BigSound's drop-in and script in private XDG directories, and every
    process started in it. `env` adds to the environment or overrides it."""

    def __init__(self, target, root, tmp, **env):
        self.target, self.root, self.tmp = target, root, tmp
        self.children, self.logs = [], []
        self.runtime = tmp / 'runtime'
        self.runtime.mkdir(mode=0o700)
        # pipewire-pulse stats, then creates, runtime/pulse: a pactl creating it
        # in between makes the server fail with EEXIST.
        (self.runtime / 'pulse').mkdir(mode=0o700)
        self.config = tmp / 'config'
        # Nothing pointing at the user's audio servers, configuration or state.
        outer = {key: value for key, value in os.environ.items()
                 if not key.startswith(('PULSE', 'PIPEWIRE', 'WIREPLUMBER'))}
        # PipeWire loads the plugins of a converter graph only from its
        # LADSPA search path: the built ones, and the microphone's noise
        # filter where its package puts it. WirePlumber keeps defaults and
        # levels in XDG_STATE_HOME: never the person's own.
        # The private Pulse socket by name: libpulse would otherwise also
        # find a server the desktop advertises.
        self.env = dict(outer, XDG_RUNTIME_DIR=str(self.runtime), PIPEWIRE_RUNTIME_DIR=str(self.runtime),
                        PULSE_SERVER='unix:' + str(self.runtime / 'pulse' / 'native'),
                        XDG_CONFIG_HOME=str(self.config), XDG_DATA_HOME=str(tmp / 'data'),
                        XDG_STATE_HOME=str(tmp / 'state'), LC_ALL='C', LADSPA_PATH=f'{target}:/usr/lib/ladspa',
                        DBUS_SYSTEM_BUS_ADDRESS='unix:path=' + str(self.runtime / 'unavailable-system-bus'))
        self.env.update(env)
        write_dropin(self.config, tmp / 'data', target, root)

    def start(self, args, name, env=None):
        """Start `args` in the session, its output appended to `name`.log;
        `env` in place of the session's environment."""
        log = open(self.tmp / (name + '.log'), 'ab')
        self.logs.append(log)
        proc = subprocess.Popen(args, env=env or self.env, stdout=log, stderr=log)
        self.children.append(proc)
        return proc

    def call(self, *args, timeout=15):
        # Callers read the exit status themselves.
        return subprocess.run(args, check=False, env=self.env, capture_output=True, text=True, timeout=timeout)

    def run(self, *args, ok=True, timeout=15):
        """The output of `args`; with `ok`, an AssertionError when it fails."""
        result = self.call(*args, timeout=timeout)
        if ok and result.returncode:
            raise AssertionError(f'{args} failed: {result.stderr[-1500:]}')
        return result.stdout

    def stop_wireplumber(self):
        """Stop WirePlumber; PipeWire keeps every node and the graphs in their converters."""
        wireplumber = next(p for p in self.children if p.args == ['wireplumber'] and p.poll() is None)
        wireplumber.terminate()
        wireplumber.wait(timeout=5)

    def start_wireplumber(self):
        self.start(['wireplumber'], 'wireplumber')
        wait_for(lambda: 'Found' in self.run('pw-metadata', '-n', 'bigsound', ok=False), 'WirePlumber back')

    def node_objects(self):
        try:
            dump = json.loads(self.call('pw-dump', timeout=3).stdout or '[]')
        except (subprocess.TimeoutExpired, json.JSONDecodeError):
            return []
        return [o for o in dump if o.get('type') == 'PipeWire:Interface:Node' and o.get('info')]

    def serial(self, name):
        return next(o['info']['props']['object.serial'] for o in self.node_objects()
                    if o['info']['props'].get('node.name') == name)

    def node_state(self, name):
        return next((o['info'].get('state') for o in self.node_objects()
                     if o['info']['props'].get('node.name') == name), None)

    def metadata(self, name='bigsound'):
        """The subject-0 entries of metadata object `name`, each value as pw-dump shows it."""
        dump = json.loads(self.run('pw-dump'))
        return next(({e['key']: e['value'] for e in o.get('metadata', []) if e['subject'] == 0} for o in dump
                     if o.get('type') == 'PipeWire:Interface:Metadata'
                     and o.get('props', {}).get('metadata.name') == name), {})

    def voice_entries(self, name):
        """The `voice.` entries of metadata object `name`, each value as text."""
        return {key: str(value) for key, value in self.metadata(name).items() if key.startswith('voice.')}

    def canary_counts(self):
        """The counts processing.lua's canary holds, by plugin or module."""
        state = self.tmp / 'state/wireplumber/bigsound-canary'
        lines = state.read_text(encoding='utf-8').splitlines()[1:] if state.exists() else []
        return {label: int(count) for label, count in (line.split('=', 1) for line in lines)}

    def kill_wireplumber(self):
        """WirePlumber killed as a crash in a module it hosts kills it, then started again; PipeWire stays."""
        wireplumber = next(p for p in self.children if p.args == ['wireplumber'] and p.poll() is None)
        wireplumber.kill()
        wireplumber.wait(timeout=5)
        self.start_wireplumber()

    def start_audio(self):
        """PipeWire, WirePlumber and pipewire-pulse, once pactl reaches them; returns PipeWire."""
        pipewire = self.start(['pipewire'], 'pipewire')
        wait_for(lambda: (self.runtime / 'pipewire-0').exists(), 'private PipeWire socket')
        self.start(['wireplumber'], 'wireplumber')
        self.start(['pipewire-pulse'], 'pipewire-pulse')
        wait_for(lambda: self.call('pactl', 'info').returncode == 0, 'pipewire-pulse')
        return pipewire

    def close(self):
        for proc in reversed(self.children):
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        for log in self.logs:
            log.close()


class Machine(AudioSession):
    """The routing session: fake output devices, BigSound and an app playing a tone."""

    def __init__(self, target, root, tmp, voice=False):
        super().__init__(target, root, tmp)
        self.pipes = {}
        self.adjustments = self.config / 'bigsound/device-controls.json'
        if voice:
            self.install_microphone_policy()
        profiles = self.config / 'bigsound/profiles'
        profiles.mkdir(parents=True)
        self.profiles = {}
        for profile in (root / 'crates/core/data/profiles').glob('*.json'):
            shutil.copy(profile, profiles)
            data = json.loads(profile.read_text())
            self.profiles[data['name']] = data['params']
        self.tone = tmp / 'tone.wav'
        amplitude = 10 ** (TONE_DB / 20) * 32767
        with wave.open(str(self.tone), 'wb') as wav:
            wav.setnchannels(2)
            wav.setsampwidth(2)
            wav.setframerate(RATE)
            wav.writeframes(array.array('h', (int(amplitude * math.sin(2 * math.pi * 1000 * (i // 2) / RATE))
                                              for i in range(RATE * 2 * 600))).tobytes())

    def install_microphone_policy(self):
        """The microphone app's WirePlumber policy, among it the hook that
        keeps the Voice filter's sink from becoming the default."""
        share = self.root / 'crates/biglinux-microphone/data/wireplumber'
        for conf in (share / 'wireplumber.conf.d').glob('*.conf'):
            shutil.copy(conf, self.config / 'wireplumber/wireplumber.conf.d')
        scripts = self.tmp / 'data/wireplumber/scripts/biglinux'
        scripts.mkdir(parents=True)
        for script in (share / 'scripts/biglinux').glob('*.lua'):
            shutil.copy(script, scripts)
        # Logs each link WirePlumber makes.
        self.env['WIREPLUMBER_DEBUG'] = 's-linking:4'

    def nodes(self):
        return {o['info']['props'].get('node.name'): o['id'] for o in self.node_objects()}

    def processing_entry(self):
        """The on/off choice BigSound wrote for processing.lua: True, False or None."""
        return self.metadata('bigsound-devices').get('enabled')

    def boot(self, devices, sync=True):
        self.start_audio()
        # pipewire-pulse refuses a default sink until WirePlumber has created
        # the default metadata.
        wait_for(lambda: 'Found' in self.run('pw-metadata', '-n', 'default', ok=False), 'default metadata')
        for device in devices:
            self.connect(device)
        self.sound_menu(devices[0])
        if sync:
            # What bigsound-sync.service does once WirePlumber starts: a
            # WirePlumber without state holds no on/off choice until then.
            self.cli('sync')
        self.play()

    def play(self):
        """An application that follows the system output, like a browser, playing the tone."""
        self.app = self.start(['pw-cat', '--playback', '--properties', '{ node.name = test-app }', str(self.tone)],
                              'app')
        wait_for(lambda: 'test-app' in self.nodes(), 'application stream')

    def stop_playing(self):
        self.app.terminate()
        self.app.wait(timeout=5)
        wait_for(lambda: 'test-app' not in self.nodes(), 'application stream gone')

    # User actions
    def connect(self, device):
        props = {'device.api': API[device], 'priority.session': PRIORITY[device],
                 'priority.driver': PRIORITY[device]}
        if device in FORM_FACTOR:
            props['device.form-factor'] = FORM_FACTOR[device]
        props.update(CARD.get(device, {}))
        if device == LAPTOP:
            fifo = self.tmp / 'laptop.fifo'
            self.run('pactl', 'load-module', 'module-pipe-sink', f'file={fifo}', f'sink_name={device}',
                     'format=float32le', f'rate={RATE}', 'channels=2',
                     'sink_properties=' + ' '.join(f'{k}={v}' for k, v in props.items()))
            self.pipes[device] = Pipe(fifo)
        else:
            self.run('pw-cli', 'create-node', 'adapter',
                     '{ factory.name = support.null-audio-sink node.name = %s node.description = %s '
                     'media.class = Audio/Sink audio.position = [ FL FR ] object.linger = true %s }'
                     % (device, device, ' '.join(f'{k} = {v}' for k, v in props.items())))
        # pipewire-pulse lists a sink after PipeWire does; choosing it before
        # then fails.
        wait_for(lambda: device in self.nodes() and device in self.sinks(), device + ' appears')

    def disconnect(self, device):
        self.run('pw-cli', 'destroy', str(self.nodes()[device]))
        wait_for(lambda: device not in self.nodes(), device + ' disappears')

    def sound_menu(self, device):
        """What GNOME/KDE sound menus do (through pipewire-pulse)."""
        self.run('pactl', 'set-default-sink', device)

    def cli(self, *args):
        return self.run(str(self.target / 'bigsound'), *args)

    # Observations
    def links(self):
        """(input node, output node) of every link."""
        found, current = set(), None
        for line in self.run('pw-link', '-l', ok=False).splitlines():
            if not line.startswith(' '):
                current = line.strip().rsplit(':', 1)[0]
            elif line.strip().startswith('|<- '):
                found.add((current, line.strip()[4:].rsplit(':', 1)[0]))
        return found

    def targets(self, source):
        """The nodes `source` is linked into."""
        return {sink for sink, linked in self.links() if linked == source}

    def sources(self, sink):
        """The nodes linked into `sink`."""
        return {linked for into, linked in self.links() if into == sink}

    def graph_controls(self, device):
        """The BigSound controls the device's graph reports; None before its graph has run."""
        for o in self.node_objects():
            if o['info']['props'].get('node.name') == device:
                return controls_of(o) or None
        return None

    def expect_reference(self, why):
        """The canceler reference holds the controls of the device it captures.

        Its own target picks the laptop; the microphone app's policy, when
        the host has it installed, picks a device itself."""
        def matches():
            captured = self.sources(REFERENCE)
            if len(captured) != 1:
                return None
            device = captured.pop()
            wanted = self.graph_controls(device) or internal_controls(self.profiles[PROFILE[device]])
            live = self.graph_controls(REFERENCE) or {}
            held = all(abs(live.get(name, math.nan) - value) <= 1e-5 * max(1, abs(value))
                       for name, value in wanted.items() if not name.startswith('bigloud:volume'))
            return held and device
        device = wait_for(matches, why)
        print(f'ok - {why} ({device})')

    def graph_holds(self, device, params):
        live = self.graph_controls(device)
        return live is not None and all(abs(live.get(name, math.nan) - value) <= 1e-4 * max(1, abs(value))
                                        for name, value in internal_controls(params).items())

    def voice_links(self):
        """Where each program stream plays: the laptop or the filter sink."""
        return {name: ''.join(sorted(self.targets(name))) for name in self.nodes()
                if name == 'test-app' or name.startswith('tab-')}

    def sinks(self):
        return {line.split('\t')[1] for line in self.run('pactl', 'list', 'short', 'sinks').splitlines()}

    def describe(self, others):
        return (f'app on {self.targets("test-app")}, default {self.run("pactl", "get-default-sink", ok=False).strip()}, '
                f'profile {self.cli("profile", "active").strip()}, sinks {sorted(self.sinks())}, '
                f'graphs {[(o, self.graph_controls(o)) for o in others]}')

    def expect(self, device, why, others=(), settle=1):
        """The app plays on `device` with its profile; `others` hold their own profiles."""
        def matches():
            return (self.targets('test-app') == {device}
                    and self.run('pactl', 'get-default-sink', ok=False).strip() == device
                    and self.cli('profile', 'active').strip() == PROFILE[device]
                    and not any('bigsound' in sink.lower() for sink in self.sinks())
                    and all(self.graph_holds(other, self.profiles[PROFILE[other]]) for other in others))
        if not holds_for(matches, settle, seconds=25):
            raise AssertionError(f'{why}\n  {self.describe(others)}')
        print(f'ok - {why}')

    def play_tab(self, name, title, binary='browser', sound=None):
        """A browser tab playing the tone, or `sound`; returns its stream number once voice status lists it."""
        self.start(['pw-cat', '--playback', '--properties',
                    f'{{ node.name = {name} application.name = Browser application.process.binary = {binary} '
                    f'media.name = "{title}" }}', str(sound or self.tone)], name)
        wait_for(lambda: self.targets(name), name + ' plays')
        serial = self.serial(name)
        wait_for(lambda: f'stream {serial}:' in self.cli('voice', 'status'), name + ' listed')
        return serial

    def stop_tab(self, name):
        player = next(p for p in self.children if f'node.name = {name} ' in ' '.join(p.args) and p.poll() is None)
        player.terminate()
        player.wait(timeout=5)
        wait_for(lambda: name not in self.nodes(), name + ' gone')

    def cleaning(self):
        """What processing.lua tells of the Voice filter; None before it tells."""
        value = self.metadata().get('cleaning')
        return json.loads(value) if isinstance(value, str) else value

    def choose_tab(self, serial, chosen):
        """What the window writes for a tab chosen (True), refused (False)
        or unchosen (None), into BigSound's runtime metadata. The window's
        own half is test-gui.py's."""
        key = f'voice.stream.{serial}'
        if chosen is None:
            self.run('pw-metadata', '-n', 'bigsound', '-d', '0', key)
        else:
            self.run('pw-metadata', '-n', 'bigsound', '0', key, '1' if chosen else '0')

    def mirror_saved(self):
        """Whether WirePlumber's file holds every entry the mirror holds: it
        saves a second after the last change, and a WirePlumber killed before
        restarts with older values."""
        lines = (self.tmp / 'state/wireplumber/bigsound-devices').read_text(encoding='utf-8').splitlines()[1:]
        saved = dict(line.split('=', 1) for line in lines)

        def parsed(value):
            try:
                return json.loads(value) if isinstance(value, str) else value
            except ValueError:
                return value
        mirror = self.metadata('bigsound-devices')
        return {key: parsed(value) for key, value in saved.items()} == {
            key: parsed(value) for key, value in mirror.items()}

    def monitor_levels(self, name):
        """The floor and the voice (see floor_and_voice) of 8 s of what plays
        into the laptop, recorded from its monitor, before its graph."""
        path = self.tmp / f'{name}.wav'
        recorder = self.start(['pw-record', '--target', LAPTOP, '-P', '{ stream.capture.sink = true }',
                               '--rate', str(RATE), '--channels', '1', '--format', 'f32', str(path)], name)
        time.sleep(10)
        recorder.terminate()
        recorder.wait(timeout=5)
        raw = path.read_bytes()
        body = raw[raw.find(b'data') + 8:]
        samples = array.array('f')
        samples.frombytes(body[:len(body) // 4 * 4])
        # The first second holds the recorder's start.
        return floor_and_voice(samples[RATE:RATE * 9])

    def expect_voice(self, why, condition, settle=1):
        """`condition` comes true and holds for `settle` seconds, the default sink staying the laptop."""
        def matches():
            return condition() and self.run('pactl', 'get-default-sink').strip() == LAPTOP
        if not holds_for(matches, settle, seconds=20):
            raise AssertionError(f'{why}\n  {self.voice_links()}\n  {self.cli("voice", "status")}\n'
                                 f'  {self.cleaning()}')
        print('ok - ' + why)

    def expect_level(self, processed, why):
        """The laptop pipe plays the tone processed, or dry at the tone's level."""
        def matches():
            level = self.pipes[LAPTOP].level()
            return abs(level - TONE_DB) > 3 if processed else abs(level - TONE_DB) < .1
        wait_for(matches, why, seconds=10)
        level = self.pipes[LAPTOP].level()
        print(f'ok - {why} ({level:.1f} dBFS, tone at {TONE_DB} dBFS)')
        return level

    def dump_logs(self):
        print(self.run('pw-link', '-l', ok=False), file=sys.stderr)
        print(self.run('pactl', 'list', 'short', 'sinks', ok=False), file=sys.stderr)
        for log in sorted(self.tmp.glob('*.log')):
            print(f'--- {log.name}:\n' + log.read_text(errors='replace')[-3000:], file=sys.stderr)


def check_default_device(m):
    """Processing on by default, the echo canceler's reference and the
    device volume; returns the processed level of the tone."""
    m.boot([LAPTOP])
    m.expect(LAPTOP, 'processing on by default: the app plays on the laptop speakers with their profile')
    processed = m.expect_level(True, 'the laptop speakers play the tone through the BigSound graph')
    # A suspended device that plays again sets its graph up anew, which
    # reports its controls a moment after the events of the start. Nothing
    # the session does after the start sends an event: the command sees the
    # graph run by itself.
    m.stop_playing()
    wait_for(lambda: m.node_state(LAPTOP) == 'suspended', 'the laptop suspends with nothing playing')
    m.play()
    m.expect_level(True, 'the laptop plays processed again after a suspend')
    wait_for(lambda: 'graph: live' in m.cli('status'), 'status shows the playing graph live', seconds=5)
    print('ok - the graph shows live once it plays again, with no later event')
    assert m.processing_entry() is True
    check_graph_while_suspended(m)

    # An echo canceler's reference, as the microphone app's loader names it,
    # capturing the laptop's monitor. The app's WirePlumber policy, when it
    # is installed on the host, links the reference only while a program
    # records.
    m.run('pw-cli', 'create-node', 'adapter', '{ factory.name = support.null-audio-sink node.name = microphone '
          'media.class = Audio/Source/Virtual audio.position = [ MONO ] object.linger = true }')
    m.start(['pw-record', '-P', '{ node.name = call }', str(m.tmp / 'call.wav')], 'call')
    m.start(['pw-record', '--target', LAPTOP, '--channels', '1', '-P',
             '{ node.name = echo-cancel-sink node.link-group = echo-cancel-test '
             'stream.capture.sink = true stream.monitor = true }', str(m.tmp / 'reference.wav')], 'reference')
    m.expect_reference('the canceler reference runs the BigSound graph with the controls of the device it captures')
    m.cli('set', 'bigclarity:mix', '0.3')
    m.expect_reference('a control changed live reaches the reference')
    m.cli('profile', 'apply', PROFILE[LAPTOP])

    # The device applies its volume; the graph must not apply it again.
    m.run('pactl', 'set-sink-volume', LAPTOP, '50%')
    wait_for(lambda: abs(m.pipes[LAPTOP].level() - (processed - 18.06)) < .3,
             'half volume lowers the processed tone by 18 dB, once')
    assert m.graph_controls(LAPTOP).get('bigloud:volume_l', 1.0) == 1.0, m.graph_controls(LAPTOP)
    print('ok - the sink volume is applied once, outside the BigSound graph')
    m.run('pactl', 'set-sink-volume', LAPTOP, '100%')
    m.expect_level(True, 'full volume again')
    return processed


def check_graph_while_suspended(m):
    """A graph loaded while its output is suspended plays the output's
    controls once it starts: PipeWire drops those sent before the node has
    a format."""
    m.stop_playing()
    wait_for(lambda: m.node_state(LAPTOP) == 'suspended', 'the laptop suspends with nothing playing')
    # Studio Reference plays no HRTF set: another graph than the laptop's.
    m.cli('profile', 'apply', 'Studio Reference')
    wait_for(lambda: '/' not in (m.metadata().get('listening') or {}).get('graph', '/'),
             'the graph without a set loaded while suspended')
    m.play()
    wait_for(lambda: m.graph_holds(LAPTOP, m.profiles['Studio Reference']),
             'the laptop starts with the controls of Studio Reference')
    m.cli('profile', 'apply', PROFILE[LAPTOP])
    m.expect(LAPTOP, 'the laptop profile again')
    print('ok - a graph loaded while its output is suspended starts with its controls')


def check_bluetooth(m):
    """A Bluetooth speaker chosen in the sound menu, its limiter held, and
    the same speaker taken for a headphone."""
    m.connect(SPEAKER)
    m.sound_menu(SPEAKER)
    m.expect(SPEAKER, 'Bluetooth speaker chosen in the sound menu: it plays, with the Bluetooth profile',
             others=[SPEAKER])
    m.expect_reference('another device chosen: the reference holds the controls of the one it captures')
    # A profile with a 0 dB ceiling and the limiter off, on a Bluetooth device.
    m.cli('profile', 'apply', 'Headphones')
    m.cli('set', 'bigloud:limiter', '0')
    wait_for(lambda: (m.graph_controls(SPEAKER) or {}).get('bigloud:ceiling_db') == -1.5
             and m.graph_controls(SPEAKER).get('bigloud:limiter') == 1.0,
             'the Bluetooth graph holds the limiter on at -1.5 dB')
    assert float(m.cli('get', 'bigloud:ceiling_db')) == 0.0 and float(m.cli('get', 'bigloud:limiter')) == 0.0
    status = m.cli('status')
    assert 'limiter: on, ceiling -1.5 dB (held there for Bluetooth' in status, status
    print('ok - a Bluetooth device keeps its limiter on at -1.5 dB under a 0 dB profile, and status says so')
    m.cli('profile', 'apply', 'Bluetooth')
    m.expect(SPEAKER, 'the Bluetooth profile again on the speaker', others=[SPEAKER])

    # A Bluetooth headphone that declares itself a speaker: the person says
    # it is a headphone, and Automatic picks Headphones for it.
    assert 'kind: taken for a speaker' in m.cli('status'), m.cli('status')
    m.cli('profile', 'auto')
    assert 'choice: automatic' in m.cli('status')
    m.cli('device', 'headphone', SPEAKER)
    held = dict(m.profiles['Headphones'], **{'bigloud:limiter': 1, 'bigloud:ceiling_db': -1.5})
    wait_for(lambda: m.cli('profile', 'active').strip() == 'Headphones' and m.graph_holds(SPEAKER, held),
             'the speaker taken for a headphone plays Headphones, its limiter held for Bluetooth')
    status = m.cli('status')
    assert 'kind:' not in status and 'choice: automatic' in status, status
    print('ok - a Bluetooth output taken for a headphone plays the Headphones profile in Automatic')
    m.cli('device', 'unset', SPEAKER)
    m.cli('device', 'dismiss', SPEAKER)
    assert 'kind:' not in m.cli('status')
    m.expect(SPEAKER, 'back to its kind: the Bluetooth profile, and the question dismissed', others=[SPEAKER])
    m.sound_menu(LAPTOP)
    m.expect(LAPTOP, 'laptop chosen again: it stays the output and the speaker keeps its own profile',
             others=[SPEAKER])
    m.expect_level(True, 'the laptop plays processed again')


def check_adjusted_controls(m):
    """A USB microphone leaves the output alone, and a control adjusted on
    the laptop stays with it across device switches."""
    m.connect(USB_MICROPHONE)
    m.expect(LAPTOP, 'plugging a USB microphone with a headphone jack does not take the output',
             others=[SPEAKER])

    m.cli('set', 'bigbass:mix', '0.12')
    wait_for(lambda: 'adjusted' in m.cli('status'), 'adjustment shown')
    m.expect_reference('a control changed on the laptop: the reference still matches what it captures')
    m.sound_menu(SPEAKER)
    m.expect(SPEAKER, 'a control adjusted on the laptop stays with the laptop', others=[SPEAKER])
    assert float(m.cli('get', 'bigbass:mix')) != 0.12 and 'adjusted' not in m.cli('status')
    m.sound_menu(LAPTOP)
    m.expect(LAPTOP, 'back on the laptop: its profile returns with the adjusted control', others=[SPEAKER])
    assert float(m.cli('get', 'bigbass:mix')) == 0.12 and '(adjusted)' in m.cli('status'), m.cli('status')
    wait_for(m.adjustments.is_file, 'adjustments saved')

    assert m.processing_entry() is True, 'processing stays on'


def check_device_finite_controls(m):
    """An output's entry is text a file holds: a control in it past a
    float's range leaves the graph's value, while a finite one beside it is
    applied."""
    entries = m.metadata('bigsound-devices')
    key = next(key for key in entries if key.startswith(f'device.{LAPTOP}'))
    written = entries[key] if isinstance(entries[key], str) else json.dumps(entries[key])
    before = m.graph_controls(LAPTOP)
    assert before and before.get('bigbass:mix') != 0.25, before
    entry = json.loads(written)
    params = dict(entry['params'], **{'bigbass:mix': 0.25, 'bigloud:amount': 'infinite'})
    # JSON has no infinity; SPA JSON reads a number past a float's range as one.
    text = json.dumps(dict(entry, params=params)).replace('"infinite"', '1e39')
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', key, text, 'Spa:String:JSON')
    wait_for(lambda: (m.graph_controls(LAPTOP) or {}).get('bigbass:mix') == 0.25, 'the finite control applied')
    controls = m.graph_controls(LAPTOP)
    assert controls['bigloud:amount'] == before['bigloud:amount'], (before, controls)
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', key, written, 'Spa:String:JSON')
    wait_for(lambda: m.graph_controls(LAPTOP) == before, 'the graph back on its entry')
    print("ok - an output keeps the graph's value for an infinite control in its entry")


def check_unknown_voicing(m):
    """An entry naming a voicing BigSound has no sets of plays the
    section's graph, as one naming an unknown head model does, rather than
    a graph whose convolvers find no file."""
    entries = m.metadata('bigsound-devices')
    key = next(key for key in entries if key.startswith(f'device.{LAPTOP}'))
    written = entries[key] if isinstance(entries[key], str) else json.dumps(entries[key])
    entry = json.loads(written)

    def plays(graph):
        return (m.metadata().get('listening') or {}).get('graph') == graph and m.graph_controls(LAPTOP)
    # Off the section's angle first, so its graph tells the unknown voicing apart.
    moved = dict(entry, azimuth=30)
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', key, json.dumps(moved), 'Spa:String:JSON')
    wait_for(lambda: plays(f"{entry['model']}@30,0/{entry['voicing']}"), 'the graph at 30 degrees plays')
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', key, json.dumps(dict(moved, voicing='bogus')),
          'Spa:String:JSON')
    wait_for(lambda: plays(f"{entry['model']}@47,0/separated"), "the section's graph plays")
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', key, written, 'Spa:String:JSON')
    m.expect(LAPTOP, 'the laptop back on its entry')
    print("ok - an unknown voicing plays the section's graph")


def check_malformed_default(m):
    """The default metadata is text any client may write: while its
    defaults name no node, `listening` names no output, a device plugged in
    fails no script of BigSound, and the defaults written again bring the
    laptop back."""
    def listening_key():
        return (m.metadata().get('listening') or {}).get('key', '')

    defaults = m.metadata('default')
    for key, value in (('default.audio.sink', '5'), ('default.audio.source', 'true')):
        m.run('pw-metadata', '-n', 'default', '0', key, value, 'Spa:String:JSON')
    wait_for(lambda: not listening_key(), 'listening names no output while the default sink names none')
    m.connect(INTERFACE)
    for key in ('default.audio.sink', 'default.audio.source'):
        if key in defaults:
            m.run('pw-metadata', '-n', 'default', '0', key, json.dumps(defaults[key]), 'Spa:String:JSON')
        else:
            m.run('pw-metadata', '-n', 'default', '-d', '0', key)
    wait_for(lambda: listening_key().startswith(LAPTOP), 'listening names the laptop again')
    m.expect(LAPTOP, 'the defaults written again: the laptop plays its graph', others=[SPEAKER])
    m.disconnect(INTERFACE)
    log = (m.tmp / 'wireplumber.log').read_text(errors='replace')
    failed = [line for line in log.splitlines() if 'wplua' in line]
    assert not failed, failed
    print('ok - defaults that name no node fail no script')


def check_recording_devices(m):
    """An interface in a pro-audio profile plays Original sound in Automatic,
    without a graph; the USB microphone with a jack asks once whether it
    records or streams, and the answer gives it Original sound."""
    def plays_original(device):
        return (m.targets('test-app') == {device} and m.cli('profile', 'active').strip() == 'original'
                and m.graph_controls(device) is None and m.node_state(device) == 'running')
    m.connect(INTERFACE)
    m.sound_menu(INTERFACE)
    if not holds_for(lambda: plays_original(INTERFACE), 1, seconds=25):
        raise AssertionError(f'pro-audio interface\n  {m.describe([INTERFACE])}')
    status = m.cli('status')
    assert 'choice: automatic' in status and 'graph: none' in status and 'kind:' not in status, status
    print('ok - an interface in its pro-audio profile plays Original sound in Automatic: no graph while it plays')

    m.sound_menu(USB_MICROPHONE)
    m.expect(USB_MICROPHONE, 'the USB microphone with a jack plays the BigSound profile', others=[SPEAKER])
    assert 'kind: if you record or stream with it' in m.cli('status'), m.cli('status')
    m.cli('device', 'recording', USB_MICROPHONE)
    if not holds_for(lambda: plays_original(USB_MICROPHONE), 1, seconds=25):
        raise AssertionError(f'recording answer\n  {m.describe([USB_MICROPHONE])}')
    assert 'kind:' not in m.cli('status')
    m.cli('device', 'unset', USB_MICROPHONE)
    m.expect(USB_MICROPHONE, 'unset: the BigSound profile and its graph again', others=[SPEAKER, USB_MICROPHONE])
    assert 'kind: if you record or stream with it' in m.cli('status')
    m.cli('device', 'dismiss', USB_MICROPHONE)
    assert 'kind:' not in m.cli('status')
    print('ok - a USB output that declares nothing is asked once whether it records; the answer plays Original sound')
    m.disconnect(INTERFACE)
    m.sound_menu(LAPTOP)
    m.expect(LAPTOP, 'the laptop again, with its profile', others=[SPEAKER, USB_MICROPHONE])


def check_off_and_on(m, processed):
    """Processing off and on again while the tone plays, and a device that
    comes back."""
    m.cli('disable')
    assert m.processing_entry() is False, 'off written for processing.lua'
    m.expect_level(False, 'processing off with the tone playing: the laptop plays it dry')
    wait_for(lambda: m.graph_controls(SPEAKER) is None and m.graph_controls(REFERENCE) is None,
             'off removes every graph, the reference\'s too', seconds=5)
    assert 'processing: off' in m.cli('status')
    m.cli('enable')
    level = m.expect_level(True, 'processing on again with the tone playing')
    # A new graph starts from the template's controls; processing.lua sets
    # the laptop's own at once.
    assert abs(level - processed) < .5, (level, processed)
    m.sound_menu(SPEAKER)
    m.expect(SPEAKER, 'on again: the speaker plays with its profile in a new graph', others=[SPEAKER])
    adjusted = dict(m.profiles['Laptop Speaker'], **{'bigbass:mix': 0.12})
    m.sound_menu(LAPTOP)
    wait_for(lambda: m.graph_holds(LAPTOP, adjusted) or m.graph_controls(LAPTOP) is None,
             'the laptop graph holds its adjusted controls')
    m.expect(LAPTOP, 'on again: the laptop plays with its adjusted profile', others=[SPEAKER])

    m.disconnect(SPEAKER)
    m.connect(SPEAKER)
    m.sound_menu(SPEAKER)
    m.expect(SPEAKER, 'speaker turned off and on: a new graph, with the speaker profile', others=[SPEAKER])
    assert m.processing_entry() is True


def scenario(m):
    processed = check_default_device(m)
    check_bluetooth(m)
    check_adjusted_controls(m)
    check_device_finite_controls(m)
    check_unknown_voicing(m)
    check_malformed_default(m)
    check_recording_devices(m)
    check_off_and_on(m, processed)


def check_voice_filter(m):
    """A program remembered: processing.lua loads the filter, the program's
    stream plays into its sink, and the chain behind it takes the noise out
    between the words of a voice and keeps the voice. Forgotten, the filter
    goes."""
    m.boot([LAPTOP])
    m.expect(LAPTOP, 'voice cleanup session: the app plays on the laptop')
    wait_for(lambda: m.cleaning() == {'loaded': False, 'reason': 'none'}, 'nothing chosen told')
    assert FILTER_SINK not in m.nodes() and 'filter: off' in m.cli('voice', 'status'), m.cli('voice', 'status')
    print('ok - nothing chosen: no filter sink, and processing.lua tells why')
    m.stop_playing()
    talk = m.tmp / 'talk.wav'
    pcm = array.array('f')
    pcm.frombytes(voice_signal(4))
    with wave.open(str(talk), 'wb') as wav:
        wav.setnchannels(2)
        wav.setsampwidth(2)
        wav.setframerate(RATE)
        wav.writeframes(array.array('h', (int(x * 32767) for x in pcm for _ in (0, 1))).tobytes() * 30)
    m.play_tab('tab-talk', 'A talk', binary='talk', sound=talk)
    floor, voice = m.monitor_levels('dry')

    m.cli('voice', 'remember', 'talk')
    m.expect_voice('the program remembered: its stream plays into the filter sink and the chain plays into the '
                   'laptop', lambda: m.voice_links() == {'tab-talk': FILTER_SINK}
                   and m.sources(FILTER_CAPTURE) == {FILTER_SINK} and FILTER_PLAYBACK in m.sources(LAPTOP)
                   and m.node_state(FILTER_CAPTURE) == 'running')
    assert m.cleaning() == {'loaded': True, 'reason': 'chosen'}, m.cleaning()
    assert 'filter: running' in m.cli('voice', 'status'), m.cli('voice', 'status')
    print('ok - processing.lua tells the filter loaded for a choice')
    filtered_floor, filtered_voice = m.monitor_levels('filtered')
    print(f'ok - noise between the words {floor:.1f} -> {filtered_floor:.1f} dBFS, voice {voice:.1f} -> '
          f'{filtered_voice:.1f} dBFS')
    assert abs(floor - NOISE_DB) < 3 and abs(voice - VOICE_DB) < 3, (floor, voice)
    assert filtered_floor < floor - 20 and abs(filtered_voice - voice) < 6, (filtered_floor, filtered_voice)

    m.cli('voice', 'forget', 'talk')
    m.expect_voice('the last program forgotten: the filter goes and the program plays on the laptop',
                   lambda: FILTER_SINK not in m.nodes() and FILTER_CAPTURE not in m.nodes()
                   and m.voice_links() == {'tab-talk': LAPTOP}
                   and m.cleaning() == {'loaded': False, 'reason': 'none'})
    m.stop_tab('tab-talk')
    m.play()


def check_tab_choice(m):
    """A tab chosen in the window moves only that tab into the filter, and a
    tab that ends takes its choice with it; returns the stream numbers of
    three tabs of one browser."""
    status = m.cli('voice', 'status')
    assert 'filter: off' in status and 'program "pw-cat"' in status, status
    a, b = m.play_tab('tab-a', 'Tab A'), m.play_tab('tab-b', 'Tab B')
    assert m.voice_links() == {'test-app': LAPTOP, 'tab-a': LAPTOP, 'tab-b': LAPTOP}

    m.choose_tab(a, True)
    m.expect_voice('one tab chosen: only that tab of the browser plays through the filter',
                   lambda: m.voice_links() == {'test-app': LAPTOP, 'tab-a': FILTER_SINK, 'tab-b': LAPTOP}
                   and 'filter: running' in m.cli('voice', 'status'))
    assert f'stream {a}: cleaned' in m.cli('voice', 'status'), m.cli('voice', 'status')
    c = m.play_tab('tab-c', 'Tab C')
    m.expect_voice('a new tab of the same browser does not follow the chosen one',
                   lambda: m.voice_links()['tab-c'] == LAPTOP and m.voice_links()['tab-a'] == FILTER_SINK)
    restored = m.tmp / 'state/wireplumber/stream-properties'
    browser = [line for line in (restored.read_text() if restored.exists() else '').splitlines()
               if line.startswith('Output/Audio:application.name:Browser=')]
    assert all('"target"' not in line for line in browser), browser
    print('ok - WirePlumber stored no target for the browser')
    m.choose_tab(a, False)
    m.expect_voice('the tab refused plays on the laptop again, and the filter goes',
                   lambda: m.voice_links() == {'test-app': LAPTOP, 'tab-a': LAPTOP, 'tab-b': LAPTOP,
                                               'tab-c': LAPTOP} and FILTER_SINK not in m.nodes())

    # A window that did not close leaves its choices behind; a tab that ends
    # takes its own with it.
    gone = m.play_tab('tab-gone', 'Tab gone')
    m.choose_tab(gone, True)
    m.expect_voice('a tab chosen by a window that did not close plays through the filter',
                   lambda: m.voice_links().get('tab-gone') == FILTER_SINK)
    m.stop_tab('tab-gone')
    wait_for(lambda: f'voice.stream.{gone}' not in m.voice_entries('bigsound'), 'the ended tab\'s choice dropped')
    assert m.voice_entries('bigsound') == {f'voice.stream.{a}': '0'}, m.voice_entries('bigsound')
    print('ok - the tab ending drops its choice from the runtime metadata (voice-cleanup.lua); the others stay')
    m.expect_voice('its choice gone, nothing is chosen and the filter goes',
                   lambda: FILTER_SINK not in m.nodes() and m.cleaning() == {'loaded': False, 'reason': 'none'})
    return a, b, c


def check_remembered_browser(m, a, b):
    """The browser remembered with `bigsound voice remember`, which saves
    it and writes its mirror entry: its tabs play through the filter, a new
    one from its first link, except tab `b` refused in the window."""
    m.choose_tab(a, None)
    m.choose_tab(b, False)
    m.cli('voice', 'remember', 'browser')
    programs = json.loads((m.config / 'bigsound/voice-programs.json').read_text())
    assert programs == {'version': 1, 'programs': ['browser']}, programs
    assert m.voice_entries('bigsound-devices') == {'voice.program.browser': '1'}, m.voice_entries('bigsound-devices')
    m.expect_voice('the browser remembered: the filter loads, and every tab but the one refused plays through it',
                   lambda: m.voice_links() == {'test-app': LAPTOP, 'tab-a': FILTER_SINK, 'tab-b': LAPTOP,
                                               'tab-c': FILTER_SINK})
    m.play_tab('tab-d', 'Tab D')
    m.expect_voice('a new tab of the remembered browser plays through the filter from the start',
                   lambda: m.voice_links().get('tab-d') == FILTER_SINK)
    linked = [line for line in (m.tmp / 'wireplumber.log').read_text(errors='replace').splitlines()
              if 'tab-d' in line and 'link tab-d <->' in line]
    assert linked and all(FILTER_SINK in line for line in linked), linked
    print('ok - WirePlumber linked the new tab to the filter only')


def check_chain_stream_stays(m):
    """A filter chain's own playback stream, which carries node.link-group,
    keeps its way out even from the remembered browser: moved into the
    filter, a chain would feed itself."""
    chain = m.start(['pw-cat', '--playback', '--properties',
                     '{ node.name = chain-out application.name = Browser application.process.binary = browser '
                     'node.link-group = test-chain }', str(m.tone)], 'chain-out')
    wait_for(lambda: m.targets('chain-out'), 'the chain stream plays')
    assert holds_for(lambda: m.targets('chain-out') == {LAPTOP}, 1, seconds=5), m.targets('chain-out')
    chain.terminate()
    chain.wait(timeout=5)
    wait_for(lambda: 'chain-out' not in m.nodes(), 'the chain stream gone')
    print('ok - a filter chain\'s stream of the remembered browser stays out of the filter')


def links_into(m, sink):
    """The ids of the links into `sink` and the states of the streams they come from, by node name."""
    dump = json.loads(m.run('pw-dump'))
    names = {o['id']: o['info']['props'].get('node.name') for o in dump
             if o.get('type') == 'PipeWire:Interface:Node' and o.get('info')}
    states = {o['info']['props'].get('node.name'): o['info']['state'] for o in dump
              if o.get('type') == 'PipeWire:Interface:Node' and o.get('info')}
    sink_id = next((id for id, name in names.items() if name == sink), None)
    links = {o['id']: names.get(o['info']['output-node-id']) for o in dump
             if o.get('type') == 'PipeWire:Interface:Link' and o.get('info')
             and o['info']['input-node-id'] == sink_id}
    return sink_id, links, {name: states.get(name) for name in links.values()}


def check_filter_settings(m):
    """Each setting reloads the chain behind the sink: the sink, the links of
    the tabs playing into it and their streams stay put, and the settings
    reach the mirror through the microphone app's command line."""
    sink, links, _ = links_into(m, FILTER_SINK)
    assert set(links.values()) >= {'tab-a', 'tab-c', 'tab-d'}, links
    for name, value in (('intensity', '40'), ('model', 'dpdfnet'), ('channels', 'stereo')):
        chain = m.serial(FILTER_CAPTURE)
        m.cli('voice', 'set', name, value)
        states = set()
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            now, kept, playing = links_into(m, FILTER_SINK)
            assert (now, kept) == (sink, links), f'{name} {value}: {(sink, links)} became {(now, kept)}'
            states |= set(playing.values())
            time.sleep(.05)
        wait_for(lambda chain=chain: FILTER_CAPTURE in m.nodes() and m.serial(FILTER_CAPTURE) != chain,
                 f'the chain loaded again for {name}')
        assert states == {'running'}, states
        print(f'ok - {name} {value}: the chain loaded again; the sink, its {len(links)} links from '
              f'{len(set(links.values()))} tabs and their running state stayed')
    m.expect_voice('the chain loaded again plays into the laptop',
                   lambda: m.sources(FILTER_CAPTURE) == {FILTER_SINK} and FILTER_PLAYBACK in m.sources(LAPTOP))
    status = m.cli('voice', 'status')
    assert 'settings: model dpdfnet, intensity 40, stereo' in status, status
    print('ok - filter settings go through the microphone app\'s command line')
    for bad in (('set', 'intensity', '101'), ('set', 'model', 'rnnoise'), ('remember', ''), ('on', '1')):
        assert m.call(str(m.target / 'bigsound'), 'voice', *bad).returncode != 0, bad
    print('ok - invalid voice cleanup requests are refused')


def check_filter_finite_controls(m):
    """The Voice filter takes a control from its entry only as a finite
    number: an infinite one leaves the graph's value (Gain 0 dB), while a
    finite one beside it reloads the chain with it."""
    written = m.metadata('bigsound-devices')[VOICE_FILTER_ENTRY]
    entry = json.loads(written) if isinstance(written, str) else written
    before = m.graph_controls(FILTER_CAPTURE)
    assert before and before.get('eq4:Gain') != 1.5, before
    params = dict(entry.get('params', {}), **{'eq4:Gain': 1.5, 'eq3:Gain': 'infinite'})
    # JSON has no infinity; SPA JSON reads a number past the double's range as one.
    text = json.dumps(dict(entry, params=params)).replace('"infinite"', '1e999')
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', VOICE_FILTER_ENTRY, text, 'Spa:String:JSON')
    wait_for(lambda: (m.graph_controls(FILTER_CAPTURE) or {}).get('eq4:Gain') == 1.5, 'the finite control applied')
    controls = m.graph_controls(FILTER_CAPTURE)
    assert controls.get('eq3:Gain') == 0.0, controls
    # bigsound writes its entry again: pw-dump rounds the numbers it shows.
    m.cli('sync')
    wait_for(lambda: m.graph_controls(FILTER_CAPTURE) == before, 'the chain back on its entry')
    print('ok - the filter keeps the graph\'s value for an infinite control in its entry')


def check_filter_default(m):
    """The filter sink chosen in the sound menu does not become the default."""
    sink = m.nodes()[FILTER_SINK]
    m.run('pactl', 'set-default-sink', FILTER_SINK)
    m.run('wpctl', 'set-default', str(sink))
    m.expect_voice('the filter chosen in the sound menu does not become the default',
                   lambda: m.voice_links()['tab-c'] == FILTER_SINK)


def check_filter_fault(m):
    """A fault mark on the model's plugin keeps the filter out, its tabs on the
    laptop, until the person tries again."""
    mark = f'fault.{DPDFNET_LABEL}'
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', mark, '1')
    m.expect_voice('a fault mark on the model refuses the filter: its tabs play on the laptop',
                   lambda: FILTER_SINK not in m.nodes() and set(m.voice_links().values()) == {LAPTOP}
                   and m.cleaning() == {'loaded': False, 'reason': 'fault', 'fault': DPDFNET_LABEL})
    assert 'filter: refused' in m.cli('voice', 'status'), m.cli('voice', 'status')
    m.cli('reset-faults')
    m.expect_voice('tried again: the filter takes the remembered browser back',
                   lambda: m.voice_links()['tab-c'] == FILTER_SINK and m.cleaning()['loaded'])


def check_voice_canary(m):
    """Two loads of the filter ended by WirePlumber dying before they ran 5 s
    mark its model failed at the third, as a crash of a plugin inside
    WirePlumber leaves no fault file."""
    wait_for(lambda: VOICE_CANARY not in m.canary_counts(), 'a load that ran cleanly uncounted', seconds=10)
    wait_for(m.mirror_saved, 'the mirror saved')
    for count in (1, 2):
        m.kill_wireplumber()
        wait_for(lambda count=count: m.canary_counts().get(VOICE_CANARY) == count, f'load {count} counted')
    m.kill_wireplumber()
    refused = {'loaded': False, 'reason': 'fault', 'fault': DPDFNET_LABEL}
    m.expect_voice('the canary marks the model after two WirePlumber kills',
                   lambda: m.cleaning() == refused and FILTER_SINK not in m.nodes())
    assert str(m.metadata('bigsound-devices').get(f'fault.{DPDFNET_LABEL}')) == '1'
    m.cli('reset-faults')
    m.expect_voice('tried again: the filter loads', lambda: m.voice_links()['tab-c'] == FILTER_SINK)


def check_voice_restarts(m, c):
    """`bigsound sync` changes nothing of Voice while it holds; a WirePlumber
    restart keeps the remembered programs, which its state keeps in the
    mirror, and drops the choices per tab; forgetting the last program
    unloads the filter."""
    m.choose_tab(c, False)
    m.expect_voice('tab c refused under the remembered browser plays on the laptop',
                   lambda: m.voice_links()['tab-c'] == LAPTOP and m.voice_links()['tab-d'] == FILTER_SINK)
    m.cli('sync')
    m.expect_voice('sync keeps the window\'s choices and the remembered browser as they are',
                   lambda: m.voice_links()['tab-c'] == LAPTOP and m.voice_links()['tab-d'] == FILTER_SINK
                   and m.voice_entries('bigsound').get(f'voice.stream.{c}') == '0', settle=2)
    m.stop_wireplumber()
    m.start_wireplumber()
    m.expect_voice('a WirePlumber restart keeps the remembered browser and drops the choices per tab',
                   lambda: m.voice_links()['tab-c'] == FILTER_SINK and m.voice_links()['test-app'] == LAPTOP
                   and m.voice_entries('bigsound') == {}
                   and m.voice_entries('bigsound-devices') == {'voice.program.browser': '1'})
    m.cli('voice', 'forget', 'browser')
    m.expect_voice('nothing remembered or chosen: the filter unloads',
                   lambda: FILTER_SINK not in m.nodes() and set(m.voice_links().values()) == {LAPTOP}
                   and m.cleaning() == {'loaded': False, 'reason': 'none'}, settle=.5)
    programs = json.loads((m.config / 'bigsound/voice-programs.json').read_text())
    assert programs == {'version': 1, 'programs': []} and m.voice_entries('bigsound-devices') == {}, programs


def voice_scenario(m):
    """Chosen streams play through the Voice filter WirePlumber hosts, and only they."""
    check_voice_filter(m)
    a, b, c = check_tab_choice(m)
    check_remembered_browser(m, a, b)
    check_chain_stream_stays(m)
    check_filter_settings(m)
    check_filter_default(m)
    check_filter_fault(m)
    check_voice_canary(m)
    # After the canary: the entry it writes, read back through pw-dump's rounding,
    # never matches WirePlumber's saved copy the canary waits for.
    check_filter_finite_controls(m)
    check_voice_restarts(m, c)


def broken_policy_scenario(m):
    """A script of the microphone's policy that fails to load costs its own
    work only: WirePlumber keeps running and the output plays processed."""
    for script in ('echo-cancel-routing.lua', 'output-filter-not-default.lua'):
        (m.tmp / 'data/wireplumber/scripts/biglinux' / script).write_text('this is not Lua (\n')
    m.boot([LAPTOP])
    m.expect(LAPTOP, 'a broken microphone policy script leaves WirePlumber running')
    assert all(p.poll() is None for p in m.children if p.args == ['wireplumber'])


def malformed_choice_scenario(m):
    """The configured defaults are text any client may write: a device that
    comes while they name no node fails no script of BigSound. WirePlumber's
    own state-default-nodes.lua fails on them, so this run is judged by
    BigSound's scripts alone."""
    m.boot([LAPTOP])
    m.expect(LAPTOP, 'the laptop plays before the choices are damaged')
    for key, value in (('default.configured.audio.sink', '5'), ('default.configured.audio.source', 'true')):
        m.run('pw-metadata', '-n', 'default', '0', key, value, 'Spa:String:JSON')
    m.connect(INTERFACE)
    # reopen-chosen.lua looks at a device's node 2 s after it comes.
    m.expect(LAPTOP, 'a device plugged in while the choices name no node', settle=3)
    root = Path(__file__).resolve().parents[1]
    ours = {f'[string "{script.name}"]' for folder in ('configs/wireplumber/scripts/bigsound',
                                                     'crates/biglinux-microphone/data/wireplumber/scripts/biglinux')
            for script in (root / folder).glob('*.lua')}
    log = (m.tmp / 'wireplumber.log').read_text(errors='replace')
    failed = [line for line in log.splitlines() if 'wplua' in line and any(name in line for name in ours)]
    assert not failed, failed
    print('ok - configured defaults that name no node fail no script of BigSound')


SYNC_DELAY = 'sync:Delay (s)'
# What audioconvert logs as it takes the delay out of a converter.
SYNC_REMOVED = 'removing filter-graph order:' + SYNC_GRAPH.rpartition('.')[2]


def sink_latency(m, device):
    """Seconds the input ports of `device` report downstream, by the Latency
    params latency.dox describes, at the graph's clock: the most of them."""
    dump = json.loads(m.run('pw-dump', timeout=5))
    settings = next((o for o in dump if o.get('type') == 'PipeWire:Interface:Metadata'
                     and o.get('props', {}).get('metadata.name') == 'settings'), {})
    clock = {e['key']: float(e['value']) for e in settings.get('metadata', [])
             if e['subject'] == 0 and e['key'] in ('clock.rate', 'clock.quantum', 'clock.force-rate',
                                                   'clock.force-quantum')}
    rate = clock.get('clock.force-rate') or clock.get('clock.rate') or RATE
    quantum = clock.get('clock.force-quantum') or clock.get('clock.quantum') or 1024
    node = m.nodes()[device]
    most = 0.0
    for o in dump:
        info = o.get('info') or {}
        if o.get('type') != 'PipeWire:Interface:Port' or info.get('direction') != 'input' \
                or info.get('props', {}).get('node.id') != node:
            continue
        for latency in info.get('params', {}).get('Latency', []):
            if latency['direction'] == 'Input':
                most = max(most, latency['maxQuantum'] * quantum / rate + latency['maxRate'] / rate
                           + latency['maxNs'] / 1e9)
    return most


def converter_graph_loads(m, line='loading filter-graph'):
    """The filter graphs loaded into converters so far, or the `line` the
    converters logged, by the logs of PipeWire and of pipewire-pulse, which
    hosts the laptop's pipe sink."""
    return sum((m.tmp / log).read_text(errors='replace').count(line)
               for log in ('pipewire.log', 'pipewire-pulse.log'))


def recorded_level(m, device, seconds=2):
    """The level of what reaches `device`, recorded from its monitor, in dBFS."""
    path = m.tmp / f'monitor-{m.nodes()[device]}.wav'
    recorder = m.start(['pw-record', '--target', device, '-P', '{ stream.capture.sink = true }',
                        '--rate', str(RATE), '--channels', '1', '--format', 'f32', str(path)], 'monitor')
    time.sleep(seconds + 1)
    recorder.terminate()
    recorder.wait(timeout=5)
    raw = path.read_bytes()
    body = raw[raw.find(b'data') + 8:]
    samples = array.array('f')
    samples.frombytes(body[:len(body) // 4 * 4])
    return level_db(samples[RATE // 2:])


def multi_scenario(m):
    """Several outputs at once: the app's stream linked to a second output
    too, the faster output delayed to the slower, the fine-tune moving the
    delays without loading a graph, a program routed on purpose kept on its
    output, and the single output back."""
    # audioconvert logs each filter graph it loads at info level.
    m.env['PIPEWIRE_DEBUG'] = 'spa.audioconvert:3'
    m.boot([LAPTOP, INTERFACE])
    m.expect(LAPTOP, 'several outputs session: the app plays on the laptop speakers')
    assert all(SYNC_DELAY not in (m.graph_controls(d) or {}) for d in (LAPTOP, INTERFACE))
    m.start(['pw-cat', '--playback', '--properties', '{ node.name = routed-app }', str(m.tone)], 'routed')
    wait_for(lambda: m.targets('routed-app'), 'the routed program plays')
    m.run('pw-metadata', str(m.nodes()['routed-app']), 'target.object', str(m.serial(LAPTOP)), 'Spa:Id')
    print('ok - one output: no delay in any converter')

    m.cli('outputs', LAPTOP, INTERFACE)
    wait_for(lambda: m.targets('test-app') == {LAPTOP, INTERFACE}, 'the app plays on both outputs')
    # The interface plays Original sound, no graph: faster than the laptop by
    # the latency of the laptop's chain.
    wanted = sink_latency(m, LAPTOP) - sink_latency(m, INTERFACE)
    assert wanted > 0, wanted

    def delays(laptop, interface):
        held = [(m.graph_controls(device) or {}).get(SYNC_DELAY) for device in (LAPTOP, INTERFACE)]
        return all(value is not None and abs(value - want) < 1e-5 for value, want in zip(held, (laptop, interface)))
    wait_for(lambda: delays(0, wanted), f'the interface waits {wanted * 1000:.3f} ms for the laptop')
    print(f'ok - two outputs: the faster one delayed {wanted * 1000:.3f} ms, as the ports\' latencies differ')
    assert m.pipes[LAPTOP].level() > -60, 'the laptop plays the tone'
    level = recorded_level(m, INTERFACE)
    assert abs(level - TONE_DB) < 1, level
    print(f'ok - both outputs receive the stream (interface monitor {level:.1f} dBFS, tone at {TONE_DB} dBFS)')
    assert m.targets('routed-app') == {LAPTOP}, m.targets('routed-app')
    print('ok - a program sent to the laptop on purpose stays on the laptop alone')
    # WirePlumber's own precedence: target.node in the metadata sends a stream
    # too, and -1 there clears the target the stream was sent to. A program of
    # its own: WirePlumber restores the target it remembers for pw-cat's streams.
    m.start(['pw-cat', '--playback', '--properties', '{ node.name = node-app application.name = node-test }',
             str(m.tone)], 'node-app')
    wait_for(lambda: m.targets('node-app') == {LAPTOP, INTERFACE}, 'a program with no target plays on both')
    m.run('pw-metadata', str(m.nodes()['node-app']), 'target.node', str(m.nodes()[LAPTOP]))
    wait_for(lambda: m.targets('node-app') == {LAPTOP}, 'a program sent by target.node stays on the laptop')
    m.run('pw-metadata', '--', str(m.nodes()['routed-app']), 'target.object', '-1', 'Spa:Id')
    wait_for(lambda: m.targets('routed-app') == {LAPTOP, INTERFACE}, 'a cleared target plays on both')
    print('ok - target.node sends a program on purpose, and -1 clears a target')

    loads = converter_graph_loads(m)
    m.cli('outputs', 'sync', '20')
    wait_for(lambda: delays(0, wanted + .020), 'the fine-tune delays the extra output 20 ms more')
    # The entry is text a file holds: multi-output.lua takes at most 200 ms from it.
    written = m.metadata('bigsound-devices')['multi-output']
    entry = json.loads(written) if isinstance(written, str) else written
    m.run('pw-metadata', '-n', 'bigsound-devices', '0', 'multi-output', json.dumps(dict(entry, sync_ms=5000)),
          'Spa:String:JSON')
    wait_for(lambda: delays(0, wanted + .200), 'a fine-tune of 5 s held at 200 ms')
    m.cli('outputs', 'sync', '-20')
    wait_for(lambda: delays(.020 - wanted, 0), 'a negative fine-tune delays the output in use instead')
    assert converter_graph_loads(m) == loads, (loads, converter_graph_loads(m))
    print('ok - the fine-tune moves the delays with no graph loaded')
    assert 'sync: -20 ms' in m.cli('outputs', 'show')
    m.disconnect(INTERFACE)
    wait_for(lambda: m.targets('test-app') == {LAPTOP}, 'the interface gone: the app plays on the laptop')
    m.connect(INTERFACE)
    wait_for(lambda: m.targets('test-app') == {LAPTOP, INTERFACE}, 'the interface back: the app plays on both')
    wait_for(lambda: delays(.020 - wanted, 0), 'the interface back: the delays as before')
    print('ok - an output that leaves and comes back is linked and delayed again')

    removed = converter_graph_loads(m, SYNC_REMOVED)
    m.cli('outputs', 'single')
    wait_for(lambda: m.targets('test-app') == {LAPTOP}, 'the app plays on the laptop alone again')
    # A suspended converter lists the controls of a graph taken out until it
    # runs again: the logs tell both delays out.
    wait_for(lambda: converter_graph_loads(m, SYNC_REMOVED) == removed + 2
             and SYNC_DELAY not in m.graph_controls(LAPTOP), 'single output: no delay left')
    assert m.graph_holds(LAPTOP, m.profiles[PROFILE[LAPTOP]]), m.graph_controls(LAPTOP)
    print('ok - single output again: the extra links and the delays gone, the laptop\'s graph kept')


def main(target):
    root = Path(__file__).resolve().parents[1]
    for run, voice in ((scenario, False), (voice_scenario, True), (multi_scenario, False),
                       (broken_policy_scenario, True), (malformed_choice_scenario, False)):
        with tempfile.TemporaryDirectory(prefix='bigsound-routing-') as temporary:
            machine = Machine(target, root, Path(temporary), voice)
            try:
                run(machine)
                wireplumber = (machine.tmp / 'wireplumber.log').read_text(errors='replace')
                exempt = run in (broken_policy_scenario, malformed_choice_scenario)
                assert exempt or 'wplua' not in wireplumber, wireplumber
            except Exception:
                machine.dump_logs()
                raise
            finally:
                machine.close()
    print('Routing: the default device processed; sound-menu choices, Bluetooth and USB devices, '
          'live on/off, per-device profiles and adjusted controls, the echo '
          'canceler reference, voice cleanup per tab and per program, several outputs at once, a broken '
          'microphone policy script, damaged configured defaults OK')


if __name__ == '__main__':
    missing = [tool for tool in ('pipewire', 'pipewire-pulse', 'wireplumber', 'pactl', 'pw-cli', 'pw-cat',
                                 'pw-link', 'pw-dump', 'dbus-run-session') if not shutil.which(tool)]
    if missing:
        raise SystemExit('missing tools: ' + ', '.join(missing))
    if '--private-bus' not in sys.argv:
        raise SystemExit(private_bus(__file__))
    main(Path(sys.argv[1]))
