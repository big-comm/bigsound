#!/usr/bin/env python3
"""Build the BigSound HRTF impulse responses from SADIE II dummy-head SOFA files.

    python3 -I scripts/make-hrir.py D1_48K_24bit_256tap_FIR_SOFA.sofa D2_48K_24bit_256tap_FIR_SOFA.sofa
    python3 -I scripts/make-hrir.py --check D1_48K_24bit_256tap_FIR_SOFA.sofa

Needs numpy and h5py. The SOFA files come from D1_HRIR_SOFA.zip (Neumann
KU100) and D2_HRIR_SOFA.zip (KEMAR) of Zenodo record 12092466; the file's
sha256 names the subject. Writes, for every speaker angle of the grid
(AZIMUTHS by ELEVATIONS), data/hrir/sadie-<subject>-az<azimuth>-el<elevation>-
{natural,intense,separated}.wav: 4-channel float32 at 48 kHz, channels LL RL LR RR
(first letter the speaker, second the ear), so channel 0 and 1 feed the left
ear and channel 2 and 3 the right ear. PipeWire's convolver resamples them to
the graph rate. With --check it writes nothing and fails unless every file
it would write is already there, byte for byte.

Natural is the speaker pair equalized for a neutral center, scaled to 0 dB
mono at 1 kHz. Intense is the pair with its mono (L=R) and side (L=-R)
responses equalized to MONO_DB and SIDE_DB. Separated is the pair under one
equalizer that brings its mono response to MONO_DB, so it sounds like Intense
in the center and keeps the head's own crosstalk at the sides. Every set is then moved so that
a dry path delayed by DRY_DELAY samples blends with it without combing (see
`blend_delay`), which lets one fixed delay serve the whole grid.

BigSound builds the same sets from a SOFA file the person loads
(crates/core/src/hrir.rs); a change here goes there too, and its test
compares both on the SADIE II files.
"""
import hashlib
import struct
import sys
from pathlib import Path

import h5py
import numpy as np

# sha256 of each subject's 48 kHz 256-tap SOFA file.
SUBJECTS = {
    '9af7cb19531e52fb7ae8ec92621e6ab62b1d5fe584b3742be36699a0ddb0ccd4': 'd1',
    'bb4f3d4126e686f438c4dcd8c11541e62393c0d90db1da6f17d1dd13d01c8ef7': 'd2',
}
RATE = 48000
FFT = 1 << 14
NATURAL_TAPS = 256
FADE = 32
INTENSE_KEEP_MS = 1.0
INTENSE_FADE_MS = 4.0
INTENSE_ROUNDS = 6
INTENSE_SIDE_LF_HZ = 250
INTENSE_TAPS = 1024
# The speaker angles of the grid, in degrees: azimuth to each side of the
# front, elevation above the horizon. 47 keeps the angle the intense set
# was tuned at; the elevations are those SADIE II measures in -20..40.
AZIMUTHS = (15, 20, 25, 30, 35, 40, 45, 47, 50, 55, 60, 65, 70, 75, 80, 85, 90)
ELEVATIONS = (-15, 0, 15, 30)
# The sample every set's blend alignment lands on, and the delay of the dry
# path in the graph: the KU100's intense set at 47° already sits there.
DRY_DELAY = 99
# The shares of the set against the dry path, and the band, the alignment
# judges blends at.
BLEND_SHARES = (0.25, 0.5, 0.75)
BLEND_LOW_HZ = 100
BLEND_HIGH_HZ = 10000
# Absolute 1/3-octave levels (dB re input) of the headphone voicing the Intense
# set reproduces, at 1000 * 2 ** (k / 3) Hz for k = -17..13 (20 Hz to 20 kHz):
# the mono and side transfer functions of a reference preset tuned by ear,
# measured with noise through it, less the equalizer gains -3, +2, +4, +1.5,
# 0 and -1.5 dB. With those gains the set reproduces the preset; the
# Headphones profile lifts the 12 kHz shelf to 0 dB, by ear, for cymbals.
MONO_DB = (7.8, 7.7, 7.5, 7.2, 6.5, 5.9, 5.2, 4.8, 5.1, 5.7, 5.9, 5.5, 4.7, 3.1, 0.4, -1.6,
           -6.5, -5.8, -3.6, 0.8, 6.0, 6.0, 4.4, 11.0, 7.6, 8.7, 5.1, -3.2, 8.6, -2.5, -7.5)
