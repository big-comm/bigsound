# BigLinux: choosing the default model and engine for neural noise reduction

> **Status:** dated research snapshot. Measurements and candidate architectures here are evidence, not the current runtime contract. Verify current behavior in the source code and `docs/microphone/architecture.md` before implementing changes.

**Revision:** 2026-09-09  
**Goal:** guide an AI agent to find, with reproducible tests on Linux, which **model + engine/runtime** combination should be the BigLinux default for real-time microphone noise reduction.

> **Important change from the previous version of this document:**  
> do not only evaluate which runtime runs the current ONNX models best.  
> **Treat FastEnhancer-Medium + faster-enhancer.c as a top-priority candidate to replace even the current model and become the BigLinux default solution**, if it wins on quality, CPU, memory, latency, compatibility and stability.

This revision also adds a third line of research: **compiling ONNX models ahead of time to C, Rust or native code**, or writing a specialized implementation. If BigLinux decides to invest in its own specialized implementation in C or Rust, **the defined target for that work is DPDFNet**, not GTCRN.

---

# 1. The real problem to solve

BigLinux needs to choose the best **live** noise reduction solution, not only the ONNX runtime that is fastest in an isolated benchmark.

The decision now has **two independent dimensions**:

## A. Which runtime is best for the ONNX models we already use?

Compare at least:

### Runtimes / engines
- current ONNX Runtime;
- ONNX Runtime Minimal / Reduced Operator Config;
- OpenVINO;
- RTen;
- tract.

### AOT compilation / code generation
- **Lele: ONNX → specialized Rust**;
- **emx-onnx-cgen: ONNX → deterministic C**;
- **onnx2c: ONNX → C**;
- **Burn ONNX: ONNX → Rust/Burn code**;
- IREE: ahead-of-time compilation;
- ONNX-MLIR: LLVM/native code.

### Runtimes and ports specialized for audio
- **DeepFilterNet3.c.wasm / native C engine**;
- **Vokra**, as an experimental speech-first Rust runtime;
- ncnn/MNN only when the model converts correctly.

These groups answer different questions. Do not evaluate an ONNX→C/Rust generator as if it were one more generic runtime.

## B. Which is the best complete noise reduction solution?

Here **keeping the current model is not required**.

Compare:

```text
current model + ONNX Runtime
current model + ONNX Runtime Minimal
current model + OpenVINO
current model + RTen
current model + tract
current model compiled with Lele
current model compiled to C, if compatible
current model compiled through ONNX-MLIR/IREE
...
versus
FastEnhancer-Medium + faster-enhancer.c
versus
DeepFilterNet3 + specialized C implementation
versus
DPDFNet + best available runtime
versus
DPDFNet + specialized C/Rust implementation, if developed
```

If `FastEnhancer-Medium + faster-enhancer.c` delivers the best overall result, it can and should be recommended as the default, even if that makes ONNX unnecessary for the default filter.

If **DPDFNet** is better in quality but costs too much through a generic runtime, the agent should seriously evaluate a specialized **DPDFNet → C or Rust** implementation, using the same principles that let `faster-enhancer.c` cut inference overhead drastically.

---

# 2. BigLinux priorities

Overall order of importance:

1. perceived voice quality;
2. no serious regression or artifact;
3. meeting the audio deadline with a wide margin;
4. p99/worst-case latency;
5. no XRUNs or glitches;
6. CPU;
7. RAM/PSS;
8. energy use;
9. compatibility with common computers;
10. stability over long runs;
11. installed size and dependencies;
12. ease of packaging and maintenance;
13. a license compatible with distribution.

Do not choose by mean inference time alone.

---

# 3. Existing baselines

The agent has already tested:

- **ONNX Runtime**
- **OpenVINO**

Keep those results where they are comparable, but repeat the tests needed so that every candidate uses exactly:

- the same audio files;
- the same sample rate;
- the same frames;
- the same hardware;
- the same governor;
- the same system load;
- the same metrics;
- the same warm-up period;
- the same streaming mode.

Also add a baseline that is still essential:

## ONNX Runtime Minimal

Do not compare new alternatives only against the full ONNX Runtime distribution.

Create a reduced build that contains only:

- the operators the BigLinux models need;
- the types they need;
- the execution providers actually used;
- the features actually needed.

Where it applies, also test:

- the `.ort` format;
- ahead-of-time optimizations;
- reduced operator config;
- a build without unused components;
- a controlled thread count;
- arena/memory pattern set for the real case.

---

# 4. TOP PRIORITY: FastEnhancer-Medium + faster-enhancer.c

Projects:

```text
FastEnhancer:
https://github.com/aask1357/fastenhancer

faster-enhancer.c:
https://github.com/kdrkdrkdr/faster-enhancer.c

runtime paper:
https://arxiv.org/abs/2607.25350
```

## 4.1 What it is

`faster-enhancer.c` **is not a generic ONNX runtime**.

It is a highly specialized C/SIMD implementation of:

```text
FastEnhancer-Medium
48 kHz
streaming speech enhancement
```

