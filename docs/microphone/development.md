# Development guide

## Runtime and tools

Use the workspace's Rust 1.98.1 floor. The filter needs PipeWire, WirePlumber
and the plugin packages the recipe declares.

Reuse existing tools and offline artifacts. Do not replace system libraries,
download a second global toolchain or modify DSP dependencies merely to make
an incomplete offline environment appear green.

## Source execution

```bash
CARGO_BUILD_JOBS=1 cargo build --release --locked -p biglinux-microphone -p bigsound-app
"${CARGO_TARGET_DIR:-$PWD/target}/release/bigsound-app" --input
```

BigSound's window runs the `biglinux-microphone-cli` beside it. Source
execution is not a substitute for installing the plugins, WirePlumber policy
and user services; see [packaging.md](packaging.md).

## Validation

Use [testing.md](testing.md) for the gate. Begin with the small affected
Rust target. Use one Cargo job on 4 GiB workers; never run a
second build while an earlier one is still executing. Never count an
unavailable check as passed.

## Code contracts

Settings reads must not write settings. Calibration restores the captured
original device and volume, not a later refreshed default device.

Keep realtime callbacks free of filesystem access, subprocesses, blocking
locks and allocation-heavy work. Unit-policy tests do not prove DSP quality.

Docs describe current behavior; measurements with a date live in
`docs/microphone/research/`.
