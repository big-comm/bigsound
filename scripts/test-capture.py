#!/usr/bin/env python3
"""The microphones' side of BigSound, in private D-Bus/PipeWire/WirePlumber instances.

PipeWire runs with configs/pipewire/60-bigsound-capture-loop.conf, the
capture data loop, and WirePlumber with BigSound's drop-in and script, as
test-routing.py's AudioSession installs them. The microphones are fake:
audiotestsrc and null-audio-sink nodes made through pw-cli, and pipe
sources fed by this test. No node may name an ALSA path: one with
api.alsa.path null once opened the machine's real microphone, so the
session stops when any node has the key.

    test-capture.py <target/release>

Requires pipewire, pipewire-pulse, wireplumber, pactl, pw-cli/pw-dump/
pw-cat/pw-record/pw-metadata, cc and dbus-run-session.
"""
import array
import fcntl
import importlib.util
import json
import os
import queue
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

spec = importlib.util.spec_from_file_location('test_routing', Path(__file__).with_name('test-routing.py'))
routing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(routing)
wait_for = routing.wait_for

RATE = 48000
QUANTUM = 1024
# A graph slot of its own: processing.lua takes routing.CHAIN_GRAPH out of an
# output it sees while processing is off.
TEST_GRAPH = 'audioconvert.filter-graph.1'
OUTPUT = 'alsa_output.qa-null'
TONE_SOURCE = 'alsa_input.qa-tone'
STALLED = 'qa-stalled-microphone'
STALL_MS = 30
# The plugin's slots (scripts/test-plugins.c).
STALL_SLOT, COUNT_SLOT = 1, 2
SLOT = struct.Struct('<16sQ')
# The loops by their threads' names, which hold 15 characters: the drop-in's
# data-loop.capture reads data-loop.captu.
MAIN_LOOP, CAPTURE_LOOP = 'data-loop.0', 'data-loop.captu'

DEVICES = 'bigsound-devices'
SWITCH = routing.MICROPHONE_SWITCH
EVERY = routing.EVERY_MICROPHONE
MONO_MIC = 'alsa_input.qa-mono'
STEREO_MIC = 'alsa_input.qa-stereo'
PRO_MIC = 'alsa_input.qa-pro'
PIPE_MIC = 'alsa_input.qa-pipe'
CARD_MIC = 'alsa_input.fake_internal.analog-stereo'
INTERNAL, JACK = f'{CARD_MIC}::analog-input-internal-mic', f'{CARD_MIC}::analog-input-mic'
ATTENUATION = 'voice:Attenuation Limit (dB)'
GATE = 'voice:Voice gate depth (dB)'
# The pipe microphone's voice.
VOICE_DB, NOISE_DB = routing.VOICE_DB, routing.NOISE_DB
DFN3_LABEL = 'deep_filter_net3_rs_mono'
DEESSER_LABEL = 'big_deesser'
DEESSER_THRESHOLD, DEESSER_RATIO = 'deesser:threshold_db', 'deesser:ratio'
MARK = f'fault.{DFN3_LABEL}'
# The microphone app's filter source before its filter ran inside each microphone.
RETIRED_SOURCE = 'mic-biglinux'
CANCELER = 'echo-cancel-source'
CANCELER_CAPTURE, CANCELER_REFERENCE = 'echo-cancel-capture', 'echo-cancel-sink'
CARD_SINK = 'alsa_output.fake_internal.analog-stereo'
ECHO_CANCEL = 'echo-cancel'
GTCRN_LABEL = 'spa_aec_gtcrn'
GTCRN_MARK = f'fault.{GTCRN_LABEL}'
SNR_GATE = 'voice:Min SNR gate (dB)'
VOICE_SINK = 'output-biglinux'
# VoxLock, from the optional voxlock-native package.
VOXLOCK_PLUGIN = Path('/usr/lib/ladspa/libvoxlock.so')
VOXLOCK_LABEL = 'voxlock_native_raw'
VOXLOCK_MARK = f'fault.{VOXLOCK_LABEL}'
# A control only VoxLock's graph has.
RAW_LEAD = 'voxlock:Raw lead (samples)'
VOICE_MISSING = 'voxlock-voice-missing'


