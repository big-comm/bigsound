# DENOISE-BENCHMARK: measured results (rev 2026-09-09)

> **Status:** dated research snapshot. Measurements and candidate architectures here are evidence, not the current runtime contract. Verify current behavior in the source code and `docs/microphone/architecture.md` before implementing changes.

Carries out the plan in `onnx-runtime-benchmark.md`. Focus of this round:
**feasibility triage** (which model+runtime combination runs live) on the two
available machines, plus the **runtime** (ORT vs OpenVINO) and a quality
cross-check. The full quality phases (VoiceBank+DEMAND), blind listening (ABX) and
AOT compilers/native engine stay marked as pending (see the end).

## Hardware

| machine | CPU | ISA | RAM | role |
|---|---|---|---|---|
| dev | i5-13400 | AVX2 + AVX-512 | — | "modern CPU" class |
| laptop `192.168.1.62` | i3-2375M (Sandy Bridge, 2011) | **AVX only** (no AVX2/FMA3/F16C) | 3.7 GB | "old CPU" class |

No AVX-VNNI / AVX-512-VNNI hardware, so those tiers stay **untested**. Do not
extrapolate from n=2 to "AVX2 class" vs "AVX class"; treat them as 2 product tiers.

## Methodology

- ORT inference (`onnxruntime-cpu` 1.29), **1 thread** (`intra=inter=1`,
  sequential); RT always uses 1 thread. Governor `performance`; on the i3, **turbo OFF**
  (`intel_pstate/no_turbo=1`; base=max=1.5 GHz, stable frequency 1497 MHz, no throttling,
  51 °C).
- Window ≥60 s on the i3 (≥2 k–20 k inferences), ≥30 s on the i5. Real percentiles.
- Cost = **inference latency / model hop** (DPDFNet hop 480/48k = 10 ms;
  GTCRN hop 768/48k = 16 ms). p99 ≤ 50% = **SHIPS**; 50–80% = **MARGINAL**; >80% or
  does not load = **DEAD**. (Pure inference; the full plugin adds STFT+HF+OLA, ~10–20%.)
- Numerical parity ORT vs OpenVINO: the same `dpdfnet2.onnx`, 400 frames with the
  recurrent state carried over.

## Result 1: runtime parity (quality does not change with the runtime)

ORT vs OpenVINO, same model and input: **correlation 1.000000, SDR 128.3 dB**
(bit-identical down to the float floor). **The runtime does not change denoise quality.**

## Result 2: TRIAGE (p99 as % of the model hop, ORT 1 thread)

### i3-2375M (1.5 GHz, no_turbo)
| model | p50 | p95 | p99 | max | RSS | verdict |
|---|---|---|---|---|---|---|
| GTCRN-DNS3 | 22% | 24% | 26% | 34% | 71 MB | **SHIPS** |
| DPDFNet baseline-SB | 29% | 31% | 34% | 52% | 84 MB | **SHIPS** |
| DPDFNet2-SB | 67% | 73% | 77% | 111% | 86 MB | **MARGINAL** |
| DPDFNet2-HR (48k) | 96% | 103% | 107% | 124% | 87 MB | **DEAD** |
| DPDFNet8-HR (48k) | 263% | 278% | 281% | 330% | 100 MB | **DEAD** |

### i5-13400
| model | p50 | p99 | max | RSS |
|---|---|---|---|---|
| GTCRN-DNS3 | 3% | 6% | 29% | 71 MB |
| DPDFNet baseline-SB | 4% | 7% | 34% | 84 MB |
| DPDFNet2-SB | 11% | 20% | 81% | 85 MB |
| DPDFNet2-HR | 15% | 21% | 96% | 86 MB |
| DPDFNet8-HR | 45% | 60% | 131% | 98 MB |

## Result 3: runtime on weak hardware, ORT vs OpenVINO (i3)

Same models, inference per 10 ms hop:

| model | ORT | OpenVINO |
|---|---|---|
| baseline | 29% | **194%** |
| dpdfnet2 | 68% | **229%** |
| dpdfnet2-HR | 96% | **260%** |