The implementation uses the published FastEnhancer weights and keeps the model architecture; the gain comes from specializing the runtime, the quantization and the kernels.

For BigLinux, name the candidate:

> **FastEnhancer-Medium + faster-enhancer.c**

and evaluate it as a **complete solution that is a candidate for the default filter**, not only as an optimization example.

---

# 5. faster-enhancer.c traits to verify on BigLinux

As researched on 2026-09-09, the project states:

- C/SIMD;
- no inference framework;
- no external runtime dependencies;
- CPU only;
- single-thread inference per frame;
- FastEnhancer-Medium 48 kHz;
- mono;
- causal streaming;
- 320 samples per call;
- 6.67 ms of audio per frame;
- zero look-ahead;
- fixed STFT alignment delay of 704 samples, about 14.67 ms;
- W8A8 INT8 weights;
- `511,754` parameters;
- a weight blob of `565,108 bytes`;
- main state reported at about `432,384 bytes`;
- no heap allocation after initialization;
- ISA-specific kernels;
- byte-identical output across tiers of the same architecture family, according to the project's tests.

Treat these numbers as an **external reference**, not as a BigLinux result.

Reproduce all of it on Linux x86-64.

---

# 6. Warning: faster-enhancer.c CPU requirements

On x86-64 today, the project uses these tiers:

```text
AVX2
AVX-VNNI
AVX-512 VNNI
```

The minimum x86 tier requires:

```text
AVX2 + FMA3 + F16C
```

The current runtime has no scalar/SSE4.1 fallback.

This is a critical question for deciding whether it can be the BigLinux **universal default**.

## Test

Build a matrix of real CPUs:

- an old CPU that BigLinux still supports;
- Intel with AVX2;
- AMD with AVX2;
- a recent Intel;
- AMD Zen 4 or later when available;
- CPUs with AVX-VNNI;
- CPUs with AVX-512 VNNI when available.

Detect features through CPUID.

### Possible outcomes

If FastEnhancer + faster-enhancer.c is the clear winner but does not run on old CPUs:

**do not discard the solution automatically.**

Evaluate a selection architecture:

```text
compatible CPU
    → FastEnhancer-Medium + faster-enhancer.c

CPU without AVX2/FMA3/F16C
    → fallback backend/model
```

The product's logical default can be FastEnhancer, even with a fallback for legacy hardware.

---

# 7. The published faster-enhancer.c benchmark does NOT replace a Linux benchmark

The published work reports, for the same FastEnhancer-Medium network:

```text
ONNX Runtime FP32: RTF ~0.230
faster-enhancer.c: RTF ~0.069
```

on the Apple M2 with its methodology, a difference of about `3.3×`.

This shows the strategy deserves priority, but:

> **do not extrapolate the 3.3× figure to Linux x86-64.**

The project itself says the x86 tiers compile and pass functional tests, but its main published performance numbers came from ARM.

The BigLinux decision must come from our own tests.

---

# 8. Published faster-enhancer.c quality

The project compared the quantized version with the FP32 graph of the **same FastEnhancer-Medium** on 824 VoiceBank-DEMAND utterances at 48 kHz.

Stated values:

| Implementation | PESQ | STOI | SNR |
|---|---:|---:|---:|
| FastEnhancer FP32/ONNX | 3.060 | 0.9512 | 19.43 dB |
| faster-enhancer.c INT8 | 3.054 | 0.9509 | 19.35 dB |

Reported difference:

```text
PESQ: -0.006
SNR:  -0.08 dB
```

This shows the INT8 port tracks the FP32 model very closely **on that test set**.

It does not answer the main BigLinux question:

> Is FastEnhancer better or worse than the denoise models we offer today?

We have to make that comparison ourselves.

---

# 9. Evaluate FastEnhancer as a MODEL, not only as an engine

The official repository has several FastEnhancer sizes.

For 48 kHz, the project lists about:

| Variant | Parameters | MACs |
|---|---:|---:|
| Tiny | 28 K | 177 M |
| Base | 101 K | 750 M |
| Small | 207 K | 1.822 G |
| Medium | 512 K | 8.0 G |
| Large | 1,132 K | 32.4 G |

`faster-enhancer.c` is currently specialized for **Medium 48 kHz**.

## First requirement

Test directly:

```text
FastEnhancer-Medium + faster-enhancer.c
```

against the best current BigLinux solution.

## Second requirement

If Medium is excellent in quality but too heavy for some CPUs, check whether these make sense:

- FastEnhancer Small;
- FastEnhancer Base;
- possibly Tiny;

and measure the ratio:

```text
quality / CPU / RAM / latency
```

## Third requirement

If Base or Small give enough quality, study whether the `faster-enhancer.c` techniques can be adapted to those variants.

Do not write that port before measuring the need.

---

# 10. The main test now has two different tables

## Table A: RUNTIME comparison with the SAME model

It answers:

> Which runtime runs each ONNX model we already use best?

Example:

```text
Current model X:
  ORT
  ORT Minimal
  OpenVINO
  RTen
  tract
  IREE
```

Here the output must be numerically equivalent within the appropriate tolerance.

---

## Table B: COMPLETE SOLUTION comparison