class Session(routing.AudioSession):
    """A private session with the capture data loop and the test plugin."""

    def __init__(self, target, root, tmp):
        self.plugins_file = tmp / 'test-plugins.bin'
        # processing.lua's info lines say each graph it loads (see graph_loads).
        # The cache holds VoxLock's measurement: never the person's own.
        super().__init__(target, root, tmp, LADSPA_PATH=f'{tmp}:{target}:/usr/lib/ladspa',
                         TEST_PLUGINS_FILE=str(self.plugins_file), WIREPLUMBER_DEBUG='s-bigsound:4',
                         XDG_CACHE_HOME=str(tmp / 'cache'))
        self.plugin = tmp / 'test-plugins.so'
        self.run('cc', '-std=gnu11', '-O2', '-shared', '-fPIC', '-o', str(self.plugin),
                 str(root / 'scripts/test-plugins.c'), timeout=60)
        dropins = self.config / 'pipewire/pipewire.conf.d'
        dropins.mkdir(parents=True)
        shutil.copy(root / 'configs/pipewire/60-bigsound-capture-loop.conf', dropins)
        # PipeWire maps no factory name to audiotestsrc by itself.
        (dropins / '50-test-libs.conf').write_text(
            'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }\n', encoding='utf-8')
        (tmp / 'silence.wav').write_bytes(silence_wav(600))
        # The microphone app's policy: the echo canceler's capture and links.
        share = root / 'crates/biglinux-microphone/data/wireplumber'
        for conf in (share / 'wireplumber.conf.d').glob('*.conf'):
            shutil.copy(conf, self.config / 'wireplumber/wireplumber.conf.d')
        scripts = tmp / 'data/wireplumber/scripts/biglinux'
        scripts.mkdir(parents=True)
        for script in (share / 'scripts/biglinux').glob('*.lua'):
            shutil.copy(script, scripts)

    def props_of(self, name):
        return next((o['info']['props'] for o in self.node_objects()
                     if o['info']['props'].get('node.name') == name), None)

    def create(self, **props):
        """A node made by PipeWire's adapter factory, as WirePlumber makes ALSA's, kept after pw-cli exits."""
        text = ' '.join(f'{key} = {json.dumps(value)}' for key, value in props.items())
        self.run('pw-cli', 'create-node', 'adapter', '{ ' + text + ' object.linger = true }')
        wait_for(lambda: self.props_of(props['node.name']), props['node.name'])
        self.assert_no_alsa_path()

    def assert_no_alsa_path(self):
        """No node may reach a real card: a fake one with api.alsa.path opened hw:0 once."""
        for o in self.node_objects():
            props = o['info']['props']
            assert 'api.alsa.path' not in props and not str(props.get('factory.name', '')).startswith('api.alsa'), \
                f'a node that can open a real card: {props.get("node.name")}'

    def set_graph(self, name, graph):
        """Load filter-graph text `graph` into the converter of node `name`."""
        node = self.props_of(name)['object.id']
        self.run('pw-cli', 'set-param', str(node), 'Props', '{ params = [ "%s" %s ] }' % (TEST_GRAPH, json.dumps(graph)))

    def slots(self):
        """Per plugin slot: the thread that ran it last and the samples it ran on."""
        raw = self.plugins_file.read_bytes() if self.plugins_file.exists() else b''
        readings = {}
        for index in range(len(raw) // SLOT.size):
            thread, samples = SLOT.unpack_from(raw, index * SLOT.size)
            readings[index] = (thread.split(b'\0')[0].decode(), samples)
        return readings

    def cli(self, *args):
        """The output of `bigsound args`."""
        return self.run(str(self.target / 'bigsound'), *args).strip()

    def set_entry(self, key, value):
        """Write `value` as JSON to `key` of bigsound-devices, as a writer of BigSound does; None removes it."""
        if value is None:
            self.run('pw-metadata', '-n', DEVICES, '-d', '0', key)
        else:
            self.run('pw-metadata', '-n', DEVICES, '0', key, json.dumps(value), 'Spa:String:JSON')

    def controls(self, name):
        """The graph controls node `name` reports in its Props: none while it holds no graph."""
        return next((routing.controls_of(o) for o in self.node_objects()
                     if o['info']['props'].get('node.name') == name), {})

    def props_param(self, name):
        """Node `name`'s whole Props param, as pw-dump shows it."""
        return next((o['info'].get('params', {}).get('Props') for o in self.node_objects()
                     if o['info']['props'].get('node.name') == name), None)

    def capturing(self):
        return self.metadata().get('capturing')

    def rate_of(self, slot, seconds):
        """Samples per second the plugin in `slot` ran on over `seconds`, and the thread it ran in."""
        before, start = self.slots(), time.monotonic()
        time.sleep(seconds)
        after, end = self.slots(), time.monotonic()
        thread, samples = after.get(slot, ('', 0))
        return (samples - before.get(slot, ('', 0))[1]) / (end - start), thread


def probe_graph(plugin, slot, delay=0, channels=1):
    """test_probe alone, or on the left channel with a copy on the right."""
    probe = ('{ type = ladspa name = probe plugin = "%s" label = test_probe control = { "Slot" = %d "Delay (ms)" = %g } }'
             % (plugin, slot, delay))
    if channels == 1:
        return '{ nodes = [ %s ] inputs = [ "probe:In" ] outputs = [ "probe:Out" ] }' % probe
    return ('{ nodes = [ %s { type = builtin name = copy label = copy } ] '
            'inputs = [ "probe:In" "copy:In" ] outputs = [ "probe:Out" "copy:Out" ] }' % probe)


def check_capture_loop(s):
    """An ALSA-like microphone runs on data-loop.capture; the output, the
    drivers PipeWire makes and the output's graph stay on data-loop.0."""
    s.create(**{'factory.name': 'support.null-audio-sink', 'node.name': OUTPUT, 'media.class': 'Audio/Sink',
                'device.api': 'alsa', 'audio.position': '[ FL FR ]', 'priority.driver': 1009})
    s.create(**{'factory.name': 'audiotestsrc', 'node.name': TONE_SOURCE, 'media.class': 'Audio/Source',
                'device.api': 'alsa', 'node.driver': True, 'audio.position': '[ MONO ]', 'priority.driver': 2009})
    loops = {name: wait_for(lambda name=name: (s.props_of(name) or {}).get('node.loop.name'), f'{name} loop')
             for name in (TONE_SOURCE, OUTPUT, 'Dummy-Driver', 'Freewheel-Driver')}
    expected = {TONE_SOURCE: CAPTURE_LOOP, OUTPUT: MAIN_LOOP, 'Dummy-Driver': MAIN_LOOP,
                'Freewheel-Driver': MAIN_LOOP}
    assert loops == expected, loops
    assert s.props_of(TONE_SOURCE).get('node.loop.class') == 'bigsound.capture'
    assert s.props_of(OUTPUT).get('node.loop.class') == 'data.rt'
    s.set_graph(OUTPUT, probe_graph(s.plugin, COUNT_SLOT, channels=2))
    s.start(['pw-cat', '--playback', '--latency', str(QUANTUM), '--target', OUTPUT,
             str(s.tmp / 'silence.wav')], 'player')
    wait_for(lambda: s.slots().get(COUNT_SLOT, ('', 0))[1] > 0, 'the output graph running')
    assert s.slots()[COUNT_SLOT][0] == MAIN_LOOP, s.slots()
    print(f'Capture loop: {TONE_SOURCE} runs on {CAPTURE_LOOP}; the output, its graph, Dummy-Driver and '
          f'Freewheel-Driver on {MAIN_LOOP}')


def check_stall_isolated(s):
    """A microphone graph that sleeps longer than a cycle on every run
    leaves an output that plays, unlinked from it, consuming in real time."""
    s.run('pw-metadata', '-n', 'settings', '0', 'clock.force-quantum', str(QUANTUM))
    # A null-audio-sink records only as a virtual source, which the rule
    # does not reach, so it names the class itself; an audiotestsrc stops
    # for good after one late cycle.
    s.create(**{'factory.name': 'support.null-audio-sink', 'node.name': STALLED,
                'media.class': 'Audio/Source/Virtual', 'node.loop.class': 'bigsound.capture',
                'audio.position': '[ MONO ]', 'priority.driver': 2009, 'node.pause-on-idle': False})
    s.set_graph(STALLED, probe_graph(s.plugin, STALL_SLOT))
    s.start(['pw-record', '--latency', str(QUANTUM), '--target', STALLED, os.devnull], 'recorder')
    wait_for(lambda: s.slots().get(STALL_SLOT, ('', 0))[1] > 0, 'the microphone graph running')
    unstalled, _ = s.rate_of(COUNT_SLOT, 3)
    s.set_graph(STALLED, probe_graph(s.plugin, STALL_SLOT, STALL_MS))
    time.sleep(1.5)
    stalled_rate, stall_thread = s.rate_of(STALL_SLOT, 6)
    output_rate, output_thread = s.rate_of(COUNT_SLOT, 6)
    print(f'Stall: microphone {stalled_rate:.0f} samples/s on {stall_thread}, output {output_rate:.0f} '
          f'samples/s on {output_thread} ({unstalled:.0f} before the stall)')
    assert (stall_thread, output_thread) == (CAPTURE_LOOP, MAIN_LOOP), (stall_thread, output_thread)
    # The stall holds: the microphone runs at most once per 30 ms.
    assert stalled_rate < .8 * RATE, stalled_rate
    assert output_rate > .99 * RATE, f'the output consumed {output_rate:.0f} of {RATE} samples/s'
    print(f'Stall oracle: a {STALL_MS} ms stall per cycle on the microphone leaves the output at '
          f'{100 * output_rate / RATE:.1f}% of real time')
    # The later checks' microphones share this loop: a stall left running
    # slows them, and pipewire-pulse with them.
    s.set_graph(STALLED, probe_graph(s.plugin, STALL_SLOT))


def pipe_microphone(s):
    """A mono pipe source WirePlumber takes for an ALSA microphone, fed the voice in real time."""
    fifo = s.tmp / 'microphone.fifo'
    s.run('pactl', 'load-module', 'module-pipe-source', f'file={fifo}', f'source_name={PIPE_MIC}',
          'format=float32le', f'rate={RATE}', 'channels=1', 'source_properties=device.api=alsa')
    data = routing.voice_signal(4)
    block = RATE // 100 * 4

    def feed():
        try:
            with open(fifo, 'wb') as out:
                start, n = time.monotonic(), 0
                while True:
                    offset = n * block % len(data)
                    out.write(data[offset:offset + block])
                    out.flush()
                    n += 1
                    time.sleep(max(0, start + n / 100 - time.monotonic()))
        except BrokenPipeError:
            return  # the session ended
    threading.Thread(target=feed, daemon=True).start()
    wait_for(lambda: s.props_of(PIPE_MIC), 'pipe microphone')


def recorded_levels(s, name):
    """The floor (lower quartile) and the voice (90th percentile) of 100 ms
    levels, in dBFS, of 8 s recorded from the pipe microphone."""
    path = s.tmp / f'{name}.wav'
    recorder = s.start(['pw-record', '--target', PIPE_MIC, '--rate', str(RATE), '--channels', '1',
                        '--format', 'f32', str(path)], name)
    time.sleep(10)
    recorder.terminate()
    recorder.wait(timeout=5)
    raw = path.read_bytes()
    body = raw[raw.find(b'data') + 8:]
    samples = array.array('f')
    samples.frombytes(body[:len(body) // 4 * 4])
    # The first second holds the graph's start.
    return routing.floor_and_voice(samples[RATE:RATE * 9])


def microphones(s):
    """The fake microphones, each recorded so its converter runs and reports
    its graph's controls: mono, stereo, one in a pro-audio profile, a pipe
    source and a card with two input sockets."""
    common = {'factory.name': 'audiotestsrc', 'media.class': 'Audio/Source', 'device.api': 'alsa',
              'node.driver': True, 'priority.driver': 2009}
    s.create(**common, **{'node.name': MONO_MIC, 'audio.position': '[ MONO ]', 'audio.channels': 1})
    s.create(**common, **{'node.name': STEREO_MIC, 'audio.position': '[ FL FR ]', 'audio.channels': 2})
    s.create(**common, **{'node.name': PRO_MIC, 'audio.position': '[ MONO ]', 'audio.channels': 1,
                          'device.profile.pro': 'true'})
    pipe_microphone(s)
    card = s.tmp / 'fake-card'
    s.run('cc', '-std=gnu11', '-O1', '-o', str(card), str(s.root / 'scripts/fake-card.c'),
          *s.run('pkg-config', '--cflags', '--libs', 'libpipewire-0.3').split(), timeout=60)
    s.start([str(card), 'internal', 'recording'], 'card')
    wait_for(lambda: s.props_of(CARD_MIC), 'the card microphone')
    s.assert_no_alsa_path()
    for name in (TONE_SOURCE, MONO_MIC, STEREO_MIC, PRO_MIC, CARD_MIC):
        s.start(['pw-record', '--target', name, os.devnull], f'recorder-{name}')
        wait_for(lambda name=name: s.node_state(name) == 'running', f'{name} running')


def check_switch_absent(s):
    """Without the microphone switch, entries for every microphone change
    no source's Props, and processing.lua tells of none."""
    names = (TONE_SOURCE, MONO_MIC, STEREO_MIC, PRO_MIC, PIPE_MIC, CARD_MIC)
    before = {name: s.props_param(name) for name in names}
    for key in (MONO_MIC, STEREO_MIC, PIPE_MIC, INTERNAL):
        s.set_entry(f'capture.{key}', {'graph': 'voice', 'model': 'dfn3', 'params': {ATTENUATION: 20}})
    time.sleep(2)
    after = {name: s.props_param(name) for name in names}
    assert after == before, [name for name in names if after[name] != before[name]]
    assert not any(s.controls(name) for name in names)
    assert s.capturing() is None, s.capturing()
    for key in (MONO_MIC, STEREO_MIC, PIPE_MIC, INTERNAL):
        s.set_entry(f'capture.{key}', None)
    print('Switch absent: entries for every microphone change no Props, and no graph loads')


def check_graph_per_microphone(s):
    """Each microphone plays its own entry: the graph for its channels, then
    the entry's controls; a pro-audio one without an entry plays none."""
    s.set_entry(f'capture.{MONO_MIC}', {'graph': 'voice', 'model': 'dfn3', 'params': {ATTENUATION: 30}})
    s.set_entry(f'capture.{STEREO_MIC}', {'graph': 'original'})
    s.set_entry(SWITCH, 1)
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the mono entry in the mono microphone')
    mono = s.controls(MONO_MIC)
    # The graph's own text: the filter alone, its startup mute at 0.
    assert mono['voice:Startup mute (ms)'] == 0 and not any(c.startswith('mixdown:') for c in mono), mono
    assert not s.controls(STEREO_MIC) and not s.controls(PRO_MIC)
    wait_for(lambda: (s.capturing() or {}).get(STEREO_MIC) == {'graph': 'original'}, 'capturing told')
    assert s.capturing()[MONO_MIC] == {'graph': 'voice', 'model': 'dfn3'}, s.capturing()
    s.set_entry(f'capture.{MONO_MIC}', {'graph': 'original'})
    s.set_entry(f'capture.{STEREO_MIC}', {'graph': 'voice', 'params': {GATE: 20}})
    wait_for(lambda: s.controls(STEREO_MIC).get(GATE) == 20, 'the stereo entry in the stereo microphone')
    wait_for(lambda: not s.controls(MONO_MIC), 'no graph in the mono microphone')
    stereo = s.controls(STEREO_MIC)
    assert stereo['mixdown:Gain 1'] == stereo['mixdown:Gain 2'] == .5, stereo
    # No entry: the voice graph as its text holds it, the microphone app's defaults.
    wait_for(lambda: s.controls(TONE_SOURCE).get(ATTENUATION) == 30, 'the tone source with no entry')
    print('Graph per microphone: each plays its own entry (mono, stereo mixed down, none), one without an '
          'entry the voice graph with the app defaults, a pro-audio one none')


def check_route_rekeys(s):
    """A socket switched on the card's input gives its microphone another key
    and the entry of that key."""
    s.set_entry(f'capture.{INTERNAL}', {'graph': 'voice', 'params': {ATTENUATION: 12}})
    s.set_entry(f'capture.{JACK}', {'graph': 'original'})
    wait_for(lambda: s.controls(CARD_MIC).get(ATTENUATION) == 12, 'the internal microphone entry')
    s.run('pactl', 'set-source-port', CARD_MIC, 'analog-input-mic')
    wait_for(lambda: not s.controls(CARD_MIC), 'no graph on the jack')
    capturing = wait_for(lambda: (now := s.capturing() or {}).get(JACK) == {'graph': 'original'} and now,
                         'capturing names the jack key')
    assert INTERNAL not in capturing, capturing
    s.run('pactl', 'set-source-port', CARD_MIC, 'analog-input-internal-mic')
    wait_for(lambda: s.controls(CARD_MIC).get(ATTENUATION) == 12, 'the internal microphone entry again')
    print('Route switch: the card microphone takes the entry of <node.name>::<active port> across switches')


def check_noise_floor(s):
    """The pipe microphone recorded without and with the voice graph: the
    noise between the bursts falls, the voice stays."""
    s.set_entry(f'capture.{PIPE_MIC}', {'graph': 'original'})
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC) == {'graph': 'original'}, 'the pipe microphone original')
    floor, voice = recorded_levels(s, 'original')
    s.set_entry(f'capture.{PIPE_MIC}', None)
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC, {}).get('graph') == 'voice', 'the voice graph')
    filtered_floor, filtered_voice = recorded_levels(s, 'voice')
    print(f'Noise floor: {floor:.1f} -> {filtered_floor:.1f} dBFS; voice {voice:.1f} -> {filtered_voice:.1f} dBFS')
    assert abs(floor - NOISE_DB) < 3 and abs(voice - VOICE_DB) < 3, (floor, voice)
    assert filtered_floor < floor - 20, (floor, filtered_floor)
    # The filter takes 1 to 4 dB off this voice; the noise falls by 150 dB.
    assert abs(filtered_voice - voice) < 6, (voice, filtered_voice)


