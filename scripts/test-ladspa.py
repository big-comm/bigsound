#!/usr/bin/env python3
"""Exercise the actual shared libraries through their public LADSPA C ABI."""
import ctypes as C
import math
from pathlib import Path
import random
import sys


class Hint(C.Structure):
    _fields_ = [('descriptor', C.c_int), ('low', C.c_float), ('high', C.c_float)]


class Descriptor(C.Structure):
    _fields_ = [('id', C.c_ulong), ('label', C.c_char_p), ('properties', C.c_int),
                ('name', C.c_char_p), ('maker', C.c_char_p), ('copyright', C.c_char_p),
                ('count', C.c_ulong), ('ports', C.POINTER(C.c_int)),
                ('names', C.POINTER(C.c_char_p)), ('hints', C.POINTER(Hint)),
                ('data', C.c_void_p)] + [(n, C.c_void_p) for n in
                ('instantiate', 'connect', 'activate', 'run', 'run_adding',
                 'adding_gain', 'deactivate', 'cleanup')]


def port_index(d, name):
    return next(i for i in range(d.count) if d.names[i] == name.encode())


def check_limiter(d, handle, connect, activate, run, rate):
    """BigLoud: reported latency, and no sample above the ceiling for noise
    with spikes cut into irregular blocks, at each end of the release range
    and the profiles' releases; with the limiter off, the input delayed."""
    ports = {name: port_index(d, name) for name in
             ('amount', 'ceiling_db', 'mix', 'volume_l', 'volume_r', 'release_ms', 'limiter', 'latency',
              'Input_L', 'Input_R', 'Output_L', 'Output_R')}
    release = d.hints[ports['release_ms']]
    # Bounded below and above, default minimum: 5 ms, the nearest hint to 10.
    assert ports['release_ms'] == 10 and release.descriptor == 0x43, 'loud: release_ms hint'
    assert (release.low, release.high) == (5.0, 200.0), 'loud: release_ms range'
    # Bounded 0..1, toggled, default 1.
    assert ports['limiter'] == 11 and d.hints[11].descriptor == 0x244, 'loud: limiter hint'
    buffers = {name: (C.c_float * 1024)() for name in ports}
    for name, port in ports.items():
        connect(handle, port, buffers[name])
    # The highest volume drives the limiter hardest.
    for name, value in (('amount', 1.0), ('ceiling_db', -1.0), ('mix', 1.0),
                        ('volume_l', 4.0), ('volume_r', 4.0), ('limiter', 1.0)):
        buffers[name][0] = value
    # Lookahead of round(1.5 ms) samples, less one, plus 6 for the true-peak filter.
    latency = max(2, round(0.0015 * rate)) - 1 + 6
    ceiling = 10 ** (-1 / 20)
    for release_ms in (5.0, 10.0, 50.0, 200.0):
        buffers['release_ms'][0] = release_ms
        activate(handle)
        assert buffers['latency'][0] == latency, f'loud at {rate}: latency {buffers["latency"][0]}'
        rng = random.Random(rate)
        peak = 0.0
        for i in range(400):
            block = rng.choice((1, 3, 7, 64, 127, 256, 333, 1024))
            for channel in ('Input_L', 'Input_R'):
                for j in range(block):
                    spike = 8.0 if rng.random() < 0.002 else 1.0
                    buffers[channel][j] = rng.uniform(-1.5, 1.5) * spike
            run(handle, block)
            assert buffers['latency'][0] == latency
            peak = max(peak, *(abs(buffers[c][j]) for c in ('Output_L', 'Output_R') for j in range(block)))
        assert peak <= ceiling + 1e-6, \
            f'loud at {rate}, release {release_ms} ms: peak {peak} above ceiling {ceiling}'
    for name, value in (('amount', 0.0), ('ceiling_db', 0.0), ('volume_l', 1.0), ('volume_r', 1.0),
                        ('limiter', 0.0)):
        buffers[name][0] = value
    activate(handle)
    rng = random.Random(rate)
    sent, received = [], []
    for i in range(200):
        block = rng.choice((1, 3, 7, 64, 127, 256, 333, 1024))
        for j in range(block):
            buffers['Input_L'][j] = buffers['Input_R'][j] = rng.uniform(-1.5, 1.5)
            sent.append(buffers['Input_L'][j])
        run(handle, block)
        received += [(buffers['Output_L'][j], buffers['Output_R'][j]) for j in range(block)]
    assert all(out == (0.0, 0.0) for out in received[:latency]), f'loud at {rate}: limiter off, start'
    assert all(out == (x, x) for x, out in zip(sent, received[latency:])), \
        f'loud at {rate}: limiter off changes the audio'


def check_deesser(d, handle, connect, activate, run, rate):
    """BigDeEsser: at ratio 1, its default, the input passes bit-exact; at
    ratio 4 a full-scale tone at the band's center comes out lower, at the
    rates whose band lies below Nyquist."""
    ports = {name: port_index(d, name) for name in ('threshold_db', 'ratio', 'Input', 'Output')}
    buffers = {name: (C.c_float * 1024)() for name in ports}
    for name, port in ports.items():
        connect(handle, port, buffers[name])
    freq = min(6708.0, rate * 0.45)
    for ratio in (1.0, 4.0) if rate >= 44100 else (1.0,):
        buffers['threshold_db'][0], buffers['ratio'][0] = -30.0, ratio
        activate(handle)
        peak = 0.0
        for block in range(48):
            for j in range(1024):
                buffers['Input'][j] = math.sin(2 * math.pi * freq * (block * 1024 + j) / rate)
            sent = list(buffers['Input'])
            run(handle, 1024)
            if ratio == 1.0:
                assert list(buffers['Output']) == sent, f'deesser at {rate}: ratio 1 changes the audio'
            # The second half, once the band's gain has settled.
            if block >= 24:
                peak = max(peak, *(abs(x) for x in buffers['Output']))
        assert ratio == 1.0 or peak < 0.5, f'deesser at {rate}: ratio 4 peak {peak}'