**OpenVINO cannot work on the i3** (194–260% of the hop = guaranteed XRUN): on Sandy
Bridge without AVX2, the `SNIPPETS_MODE=DISABLE` fallback (forced by the GRU) collapses,
3–7× slower than ORT. RSS: ORT ~85 MB vs OpenVINO ~135 MB. On the i5, ORT ≈ OpenVINO on CPU.
→ **OpenVINO dropped. DPDFNet must run through ORT to serve old hardware.**

## Result 4: quality (DNSMOS P.835 cross-check; weak evidence)

DNSMOS on one synthetic sample (voice+pink noise), higher=better:

| model | SIG | BAK | OVRL |
|---|---|---|---|
| noisy input | 3.46 | 3.17 | 2.87 |
| GTCRN-DNS3 | 3.17 | 4.29 | 3.14 |
| baseline-SB | 2.86 | 4.83 | 2.97 |
| dpdfnet2-SB | 2.70 | 4.67 | 2.83 |
| dpdfnet2-HR | 2.57 | 4.56 | 2.72 |

**Strong caveat:** a single synthetic sample with no clean reference, so DNSMOS is not
very reliable here. Observable pattern: DPDFNet suppresses more noise (BAK↑) at the cost
of SIG↓; GTCRN is gentler. This **conflicts** with the maintainer's PESQ ladder (GTCRN 2.53
< DPDFNet-HR 3.12 < DFN3 3.34, in `quality.rs`) and with the user's listening (HR the
best in real noise; SB ≈ HR). **Real quality needs VoiceBank+DEMAND + PESQ/
STOI/SI-SDR** (pending); do not decide by this number.