def check_switch_off(s):
    """The switch off: every graph this script loaded goes, and it tells of none."""
    s.set_entry(SWITCH, 0)
    names = (TONE_SOURCE, MONO_MIC, STEREO_MIC, PIPE_MIC, CARD_MIC)
    wait_for(lambda: not any(s.controls(name) for name in names), 'no graph with the switch off')
    wait_for(lambda: s.capturing() is None, 'capturing gone')
    print('Switch off: no microphone holds a graph')


def microphone_cli(s, *args):
    """`biglinux-microphone-cli args` in the session, with its exit status, stdout and stderr."""
    return s.call(str(s.target / 'biglinux-microphone-cli'), *args, timeout=30)


def as_json(value):
    """A mirror value read as JSON: BigSound writes its entries untyped, so pw-dump and the saved state show
    them as text; text that is no JSON stays text."""
    if not isinstance(value, str):
        return value
    try:
        return json.loads(value)
    except ValueError:
        return value


def every_entry(s):
    """The entry every microphone without one of its own plays, as the mirror holds it."""
    return as_json(s.metadata(DEVICES).get(EVERY))


def check_settings_publish(s):
    """A setting the microphone app's command line writes lands in the
    mirror (oracle: the bigsound-devices entries pw-dump shows), and in the
    Props of each microphone without an entry of its own; a microphone's own
    entry goes, as the app is the one writer of these keys."""
    s.set_entry(SWITCH, 0)
    s.set_entry(f'capture.{MONO_MIC}', {'graph': 'voice', 'params': {ATTENUATION: 30}})
    result = microphone_cli(s, 'set', 'denoiser', 'off')
    assert 'do not follow' not in result.stderr, result.stderr
    devices = s.metadata(DEVICES)
    assert str(devices.get(SWITCH)) == '1' and every_entry(s) == {'graph': 'original'}, devices
    assert not any(key.startswith('capture.') for key in devices), devices
    wait_for(lambda: not s.controls(MONO_MIC) and not s.controls(STEREO_MIC), 'no graph with noise reduction off')
    for setting in (('denoiser', 'on'), ('mic-intensity', '50')):
        result = microphone_cli(s, 'set', *setting)
        assert 'do not follow' not in result.stderr, result.stderr
    entry = every_entry(s)
    assert entry['graph'] == 'voice' and entry['model'] == 'dfn3', entry
    # Half strength takes half the noise's loudness away: 10 log2(1 / 0.5625) dB.
    assert abs(entry['params'][ATTENUATION] - 8.3) < 1e-9, entry
    for name in (MONO_MIC, STEREO_MIC, CARD_MIC):
        wait_for(lambda name=name: abs(s.controls(name).get(ATTENUATION, 0) - 8.3) < 1e-3, f'{name} at half strength')
    assert not s.controls(PRO_MIC), 'the pro-audio microphone keeps its rule'
    print('Publish: a setting written by biglinux-microphone-cli reaches the mirror and every microphone')


def bigsound_sync(s):
    """`bigsound sync` as bigsound-sync.service runs it, with this build's microphone command first on PATH."""
    env = dict(s.env, PATH=f'{s.target}:{s.env["PATH"]}')
    return subprocess.run([str(s.target / 'bigsound'), 'sync'], env=env, capture_output=True, text=True,
                          timeout=60, check=False)


def configured_source(s):
    """The name default.configured.audio.source holds; None for none."""
    value = s.metadata('default').get('default.configured.audio.source')
    return value.get('name') if isinstance(value, dict) else None


def check_default_user(s):
    """Somebody with no microphone settings at all: at WirePlumber's start
    every microphone plays the DFN3 graph with the whole chain (oracle: its
    Props), the noise floor of a recording drops, no mic-biglinux node
    exists, a default microphone still naming it is forgotten, and echo
    cancellation is automatic: no canceler on headphones."""
    assert not (s.config / 'biglinux-microphone/settings.json').exists()
    # Headphones: a canceler run here leaves the microphones' unloaded
    # graphs reporting their controls (PipeWire), which check_settings_publish
    # reads. check_canceler_auto loads it on speakers.
    s.run('pactl', 'set-default-sink', CARD_SINK)
    s.run('pactl', 'set-sink-port', CARD_SINK, 'analog-output-headphones')
    s.run('pw-metadata', '-n', 'default', '0', 'default.configured.audio.source',
          json.dumps({'name': RETIRED_SOURCE}), 'Spa:String:JSON')
    result = bigsound_sync(s)
    assert result.returncode == 0, result.stderr
    entry = every_entry(s)
    assert entry['graph'] == 'voice' and entry['model'] == 'dfn3', entry
    chain = ('hpf:Freq', 'gate:Open Threshold', 'eq10:Gain', 'bigloud:limiter')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30 and all(c in s.controls(MONO_MIC) for c in chain),
             'the DFN3 graph with the whole chain in the mono microphone')
    assert not any(o['info']['props'].get('node.name') == RETIRED_SOURCE for o in s.node_objects())
    wait_for(lambda: configured_source(s) is None, f'the default naming {RETIRED_SOURCE} forgotten')
    s.run('pw-metadata', '-n', 'default', '0', 'default.configured.audio.source',
          json.dumps({'name': MONO_MIC}), 'Spa:String:JSON')
    assert bigsound_sync(s).returncode == 0
    assert configured_source(s) == MONO_MIC, 'a default naming a microphone stays'
    floor, voice = recorded_levels(s, 'default-user')
    print(f'Default user: DFN3 in every microphone; noise floor {NOISE_DB} -> {floor:.1f} dBFS, voice {voice:.1f} dBFS; '
          f'{RETIRED_SOURCE} forgotten as the default')
    assert floor < NOISE_DB - 20 and abs(voice - VOICE_DB) < 6, (floor, voice)
    assert as_json(s.metadata(DEVICES).get(ECHO_CANCEL))['mode'] == 'auto'
    told_canceler(s, False, 'headphones', 'no canceler for a default user on headphones')
    # The checks up to check_canceler run each graph in its microphone.
    assert microphone_cli(s, 'set', 'echo', 'off').returncode == 0
    told_canceler(s, False, 'off', 'the canceler off')
    s.run('pactl', 'set-sink-port', CARD_SINK, 'analog-output-speaker')


def short_sources(s):
    """The source names `pactl list short sources` prints, monitors left out."""
    lines = s.run('pactl', 'list', 'short', 'sources').splitlines()
    return [line.split('\t')[1] for line in lines if not line.split('\t')[1].endswith('.monitor')]


def canceler(s):
    """What processing.lua tells of the echo canceler."""
    return s.metadata().get('canceller')


def canceler_serial(s):
    """The object.serial of the canceler's source; None while it is not loaded."""
    props = s.props_of(CANCELER)
    return props and props['object.serial']


def told_canceler(s, loaded, reason, what):
    """Wait until processing.lua tells `loaded` for `reason`, and the graph agrees."""
    wait_for(lambda: (canceler(s) or {}).get('loaded') == loaded and canceler(s).get('reason') == reason
             and bool(s.props_of(CANCELER)) == loaded, what)


def links_into(s, name):
    """The node.name of each node linked into node `name`."""
    dump = json.loads(s.run('pw-dump', timeout=3))
    names = {o['id']: o['info']['props'].get('node.name') for o in dump
             if o.get('type') == 'PipeWire:Interface:Node' and o.get('info')}
    target = next((id_ for id_, node in names.items() if node == name), None)
    return {names.get(o['info']['output-node-id']) for o in dump
            if o.get('type') == 'PipeWire:Interface:Link' and o.get('info')
            and o['info']['input-node-id'] == target}


def check_canceler(s):
    """Echo cancellation on: WirePlumber loads the canceler in its own
    process as the smart filter of the default microphone. pactl lists
    exactly one source more, the microphone's graph runs in the canceler's
    converter and not in the microphone's (oracle: their Props), with the
    gate the entry asks for after a canceler; the canceler records the
    microphone and the output in use's monitor. Off, it goes and the graph
    goes back."""
    s.run('pactl', 'set-default-source', MONO_MIC)
    s.run('pactl', 'set-default-sink', CARD_SINK)
    before = short_sources(s)
    assert microphone_cli(s, 'set', 'echo', 'on').returncode == 0
    assert as_json(s.metadata(DEVICES).get(ECHO_CANCEL))['mode'] == 'on'
    assert shown_every(s)['echo'] == 'on'
    told_canceler(s, True, 'on', 'the canceler loaded')
    s.assert_no_alsa_path()
    props = s.props_of(CANCELER)
    assert json.loads(props['filter.smart.target']) == {'node.name': MONO_MIC}, props
    host = next(o['info']['props'] for o in json.loads(s.run('pw-dump', timeout=3))
                if o.get('type') == 'PipeWire:Interface:Client' and o['id'] == int(props['client.id']))
    assert host.get('application.process.binary') == 'wireplumber', host
    for name in (CANCELER, CANCELER_CAPTURE):
        assert int(s.props_of(name)['node.force-quantum']) == 768, s.props_of(name)
    after = short_sources(s)
    print(f'Canceler: pactl lists {len(before)} sources without it, {len(after)} with it')
    assert sorted(after) == sorted(before + [CANCELER]), (before, after)
    wait_for(lambda: s.controls(CANCELER).get(ATTENUATION) == 30, 'the graph in the canceler')
    assert s.controls(CANCELER)[SNR_GATE] == -20, s.controls(CANCELER)
    wait_for(lambda: s.node_state(MONO_MIC) == 'running' and not any(
        c.startswith('voice:') for c in s.controls(MONO_MIC)), 'no graph in the captured microphone')
    assert s.capturing()[MONO_MIC] == {'graph': 'voice', 'model': 'dfn3', 'canceller': True}, s.capturing()
    assert s.controls(STEREO_MIC).get(SNR_GATE) == -10, 'another microphone keeps its own graph and gate'
    wait_for(lambda: links_into(s, CANCELER_CAPTURE) == {MONO_MIC}, 'the canceler recording the microphone')
    wait_for(lambda: links_into(s, CANCELER_REFERENCE) == {CARD_SINK}, "the reference on the output's monitor")
    status = json.loads(microphone_cli(s, 'status').stdout)
    assert status['aec_running'] is True, status
    assert status['canceller'] == {'loaded': True, 'reason': 'on', 'fault': None}, status
    assert '[ok ] echo-cancel-source node visible' in microphone_cli(s, 'doctor').stdout
    assert microphone_cli(s, 'set', 'echo', 'off').returncode == 0
    told_canceler(s, False, 'off', 'the canceler gone')
    assert '[skip] echo-cancel: not loaded (off)' in microphone_cli(s, 'doctor').stdout
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the graph back in the microphone')
    assert s.controls(MONO_MIC)[SNR_GATE] == -10, s.controls(MONO_MIC)
    assert short_sources(s) == before
    print('Canceler: hosted by WirePlumber, the graph moves into echo-cancel-source while it runs and back after')


