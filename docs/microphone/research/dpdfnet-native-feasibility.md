# DPDFNet2-HR: feasibility of AOT/native/INT8 (measured 2026-09-10)

> **Status:** dated research snapshot. Measurements and candidate architectures here are evidence, not the current runtime contract. Verify current behavior in the source code and `docs/microphone/architecture.md` before implementing changes.

The user's question: *would converting DPDFNet2-HR's `.onnx` to C/Rust (AOT), or
quantizing it, make it as light as FastEnhancer?*

**Measured answer: no.** Every automatic path (pure-Rust interpreter, AOT
with generic kernels, and INT8 quantization) runs **slower** than the current ORT-FP32,
and INT8 also **degrades quality**. ORT (MLAS) is already the best runtime for this
model.

## The model (favorable to AOT on paper, but…)
- opset 17, IR 8, **fully static graph** (in `[1,1,481,2]`+`[56436]`, no
  Loop/If/Scan/Shape). 493 nodes, 26 types.
- 4 **bidirectional** GRUs (hidden 64, intra-chunk), 30 Conv, 22 Gemm, 14 MatMul,
  8 LayerNorm. FP32 weights ~10.2 MB.
- On paper this favors AOT (static, no control flow). In practice the math ops
  are **small** (width 64): INT8/VNNI has no bulk to gain from, and the
  quantization overhead dominates.

## Measurements (i5-13400, 1 thread, ORT 1.28, streaming with the state fed back)
Input = STFT of real speech (nfft 960). SDR = fidelity vs FP32. The 1st-round
numbers were corrected by the audit (subagent): the initial static QDQ gave 0 dB because of a
**config bug** (all 457 activations quantized, including GRU/LayerNorm; 43 Q
with scale 1.0 from calibrating with `state_in`=zeros; the `spec` scale zeroed the input;
an asymmetric int8 activation that x86 does not support). Redone correctly below, and even
done correctly, it loses.

| path | ms/inf (mean) | vs ORT-FP32 | SDR in-dist / out-dist |
|---|---|---|---|
| **ORT FP32 (current)** | **1.55–1.60** | — (baseline) | — |
| `quant_pre_process` + onnxsim (graph cleanup only) | 1.54 | ~equal | identical |
| tract 0.22 (pure-Rust, `-O`, fuses the graph) | 5.06 | **1.75× slower** | 132 dB |
| ORT dynamic INT8 (W8A8, FastEnhancer's scheme) | 2.68–2.79 | 1.55× slower | 14–28 dB |
| ORT static INT8 **corrected** (U8S8, per-channel, **Gemm only**, calibration with real state) | **1.41–1.43** | ~9% faster | **39 dB / 14 dB** |
| ORT static INT8, Conv only / Conv+Gemm | 1.57–1.85 | equal/slower | 17 dB |
| FP16 (`transformers.float16`, keep_io_types) | 1.91 | slower | 28 dB |

FastEnhancer-Medium, for reference: ~0.59 ms/inf, RTF **0.089**.

## Where the FP32 time really goes (ORT profile, 1 thread)
23.05 MMAC/frame (GRU 8.65M · MatMul 6.8M · Conv 5.5M · Gemm 2.1M) in ~1.6 ms =
**14 GMAC/s** (only 15–20% of the FP32 peak of 1 core). Gemm 20% (the 10 768×256 GEMVs of the
GRU cell, M=1, are **memory-bound**: ~786 KB of weights at ~20 GB/s), GRU 19%, Conv 8%,
and the glue (Reshape/Transpose/Add/memcpy on 120 KB tensors) another ~40%. **Measured dispatch
floor = 0.24 µs/node → ~0.11 ms for the 476 nodes** (small). So the model is **not
dispatch-bound**: the loss is *inside* ORT's kernels (GEMV bandwidth, the GRU
loop, glue copies), not in walking the graph.

## Why it loses
- **Best PTQ ceiling on ORT ≈ 1.41 ms vs 1.55 FP32 (~9%)**, and static calibration
  **does not generalize** (39 dB on the calibrated clip, **14 dB on audio outside the calibration set**),
  an auditable regression. Not worth it.
- tract and FP16 are slower on the CPU; Conv-INT8 is slower and 17 dB.
- **FastEnhancer's quantization scheme is the SAME** dynamic W8A8 that ORT already
  does (its README: *"Training-free. Post-training quantization only… ORT
  DynamicQuantizeLinear semantics"*). Nothing exotic to copy.
- FastEnhancer's advantage is the **runtime**: a C engine hand-written for one
  fixed model, with int8 microkernels at **85–93% of the ISA peak**, Winograd, fused
  transpose+quantize, zero dispatch → **~78 GMAC/s vs ORT's 14**. And it does **2× the MACs**
  (46 MMAC/frame) and still runs in 0.59 ms. The 4–5× gap is **engine efficiency**,
  not the quantization scheme or the model size.

## Automatic onnx→C/Rust converters: checked
- **onnx2c** (kraiskil): the operator files **have neither GRU nor ReduceSum** (it has
  LSTM, not GRU). Our model has 4 GRU + 6 ReduceSum → onnx2c **does not compile the
  model**. An empirical wall, not a prediction.
- **tract** (the best pure-Rust engine, it HAS GRU): compiles, but is **1.75× slower** than
  ORT (measured above). An optimized interpreter still loses to MLAS.
- **Lele/Burn/deepC/emx-onnx-cgen**: emit naive kernels and/or immature GRU; the
  public data point for a bidirectional GRU on CPU (C++ TorchScript 120 ms vs ORT 40 ms,
  3× slower) and the profile analysis (bottleneck = memory-bound GEMV + the GRU loop, which
  MLAS already does near optimum) predict defeat. None is worth a test.
- **DeepFilterNet3.c.wasm** (kdrkdrkdr): NOT a converter; it is a **hand-written C port**
  of a **different** model (DeepFilterNet3), FP32, custom GRU/Conv/matvec + KissFFT,
  no runtime (~1 ms M2). It confirms that the "hand-written engine" route works, but it is a
  specific port of another model and **does not produce a lighter DPDFNet2-HR**. (It would only
  matter if we switched the model to DFN3, which is already a candidate through ORT and was not the
  user's preference.)

## The only path left (not recommended)
Write a native engine by hand for DPDFNet's fixed model (FP32, then W8A8), in the style of
FastEnhancer. The profile shows where: the GRU loops + 10 GEMVs = 40% of the time, glue
~40%. Estimate: **0.5–0.8 ms FP32 with exact fidelity**. Cost: **weeks, a
project**, not an experiment. No clear return (see the practical conclusion below).

## Practical conclusion
There is no tier where "making HR as light as FastEnhancer" unlocks anything:
- **i5**: HR on ORT-FP32 already **runs with headroom** (~1.55–1.6 ms; **RTF 0.16** vs FE
  0.089 → only **1.8× heavier**, not "much"). It is already the quality tier and already SHIPS.
- **i3**: FastEnhancer's target (AVX2+FMA+F16C) **does not even exist** there; HR is not
  the default either. The i3 stays on GTCRN/baseline-SB in any case.

**Recommendation: close the AOT/native/quantization line of work.** Keep DPDFNet2-HR as
the i5 quality option on **ORT-FP32** (the most natural to the user's ear), with
FastEnhancer as the lighter i5 alternative. This matches the gate in Step 6 of the plan
("if the time is in GEMM/MLAS, no C generator wins; stop").
