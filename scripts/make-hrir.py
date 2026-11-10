#!/usr/bin/env python3
"""Build the BigSound HRTF impulse responses from the SADIE II D1 (KU100) SOFA file.

    python3 -I scripts/make-hrir.py D1_48K_24bit_256tap_FIR_SOFA.sofa

Needs numpy and h5py. The SOFA file comes from the D1_HRIR_SOFA.zip of Zenodo
record 12092466 and is checked by sha256. Writes data/hrir/sadie-d1-30deg-
{natural,intense}.wav: 4-channel float32 at 48 kHz, channels LL RL LR RR (first
letter the speaker at ±30°, second the ear), so channel 0 and 1 feed the left
ear and channel 2 and 3 the right ear. PipeWire's convolver resamples them to
the graph rate.

Natural is the speaker pair equalised for a neutral centre; Intense is that
2×2 matrix squared, the response of two passes in one. Both sets are scaled to
0 dB mono at 1 kHz.
"""
import hashlib
import struct
import sys
from pathlib import Path

import h5py
import numpy as np

SOFA_SHA256 = '9af7cb19531e52fb7ae8ec92621e6ab62b1d5fe584b3742be36699a0ddb0ccd4'
RATE = 48000
FFT = 1 << 14
NATURAL_TAPS = 256
FADE = 32
# 1/3-octave points shared with docs/VALIDATION.md.
POINTS = (50, 100, 200, 400, 700, 1000, 2000, 3000, 5000, 8000, 12000, 16000)


def third_octave(power):
    """Mean power over the 1/3-octave band centred on each FFT bin."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    cumulative = np.concatenate(([0.0], np.cumsum(power)))
    step = freqs[1]
    low = np.clip(np.floor(freqs * 2 ** (-1 / 6) / step).astype(int), 0, len(power) - 1)
    high = np.clip(np.ceil(freqs * 2 ** (1 / 6) / step).astype(int), low + 1, len(power))
    return (cumulative[high] - cumulative[low]) / (high - low)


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


def centre_equaliser(paths):
    """Regularised inverse of the smoothed mono response, ±6 dB, 100 Hz–16 kHz.

    Below 100 Hz the head is acoustically transparent and the mono excess is
    constant, so the 100 Hz correction holds down to DC; above 16 kHz the
    correction fades to 0 dB at 20 kHz.
    """
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    mono = third_octave(mono_side(paths)[0])
    mono /= mono[np.argmin(abs(freqs - 1000))]
    # Kirkeby regularisation, 30 dB below the 1 kHz level.
    inverse = np.sqrt(mono) / (mono + 1e-3)
    correction = np.clip(20 * np.log10(inverse), -6, 6)
    correction[freqs < 100] = correction[np.argmin(abs(freqs - 100))]
    top = np.clip((freqs - 16000) / 4000, 0, 1)
    correction *= np.cos(top * np.pi / 2) ** 2
    return minimum_phase(10 ** (correction / 20), NATURAL_TAPS)


def squared(paths):
    """The 2×2 matrix [[LL, RL], [LR, RR]] (ear × speaker) times itself."""
    ll, rl, lr, rr = paths
    c = np.convolve
    return (c(ll, ll) + c(rl, lr), c(ll, rl) + c(rl, rr), c(lr, ll) + c(rr, lr), c(lr, rl) + c(rr, rr))


def normalised(paths):
    gain = 10 ** (-band_db(mono_side(paths)[0], 1000) / 20)
    return tuple(x * gain for x in paths)


def itd_us(paths):
    """Lag of the cross path behind the direct path below 1.5 kHz, both speakers averaged."""
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    lags = []
    for direct, cross in ((paths[0], paths[2]), (paths[3], paths[1])):
        product = np.conj(spectrum(direct)) * spectrum(cross) * (freqs < 1500)
        correlation = np.roll(np.fft.irfft(product, FFT), FFT // 2)
        k = int(np.argmax(correlation))
        before, peak, after = correlation[k - 1:k + 2]
        lags.append(k - FFT // 2 + (before - after) / (2 * (before - 2 * peak + after)))
    return 1e6 * np.mean(lags) / RATE


def write_wav(path, paths):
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
    path.write_bytes(b'RIFF' + struct.pack('<I', len(body)) + body)


def report(name, paths, reference):
    mono, side = mono_side(paths)
    print(f'{name}: {max(len(x) for x in paths)} taps, ITD {itd_us(paths):.0f} µs')
    print('  Hz    ' + ''.join(f'{f:>7}' for f in POINTS))
    for label, power in (('mono', mono), ('side', side)):
        print(f'  {label:<6}' + ''.join(f'{band_db(power, f) - reference:7.1f}' for f in POINTS))


def main(sofa):
    if hashlib.sha256(sofa.read_bytes()).hexdigest() != SOFA_SHA256:
        raise SystemExit(f'{sofa}: not the SADIE II D1 48 kHz 256-tap SOFA file')
    with h5py.File(sofa, 'r') as data:
        if data['Data.SamplingRate'][0] != RATE:
            raise SystemExit(f'{sofa}: expected {RATE} Hz')
        positions = data['SourcePosition'][:]
        ir = data['Data.IR'][:]

    def at(azimuth):
        index = np.flatnonzero((positions[:, 0] == azimuth) & (positions[:, 1] == 0))
        if len(index) != 1:
            raise SystemExit(f'{sofa}: no single measurement at {azimuth}° azimuth, 0° elevation')
        return ir[index[0]]

    left, right = at(30), at(330)
    # Receiver 0 is the left ear.
    measured = (left[0], right[0], left[1], right[1])
    equaliser = centre_equaliser(measured)
    full = tuple(np.convolve(x, equaliser) for x in measured)
    truncated = tuple(faded(x, NATURAL_TAPS) for x in full)
    lost = max(1 - np.sum(t ** 2) / np.sum(f ** 2) for t, f in zip(truncated, full))
    natural = normalised(truncated)
    intense = normalised(squared(natural))

    reference = band_db(mono_side(measured)[0], 1000)
    report('SOFA', measured, reference)
    report('Natural', natural, 0)
    report('Intense', intense, 0)
    freqs = np.fft.rfftfreq(FFT, 1 / RATE)
    band = (freqs >= 100) & (freqs <= 12000)
    flatness = 10 * np.log10(third_octave(mono_side(natural)[0])[band])
    print(f'Natural mono 100 Hz–12 kHz: {flatness.min():+.2f} to {flatness.max():+.2f} dB; '
          f'truncation to {NATURAL_TAPS} taps drops {10 * np.log10(max(lost, 1e-30)):.0f} dB of energy')

    out = Path(__file__).resolve().parents[1] / 'data/hrir'
    out.mkdir(parents=True, exist_ok=True)
    write_wav(out / 'sadie-d1-30deg-natural.wav', natural)
    write_wav(out / 'sadie-d1-30deg-intense.wav', intense)
    print(f'Wrote {out}/sadie-d1-30deg-{{natural,intense}}.wav')


if __name__ == '__main__':
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    main(Path(sys.argv[1]))