SIDE_DB = (-54.8, -52.5, -50.5, -47.2, -43.6, -40.4, -36.4, -31.8, -26.9, -21.6, -16.8, -12.9,
           -8.8, -4.2, 0.7, 4.9, 4.9, -0.0, -5.4, -10.3, -4.1, 6.9, 5.7, 8.9, 10.3, 8.6, 3.8,
           -2.4, 8.0, -4.1, -8.4)
# 1/3-octave points shared with docs/VALIDATION.md.
POINTS = (50, 100, 200, 400, 700, 1000, 2000, 3000, 5000, 8000, 12000, 16000)


def band_mean(power, octaves):
    """Mean power over the band `octaves` wide centered on each FFT bin."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    cumulative = np.concatenate(([0.0], np.cumsum(power)))
    step = freqs[1]
    low = np.clip(np.floor(freqs * 2 ** (-octaves / 2) / step).astype(int), 0, len(power) - 1)
    high = np.clip(np.ceil(freqs * 2 ** (octaves / 2) / step).astype(int), low + 1, len(power))
    return (cumulative[high] - cumulative[low]) / (high - low)


def third_octave(power):
    return band_mean(power, 1 / 3)


def spectrum(x):
    return np.fft.rfft(x, FFT)


def band_db(power, frequency):
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    return 10 * np.log10(third_octave(power)[np.argmin(abs(freqs - frequency))])


def mono_side(paths):
    """Power of L=R (mono) and L=-R (side) input at the ears, both ears averaged."""
    ll, rl, lr, rr = (spectrum(x) for x in paths)
    mono = (abs(ll + rl) ** 2 + abs(rr + lr) ** 2) / 2
    side = (abs(ll - rl) ** 2 + abs(rr - lr) ** 2) / 2
    return mono, side


def minimum_phase(magnitude, taps):
    """Minimum-phase FIR with the given rfft magnitude, by the real cepstrum."""
    magnitude = np.maximum(magnitude, 1e-6)
    cepstrum = np.fft.irfft(np.log(magnitude), FFT)
    fold = np.zeros(FFT)
    fold[0] = cepstrum[0]
    fold[1:FFT // 2] = 2 * cepstrum[1:FFT // 2]
    fold[FFT // 2] = cepstrum[FFT // 2]
    return faded(np.fft.irfft(np.exp(np.fft.rfft(fold)), FFT), taps)


def faded(x, taps):
    """Truncate to `taps` with a half-Hann fade over the last FADE samples."""
    out = np.array(x[:taps], dtype=np.float64)
    out[-FADE:] *= np.cos(np.linspace(0, np.pi / 2, FADE)) ** 2
    return out


def center_equalizer(paths):
    """Regularized inverse of the smoothed mono response, ±6 dB, 100 Hz–16 kHz.

    Below 100 Hz the head is acoustically transparent and the mono excess is
    constant, so the 100 Hz correction holds down to DC; above 16 kHz the
    correction fades to 0 dB at 20 kHz.
    """
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    mono = third_octave(mono_side(paths)[0])
    mono /= mono[np.argmin(abs(freqs - 1000))]
    # Kirkeby regularization, 30 dB below the 1 kHz level.
    inverse = np.sqrt(mono) / (mono + 1e-3)
    correction = np.clip(20 * np.log10(inverse), -6, 6)
    correction[freqs < 100] = correction[np.argmin(abs(freqs - 100))]
    top = np.clip((freqs - 16000) / 4000, 0, 1)
    correction *= np.cos(top * np.pi / 2) ** 2
    return minimum_phase(10 ** (correction / 20), NATURAL_TAPS)


def target_power(levels_db):
    """1/3-octave levels interpolated over the FFT bins, flat beyond the ends."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    centers = np.log2(1000 * 2 ** (np.arange(-17, 14) / 3))
    return 10 ** (np.interp(np.log2(np.maximum(freqs, 1)), centers, levels_db) / 10)