def check_reference_physical(s):
    """A virtual sink made the default output, as the Clearer voice filter's
    output-biglinux could be, or an effects sink that is no ALSA or
    Bluetooth output and does not say it is virtual: the canceler's
    reference stays on a physical output's monitor, the one the automatic
    mode judges."""
    assert microphone_cli(s, 'set', 'echo', 'on').returncode == 0
    for name, virtual in ((VOICE_SINK, {'node.virtual': True}), ('qa-effects', {})):
        s.create(**{'factory.name': 'support.null-audio-sink', 'node.name': name, 'media.class': 'Audio/Sink',
                    'audio.position': '[ FL FR ]', 'priority.session': 3000} | virtual)
        s.run('pactl', 'set-default-sink', CARD_SINK)
        told_canceler(s, True, 'on', 'the canceler loaded')
        wait_for(lambda: links_into(s, CANCELER_REFERENCE) == {CARD_SINK}, 'the reference on the card')
        s.run('pactl', 'set-default-sink', name)
        time.sleep(2)
        told_canceler(s, True, 'on', f'the canceler loaded with {name} the default')
        reference = wait_for(lambda: (now := links_into(s, CANCELER_REFERENCE)) and now, 'the reference linked')
        print(f'Reference: {sorted(reference)} with {name} as the default output')
        assert reference in ({CARD_SINK}, {OUTPUT}), reference
        s.run('pw-cli', 'destroy', str(s.props_of(name)['object.id']))
    s.run('pactl', 'set-default-sink', CARD_SINK)


def check_canceler_auto(s):
    """Automatic: the canceler loads while the default output plays
    through its speakers and unloads on its headphones; the reference
    follows a virtual default sink to the physical output of the highest
    priority."""
    s.run('pactl', 'set-default-sink', CARD_SINK)
    assert microphone_cli(s, 'set', 'echo', 'auto').returncode == 0
    told_canceler(s, True, 'speakers', 'automatic on the speakers')
    s.run('pactl', 'set-sink-port', CARD_SINK, 'analog-output-headphones')
    told_canceler(s, False, 'headphones', 'automatic off on the headphones')
    s.run('pactl', 'set-sink-port', CARD_SINK, 'analog-output-speaker')
    told_canceler(s, True, 'speakers', 'automatic on the speakers again')
    print('Automatic: loaded on the speakers, unloaded on the headphones')


def reloads_while(s, action, before):
    """How many canceler sources other than serial `before` PipeWire adds
    while `action` runs and the canceler settles."""
    dump = s.tmp / 'reloads.json'
    with open(dump, 'w') as out:
        # A file, not a pipe: the first dump alone can fill a pipe nobody
        # reads until the end.
        monitor = subprocess.Popen(['pw-dump', '--monitor', '--no-colors'], env=s.env, stdout=out,
                                   stderr=subprocess.DEVNULL, text=True)
        try:
            time.sleep(1)
            action()
            time.sleep(3)
        finally:
            monitor.terminate()
            monitor.wait(timeout=10)
    text = dump.read_text()
    decoder, index, serials = json.JSONDecoder(), 0, set()
    while (index := text.find('[', index)) >= 0:
        try:
            batch, index = decoder.raw_decode(text, index)
        except json.JSONDecodeError:
            # The last batch, cut off by the stop.
            break
        for o in batch:
            props = (o.get('info') or {}).get('props') or {}
            if o.get('type') == 'PipeWire:Interface:Node' and props.get('node.name') == CANCELER:
                serials.add(props['object.serial'])
    return len(serials - {before})


def check_canceler_reprime(s):
    """A burst of changes of the output in use, ending on another output
    the microphone hears, reloads the canceler once, for the new path."""
    s.run('pactl', 'set-default-sink', CARD_SINK)
    told_canceler(s, True, 'speakers', 'the canceler on the speakers')
    first = canceler_serial(s)

    def burst():
        for sink in (OUTPUT, CARD_SINK, OUTPUT):
            s.run('pactl', 'set-default-sink', sink)
    reloads = reloads_while(s, burst, first)
    print(f'Re-prime: {reloads} reload for 3 changes of the default output')
    assert reloads == 1 and canceler_serial(s) != first, (reloads, first, canceler_serial(s))
    wait_for(lambda: links_into(s, CANCELER_REFERENCE) == {OUTPUT}, 'the reference on the new output')
    s.run('pactl', 'set-default-sink', CARD_SINK)
    told_canceler(s, True, 'speakers', 'the canceler back on the card')


def check_canceler_refuses_text(s):
    """The mirror is text from a file: a mode that is no word of the three
    loads nothing, an entry that is no object neither, and a switch that is
    not `true` is off (oracle: a canceler of the same switches is not
    reloaded, one of other switches is)."""
    request = as_json(s.metadata(DEVICES).get(ECHO_CANCEL))
    for hostile in ({'mode': 'on" } library.name = "aec/libspa-aec-null'}, 'on', [1]):
        s.set_entry(ECHO_CANCEL, hostile)
        told_canceler(s, False, 'off', f'no canceler for {hostile!r}')
    s.set_entry(ECHO_CANCEL, request)
    told_canceler(s, True, 'speakers', 'the canceler for the saved request')
    serial = canceler_serial(s)
    s.set_entry(ECHO_CANCEL, dict(request, track_delay='true } library.name = x'))
    time.sleep(2)
    assert canceler_serial(s) == serial, 'a switch that is text reloaded the canceler'
    s.set_entry(ECHO_CANCEL, dict(request, track_delay=True))
    wait_for(lambda: canceler_serial(s) not in (None, serial), 'reloaded for a switch on')
    s.set_entry(ECHO_CANCEL, request)
    print('Refused text: no canceler for a mode or entry it does not know, a switch only for true')


def check_canceler_fault(s):
    """A mark of GTCRN: the canceler unloads and stays out, the microphone
    keeps its graph, the canceler says why; reset-faults brings it back."""
    told_canceler(s, True, 'speakers', 'the canceler loaded')
    s.set_entry(GTCRN_MARK, 1)
    wait_for(lambda: canceler(s) == {'loaded': False, 'reason': 'fault', 'fault': GTCRN_LABEL}
             and not s.props_of(CANCELER), 'the canceler refused')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the graph back in the microphone')
    assert s.cli('reset-faults') == GTCRN_LABEL
    told_canceler(s, True, 'speakers', 'the canceler back after reset-faults')
    print('Faults: a mark of spa_aec_gtcrn keeps the canceler out, canceler says why, reset-faults ends it')


def check_filtered_from_capturing(s):
    """What the AGC and the calibration take for the voice metered through
    the filters is what capturing tells of the default microphone: the
    doctor's check and the status the window reads say filtered while the
    voice graph plays, and not once the filters are off."""
    s.run('pactl', 'set-default-source', MONO_MIC)
    line = '[ok ] microphone in use plays the filters'
    assert line in microphone_cli(s, 'doctor').stdout
    assert json.loads(microphone_cli(s, 'status').stdout)['mic_running'] is True
    microphone_cli(s, 'set', 'mic', 'off')
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == {'graph': 'original'}, 'the microphone unfiltered')
    assert json.loads(microphone_cli(s, 'status').stdout)['mic_running'] is False
    assert shown_every(s)['mic'] is False
    microphone_cli(s, 'set', 'mic', 'on')
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC, {}).get('graph') == 'voice', 'the microphone filtered')
    print('Filtered: doctor and status read the default microphone as filtered from capturing')


def try_lock(path):
    """Whether `path` can be locked now, as the settings' writers lock it."""
    with open(path, 'a+') as held:
        try:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        return True


def check_lock_order(s):
    """A settings write while another program holds BigSound's lock saves
    the settings and lets go of their lock before waiting for BigSound's,
    then is refused by name after the 5 s it waits; nothing is published
    until the next write."""
    before = every_entry(s)
    settings = s.config / 'biglinux-microphone/settings.json'
    lock = s.config / 'bigsound/.lock'
    lock.parent.mkdir(exist_ok=True)
    with open(lock, 'a+') as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        start = time.monotonic()
        writer = subprocess.Popen([str(s.target / 'biglinux-microphone-cli'), 'set', 'compressor', 'on'],
                                  env=s.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        wait_for(lambda: json.loads(settings.read_text()).get('compressor', {}).get('enabled') is True,
                 'the compressor saved', transient=(FileNotFoundError, ValueError))
        wait_for(lambda: try_lock(settings.with_suffix('.lock')), 'the settings lock released while waiting')
        assert writer.poll() is None, 'the writer no longer waits for BigSound\'s lock'
        _, err = writer.communicate(timeout=30)
        elapsed = time.monotonic() - start
    print(f'Lock order: refused after {elapsed:.1f} s: {err.strip().splitlines()[-1]}')
    assert writer.returncode != 0 and 'is locked' in err and 'settings are saved' in err, err
    assert elapsed < 15, elapsed
    assert every_entry(s) == before, every_entry(s)
    microphone_cli(s, 'set', 'compressor', 'on')
    wait_for(lambda: every_entry(s)['params']['bigloud:amount'] > 0, 'the compressor published by the next write')
    microphone_cli(s, 'set', 'compressor', 'off')
    microphone_cli(s, 'set', 'mic-intensity', '100')


def chain_cli(s, *args):
    """`biglinux-microphone-cli microphone args`, which must succeed; its stdout."""
    result = microphone_cli(s, 'microphone', *args)
    assert result.returncode == 0, (args, result.stderr)
    return result.stdout


def written(s, name):
    """The mirror's entry `name`, as written: pw-dump prints numbers with 6 digits; None for none."""
    said = s.run('pw-metadata', '-n', DEVICES, '0', name)
    start = said.find("value:'")
    if start < 0:
        return None
    return json.loads(said[start + len("value:'"):said.rindex("' type:")])


def own_entry(s, key):
    """Microphone `key`'s own entry in the mirror, as written; None for none."""
    return written(s, f'capture.{key}')


def shown_every(s):
    """What `biglinux-microphone-cli show` prints: the settings every microphone without its own follows."""
    result = microphone_cli(s, 'show')
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def check_dragged_every(s):
    """A slider of every microphone's filters dragged as the window drags
    it: each step's entry, which render prints, written into the shared
    entry moves the controls of each microphone without its own, loading no
    graph again; set with two settings then keeps the last step, and show
    reads it."""
    loads = graph_loads(s)
    rendered = None
    for percent in (90, 70, 50):
        result = microphone_cli(s, 'render', 'mic-intensity', str(percent))
        assert result.returncode == 0, result.stderr
        rendered = json.loads(result.stdout)
        # Untyped, as the window writes it: pw-dump would round a typed entry's numbers to 6 digits.
        s.run('pw-metadata', '-n', DEVICES, '0', EVERY, result.stdout.strip())
        wanted = rendered['params'][ATTENUATION]
        for name in (MONO_MIC, STEREO_MIC):
            wait_for(lambda name=name, wanted=wanted: abs(s.controls(name).get(ATTENUATION, 0) - wanted) < 1e-3,
                     f'{name} at {percent}%')
    assert graph_loads(s) == loads, f'{graph_loads(s) - loads} graphs loaded while dragging'
    result = microphone_cli(s, 'set', 'model', 'dfn3', 'mic-intensity', '50')
    assert result.returncode == 0, result.stderr
    assert written(s, EVERY) == rendered, (written(s, EVERY), rendered)
    shown = shown_every(s)
    assert (shown['chain']['mic-intensity'], shown['chain']['own']) == (50, False), shown
    refused = microphone_cli(s, 'set', 'mic-intensity', '30', 'model', 'nonsense')
    assert refused.returncode != 0 and shown_every(s) == shown, 'a refused pair changed the settings'
    microphone_cli(s, 'set', 'mic-intensity', '100')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'every microphone at full strength again')
    print(f'Drag of every microphone: 3 steps moved the controls with {graph_loads(s) - loads} graph loads; '
          'set kept the last, all or none')


