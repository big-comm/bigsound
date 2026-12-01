# DENOISE-DECISION (recommendation, rev 2026-09-09)

> **Status:** dated research snapshot. Measurements and candidate architectures here are evidence, not the current runtime contract. Verify current behavior in the source code and `docs/microphone/architecture.md` before implementing changes.

Recommendation based on the measurements in `denoise-benchmark.md`. It is **contingent** on 3
closing actions listed at the end (ORT port, full quality, live
experiment). What is already solid: **feasibility per hardware** and the **runtime**.

## Recommended architecture (multi-tier, automatic selection)

```
SINGLE RUNTIME: ONNX Runtime (ort). OpenVINO removed.
  reason: quality parity (128 dB SDR) and, on an old CPU without AVX2,
  OpenVINO is 3–7× slower (unworkable live); ORT ~50 MB lighter.

DEFAULT (automatic, from the machine's self-measurement):
  modern CPU (e.g. i5 class)  → DPDFNet2-SB (ORT)   [full-band, best denoise]
  workable old CPU            → DPDFNet baseline-SB (ORT)  [if quality > GTCRN]
  universal FLOOR / fallback  → GTCRN-DNS3 (ORT)    [runs on any x86-64]

OPTIONAL MODE (maximum quality, only where it fits): DPDFNet2-HR (ORT).

NEVER as the default on weak hw: DPDFNet-HR/v8 (DEAD on the i3), any OpenVINO.
```

## Fields (§53)

```
DEFAULT SOLUTION (modern CPU):
  model:             DPDFNet2 split-band (16 kHz running full-band 48 kHz)
  engine:            ONNX Runtime (CPU EP), 1 thread
  language:          Rust (LADSPA plugin) + ort
  weight format:     ONNX/.ort (~10 MB)
  sample rate:       native 48 kHz (no resampler)
  minimum CPU:       x86-64 baseline (runs wherever ORT runs)
  ISA:               no requirement above ORT's baseline
  threads:           1
  quality:           ≈ DPDFNet2-HR as the user hears it; > GTCRN (to be confirmed
                     on VoiceBank+DEMAND)
  CPU:               i5 p99 20% of the hop; i3 p99 77% (MARGINAL), not the i3 default
  PSS/RSS:           ~85 MB
  p99:               i5 20% · i3 77% (of the 10 ms hop)
  algorithmic latency: 70 ms (split-band)
  XRUNs:             0 on the i5; to be confirmed live on the i3
  installed size:    ~10 MB weights + ort runtime
  license:           DPDFNet Apache-2.0 (confirm weights/notices)

FALLBACK (old CPU / floor):
  model:   GTCRN-DNS3 (16 kHz), or DPDFNet baseline-SB if the quality justifies it
  engine:  ONNX Runtime, 1 thread
  CPU:     i3 p99 26% (GTCRN) / 34% (baseline-SB) of the hop → comfortable headroom
  XRUNs:   0 measured live (GTCRN on the i3)
  latency: GTCRN 44 ms · baseline-SB 70 ms

SELECTION:
  ISA gate per engine + self-measurement (measure-model on the machine itself) +
  step-down on a live XRUN. No built-in CPU taxonomy.
```

## Fallback by ISA (§42/§51)
Today there is **one** relevant ISA rule: a possible FastEnhancer-C would require
AVX2+FMA3+F16C (it does not run on the i3), so it would be an i5 tier turned off automatically on the i3. Every
ORT model runs on the baseline. The machine measures itself and picks the best model whose
measured p99 is ≤ 50%; otherwise it falls back to GTCRN.

## Actions to close the decision
1. **Port DPDFNet OpenVINO→ORT: DONE and validated.** Parity 128 dB (inference)
   / plugin corr 0.9993 (the difference is scheduling jitter, not the runtime); runs on the
   i3 without AVX2; fixes the teardown crash (DPDFNet's measure-model works again). −50 MB
   RAM, one runtime.
2. **Experiment under load: DONE** (paced measure-model + 1 busy core on the i3):
   baseline-SB 43% (SHIPS under load); dpdfnet2-SB falls behind under contention (DEAD);
   HR DEAD. **Confirms:** the i3 stays on baseline-SB/GTCRN; dpdfnet2-SB is an i5 tier. (A
   30 min live run on PipeWire with a browser is still recommended as final
   acceptance, but the paced result is already conclusive.)
3. **FastEnhancer-Medium: tested; LADSPA wrapper done.** RTF i5 0.089 (~9% of the
   hop), MIT, 565 KB weights, zero heap. Wrapper `fastenhancer_medium_mono` with a CPUID
   gate (bit-exact passthrough on the i3, no crash), single global engine, parity
   corr 1.0 vs the engine. Quality: published PESQ 3.06 (between GTCRN 2.53 and
   DPDFNet-HR 3.12), the best DNSMOS of the set, good listening (slight treble
   rolloff on clean voice). **Candidate for the modern CPU default**, competing with
   dpdfnet2-SB. Needs AVX2+FMA+F16C → turned off automatically on the i3.
4. **Missing:** blind ABX of FastEnh-Medium vs dpdfnet2-SB on the i5 (decides the modern tier)
   and baseline-SB vs GTCRN (i3 floor); local PESQ-WB on VoiceBank (harness ready,
   P.862 slow); in the app, the filter by self-measurement + step-down on XRUN (Step 5).

## Not recommended now
OpenVINO (dropped); FastEnhancer as the universal default (ISA floor).

**AOT/native/INT8 of DPDFNet2-HR: tested and discarded** (see
`dpdfnet-native-feasibility.md`; audited by a 2nd reviewer). Measured on the i5: tract
1.75× slower; dynamic INT8 1.55× slower; **corrected** static INT8 (U8S8,
Gemm only, real calibration) only ~9% faster (1.41 vs 1.55 ms), and it regresses to 14 dB on
audio outside the calibration set. The bottleneck is *inside* ORT's kernels (bandwidth of the
memory-bound GEMVs + the GRU loop), not in dispatch, so no generic C generator wins.
FastEnhancer's quantization scheme is the **same** W8A8 as ORT's; its advantage is the
hand-written C engine (78 vs 14 GMAC/s) doing 2× the MACs, which conversion cannot replicate.
HR stays as the i5 quality tier on ORT-FP32 (RTF 0.16 = 1.8× FastEnhancer,
not "much heavier").