def natural(measured):
    """The center-equalized pair, before it is cut to NATURAL_TAPS."""
    equalizer = center_equalizer(measured)
    return tuple(np.convolve(x, equalizer) for x in measured)


def voiced(paths):
    """Symmetric pair whose smoothed mono and side powers are MONO_DB and SIDE_DB,
    before it is cut to INTENSE_TAPS.

    The pair is split into mono (direct + cross) and side (direct - cross)
    paths; each gets the minimum-phase filter that turns its smoothed power
    into the target, so the measured interaural phase stays. Separate mono and
    side filters spread the recombined paths in time, heard as an echo, so
    every round ends by windowing both paths to INTENSE_KEEP_MS after the
    direct peak plus an INTENSE_FADE_MS fade; the next round corrects what
    the window took away.
    """
    ll, rl, lr, rr = (spectrum(x) for x in paths)
    direct = np.fft.irfft((ll + rr) / 2, FFT)
    cross = np.fft.irfft((rl + lr) / 2, FFT)
    start = int(np.argmax(abs(direct))) + round(INTENSE_KEEP_MS * RATE / 1000)
    stop = start + round(INTENSE_FADE_MS * RATE / 1000)
    window = np.zeros(FFT)
    window[:start] = 1
    window[start:stop] = np.cos(np.linspace(0, np.pi / 2, stop - start)) ** 2
    for _ in range(INTENSE_ROUNDS):
        eigen = []
        for response, levels in ((direct + cross, MONO_DB), (direct - cross, SIDE_DB)):
            gain = np.sqrt(target_power(levels) / third_octave(abs(spectrum(response)) ** 2))
            filtered = np.convolve(response, minimum_phase(np.clip(gain, 10 ** -1.5, 10 ** 1.5), FFT))
            eigen.append(filtered[:FFT])
        direct = (eigen[0] + eigen[1]) / 2 * window
        cross = (eigen[0] - eigen[1]) / 2 * window
    # The window is too short to hold the side's low-frequency attenuation:
    # correct the side once more, fully below half of INTENSE_SIDE_LF_HZ and
    # fading over the octave up to it. That tail is all below 250 Hz and
    # decays under -60 dB, far from an audible echo.
    mono, side = direct + cross, direct - cross
    gain = np.sqrt(target_power(SIDE_DB) / third_octave(abs(spectrum(side)) ** 2))
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    weight = np.clip(np.log2(INTENSE_SIDE_LF_HZ / np.maximum(freqs, 1)), 0, 1)
    gain = np.exp(np.log(np.clip(gain, 10 ** -1.5, 10 ** 1.5)) * weight)
    side = np.convolve(side, minimum_phase(gain, FFT))[:FFT]
    direct = (mono + side) / 2
    cross = (mono - side) / 2
    return (direct, cross, cross, direct)


def separated(paths):
    """The pair under one minimum-phase filter that turns its smoothed mono power
    into MONO_DB, before it is cut to INTENSE_TAPS.

    One filter on all four paths keeps the measured ratio of cross to direct
    path, so a sound panned to one side reaches the far ear no louder than
    from two real speakers.
    """
    gain = np.sqrt(target_power(MONO_DB) / third_octave(mono_side(paths)[0]))
    equalizer = minimum_phase(np.clip(gain, 10 ** -1.5, 10 ** 1.5), FFT)
    return tuple(np.convolve(x, equalizer)[:FFT] for x in paths)


def normalized(paths):
    gain = 10 ** (-band_db(mono_side(paths)[0], 1000) / 20)
    return tuple(x * gain for x in paths)