def check_every_preset(s):
    """Podcast, as the window applies it, shapes every microphone's
    equalizer with the engine's podcast curve (oracle: its bands in
    config/equalizer.rs); Natural takes the equalizer out again."""
    podcast = [5, 5, 10, 5, 0, 5, 10, 5, 0, -5]
    result = microphone_cli(s, 'set', 'mic-eq-preset', 'podcast', 'mic-equalizer', 'on')
    assert result.returncode == 0, result.stderr
    wait_for(lambda: [s.controls(MONO_MIC).get(f'eq{n}:Gain') for n in range(1, 11)] == podcast,
             'the podcast curve in the mono microphone')
    shown = shown_every(s)['chain']
    assert (shown['mic-equalizer'], shown['mic-eq-preset']) == (True, 'podcast'), shown
    result = microphone_cli(s, 'set', 'mic-eq-preset', 'flat', 'mic-equalizer', 'off')
    assert result.returncode == 0, result.stderr
    wait_for(lambda: all(s.controls(MONO_MIC).get(f'eq{n}:Gain') == 0 for n in range(1, 11)),
             'a flat equalizer in the mono microphone')
    print('Preset: Podcast shapes every microphone with its curve, Natural takes it out')


def deessed(s, name):
    """The de-esser's threshold and ratio in the Props of node `name`; None for a control it lacks."""
    controls = s.controls(name)
    return controls.get(DEESSER_THRESHOLD), controls.get(DEESSER_RATIO)


def check_deesser(s):
    """The de-esser switched on by the command line reaches every
    microphone without an entry of its own as BigDeEsser's controls, and
    its intensity dragged as the window drags it moves them with no graph
    loaded again (oracle: pipeline::capture's mapping, 50 % is -30 dBFS at
    5.5:1, 0 % -20 dBFS at 3:1, 100 % -40 dBFS at 8:1); off it is ratio 1."""
    loads = graph_loads(s)
    result = microphone_cli(s, 'set', 'deesser', 'on')
    assert result.returncode == 0, result.stderr
    steps = [('set', (-30, 5.5))]
    for percent, wanted in ((0, (-20, 3)), (100, (-40, 8))):
        result = microphone_cli(s, 'render', 'deesser-intensity', str(percent))
        assert result.returncode == 0, result.stderr
        s.run('pw-metadata', '-n', DEVICES, '0', EVERY, result.stdout.strip())
        steps.append((f'{percent} %', wanted))
        for name in (MONO_MIC, STEREO_MIC):
            wait_for(lambda name=name, wanted=wanted: deessed(s, name) == wanted, f'{name} de-essed at {percent} %')
    assert graph_loads(s) == loads, f'{graph_loads(s) - loads} graphs loaded while dragging the de-esser'
    result = microphone_cli(s, 'set', 'deesser', 'off', 'deesser-intensity', '50')
    assert result.returncode == 0, result.stderr
    for name in (MONO_MIC, STEREO_MIC):
        wait_for(lambda name=name: deessed(s, name) == (-30, 1), f'{name} with the de-esser off')
    shown = shown_every(s)['chain']
    assert (shown['deesser'], shown['deesser-intensity']) == (False, 50), shown
    print(f'De-esser: {len(steps)} steps moved its controls in both microphones with {graph_loads(s) - loads} '
          'graph loads; off it plays ratio 1')


def check_deesser_fault(s):
    """A mark of BigDeEsser keeps every microphone's graph out and
    capturing names it, as the noise filter's mark does; reset-faults
    brings the graph back."""
    wait_for(lambda: deessed(s, MONO_MIC)[1] is not None, 'the de-esser in the mono microphone')
    s.set_entry(f'fault.{DEESSER_LABEL}', 1)
    refused = {'graph': 'original', 'fault': DEESSER_LABEL}
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == refused, 'capturing tells the de-esser failed')
    wait_for(lambda: not s.controls(MONO_MIC) and not s.controls(STEREO_MIC), 'no microphone filtered')
    assert s.cli('reset-faults') == DEESSER_LABEL
    wait_for(lambda: deessed(s, MONO_MIC)[1] is not None, 'the graph back after reset-faults')
    print('Faults: a mark of big_deesser keeps the microphones unfiltered until reset-faults')


def own_entries(s):
    """The keys of the microphones with an entry of their own in the mirror."""
    return {key.removeprefix('capture.') for key in s.metadata(DEVICES) if key.startswith('capture.')}


def kept_chains(s):
    """The keys of the microphones whose own chain BigSound's file keeps."""
    path = s.config / 'bigsound/microphone-chains.json'
    return set(json.loads(path.read_text())['microphones']) if path.exists() else set()


def graph_loads(s):
    """How many graphs processing.lua has loaded into a converter, by its log."""
    return (s.tmp / 'wireplumber.log').read_text(errors='replace').count('loading the BigSound graph')


def source_percent(s, name):
    """The volume pactl reads on source `name`, in percent."""
    source = next(row for row in json.loads(s.run('pactl', '-f', 'json', 'list', 'sources'))
                  if row['name'] == name)
    return int(next(iter(source['volume'].values()))['value_percent'].rstrip('%'))


def check_listen_back(s):
    """`listen-back <node.name>` delays that microphone into the output in
    use, beside a reader that keeps it pulled (oracle: the links pw-dump
    shows). Its input closing, as the window's exit closes it, a crash
    included, stops all three nodes and leaves no file behind; so does
    SIGTERM; a name no microphone has is refused."""
    every = {'biglinux-mic-monitor-capture', 'biglinux-mic-monitor'}

    def present():
        return {o['info']['props'].get('node.name') for o in s.node_objects()} & every

    refused = microphone_cli(s, 'listen-back', 'qa-no-such-microphone')
    assert refused.returncode == 1 and 'qa-no-such-microphone is no real microphone' in refused.stderr, \
        refused.stderr
    sink = s.run('pactl', 'get-default-sink').strip()
    command = [str(s.target / 'biglinux-microphone-cli'), 'listen-back', MONO_MIC]
    listening = subprocess.Popen(command, env=s.env, stdin=subprocess.PIPE, stderr=subprocess.PIPE)
    wait_for(lambda: present() == every, 'the listen-back nodes')
    wait_for(lambda: MONO_MIC in links_into(s, 'biglinux-mic-monitor-capture')
             and 'biglinux-mic-monitor' in links_into(s, sink), 'the microphone delayed into the output')
    listening.stdin.close()
    assert listening.wait(timeout=10) == 0, listening.stderr.read()
    wait_for(lambda: not present(), 'the listen-back gone with its input')
    listening = subprocess.Popen(command, env=s.env, stdin=subprocess.PIPE)
    wait_for(lambda: present() == every, 'the listen-back again')
    listening.terminate()
    listening.wait(timeout=10)
    listening.stdin.close()
    wait_for(lambda: not present(), 'the listen-back gone on SIGTERM')
    leftovers = list(s.runtime.glob('biglinux-microphone-listen-back-*'))
    assert not leftovers, leftovers
    print(f'Listen back: {MONO_MIC} delayed into {sink}, gone when its input closes and on SIGTERM')


def record_voice(s, cancel=False):
    """`voice-print record` of the pipe microphone, its input held open as a
    window holds it: the exit status, the steps it printed, and what
    capturing told of the microphone while it listened. With `cancel`,
    SIGTERM once it listens."""
    command = [str(s.target / 'biglinux-microphone-cli'), 'voice-print', 'record', PIPE_MIC]
    steps, told = [], None
    deadline = time.monotonic() + 30
    with open(s.tmp / 'voice-print.log', 'ab') as log, \
            subprocess.Popen(command, env=s.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log,
                             encoding='utf-8') as recording:
        # Read on a thread of its own, so a recorder that stops talking but
        # keeps its output open fails the check instead of holding it.
        lines = queue.Queue()

        def read():
            for line in recording.stdout:
                lines.put(line)
            lines.put(None)
        threading.Thread(target=read, daemon=True).start()
        try:
            while True:
                try:
                    line = lines.get(timeout=max(0.0, deadline - time.monotonic()))
                except queue.Empty:
                    raise AssertionError(f'voice-print record said nothing for 30 s after {steps[-1:]}') from None
                if line is None:
                    break
                steps.append(json.loads(line))
                if steps[-1]['step'] == 'listening' and told is None:
                    told = (s.capturing() or {}).get(PIPE_MIC)
                    if cancel:
                        recording.terminate()
            status = recording.wait(timeout=max(1, deadline - time.monotonic()))
        finally:
            if recording.poll() is None:
                recording.kill()
                recording.wait()
    return status, steps, told


def voxlock_voice_recorded(s, voice):
    """Record the voice into `voice` and return its seconds: the pipe
    microphone unfiltered while it listens, the file whole and the owner's
    alone; a cancelled recording then leaves it as it is."""
    status, steps, told = record_voice(s)
    assert status == 0 and steps[0] == {'step': 'preparing'} and steps[-1]['step'] == 'saved', (status, steps[-3:])
    listened = [step for step in steps if step['step'] == 'listening']
    assert listened and told == {'graph': 'original'}, (told, steps[:3])
    seconds = steps[-1]['voice_seconds']
    assert 3 <= seconds <= 6 and listened[-1]['elapsed_seconds'] <= 20, steps[-2:]
    assert voice.stat().st_size == round(seconds * 16000) * 4, (voice.stat().st_size, seconds)
    assert (voice.stat().st_mode & 0o777, voice.parent.stat().st_mode & 0o777) == (0o600, 0o700)
    assert [entry.name for entry in voice.parent.iterdir()] == ['voice.f32']
    kept = voice.read_bytes()
    status, steps, _ = record_voice(s, cancel=True)
    assert status == 14 and steps[-1] == {'step': 'failed', 'cause': 'cancelled'}, (status, steps[-2:])
    assert voice.read_bytes() == kept and [entry.name for entry in voice.parent.iterdir()] == ['voice.f32']
    return seconds