def check_blocks(d, handle, connect, activate, run, name):
    """Disconnected ports, then every block size with a special first sample
    and control value, out of place and in place, after a reset each time.
    Returns the number of cases."""
    # run(0) and disconnected audio/control ports must be harmless.
    run(handle, 0)
    run(handle, 64)
    inputs = [i for i in range(d.count) if d.ports[i] == 9]
    outputs = [i for i in range(d.count) if d.ports[i] == 10]
    controls = [i for i in range(d.count) if d.ports[i] == 5]
    assert len(inputs) == len(outputs)
    buffers = [(C.c_float * 1024)() for _ in range(d.count)]
    for i in inputs + outputs:
        connect(handle, i, buffers[i])
    # Defaults when control ports are disconnected.
    run(handle, 64)
    for i in controls:
        connect(handle, i, buffers[i])
        buffers[i][0] = (d.hints[i].low + d.hints[i].high) / 2
    cases = 0
    for block in (1, 7, 64, 127, 256, 1024):
        for special in (0.0, float('nan'), float('inf'), -float('inf'), 1e38):
            activate(handle)
            for port in controls:
                buffers[port][0] = special
            for port in inputs:
                for j in range(block):
                    buffers[port][j] = special if j == 0 else math.sin(j * .13) * 1.5
            run(handle, block)
            reference = [[buffers[i][j] for j in range(block)] for i in outputs]
            assert all(math.isfinite(x) for channel in reference for x in channel), name
            # In-place buffers are permitted by the LADSPA descriptor.
            activate(handle)
            for inp, out in zip(inputs, outputs):
                for j in range(block):
                    buffers[inp][j] = special if j == 0 else math.sin(j * .13) * 1.5
                connect(handle, out, buffers[inp])
            run(handle, block)
            for channel, inp, out in zip(reference, inputs, outputs):
                assert all(abs(channel[j] - buffers[inp][j]) < 1e-6 for j in range(block)), name
                connect(handle, out, buffers[out])
            cases += 1
    return cases


def validate(directory):
    cases = 0
    # Each library and the labels it holds, in descriptor order.
    labels = {'bass': ['big_bass'], 'clarity': ['big_clarity'], 'space': ['big_space'],
              'cross': ['big_cross'], 'eq': ['big_eq', 'big_correction'], 'loud': ['big_loud'],
              'deesser': ['big_deesser']}
    for library, names in labels.items():
        lib = C.CDLL(str(directory / f'libbig_{library}.so'))
        lib.ladspa_descriptor.restype = C.POINTER(Descriptor)
        lib.ladspa_descriptor.argtypes = [C.c_ulong]
        assert not lib.ladspa_descriptor(len(names)), f'{library}: a label past {names}'
        for index, label in enumerate(names):
            descriptor = lib.ladspa_descriptor(index)
            assert descriptor and descriptor.contents.label == label.encode(), f'{library}: {label}'
            cases += validate_label(descriptor, label.removeprefix('big_'))
    print(f'LADSPA: {cases} block/control/rate cases passed')


def validate_label(descriptor, name):
    cases = 0
    d = descriptor.contents
    assert d.properties & 4 and d.label and d.count > 2
    instantiate = C.CFUNCTYPE(C.c_void_p, C.POINTER(Descriptor), C.c_ulong)(d.instantiate)
    connect = C.CFUNCTYPE(None, C.c_void_p, C.c_ulong, C.POINTER(C.c_float))(d.connect)
    activate = C.CFUNCTYPE(None, C.c_void_p)(d.activate)
    run = C.CFUNCTYPE(None, C.c_void_p, C.c_ulong)(d.run)
    cleanup = C.CFUNCTYPE(None, C.c_void_p)(d.cleanup)
    for rate in (0, 1, 7999, 768001):
        assert not instantiate(descriptor, rate), f'{name}: invalid sample rate accepted'
    for rate in (8000, 44100, 48000, 96000, 192000, 384000):
        handle = instantiate(descriptor, rate)
        assert handle
        try:
            cases += check_blocks(d, handle, connect, activate, run, name)
            if name == 'loud':
                check_limiter(d, handle, connect, activate, run, rate)
            if name == 'deesser':
                check_deesser(d, handle, connect, activate, run, rate)
        finally:
            cleanup(handle)
    print(f'{name}: descriptor, rate validation, null ports, controls, reset and in-place OK')
    if name == 'loud':
        print('loud: latency port, release_ms port, ceiling over irregular blocks and limiter off OK')
    if name == 'deesser':
        print('deesser: bit-exact at ratio 1, the band lowered at ratio 4 OK')
    return cases


if __name__ == '__main__':
    validate(Path(sys.argv[1] if len(sys.argv) > 1 else 'target/release').resolve())