It answers:

> Which filter should be the user's default?

Example:

```text
Current model X + best runtime
Current model Y + best runtime
FastEnhancer-Medium + faster-enhancer.c
FastEnhancer-Small + available backend, if tested
FastEnhancer-Base + available backend, if tested
```

In this table, the networks differ.

CPU alone is therefore not enough.

The decision must weigh heavily:

- voice quality;
- noise suppression;
- speech preservation;
- artifacts;
- behavior at extreme SNR;
- robustness to different kinds of microphone and noise.

---

# 11. Audio types the BigLinux corpus must include

Build a reproducible set that represents a real Linux desktop.

Include at least:

- computer fan;
- laptop cooler;
- air conditioning;
- electrical noise/hiss;
- mechanical keyboard;
- laptop keyboard;
- mouse clicks;
- typing while speaking;
- traffic;
- motorcycle;
- bus;
- people in the background;
- television;
- background music;
- coffee shop/office;
- rain;
- wind;
- room reverberation;
- large room;
- webcam microphone;
- cheap headset;
- laptop microphone;
- USB microphone;
- quiet voice;
- loud voice;
- male voice;
- female voice;
- different languages;
- different distances from the microphone;
- different SNRs.

Wherever legally possible, keep a fixed regression corpus in the project, or reproducible instructions to obtain it.

---

# 12. A listening test is required

Objective metrics are not enough.

Run a blind test or, at minimum, an evaluation that does not show the listener which backend/model they are hearing.

Evaluate:

- naturalness;
- intelligibility;
- preservation of consonants;
- preservation of sibilants;
- breathing;
- metallic voice;
- musical noise;
- pumping;
- gaps in speech;
- clipped word onsets;
- clipped word endings;
- artificial change of timbre;
- residual noise;
- behavior during silence;
- silence ↔ speech transition.

Always compare FastEnhancer with the current filter.

---

# 13. Objective quality metrics

When a clean reference exists, measure, as applicable:

- PESQ;
- STOI;
- ESTOI;
- SI-SDR;
- SNR;
- DNSMOS;
- SCOREQ or an equivalent suitable metric;
- WER with a fixed ASR, to check that intelligibility is preserved;
- clipping;
- DC offset;
- NaN/Inf.

Do not choose the model by a single metric.

Record results per noise category, not only as a global mean.

---

# 14. faster-enhancer.c is especially interesting because it is built for streaming

There is a critical difference between:

```text
a benchmark that processes a file as fast as possible
```

and:

```text
an audio callback that receives one frame every 6.67 ms
```

The `faster-enhancer.c` work itself points this out.

So run two benchmarks:

## Racing

Process frames continuously, as fast as possible.

It serves for:

- throughput;
- microarchitectural comparison;
- hotspot profiling.

## Paced / real-time

Deliver exactly one frame at the rate the audio arrives.

It serves for:

- governor behavior;
- real CPU frequency;
- energy;
- wakeups;
- jitter;
- p99;
- missed deadlines.

**Paced mode carries more weight in choosing the BigLinux default.**

---

# 15. Real PipeWire integration

After the microbenchmarks, integrate each finalist into the real path.

Measure:

```text
PipeWire input
    ↓
required conversion/resampling
    ↓
preprocessing
    ↓
model
    ↓
postprocessing
    ↓
PipeWire output
```

Record:

- end-to-end latency;
- XRUNs;
- glitches;
- p50;
- p95;
- p99;
- maximum;
- CPU use;
- CPU per thread;
- wakeups;
- RAM/PSS;
- copies;
- allocations.

A runtime that wins in isolation can lose after integration.

---

# 16. Compare algorithmic latency separately

Do not confuse:

```text
compute time
```

with:

```text
algorithmic latency
```

In `faster-enhancer.c`, processing runs in blocks of 320 samples at 48 kHz, but there is also the STFT alignment the project reports.

For each solution, calculate:

```text
buffering latency
+
model algorithmic latency
+
compute latency
+
latency added by integration
```

The final report must show each one separately, and the total.

---

# 17. Critical rule: p99 matters more than the mean

Example:

```text
Runtime A
mean = 1.8 ms
p99  = 6.5 ms
```

versus:

```text
Runtime B
mean = 2.2 ms
p99  = 2.8 ms
```

For a 6.67 ms frame, B can be much safer.

Always record:

- minimum;
- mean;
- p50;
- p90;
- p95;
- p99;
- p99.9 when there are enough samples;
- maximum;
- deadline misses.

---

# 18. Real-Time Factor

Calculate:

```text
RTF = time to process the audio / duration of that audio
```

For a live system:

```text
RTF < 1
```

is only the mathematical minimum.

To be the default, we want a wide margin.

Record:

- racing RTF;
- paced RTF;
- mean RTF;
- equivalent p99 RTF.

---

# 19. Allocations: a potentially important advantage of faster-enhancer.c

The project states:

> no heap allocation after startup.

Verify this on Linux.

After `fe_init`, profile for several hours and confirm:

- `malloc`;
- `calloc`;
- `realloc`;
- `free`;
- indirect allocators.