def voxlock_refused_then_back(s, voice):
    """With the pipe microphone on Only my voice: a mark of VoxLock's plugin
    leaves the microphones unfiltered until reset-faults, and with the voice
    file out of its place DFN3 plays alone and capturing says why."""
    s.set_entry(VOXLOCK_MARK, 1)
    refused = {'graph': 'original', 'fault': VOXLOCK_LABEL}
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC) == refused, 'capturing tells the VoxLock fault')
    wait_for(lambda: not s.controls(PIPE_MIC) and not s.controls(MONO_MIC), 'no microphone on the marked plugin')
    assert s.cli('reset-faults') == VOXLOCK_LABEL
    wait_for(lambda: RAW_LEAD in s.controls(PIPE_MIC), "VoxLock's graph back after the reset")

    aside = s.tmp / 'voice.aside'
    voice.rename(aside)
    assert microphone_cli(s, 'apply').returncode == 0
    assert (every_entry(s)['model'], every_entry(s)['fallback']) == ('dfn3', VOICE_MISSING), every_entry(s)
    missing = {'graph': 'voice', 'model': 'dfn3', 'fallback': VOICE_MISSING}
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC) == missing, 'capturing tells the missing voice')
    wait_for(lambda: s.controls(PIPE_MIC).get(ATTENUATION) is not None and RAW_LEAD not in s.controls(PIPE_MIC),
             'DFN3 without VoxLock')
    aside.rename(voice)
    assert microphone_cli(s, 'apply').returncode == 0


def voxlock_voice_deleted(s, voice):
    """With every microphone on Only my voice and the mono one on its own
    chain with it: `voice-print delete` turns it off in both, the own
    chain's other choices kept, and removes the file."""
    chain_cli(s, 'set', MONO_MIC, 'only-my-voice', 'on', 'compressor', 'on')
    deleted = microphone_cli(s, 'voice-print', 'delete')
    assert deleted.returncode == 0 and not voice.exists(), deleted.stderr
    shown = json.loads(chain_cli(s, 'show', MONO_MIC))[MONO_MIC]
    assert (shown_every(s)['chain']['only-my-voice'], shown['only-my-voice'], shown['model'], shown['own'],
            shown['compressor']) == (False, False, 'dfn3', True, True), (shown_every(s), shown)
    for name in (PIPE_MIC, MONO_MIC):
        wait_for(lambda name=name: (s.capturing() or {}).get(name) == {'graph': 'voice', 'model': 'dfn3'},
                 f'{name} back on DFN3')
    chain_cli(s, 'reset', MONO_MIC)


def check_voxlock(s):
    """Only my voice, VoxLock, from the voice to a fault. Without a voice
    turning it on is refused; `voice-print record` hears the pipe
    microphone's buzz with its filters out and saves it for the owner alone
    (oracle: the file's mode and size, 16 kHz f32), and a cancelled one
    leaves it. On, it loads VoxLock after DFN3 in mono and stereo
    microphones, and alone with the noise filter off (oracle: a control
    only each plugin has, in each converter's Props). A mark of its plugin
    keeps the graph out until reset-faults; without the voice file DFN3
    plays alone and capturing says why; `voice-print delete` turns it off
    in every chain and removes the file."""
    if not VOXLOCK_PLUGIN.exists():
        print(f'VoxLock: skipped, {VOXLOCK_PLUGIN} is not installed (the optional package voxlock-native)')
        return None
    echo = shown_every(s)['echo']
    assert microphone_cli(s, 'set', 'echo', 'off', 'mic', 'on', 'denoiser', 'on', 'model', 'dfn3').returncode == 0
    dfn3 = {'graph': 'voice', 'model': 'dfn3'}
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC) == dfn3, 'the pipe microphone on DFN3')
    standing = json.loads(microphone_cli(s, 'voice-print', 'show').stdout)
    assert standing['installed'] is True and standing['voice'] is False, standing
    if not standing['realtime']:
        microphone_cli(s, 'set', 'echo', echo)
        print(f'VoxLock: skipped, this computer does not run it in real time: {standing}')
        return None
    refused = microphone_cli(s, 'set', 'only-my-voice', 'on')
    assert refused.returncode == 12 and 'voxlock-no-voice' in refused.stderr, (refused.returncode, refused.stderr)
    assert shown_every(s)['chain']['only-my-voice'] is False

    voice = s.tmp / 'data/voxlock-native/voice.f32'
    seconds = voxlock_voice_recorded(s, voice)
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC) == dfn3, 'the filters back after the recording')

    # A converter reports its graph's controls only once it ran, and the
    # recorders of earlier checks may be gone.
    recorders = [s.start(['pw-record', '--target', name, os.devnull], f'recorder-voxlock-{name}')
                 for name in (PIPE_MIC, MONO_MIC, STEREO_MIC)]
    for name in (PIPE_MIC, MONO_MIC, STEREO_MIC):
        wait_for(lambda name=name: s.node_state(name) == 'running', f'{name} running')
    chosen = microphone_cli(s, 'set', 'only-my-voice', 'on', 'mic-intensity', '50')
    assert chosen.returncode == 0, chosen.stderr
    voxlock = {'graph': 'voice', 'model': 'dfn3-voxlock'}
    for name in (PIPE_MIC, MONO_MIC, STEREO_MIC):
        wait_for(lambda name=name: (s.capturing() or {}).get(name) == voxlock, f'{name} on DFN3 then VoxLock')
        wait_for(lambda name=name: s.controls(name).get(RAW_LEAD) == 1919, f"VoxLock after DFN3 in {name}")
        assert ATTENUATION in s.controls(name), s.controls(name)
    assert 'mixdown:Gain 1' in s.controls(STEREO_MIC) and 'mixdown:Gain 1' not in s.controls(MONO_MIC)
    assert microphone_cli(s, 'set', 'denoiser', 'off').returncode == 0
    for name in (PIPE_MIC, MONO_MIC, STEREO_MIC):
        wait_for(lambda name=name: (s.capturing() or {}).get(name) == {'graph': 'voice', 'model': 'voxlock'},
                 f'{name} on VoxLock alone')
        wait_for(lambda name=name: s.controls(name).get(RAW_LEAD) == 0 and ATTENUATION not in s.controls(name),
                 f"VoxLock alone in {name}")
    assert microphone_cli(s, 'set', 'denoiser', 'on').returncode == 0

    voxlock_refused_then_back(s, voice)
    wait_for(lambda: (s.capturing() or {}).get(PIPE_MIC) == voxlock, 'VoxLock again with the voice back')

    kept = s.tmp / 'voice.kept'
    shutil.copy2(voice, kept)
    voxlock_voice_deleted(s, voice)
    for recorder in recorders:
        recorder.terminate()
        recorder.wait(timeout=5)
    assert microphone_cli(s, 'set', 'echo', echo, 'mic-intensity', '100').returncode == 0
    wait_for(lambda: not s.canary_counts(), 'every start counted clean')
    print(f'VoxLock: {seconds:.1f} s of voice recorded unfiltered and kept private, a cancelled recording left it; '
          'it loaded VoxLock after DFN3 and alone in mono and stereo, a mark refused it, a missing voice played '
          'DFN3 alone with its reason, delete turned it off in every chain')
    return kept


def calibrations(s):
    """What the microphone app's settings keep of each microphone's calibration, by node.name."""
    settings = s.config / 'biglinux-microphone/settings.json'
    saved = json.loads(settings.read_text()) if settings.exists() else {}
    return saved.get('mic_calibration', {}).get('devices', {})


def check_calibration_named(s):
    """`calibrate quick <node.name>` levels that microphone while another is
    the default one. A tone is no voice: the pass saves nothing and leaves
    the volume where it found it (oracle: the settings file and pactl).
    SIGTERM ends a pass as a failure that puts the volume back, and a name
    no microphone has is refused."""
    default = s.run('pactl', 'get-default-source').strip()
    s.run('pactl', 'set-default-source', STEREO_MIC)
    refused = microphone_cli(s, 'calibrate', 'quick', 'qa-no-such-microphone')
    assert refused.returncode == 1 and 'qa-no-such-microphone is no real microphone' in refused.stderr, \
        refused.stderr
    s.run('pactl', 'set-source-volume', MONO_MIC, '40%')
    before = calibrations(s)
    silent = microphone_cli(s, 'calibrate', 'quick', MONO_MIC)
    # After the canceler checks WirePlumber can take longer than the pass
    # to link the meter's stream; a pass that got no audio fails as such.
    assert silent.returncode == 1, (silent.stdout, silent.stderr)
    if 'the microphone sent no audio' not in silent.stderr:
        assert 'no speech was heard' in silent.stderr, (silent.stdout, silent.stderr)
        report = json.loads(silent.stdout)
        assert report['device'] == MONO_MIC and report['heard_speech'] is False, report
    assert calibrations(s) == before and source_percent(s, MONO_MIC) == 40, (calibrations(s), source_percent(s, MONO_MIC))
    cancelled = s.start([str(s.target / 'biglinux-microphone-cli'), 'calibrate', 'quick', MONO_MIC], 'calibrate')
    time.sleep(3)
    cancelled.terminate()
    assert cancelled.wait(timeout=10) == 1
    said = (s.tmp / 'calibrate.log').read_text(errors='replace')
    assert 'error: calibration cancelled' in said, said
    assert calibrations(s) == before and source_percent(s, MONO_MIC) == 40
    s.run('pactl', 'set-default-source', default)
    print(f'Calibration: {MONO_MIC} measured beside the default one, nothing saved for a tone, SIGTERM cancels')


def check_level_range_named(s):
    """`level-range <low> <high> <node.name>` keeps the range the level
    daemon follows the voice inside for that microphone, not the default
    one, and `level-range off <node.name>` drops it (oracle: the settings
    file); a name no microphone has is refused."""
    default = s.run('pactl', 'get-default-source').strip()
    s.run('pactl', 'set-default-source', STEREO_MIC)
    kept = calibrations(s).get(STEREO_MIC)
    drawn = microphone_cli(s, 'level-range', '90', '210', MONO_MIC)
    assert drawn.returncode == 0, drawn.stderr
    mono = calibrations(s)[MONO_MIC]
    assert abs(mono['min_volume'] - .9) < 1e-6 and abs(mono['max_volume'] - 2.1) < 1e-6, mono
    assert calibrations(s).get(STEREO_MIC) == kept, calibrations(s)
    dropped = microphone_cli(s, 'level-range', 'off', MONO_MIC)
    assert dropped.returncode == 0, dropped.stderr
    mono = calibrations(s)[MONO_MIC]
    assert mono.get('min_volume') is None and mono.get('max_volume') is None, mono
    refused = microphone_cli(s, 'level-range', 'off', 'qa-no-such-microphone')
    assert refused.returncode == 1 and 'qa-no-such-microphone is no real microphone' in refused.stderr, \
        refused.stderr
    s.run('pactl', 'set-default-source', default)
    print(f'Level range: drawn and dropped for {MONO_MIC} beside the default one, an unknown name refused')