Quality evidence already established in this session (spectral measurements + listening):
the split-band **anchor** (high band guided by the network's mask at 5.5–7 kHz)
matches HR on fricatives and removes onset breath better than HR; SB and HR
sounded equivalent to the user.

## Result 5: DPDFNet port OpenVINO→ORT (done) + full plugin on the i3

The port is implemented (dpdfnet-ladspa: `engine.rs` runs `ort::Session`,
`build.rs` embeds the `.onnx`+init_state, no IR). Validation:
- **Parity:** ORT plugin output vs OpenVINO SDR 28.7 dB (corr 0.9993); the
  worker's scheduling jitter is ~34 dB on BOTH runtimes, so the difference is
  scheduling, not the runtime (pure inference is identical at 128 dB). Quality
  preserved.
- **Compat:** a generic `.so` built on the i5 **runs on the i3** (Sandy Bridge without
  AVX2); onnxruntime dispatches by CPU at run time.
- **Fixes the OpenVINO teardown crash:** DPDFNet's `measure-model` now
  exits 0 (before: SIGABRT), so the automatic tier measures DPDFNet again.

**Full plugin on the i3** (paced measure-model, quantum 960 = 20 ms deadline;
inference on the worker/2nd core, concurrent with the STFT on the audio thread):

| model | idle | 1 core busy (load) | verdict |
|---|---|---|---|
| baseline-SB | 38.7% | **43%** | **SHIPS even under load** |
| dpdfnet2-SB | 45.1% | **unavailable** (worker falls behind) | SHIPS idle, **DEAD under load** |
| dpdfnet2-HR | unavailable | unavailable | **DEAD** |

ORT + the 2 cores make dpdfnet2-SB workable **idle** (it was DEAD on OpenVINO),
but under real contention (a browser or video call taking a core) the worker loses the
core and falls behind, so it is not a safe default on the i3. baseline-SB holds under load.

## Result 6: FastEnhancer-Medium + faster-enhancer.c (Phase 0 candidate)

Cloned (MIT, `fe.q8` weights of 565 KB included, W8A8 INT8, 511 k params, no deps,
zero heap after init), compiled on the i5 (CMake, **avxvnni** tier).
- **CPU (i5):** racing RTF **0.089** (1.12 s for 12.6 s of audio) ≈ 9% of the
  6.67 ms hop; very light. Hop 320 samples/48 kHz, algorithmic latency 14.67 ms.
- **Quality (DNSMOS, single sample, weak):** SIG **3.32** (best speech preservation
  of the set), BAK 4.03, **OVRL 3.16** (the highest), consistent with the
  published PESQ of 3.06. DPDFNet suppresses more noise (BAK↑) but with lower SIG.
- **Incompatible with the i3:** requires **AVX2+FMA3+F16C**, with no SSE/scalar fallback;
  the i3 (AVX only) cannot run it. → it would be a **modern CPU tier**, turned off automatically on the i3.

### LADSPA wrapper (done)
Wrote `fe_ladspa.c` (inline LADSPA, links `libfe.a` PIC): label
`fastenhancer_medium_mono`, ports Input/Output/Enable/Strength, ring of 320,
aligned wet/dry FIFO (latency 1024 = frame+STFT), limiter at the end. Guards:
- **CPUID gate** (`__builtin_cpu_supports` avx2+fma+f16c): without them → **passthrough**
  (never executes an illegal instruction). Checked on the i3: output == input, **max|Δ| 0.00**,
  exit 0 (turns itself off safely on an old CPU).
- **Single global engine**: the 1st instance initializes, the 2nd passes through (fe is global).
- **Parity** vs `fe_run_file`: corr **1.0000** (lag 1024). Installed on the i5.
Kept as **LADSPA** (not native SPA): it composes in the filter-chain with GTCRN/DPDFNet/EQ/gate,
can be tested outside PipeWire, and is portable; a worker thread (if needed) is orthogonal to the format.

### Quality (evidence)
- **Published PESQ-WB** (FastEnh-Medium, VoiceBank+DEMAND, the same dataset): **3.06**,
  vs the maintainer's ladder GTCRN-DNS3 2.53, DPDFNet-HR 3.12, DFN3 3.34. FastEnh
  sits **between GTCRN and DPDFNet-HR**, close to HR.
- **DNSMOS** (sample): best OVRL (3.16) and SIG (3.32) of the set.
- **Listening:** good in real noise; slight treble rolloff (~1-2 dB) on clean voice; the
  "bad" results were test artifacts (clipping at 0 dBFS, synthetic pink noise).
- **Note:** VoiceBank+DEMAND is downloaded and the venv is ready (`scripts/microphone/calibrate/.venv` +
  pesq/pystoi), but the pure-Python PESQ P.862 is slow (~40 s/file); the full
  run did not finish in this session. The published figure (3.06) is on the same dataset.

## Triage conclusion

- **Single runtime: ONNX Runtime.** OpenVINO dropped (unworkable without AVX2, ~50 MB
  heavier, teardown crash). DPDFNet→ORT port **done and validated**.
- **Universal floor:** GTCRN-DNS3 (ORT): 26% p99 on the i3, runs on any x86-64.
- **i3 class (weak, 2 cores), under real load:** **GTCRN or baseline-SB** (43%
  under load). dpdfnet2-SB/HR **no** (the worker falls behind under contention).
- **i5 class:** DPDFNet2-SB / HR (ORT), with headroom.
- **Step-down on XRUN** (idle self-measurement at 45% does not catch dpdfnet2-SB's
  failure under load on the i3; the runtime guard does) is the right mechanism,
  validated by this result.

## Pending (needs time or a person)
- **Full quality** VoiceBank+DEMAND (PESQ/STOI/eSTOI/SI-SDR): needs deps
  (`pesq`/`pystoi`) + a ~250 MB download. (Single-sample DNSMOS already done, weak.)
- **Blind ABX listening** (≥20 trials, binomial), by a person, to decide baseline-SB
  vs GTCRN and dpdfnet2-SB vs HR.
- **App:** model filter by self-measurement + step-down on XRUN (Step 5/6 of the
  plan); a UI decision.
- **Packaging:** `prepare_model.py` still uses OpenVINO only to extract
  init_state (build time); port it to onnxruntime to drop the makedep.
- **AOT (onnx2c/Lele) and a native DPDFNet engine:** only if `perf` on a
  MARGINAL model points at overhead rather than GEMM (no trigger: on the i3 the cost is
  inference, not overhead).