Compare with each ONNX runtime.

A desirable goal for any live audio implementation is:

```text
0 allocations per frame in the hot path
```

or as close to that as possible.

---

# 20. Memory copies

Instrument the path:

```text
PipeWire buffer
→ filter input
→ model tensor/buffer
→ internal state
→ output
→ PipeWire
```

Count unavoidable and avoidable copies.

Investigate:

- in-place processing;
- persistent buffers;
- preallocated output;
- tensor reuse;
- zero-copy where the API allows.

According to its API, `faster-enhancer.c` accepts in-place processing; test whether the integration can use it.

---

# 21. Memory use

Measure:

- RSS;
- PSS;
- private memory;
- peak at initialization;
- steady state;
- heap;
- mappings;
- growth over 30 min;
- growth over 2 h.

Separate:

```text
weights
model state
runtime
workspace/scratch
audio buffers
libraries
```

The small weight blob of `faster-enhancer.c` does not automatically mean the whole process uses only that much.

Measure the real process.

---

# 22. Threads

For generic runtimes, test:

```text
1
2
4
default/auto
```

For `faster-enhancer.c`, measure its real single-thread behavior.

A default filter should not consume several cores only to win a throughput benchmark.

Evaluate interference with:

- PipeWire;
- browser;
- video conferencing;
- desktop;
- other filters.

---

# 23. Energy

Especially on laptops, measure when possible:

- package energy;
- energy per minute of active microphone;
- mean frequency;
- time in turbo;
- wakeups;
- C-states;
- temperature.

Noise reduction can stay on for hours.

A small difference in mean CPU can make a real difference in battery life.

---

# 24. Test under load

Run each finalist in:

## Scenario 1

Filter alone.

## Scenario 2

Filter + browser with several tabs.

## Scenario 3

Filter + video conferencing.

## Scenario 4

Filter + 1080p/4K video.

## Scenario 5

Filter + other BigLinux audio processing.

## Scenario 6

A short compile/decompression load in the background.

Measure deadline misses and p99.

---

# 25. Long-duration test

Run:

```text
30 minutes: required
2 hours: recommended
```

Check for:

- leaks;
- state growth;
- XRUNs;
- NaN;
- Inf;
- crashes;
- corruption;
- loss of synchronization;
- late spikes;
- change in quality.

---

# 26. RTen: high priority for the existing ONNX models

Project:

```text
https://github.com/robertknight/rten
```

Test:

- support for every operator;
- `.onnx` directly;
- the `.rten` format;
- startup;
- PSS;
- CPU;
- p50/p95/p99;
- recurrent states;
- shapes;
- INT8 where applicable;
- allocations;
- copies.

RTen remains a strong candidate for lowering the cost of the existing ONNX models.

But **do not let a possible RTen win stop the tests of compiled or specialized solutions**.

---

# 27. tract: high priority for the existing ONNX models

Project:

```text
https://github.com/sonos/tract
```

Test:

- compatibility;
- CPU;
- PSS;
- startup;
- p99;
- stateful/recurrent;
- thread count;
- allocations;
- quantization;
- real integration.

Compare directly with RTen, ORT Minimal and OpenVINO.

---

# 28. Lele: HIGH PRIORITY, ONNX → specialized Rust

Project:

```text
https://github.com/miuda-ai/lele
```

Lele matters in particular because it **does not follow the generic ONNX runtime approach**.

Flow:

```text
model.onnx
    ↓
AOT codegen
    ↓
specialized Rust code
+ weights
    ↓
rustc/LLVM
    ↓
native binary
```

According to the project:

- each operator becomes a direct Rust call;
- the graph is not walked on every inference;
- buffers are planned and reused;
- operators are fused;
- constant folding;
- kernels specific to audio, vision and speech;
- SIMD on supported architectures;
- no dependency on ONNX Runtime in the final inference process.

The project's published benchmarks show that the gain depends heavily on the model, reaching multiples of ORT's performance in some cases. **These numbers are only an external reference and must be reproduced on BigLinux's Linux/x86-64.**

## Required test

Try to convert **each ONNX denoise model BigLinux uses today**.

For each model:

1. list the operators;
2. try codegen without changing the graph;
3. document missing operators;
4. if only a few simple operators are missing, estimate whether implementing them in Lele is worth it;
5. compile Release/LTO;
6. measure CPU/PSS/p99;
7. measure the number of allocations in the hot path;
8. validate numerical equivalence;
9. validate streaming/state;
10. compare directly with ORT, ORT Minimal, OpenVINO, RTen and tract.

### Rule

If Lele supports the model without large adaptations, it goes to the final round.

---

# 29. DeepFilterNet3.c.wasm: specialized C implementation

Project:

```text
https://github.com/kdrkdrkdr/DeepFilterNet3.c.wasm
```

Despite the `.wasm` name, the core is a **C reimplementation of the DeepFilterNet3 inference engine**, and the project also has a native path and test.

The motivation is very close to that of `faster-enhancer.c`:

- remove the ONNX graph interpreter;
- remove generic runtime overhead;
- implement GRU, Conv, matvec and the other needed operations directly;
- use fixed-size buffers;
- zero heap during processing;
- SIMD;
- an engine built specifically for streaming that model.

## Why test it

This project answers two questions:

1. Is **DeepFilterNet3 with a specialized C engine** a better complete solution than the current filters?
2. Which of its techniques can be reused in a possible specialized **DPDFNet** implementation?

## Test

Compile natively on Linux x86-64.

Do not evaluate only WASM.

Measure:

- quality;
- CPU;
- PSS;
- p99;
- latency;
- allocations;
- copies;
- persistent state;
- behavior under PipeWire;
- AVX2/AVX-512 compatibility;
- energy use.

Compare against FastEnhancer-Medium + faster-enhancer.c and against the best available DPDFNet.

---

# 30. DPDFNet: priority candidate for our own C/Rust implementation

Official project:

```text
https://github.com/ceva-ip/DPDFNet
```

DPDFNet is a family of **causal, mono models suited to streaming speech enhancement**, derived from DeepFilterNet2 and extended with Dual-Path RNN blocks.

The project provides:

- 8 kHz models;
- 16 kHz models;
- 48 kHz models;
- PyTorch;
- ONNX;
- TFLite;
- stateful inference;
- a real-time demo.

The official CPU inference package currently uses ONNX Runtime, so there is room to check whether a specialized implementation cuts the cost substantially.

## 48 kHz models of particular interest

As researched on 2026-09-09:

```text
dpdfnet2_48khz_hr
≈ 2.58 M parameters
≈ 2.42 G MACs
ONNX ≈ 10 MB

dpdfnet8_48khz_hr
≈ 3.63 M parameters
≈ 7.17 G MACs
ONNX ≈ 14.2 MB
```

These numbers are an external reference; confirm them on the revision actually packaged.

## BigLinux project decision

> **If we write our own specialized implementation in C or Rust, the target is DPDFNet. Do not direct that effort at GTCRN.**

GTCRN can still appear as a model comparison when there is a technical reason, but **it is not the target of the specialized implementation defined in this work**.

## Before implementing

First decide which DPDFNet variant deserves the investment:

- baseline 16 kHz;
- DPDFNet2;
- DPDFNet4;
- DPDFNet8;
- DPDFNet2 48 kHz HR;
- DPDFNet8 48 kHz HR.

For general desktop use and high-quality voice, give special attention to the 48 kHz variants, but let the tests decide.

---

# 31. Strategy for a specialized DPDFNet in C or Rust

Do not start with a manual port of the whole model.

Work in phases.

## Phase A: establish a baseline

Measure the chosen DPDFNet with:

```text
ONNX Runtime
ONNX Runtime Minimal
OpenVINO
RTen
tract
Lele
ONNX-MLIR/IREE, when compatible
```

## Phase B: analyze the graph

Produce a complete inventory:

```text
operator
shape
dtype
execution frequency
accumulated time
temporary memory
recurrent state
```

Use profiling to find the real hotspots.

## Phase C: automatic prototype

Try:

```text
DPDFNet ONNX → Lele → Rust
DPDFNet ONNX → emx-onnx-cgen → C
DPDFNet ONNX → onnx2c → C
DPDFNet ONNX → Burn ONNX → Rust
DPDFNet ONNX → ONNX-MLIR → native
```

This shows whether much of the specialization is possible without porting the network by hand.

## Phase D: manual specialization of the hotspots only

If needed, replace critical kernels with our own implementations:

- Dual-Path RNN;
- GRU/RNN;
- GEMM/GEMV;
- convolution;
- normalization;
- complex operations;
- STFT/iSTFT;
- deep filtering;
- activations;
- quantization/dequantization.

## Phase E: goals of the specialized runtime

Aim for:

- no ONNX parser on the user's computer;
- no graph traversal at run time;
- no heap allocation per frame;
- buffers planned ahead of time;
- persistent state reused;
- prepacked weights;
- operator fusion;
- SIMD;
- dispatch by ISA;
- a minimum of copies;
- efficient single-thread processing when possible.

---

# 32. emx-onnx-cgen: ONNX → deterministic C

Project:

```text
https://github.com/emmtrix/emx-onnx-cgen
```

This project converts ONNX into explicit, deterministic C.

Relevant traits:

- memory layout known at compile time;
- auditable C code;
- explicit control flow;
- can generate code without dynamic allocation;
- needs no external ML runtime;
- wide, recent coverage of ONNX operators;
- output suited for later compilation with GCC/Clang;
- can serve as input for more specialized optimizations.

## Important limitation

The project states that **aggressive performance optimization is not the main goal of the C generator**.

So do not assume:

```text
ONNX → C
=
automatically faster than ORT
```

The interest for BigLinux lies elsewhere:

1. remove the generic runtime;
2. get a correct C implementation;
3. find loops and hotspots;
4. let Clang/GCC optimize;
5. replace only critical kernels with specialized SIMD.

## DPDFNet test

This should be one of the first automatic compilers tested, if the chosen DPDFNet has shapes static enough.

Compare:

```text
plain emx C
emx C + -O3/LTO
emx C + specialized kernels
```

---

# 33. onnx2c: ONNX → one C file

Project:

```text
https://github.com/kraiskil/onnx2c
```

onnx2c:

- reads ONNX;
- generates C code;
- allocates buffers at compile time;
- avoids dynamic memory;
- depends on little more than the C math library;
- writes its output to a single C file.

It is very attractive in concept for real-time audio.

## Limitation

Operator coverage is smaller than in generic runtimes.

As researched, the project reports full or partial implementation of a fraction of the ONNX set, not universal coverage.

## Rule

Try DPDFNet and the current ONNX models.

If they fail on only a few simple operators, record which ones and estimate the cost of adding support.

Do not spend a large effort adapting the model if the gap is wide.

---

# 34. Burn ONNX: ONNX → modifiable Rust

Project:

```text
https://github.com/tracel-ai/burn-onnx
```

Burn ONNX converts models into **native Rust code for the Burn ecosystem**.

Advantages:

- the generated Rust code is readable and modifiable;
- weights in its own format;
- graph simplifications;
- constant folding;
- common subexpression elimination;
- dead-code elimination;
- operators can be replaced with our own kernels;
- several backends: CPU/GPU/WGPU;
- `std` and `no_std` support in relevant parts of the ecosystem.

## Specific interest for DPDFNet

It can serve as a bridge:

```text
DPDFNet ONNX
    ↓
Burn ONNX
    ↓
generated Rust
    ↓
replace only the hotspots
    ↓
specialized Rust runtime
```

Compare with Lele.

If Burn adds a lot of framework overhead, Lele or a more direct Rust port can be better.

---

# 35. Vokra: experimental speech-first Rust runtime

Project:

```text
https://github.com/ayutaz/vokra
```

Vokra is a Rust runtime specialized for speech workloads.

Relevant traits:

- avoids ONNX in the final runtime;
- offline conversion;
- audio and speech operators as first-class;
- STFT/iSTFT;
- streaming state;
- denoise;
- CPU backends, with accelerators in development;
- DeepFilterNet3 support and validation, as described by the project.

## Status

The project itself says it is **pre-release and not ready for production**.

So:

- use it for research and benchmarks;
- study its architecture;
- do not make it a critical BigLinux dependency without assessing its maturity;
- watch in particular for kernels and abstractions useful to a possible DPDFNet in Rust.

---

# 36. IREE: an AOT option

Project:

```text
https://iree.dev/
```

Flow:

```text
ONNX
→ import
→ MLIR
→ ahead-of-time compilation
→ artifact
→ IREE runtime
```

It can move parsing and optimization work out of the user's startup.

Measure:

- final runtime;
- artifact;
- PSS;
- CPU;
- p99;
- startup;
- dependencies;
- compatibility across CPUs;
- whether each ISA needs its own artifact.

Compilation must happen at build/packaging time.

---

# 37. ONNX-MLIR: ONNX → LLVM/native code

Project:

```text
https://github.com/onnx/onnx-mlir
```

It is especially interesting when the model is fixed and shipped by BigLinux:

```text
model.onnx
    ↓
ONNX-MLIR
    ↓
LLVM
    ↓
native library
```

The heavy compile environment can stay on the BigLinux server/build system only.

The user's computer gets only what it needs to run.

## Test

For the models that compile correctly:

- `-O3`;
- library output;
- specific CPU and generic CPU;
- PSS;
- p99;
- library size;
- compatibility;
- numerical quality;
- integration cost.

---

# 38. ncnn and MNN: secondary

Test only when:

- conversion is reliable;
- the operators are supported;
- quality does not change;
- the model clearly benefits.

Do not spend excessive time trying to adapt an incompatible model.

---

# 39. Principles learned from faster-enhancer.c and DeepFilterNet3.c

The largest gain does not come from the C or Rust language alone.

The goal is to replace:

```text
generic ONNX graph
+ parser
+ scheduler
+ dispatch
+ tensor allocator
+ generic kernels
```

with something close to:

```text
functions known at compile time
+ fixed execution order
+ planned memory
+ prepacked weights
+ specific kernels
+ model-specific fusions
+ SIMD
+ INT8/FP16 when safe
+ zero malloc in the hot path
```

These principles should guide any specialized port of **DPDFNet**.

---

# 40. Required profiling

Use Linux tools as appropriate:

```text
perf
hotspot
heaptrack
valgrind/massif
/usr/bin/time -v
smem
pmap
strace
```

Questions:

- is the time in the GEMMs/GEMVs?
- STFT/iSTFT?
- Dual-Path RNN?
- GRU?
- convolutions?
- deep filtering?
- quantization?
- copies?
- malloc?
- resampling?
- thread synchronization?
- PipeWire integration?

Do not optimize by assumption.

---

# 41. Compilation

For every candidate:

- Release;
- `-O3`/equivalent;
- LTO when safe;
- no debug in the benchmark;
- separate symbols when needed;
- record the compiler and its version;
- record `CFLAGS`/`CXXFLAGS`/`RUSTFLAGS`;
- do not hide the use of `-march=native`.