def blend_delay(paths):
    """The delay, in samples, of a dry path that blends with `paths` with the least
    cancellation.

    Each ear hears the dry path and the set's response to mono input in each
    of BLEND_SHARES; a blend cancels where its power, smoothed to 1/3 octave,
    falls below the power of its two parts. The delay chosen, among the
    first NATURAL_TAPS, is the one whose worst blend keeps the most of it
    between BLEND_LOW_HZ and BLEND_HIGH_HZ. A sample off already costs
    several dB: at 10 kHz the set's main lobe is that narrow.
    """
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    band = (freqs >= BLEND_LOW_HZ) & (freqs <= BLEND_HIGH_HZ)
    ll, rl, lr, rr = (spectrum(x) for x in paths)
    blends = [(share, ear) for share in BLEND_SHARES for ear in (ll + rl, rr + lr)]
    parts = [third_octave((1 - share) ** 2 + abs(share * ear) ** 2)[band] for share, ear in blends]
    best, best_kept = 0, -np.inf
    for delay in range(NATURAL_TAPS):
        dry = np.exp(-2j * np.pi * freqs * delay / RATE)
        kept = min(float(np.min(third_octave(abs((1 - share) * dry + share * ear) ** 2)[band] / part))
                   for (share, ear), part in zip(blends, parts))
        if kept > best_kept:
            best, best_kept = delay, kept
    return best


def shifted(x, samples):
    """`x` later by `samples`, or earlier when negative."""
    if samples >= 0:
        return np.concatenate((np.zeros(samples), x))
    return x[-samples:]


def finished(full, taps, scaled):
    """`full` cut to `taps` and moved so that its `blend_delay` is DRY_DELAY; `scaled`
    brings it to 0 dB mono at 1 kHz after the cut."""

    def cut(samples):
        paths = tuple(faded(shifted(x, samples), taps) for x in full)
        return normalized(paths) if scaled else paths

    move = DRY_DELAY - blend_delay(cut(0))
    return cut(move), move


def itd_us(paths):
    """Lag of the cross path behind the direct path below 1.5 kHz, both speakers averaged.

    The search covers 0 to 1 ms, the lags a head allows: an equalized set's
    band-limited correlation repeats every millisecond or so, and its
    highest lobe can fall on a lag no head has."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    lags = []
    for direct, cross in ((paths[0], paths[2]), (paths[3], paths[1])):
        product = np.conj(spectrum(direct)) * spectrum(cross) * (freqs < 1500)
        correlation = np.roll(np.fft.irfft(product, FFT), FFT // 2)
        k = FFT // 2 + int(np.argmax(correlation[FFT // 2:FFT // 2 + RATE // 1000]))
        before, peak, after = correlation[k - 1:k + 2]
        lags.append(k - FFT // 2 + (before - after) / (2 * (before - 2 * peak + after)))
    return 1e6 * np.mean(lags) / RATE


def wav(paths):
    """4-channel IEEE float WAV."""
    taps = max(len(x) for x in paths)
    frames = np.zeros((taps, 4), dtype='<f4')
    for channel, x in enumerate(paths):
        frames[:len(x), channel] = x
    data = frames.tobytes()
    fmt = struct.pack('<HHIIHHH', 3, 4, RATE, RATE * 16, 16, 32, 0)
    body = (b'WAVE' + b'fmt ' + struct.pack('<I', len(fmt)) + fmt
            + b'fact' + struct.pack('<II', 4, taps)
            + b'data' + struct.pack('<I', len(data)) + data)
    return b'RIFF' + struct.pack('<I', len(body)) + body


def report(name, paths, reference):
    mono, side = mono_side(paths)
    print(f'{name}: {max(len(x) for x in paths)} taps, ITD {itd_us(paths):.0f} µs')
    print('  Hz    ' + ''.join(f'{f:>7}' for f in POINTS))
    for label, power in (('mono', mono), ('side', side)):
        print(f'  {label:<6}' + ''.join(f'{band_db(power, f) - reference:7.1f}' for f in POINTS))


def target_error(paths, targets=(MONO_DB, SIDE_DB)):
    """Worst deviation of the smoothed mono and side levels from `targets`, 30 Hz–16 kHz."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    band = (freqs >= 30) & (freqs <= 16000)
    worst = 0.0
    for power, levels in zip(mono_side(paths), targets):
        error = 10 * np.log10(third_octave(power) / target_power(levels))
        worst = max(worst, float(np.max(abs(error[band]))))
    return worst