def check_own_chains(s):
    """A microphone with its own chain plays it while another follows the
    app (oracle: each converter's Props); the entries in the mirror are the
    file's, the app's changes leave them alone, and reset brings the app's
    back."""
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the app at full strength')
    chain_cli(s, 'set', MONO_MIC, 'model', 'dpdfnet')
    # DPDFNet at full strength attenuates 48 dB, DFN3 30 dB.
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 48, 'the mono microphone on its own model')
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == {'graph': 'voice', 'model': 'dpdfnet'},
             'capturing its model')
    assert s.controls(STEREO_MIC)[ATTENUATION] == 30 and s.capturing()[STEREO_MIC]['model'] == 'dfn3'
    assert own_entries(s) == kept_chains(s) == {MONO_MIC}, (own_entries(s), kept_chains(s))
    shown = json.loads(chain_cli(s, 'show', MONO_MIC, STEREO_MIC))
    assert (shown[MONO_MIC]['own'], shown[MONO_MIC]['model']) == (True, 'dpdfnet'), shown
    assert (shown[STEREO_MIC]['own'], shown[STEREO_MIC]['model']) == (False, 'dfn3'), shown
    microphone_cli(s, 'set', 'mic-intensity', '50')
    wait_for(lambda: abs(s.controls(STEREO_MIC).get(ATTENUATION, 0) - 8.3) < 1e-3, 'the app at half strength')
    assert s.controls(MONO_MIC)[ATTENUATION] == 48 and own_entries(s) == {MONO_MIC}
    print('Own chain: the mono microphone plays DPDFNet while the stereo one follows the app, and the app\'s '
          'change leaves it alone')
    check_dragged_chain(s)
    check_socket_chain(s)
    chain_cli(s, 'reset', MONO_MIC)
    chain_cli(s, 'reset', INTERNAL)
    wait_for(lambda: abs(s.controls(MONO_MIC).get(ATTENUATION, 0) - 8.3) < 1e-3, 'the app back on the mono')
    assert own_entries(s) == kept_chains(s) == set(), (own_entries(s), kept_chains(s))
    assert not json.loads(chain_cli(s, 'show', MONO_MIC))[MONO_MIC]['own']
    microphone_cli(s, 'set', 'mic-intensity', '100')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the app at full strength again')
    print('Back to default: reset drops the own chain and the app\'s settings play again')


def check_dragged_chain(s):
    """A slider dragged as the window drags it: each step's entry, which
    render prints, written into the mirror moves the controls without
    loading a graph again; set then keeps the last step in the file."""
    loads = graph_loads(s)
    rendered = None
    for percent in (90, 70, 50, 40):
        rendered = json.loads(chain_cli(s, 'render', MONO_MIC, 'mic-intensity', str(percent)))
        s.set_entry(f'capture.{MONO_MIC}', rendered)
        wanted = rendered['params'][ATTENUATION]
        wait_for(lambda wanted=wanted: abs(s.controls(MONO_MIC).get(ATTENUATION, 0) - wanted) < 1e-3,
                 f'the mono microphone at {percent}%')
    assert graph_loads(s) == loads, f'{graph_loads(s) - loads} graphs loaded while dragging'
    chain_cli(s, 'set', MONO_MIC, 'mic-intensity', '40')
    assert own_entry(s, MONO_MIC) == rendered, (own_entry(s, MONO_MIC), rendered)
    assert json.loads(chain_cli(s, 'show', MONO_MIC))[MONO_MIC]['mic-intensity'] == 40
    print(f'Drag: 4 steps moved the controls with {graph_loads(s) - loads} graph loads; set kept the last')


def check_socket_chain(s):
    """A chain of the card's internal microphone: switching to the jack
    plays the app's settings, and back the internal one's."""
    amount = 'bigloud:amount'
    chain_cli(s, 'set', INTERNAL, 'compressor', 'on', 'compressor-intensity', '100')
    wait_for(lambda: s.controls(CARD_MIC).get(amount, 0) > 0, 'the compressor of the internal microphone')
    s.run('pactl', 'set-source-port', CARD_MIC, 'analog-input-mic')
    wait_for(lambda: s.controls(CARD_MIC).get(amount) == 0, "the app's settings on the jack")
    shown = json.loads(chain_cli(s, 'show', INTERNAL, JACK))
    assert shown[INTERNAL]['own'] and not shown[JACK]['own'], shown
    s.run('pactl', 'set-source-port', CARD_MIC, 'analog-input-internal-mic')
    wait_for(lambda: s.controls(CARD_MIC).get(amount, 0) > 0, 'the internal microphone\'s compressor again')
    print('Socket: the internal microphone keeps its own compressor across a switch to the jack and back')


def check_sync_renders_chains(s):
    """WirePlumber's state lost: bigsound sync renders every kept chain
    again, the same entries as before."""
    chain_cli(s, 'set', MONO_MIC, 'model', 'dpdfnet')
    chain_cli(s, 'set', INTERNAL, 'compressor', 'on')
    before = {key: own_entry(s, key) for key in own_entries(s)}
    assert set(before) == {MONO_MIC, INTERNAL}, before
    wireplumber = next(p for p in s.children if p.args == ['wireplumber'] and p.poll() is None)
    wireplumber.kill()
    wireplumber.wait(timeout=5)
    (s.tmp / f'state/wireplumber/{DEVICES}').unlink(missing_ok=True)
    s.start_wireplumber()
    wait_for(lambda: not own_entries(s), 'a mirror without the chains')
    result = bigsound_sync(s)
    assert result.returncode == 0, result.stderr
    after = {key: own_entry(s, key) for key in own_entries(s)}
    assert after == before, (after, before)
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == own_entry(s, MONO_MIC)['params'][ATTENUATION],
             'the mono microphone on its chain again')
    print(f'Sync: {len(after)} chains rendered again after WirePlumber lost its state')
    for key in (MONO_MIC, INTERNAL):
        chain_cli(s, 'reset', key)
    assert own_entries(s) == kept_chains(s) == set(), (own_entries(s), kept_chains(s))
    # The graphs started again in this run of WirePlumber.
    wait_for(lambda: not s.canary_counts(), 'every start counted clean')


def check_fault_blocks_microphones(s):
    """A fault file of the noise filter: notify-faults marks its plugin in
    the mirror, every microphone drops the graph and stays without it once
    the file is gone, and `bigsound reset-faults` brings it back."""
    s.set_entry(f'capture.{MONO_MIC}', {'graph': 'voice', 'params': {ATTENUATION: 30}})
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the mono microphone filtered')
    faults = s.runtime / 'bigsound/faults'
    faults.mkdir(mode=0o700, parents=True, exist_ok=True)
    # Named after a process that runs: this one.
    fault = faults / f'{os.getpid()}-7f00aa'
    fault.write_bytes(DFN3_LABEL.encode())
    notifier = s.start([str(s.target / 'bigsound'), 'notify-faults'], 'notify-faults')
    wait_for(lambda: str(s.metadata(DEVICES).get(MARK)) == '1', 'the plugin marked failed')
    refused = {'graph': 'original', 'fault': DFN3_LABEL}
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == refused, 'capturing tells the fault')
    wait_for(lambda: not s.controls(MONO_MIC) and not s.controls(TONE_SOURCE), 'no microphone filtered')
    fault.unlink()
    notifier.wait(timeout=10)
    time.sleep(1)
    assert str(s.metadata(DEVICES).get(MARK)) == '1' and not s.controls(MONO_MIC), 'the mark went with the file'
    assert s.cli('reset-faults') == DFN3_LABEL
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the filter back after the reset')
    assert MARK not in s.metadata(DEVICES)
    print('Faults: a fault file marks the noise filter, which no microphone loads until reset-faults clears it')


def check_entry_words(s):
    """A microphone's entry is text a file holds: a model no graph has loads
    the default one, only a short word is taken as its fallback, and only
    finite numbers as its controls."""
    key = f'capture.{MONO_MIC}'
    s.set_entry(key, {'graph': 'voice', 'model': 'rnnoise', 'params': {ATTENUATION: 20}})
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == {'graph': 'voice', 'model': 'dfn3'},
             'an unknown model told as the default')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 20, 'the default graph in the microphone')
    # Each word tells otherwise than the one before it, so each wait sees its own.
    for word, taken in ((VOICE_MISSING, True), ('x' * 65, False), (VOICE_MISSING, True), (7, False)):
        s.set_entry(key, {'graph': 'voice', 'model': 'dfn3', 'params': {ATTENUATION: 30}, 'fallback': word})
        told = {'graph': 'voice', 'model': 'dfn3'} | ({'fallback': word} if taken else {})
        wait_for(lambda told=told: (s.capturing() or {}).get(MONO_MIC) == told, f'the fallback {word!r} told')
    gate = s.controls(MONO_MIC)[GATE]
    # JSON has no infinity; SPA JSON reads a number past a float's range as one.
    text = json.dumps({'graph': 'voice', 'params': {ATTENUATION: 20, GATE: 'infinite'}}).replace('"infinite"', '1e39')
    s.run('pw-metadata', '-n', DEVICES, '0', key, text, 'Spa:String:JSON')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 20, 'the finite control beside an infinite one')
    assert s.controls(MONO_MIC)[GATE] == gate, (gate, s.controls(MONO_MIC))
    s.set_entry(key, {'graph': 'voice', 'params': {ATTENUATION: 30}})
    print('Entries: an unknown model loads the default graph; a fallback past 64 bytes or not a word is dropped; '
          'an infinite control is left out')


def check_fault_blocks_output(s):
    """A mark of BigLoud: the output in use plays Original sound and says
    why; reset-faults brings the chain back."""
    s.cli('enable')
    s.run('pactl', 'set-default-sink', OUTPUT)
    wait_for(lambda: 'bigloud:amount' in s.controls(OUTPUT), 'the chain in the output')
    s.set_entry('fault.big_loud', 1)
    wait_for(lambda: not any(name.startswith('big') for name in s.controls(OUTPUT)), 'the chain out of the output')
    listening = s.metadata().get('listening', {})
    assert listening.get('graph') == 'original' and listening.get('fault') == 'big_loud', listening
    assert s.cli('reset-faults') == 'big_loud'
    wait_for(lambda: 'bigloud:amount' in s.controls(OUTPUT), 'the chain back')
    assert 'fault' not in s.metadata().get('listening', {})
    s.cli('disable')
    print('Faults: a mark of big_loud keeps the chain out of the output, listening names it, reset-faults ends it')


def canary_count(s):
    """The starts of the noise filter the canary holds; 0 for none."""
    return s.canary_counts().get(DFN3_LABEL, 0)


def crash_and_restart(s, stereo=False):
    """PipeWire killed as a crashing plugin kills it, then the session
    started again with the mono microphone recorded, and before it the
    stereo one when `stereo`."""
    s.pipewire.kill()
    s.pipewire.wait(timeout=5)
    # A killed PipeWire leaves its sockets, which start_audio waits for.
    for socket in ('pipewire-0', 'pipewire-0-manager'):
        (s.runtime / socket).unlink(missing_ok=True)
    for proc in s.children:
        if proc.args[0] in ('wireplumber', 'pipewire-pulse') and proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)
    s.pipewire = s.start_audio()
    common = {'factory.name': 'audiotestsrc', 'media.class': 'Audio/Source', 'device.api': 'alsa',
              'node.driver': True}
    if stereo:
        s.create(**common, **{'node.name': STEREO_MIC, 'audio.position': '[ FL FR ]', 'audio.channels': 2})
    s.create(**common, **{'node.name': MONO_MIC, 'audio.position': '[ MONO ]', 'audio.channels': 1})
    s.start(['pw-record', '--target', MONO_MIC, os.devnull], 'recorder-after-crash')