Test separately:

```text
generic distribution build
x86-64-v2 build, if applicable
x86-64-v3 / AVX2 build
AVX-VNNI build
AVX-512/VNNI build when the hardware exists
```

Evaluate runtime dispatch instead of shipping a single binary that old CPUs cannot run.

---

# 42. Compatibility and fallback

Create an extended table:

| CPU/ISA | FastEnhancer C | Specialized DPDFNet | ORT Min | OpenVINO | RTen | tract | Lele |
|---|---|---|---|---|---|---|---|
| BigLinux baseline | | | | | | | |
| AVX2/FMA | | | | | | | |
| AVX-VNNI | | | | | | | |
| AVX-512 VNNI | | | | | | | |

If a highly efficient backend requires a recent CPU, that **does not eliminate it automatically**.

There can be:

```text
main backend for modern CPUs
+
fallback for old CPUs
```

Selection must be automatic.

---

# 43. Licenses

Confirm the license of the exact revision of:

- FastEnhancer;
- faster-enhancer.c;
- DeepFilterNet3.c.wasm;
- DPDFNet;
- Lele;
- emx-onnx-cgen;
- onnx2c;
- Burn/Burn ONNX;
- Vokra;
- RTen;
- tract;
- IREE;
- ONNX-MLIR;
- OpenVINO;
- ONNX Runtime.

DPDFNet currently publishes its main project under **Apache-2.0**, but also confirm:

- the license of the weights;
- notices;
- datasets;
- bundled components;
- third-party files.

Do not confuse the code license with the license of the training data.

---

# 44. Reproducible benchmark

Each run must record:

```text
BigLinux git commit
model
model variant
SHA-256 of the weights
backend/compiler
backend version/commit
FP32/FP16/BF16/INT8
CPU
microarchitecture
CPUID/features
total RAM
kernel
governor
SMT
threads
sample rate
frame/hop
warm-up
duration
racing/paced
compile flags
```

Save to JSON/CSV.

---

# 45. Minimum metrics per solution

| Metric | Required |
|---|---|
| Listening quality | yes |
| PESQ/STOI/SI-SDR/etc. | yes, when applicable |
| Compatibility | yes |
| Algorithmic latency | yes |
| Compute latency | yes |
| End-to-end | yes |
| p50 | yes |
| p95 | yes |
| p99 | yes |
| maximum | yes |
| racing RTF | yes |
| paced RTF | yes |
| mean CPU | yes |
| peak CPU | yes |
| PSS | yes |
| RSS | yes |
| peak RAM | yes |
| allocations in the hot path | yes |
| avoidable copies | yes |
| threads | yes |
| XRUNs | yes |
| energy | recommended |
| installed size | yes |
| dependencies | yes |
| license | yes |

---

# 46. Elimination criteria

Eliminate as the default if there is:

- noticeably lower quality;
- a real loss of intelligibility;
- serious artifacts;
- a crash;
- corruption of the streaming state;
- NaN/Inf;
- recurring XRUNs;
- a p99 without margin;
- a memory leak;
- an incompatible license;
- hardware incompatibility without a workable fallback;
- an overly fragile integration.

---

# 47. Deadline margin

Do not accept:

```text
p99 ≈ frame duration
```

Aim at first for:

```text
processing p99 <= 50% of the available budget
```

and preferably a wider margin.

The deciding test is the real PipeWire pipeline.

---

# 48. Recommended order of work: current revision

## Phase 0: the most promising complete solutions

Test first:

```text
FastEnhancer-Medium + faster-enhancer.c
DeepFilterNet3 + specialized C engine
DPDFNet + current/baseline implementation
```

Goal: find which **model** gives BigLinux the best quality.

---

## Phase 1: correct baselines for the ONNX models

For the relevant models:

```text
ONNX Runtime
ONNX Runtime Minimal
OpenVINO
RTen
tract
```

---

## Phase 2: high-priority AOT compilation

Test:

```text
Lele              → specialized Rust
emx-onnx-cgen     → C
onnx2c            → C, if compatible
Burn ONNX         → Rust/Burn
ONNX-MLIR         → native code
IREE              → AOT code/artifact
```

**Test Lele and emx-onnx-cgen early**, because they bear directly on the hypothesis of removing the generic runtime.

---

## Phase 3: decision on a specialized DPDFNet

If DPDFNet shows the best quality or a real advantage, but is limited by CPU, RAM or latency:

```text
AUTHORIZE A DPDFNET C/RUST PROTOTYPE
```

Start with automatic codegen and profiling.

Port by hand only where a gain is likely.

---

## Phase 4: final round

Compare at least:

```text
best current model + best runtime/AOT
FastEnhancer-Medium + faster-enhancer.c
DeepFilterNet3 + specialized C
DPDFNet + best runtime/AOT found
specialized DPDFNet C/Rust, if developed
```

---

# 49. FastEnhancer can be the default

If:

```text
FastEnhancer-Medium + faster-enhancer.c
= better or equal quality
+ lower CPU
+ lower PSS
+ better p99
+ adequate stability
```

recommend it as the default, with a fallback where needed.