def flatness(paths):
    """The lowest and highest smoothed mono level, 100 Hz–12 kHz."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    band = (freqs >= 100) & (freqs <= 12000)
    levels = 10 * np.log10(third_octave(mono_side(paths)[0])[band])
    return levels.min(), levels.max()


def file_name(subject, azimuth, elevation, voicing):
    return f'sadie-{subject}-az{azimuth}-el{elevation}-{voicing}.wav'


def build(sofa):
    """The subject of SOFA file `sofa` and its files: name → bytes."""
    subject = SUBJECTS.get(hashlib.sha256(sofa.read_bytes()).hexdigest())
    if subject is None:
        raise SystemExit(f'{sofa}: not the SADIE II D1 or D2 48 kHz 256-tap SOFA file')
    with h5py.File(sofa, 'r') as data:
        if data['Data.SamplingRate'][0] != RATE:
            raise SystemExit(f'{sofa}: expected {RATE} Hz')
        positions = data['SourcePosition'][:]
        ir = data['Data.IR'][:]

    def at(azimuth, elevation):
        index = np.flatnonzero((positions[:, 0] == azimuth) & (positions[:, 1] == elevation))
        if len(index) != 1:
            raise SystemExit(f'{sofa}: no single measurement at {azimuth}° azimuth, {elevation}° elevation')
        return ir[index[0]]

    def pair(azimuth, elevation):
        left, right = at(azimuth, elevation), at(360 - azimuth, elevation)
        # Receiver 0 is the left ear.
        return (left[0], right[0], left[1], right[1])

    files, moves, flat, errors, mono_errors = {}, [], [], [], []
    for elevation in ELEVATIONS:
        for azimuth in AZIMUTHS:
            measured = pair(azimuth, elevation)
            calm, calm_move = finished(natural(measured), NATURAL_TAPS, True)
            intense, intense_move = finished(voiced(measured), INTENSE_TAPS, False)
            apart, apart_move = finished(separated(measured), INTENSE_TAPS, False)
            files[file_name(subject, azimuth, elevation, 'natural')] = calm
            files[file_name(subject, azimuth, elevation, 'intense')] = intense
            files[file_name(subject, azimuth, elevation, 'separated')] = apart
            moves += [calm_move, intense_move, apart_move]
            flat.append(flatness(calm))
            errors.append(target_error(intense))
            mono_errors.append(target_error(apart, (MONO_DB,)))
            if (azimuth, elevation) in ((30, 0), (47, 0)):
                reference = band_db(mono_side(measured)[0], 1000)
                report(f'SOFA {azimuth}°', measured, reference)
            if (azimuth, elevation) == (30, 0):
                report('Natural 30°', calm, 0)
            if (azimuth, elevation) == (47, 0):
                report('Intense 47°', intense, 0)
                report('Separated 47°', apart, 0)
    lows, highs = zip(*flat)
    print(f'{subject}: {len(files)} sets; moved {min(moves):+d} to {max(moves):+d} samples to blend at {DRY_DELAY}')
    print(f'{subject}: natural mono 100 Hz–12 kHz within {min(lows):+.2f} to {max(highs):+.2f} dB; '
          f'intense mono and side within {max(errors):.2f} dB of the targets, '
          f'separated mono within {max(mono_errors):.2f} dB, 30 Hz–16 kHz')
    return files


def main(arguments):
    check = arguments[:1] == ['--check']
    sofas = [Path(name) for name in arguments[check:]]
    if not sofas:
        raise SystemExit(__doc__)
    out = Path(__file__).resolve().parents[1] / 'data/hrir'
    different = []
    for sofa in sofas:
        for name, paths in build(sofa).items():
            data = wav(paths)
            if check:
                if not (out / name).is_file() or (out / name).read_bytes() != data:
                    different.append(name)
            else:
                (out / name).write_bytes(data)
    if different:
        raise SystemExit(f'{len(different)} files differ from {out}, the first {different[0]}')
    print(f'{"Checked" if check else "Wrote"} {out}/sadie-*-az*-el*-{{natural,intense,separated}}.wav')


if __name__ == '__main__':
    main(sys.argv[1:])
