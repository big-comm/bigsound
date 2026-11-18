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
import importlib.util
import json
import os
import shutil
import struct
import sys
import tempfile
import time
from pathlib import Path

spec = importlib.util.spec_from_file_location('test_routing', Path(__file__).with_name('test-routing.py'))
routing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(routing)
wait_for = routing.wait_for

RATE = 48000
QUANTUM = 1024
# A graph slot of its own: processing.lua's is audioconvert.filter-graph.100,
# which it takes out of an output it sees while processing is off.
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


class Session(routing.AudioSession):
    """A private session with the capture data loop and the test plugin."""

    def __init__(self, target, root, tmp):
        self.plugins_file = tmp / 'test-plugins.bin'
        super().__init__(target, root, tmp, LADSPA_PATH=f'{tmp}:{target}:/usr/lib/ladspa',
                         TEST_PLUGINS_FILE=str(self.plugins_file))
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


def silence_wav(seconds):
    """A stereo 16-bit WAV of `seconds` of silence."""
    data = bytes(4 * RATE * seconds)
    return struct.pack('<4sI4s4sIHHIIHH4sI', b'RIFF', 36 + len(data), b'WAVE', b'fmt ', 16, 1, 2, RATE,
                       4 * RATE, 4, 16, b'data', len(data)) + data


def scenario(s):
    s.start_audio()
    s.assert_no_alsa_path()
    check_capture_loop(s)
    check_stall_isolated(s)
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