def mirror_saved(s):
    """Whether WirePlumber's file holds every entry the mirror holds, the switch on: it saves a second after
    the last change, and a WirePlumber killed before restarts with older values. The keys alone match while
    the file still holds an older value."""
    lines = (s.tmp / f'state/wireplumber/{DEVICES}').read_text(encoding='utf-8').splitlines()[1:]
    entries = dict(line.split('=', 1) for line in lines)
    return ({key: as_json(value) for key, value in entries.items()}
            == {key: as_json(value) for key, value in s.metadata(DEVICES).items()}
            and entries.get(SWITCH) == '1')


def check_canceler_canary(s):
    """Two loads of the canceler ended by WirePlumber dying before they
    ran 5 s mark GTCRN failed at the third; the microphone keeps its graph
    and the canceler tells why."""
    told_canceler(s, True, 'speakers', 'the canceler loaded')
    wait_for(lambda: GTCRN_LABEL not in s.canary_counts(), 'a load that ran cleanly uncounted')
    wait_for(lambda: mirror_saved(s), 'the mirror saved')
    for count in (1, 2):
        s.kill_wireplumber()
        wait_for(lambda count=count: s.canary_counts().get(GTCRN_LABEL) == count, f'load {count} counted')
    s.kill_wireplumber()
    refused = {'loaded': False, 'reason': 'fault', 'fault': GTCRN_LABEL}
    wait_for(lambda: canceler(s) == refused, 'the canary marks GTCRN')
    assert str(s.metadata(DEVICES).get(GTCRN_MARK)) == '1' and not s.props_of(CANCELER)
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the graph in the microphone')
    assert GTCRN_LABEL not in s.canary_counts(), s.canary_counts()
    marks = [key for key in s.metadata(DEVICES) if key.startswith('fault.')]
    assert marks == [GTCRN_MARK], marks
    assert s.cli('reset-faults') == GTCRN_LABEL
    told_canceler(s, True, 'speakers', 'the canceler back after reset-faults')
    assert microphone_cli(s, 'set', 'echo', 'off').returncode == 0
    told_canceler(s, False, 'off', 'the canceler off')
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the graph back in the microphone')
    # The microphone's graph started again in this run of WirePlumber.
    wait_for(lambda: not s.canary_counts(), 'every start counted clean')
    print('Canary: two WirePlumber crashes within 5 s of the canceler loading mark GTCRN at the next load; '
          'reset-faults brings it back')


def check_canary(s):
    """Two starts of the filter ended by a crash before it ran 5 s mark it
    failed at the third; a start that runs 5 s counts no more."""
    s.set_entry(SWITCH, 1)
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the filter in the mono microphone')
    assert canary_count(s) == 0, 'a start that ran cleanly still counts'
    wait_for(lambda: mirror_saved(s), 'the mirror saved')
    for count in (1, 2):
        crash_and_restart(s)
        wait_for(lambda count=count: canary_count(s) == count, f'start {count} counted')
        assert s.canary_counts().get(DEESSER_LABEL) == count, s.canary_counts()
    crash_and_restart(s)
    wait_for(lambda: str(s.metadata(DEVICES).get(MARK)) == '1', 'the canary marks the filter')
    wait_for(lambda: s.node_state(MONO_MIC) == 'running', 'the microphone recorded')
    time.sleep(1)
    assert not s.controls(MONO_MIC), s.controls(MONO_MIC)
    assert (s.capturing() or {}).get(MONO_MIC) == {'graph': 'original', 'fault': DFN3_LABEL}, s.capturing()
    # The starts counted the graph's other plugins too: none of them is
    # left to be marked when the filter comes back.
    assert not s.canary_counts(), s.canary_counts()
    assert s.cli('reset-faults') == DFN3_LABEL
    wait_for(lambda: s.controls(MONO_MIC).get(ATTENUATION) == 30, 'the filter back after reset-faults')
    time.sleep(1)
    marks = [key for key in s.metadata(DEVICES) if key.startswith('fault.')]
    assert not marks, marks
    print('Canary: two crashes within 5 s of the filter starting mark it failed at the next start; '
          'reset-faults brings the whole graph back')


def check_voxlock_canary(s, kept):
    """Two crashes of a graph that holds VoxLock after DFN3 mark VoxLock,
    the optional plugin, and not the noise filter every microphone plays,
    even when a microphone whose own graph holds DFN3 alone comes first;
    the voice `kept` from check_voxlock goes back in its place for it."""
    if kept is None:
        print('Canary: VoxLock skipped with check_voxlock')
        return
    kept.rename(s.tmp / 'data/voxlock-native/voice.f32')
    s.set_entry(f'capture.{MONO_MIC}', {'graph': 'voice', 'model': 'dfn3-voxlock',
                                         'params': {ATTENUATION: 30, RAW_LEAD: 1919}})
    s.set_entry(f'capture.{STEREO_MIC}', {'graph': 'voice', 'model': 'dfn3', 'params': {ATTENUATION: 30}})
    wait_for(lambda: s.controls(MONO_MIC).get(RAW_LEAD) == 1919, 'VoxLock after DFN3 in the mono microphone')
    wait_for(lambda: VOXLOCK_LABEL not in s.canary_counts(), 'a start that ran cleanly uncounted')
    wait_for(lambda: mirror_saved(s), 'the mirror saved')
    for count in (1, 2):
        crash_and_restart(s, stereo=True)
        wait_for(lambda count=count: s.canary_counts().get(VOXLOCK_LABEL) == count, f'start {count} counted')
    crash_and_restart(s, stereo=True)
    wait_for(lambda: str(s.metadata(DEVICES).get(VOXLOCK_MARK)) == '1', 'the canary marks VoxLock')
    assert MARK not in s.metadata(DEVICES), s.metadata(DEVICES)
    refused = {'graph': 'original', 'fault': VOXLOCK_LABEL}
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == refused, 'capturing tells the VoxLock fault')
    assert s.capturing().get(STEREO_MIC) == {'graph': 'voice', 'model': 'dfn3'}, s.capturing()
    assert s.cli('reset-faults') == VOXLOCK_LABEL
    wait_for(lambda: s.controls(MONO_MIC).get(RAW_LEAD) == 1919, 'VoxLock back after reset-faults')
    s.set_entry(f'capture.{MONO_MIC}', None)
    s.set_entry(f'capture.{STEREO_MIC}', None)
    print('Canary: two crashes of a graph holding VoxLock after DFN3 mark VoxLock, not the noise filter, '
          'with another microphone on DFN3 alone seen first')


def check_canceler_voxlock_canary(s, kept):
    """While the canceler's converter holds a graph of VoxLock, two
    WirePlumber crashes within 5 s of its load mark VoxLock, not GTCRN: the
    canceler loads again and the microphone plays without the graph. Runs
    after check_voxlock_canary, which put the voice back."""
    if kept is None:
        print('Canary: VoxLock in the canceler skipped with check_voxlock')
        return
    s.run('pactl', 'set-default-source', MONO_MIC)
    s.set_entry(f'capture.{MONO_MIC}', {'graph': 'voice', 'model': 'dfn3-voxlock',
                                         'params': {ATTENUATION: 30, RAW_LEAD: 1919}})
    s.set_entry(ECHO_CANCEL, {'mode': 'on'})
    told_canceler(s, True, 'on', 'the canceler loaded')
    wait_for(lambda: s.controls(CANCELER).get(RAW_LEAD) == 1919, 'VoxLock after DFN3 in the canceler')
    wait_for(lambda: not s.canary_counts(), 'every start counted clean')
    wait_for(lambda: mirror_saved(s), 'the mirror saved')
    for count in (1, 2):
        s.kill_wireplumber()
        wait_for(lambda count=count: s.canary_counts().get(GTCRN_LABEL) == count
                 and s.controls(CANCELER).get(RAW_LEAD) == 1919, f'load {count} counted with VoxLock in it')
    s.kill_wireplumber()
    wait_for(lambda: str(s.metadata(DEVICES).get(VOXLOCK_MARK)) == '1', 'the canary marks VoxLock')
    assert GTCRN_MARK not in s.metadata(DEVICES), s.metadata(DEVICES)
    told_canceler(s, True, 'on', 'the canceler loaded again')
    refused = {'graph': 'original', 'fault': VOXLOCK_LABEL}
    wait_for(lambda: (s.capturing() or {}).get(MONO_MIC) == refused, 'capturing tells the VoxLock fault')
    assert s.cli('reset-faults') == VOXLOCK_LABEL
    s.set_entry(ECHO_CANCEL, None)
    told_canceler(s, False, 'off', 'the canceler off')
    s.set_entry(f'capture.{MONO_MIC}', None)
    print('Canary: two WirePlumber crashes while the canceler holds a graph of VoxLock mark VoxLock, not GTCRN')


def silence_wav(seconds):
    """A stereo 16-bit WAV of `seconds` of silence."""
    data = bytes(4 * RATE * seconds)
    return struct.pack('<4sI4s4sIHHIIHH4sI', b'RIFF', 36 + len(data), b'WAVE', b'fmt ', 16, 1, 2, RATE,
                       4 * RATE, 4, 16, b'data', len(data)) + data


def scenario(s):
    s.pipewire = s.start_audio()
    s.assert_no_alsa_path()
    check_capture_loop(s)
    check_stall_isolated(s)
    s.run('pw-metadata', '-n', 'settings', '0', 'clock.force-quantum', '0')
    microphones(s)
    check_switch_absent(s)
    check_graph_per_microphone(s)
    check_route_rekeys(s)
    check_noise_floor(s)
    check_fault_blocks_microphones(s)
    check_entry_words(s)
    check_fault_blocks_output(s)
    check_switch_off(s)
    check_default_user(s)
    check_settings_publish(s)
    check_lock_order(s)
    check_own_chains(s)
    check_dragged_every(s)
    check_every_preset(s)
    check_deesser(s)
    check_deesser_fault(s)
    check_canceler(s)
    check_reference_physical(s)
    check_canceler_auto(s)
    check_canceler_reprime(s)
    check_canceler_refuses_text(s)
    check_canceler_fault(s)
    check_canceler_canary(s)
    check_filtered_from_capturing(s)
    check_calibration_named(s)
    check_level_range_named(s)
    check_listen_back(s)
    kept = check_voxlock(s)
    # Last: they restart the session.
    check_sync_renders_chains(s)
    check_canary(s)
    check_voxlock_canary(s, kept)
    check_canceler_voxlock_canary(s, kept)
    s.assert_no_alsa_path()


def main(target):
    root = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix='bigsound-capture-') as temporary:
        session = Session(target, root, Path(temporary))
        try:
            scenario(session)
        except Exception:
            for name in ('pipewire', 'wireplumber'):
                log = Path(temporary) / f'{name}.log'
                if log.exists():
                    print(f'--- {name}.log', log.read_text(errors='replace')[-4000:], sep='\n', file=sys.stderr)
            raise
        finally:
            session.close()


if __name__ == '__main__':
    if '--private-bus' not in sys.argv:
        raise SystemExit(routing.private_bus(__file__))
    main(Path(sys.argv[1]))