---

# 50. DPDFNet can be the default, even with its own engine

If the tests show:

```text
DPDFNet
= best perceived quality
or best robustness in real noise
```

but ONNX Runtime, OpenVINO and the others use too many resources, **do not discard DPDFNet because of the runtime**.

Run the investigation:

```text
DPDFNet
→ Lele/Rust
→ emx/C
→ ONNX-MLIR
→ specialized kernels
→ possibly our own C/Rust engine
```

The final decision can be:

```text
BIGLINUX DEFAULT:
DPDFNet + specialized C/Rust engine
```

if the data justify it.

---

# 51. Possibility of several tiers

A possible example:

```text
Default:
specialized DPDFNet or FastEnhancer C

Fallback for old CPUs:
light model + ORT Minimal/RTen/tract

Optional maximum quality:
heavier DPDFNet variant or another winning model
```

The UI must stay simple.

Select automatically whenever possible.

---

# 52. What NOT to do

Do not:

- choose a language by reputation;
- assume C always beats Rust;
- assume Rust always has overhead;
- confuse code generation with automatic optimization;
- declare Lele the winner without a Linux benchmark;
- declare emx-onnx-cgen fast only because it removes ORT;
- declare `faster-enhancer.c` 3.3× faster on BigLinux without reproducing it;
- ignore ORT Minimal;
- compare different models and credit the gain to the runtime;
- measure only the mean;
- ignore paced mode;
- ignore PipeWire;
- ignore old CPUs;
- optimize without `perf`;
- start a full DPDFNet port before finding the hotspots;
- direct our own implementation at GTCRN: **the defined target is DPDFNet**.

---

# 53. Required deliverables

## `denoise-benchmark.md`

Include:

- models;
- engines;
- code generators;
- hardware;
- methodology;
- quality;
- CPU;
- memory;
- latency;
- XRUNs;
- energy;
- compatibility;
- licenses;
- problems found.

## `denoise-benchmark.json`

Raw data.

## `DENOISE-AOT-COMPILERS.md`

Record for each model:

```text
Lele:
  compiled?
  missing operators?
  numerical result?
  CPU/PSS/p99?

emx-onnx-cgen:
  compiled?
  malloc in the hot path?
  CPU/PSS/p99?

onnx2c:
  compiled?
  missing operators?
  CPU/PSS/p99?

Burn ONNX:
  compiled?
  backend overhead?
  CPU/PSS/p99?

ONNX-MLIR/IREE:
  compiled?
  artifact size?
  CPU/PSS/p99?
```

## `dpdfnet-native-feasibility.md`

If DPDFNet stays a finalist, record:

```text
chosen variant:
quality:
operators:
hotspots:
recurrent state:
memory:
allocations:
copies:
kernels to specialize:
C feasibility:
Rust feasibility:
estimated gain:
automatic prototype available:
need for a manual port:
```

## `DENOISE-DECISION.md`

Minimum format:

```text
DEFAULT SOLUTION:
model:
engine:
language:
weight format:
sample rate:
minimum CPU:
ISA:
threads:
quality:
CPU:
PSS:
p99:
algorithmic latency:
end-to-end latency:
paced RTF:
XRUNs:
installed size:
license:

FALLBACK:
...

OPTIONAL MODE:
...
```

---

# 54. Final questions the agent must answer

1. **Which model gives the best noise reduction for real use on BigLinux?**
2. **Which runtime runs the existing ONNX models best?**
3. **Does compiling the model ahead of time to C, Rust or native code beat ORT/OpenVINO?**
4. **Should FastEnhancer-Medium + faster-enhancer.c be the default?**
5. **Should DeepFilterNet3.c be the default?**
6. **Should DPDFNet be the default?**
7. **If DPDFNet is the best model, is a specialized C/Rust engine for it worth writing?**
8. **What is the right fallback for old CPUs?**

The decision must rest on BigLinux measurements.

---

# 55. Main technical sources

Consulted and reviewed on 2026-09-09:

```text
FastEnhancer
https://github.com/aask1357/fastenhancer

FastEnhancer paper
https://arxiv.org/abs/2509.21867

faster-enhancer.c
https://github.com/kdrkdrkdr/faster-enhancer.c

faster-enhancer.c paper
https://arxiv.org/abs/2607.25350

DeepFilterNet3.c.wasm
https://github.com/kdrkdrkdr/DeepFilterNet3.c.wasm

DPDFNet
https://github.com/ceva-ip/DPDFNet

Lele
https://github.com/miuda-ai/lele

emx-onnx-cgen
https://github.com/emmtrix/emx-onnx-cgen

onnx2c
https://github.com/kraiskil/onnx2c

Burn ONNX
https://github.com/tracel-ai/burn-onnx

Vokra
https://github.com/ayutaz/vokra

RTen
https://github.com/robertknight/rten

tract
https://github.com/sonos/tract

IREE
https://iree.dev/

ONNX-MLIR
https://github.com/onnx/onnx-mlir

ONNX Runtime
https://onnxruntime.ai/

OpenVINO
https://github.com/openvinotoolkit/openvino
```
