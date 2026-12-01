#!/usr/bin/env python3
"""Run the offline DSP soak under bounded CPU load and sample peak resident memory.

The load and the program under test run together in a systemd user scope held
to 2 CPUs, 1.5 GiB of RAM without swap and idle I/O at 100 MB/s per disk, so they
contend with each other and the rest of the machine stays usable.
"""

import hashlib
import multiprocessing
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

SCOPE_MARKER = "BIGSOUND_STRESS_SCOPE"
SCOPE_LIMITS = ["CPUQuota=200%", "MemoryMax=1536M", "MemorySwapMax=0", "IOWeight=1"]


def disk_limits():
    """A 100 MB/s read and write cap per disk; kyber ignores I/O priority."""
    limits = []
    for disk in sorted(Path("/sys/block").iterdir()):
        if (
            disk.name.startswith(("loop", "zram", "ram"))
            or not Path("/dev", disk.name).exists()
        ):
            continue
        limits += [
            f"IOReadBandwidthMax=/dev/{disk.name} 100M",
            f"IOWriteBandwidthMax=/dev/{disk.name} 100M",
        ]
    return limits


def run_in_scope():
    """Start this script again inside the bounded scope; never returns."""
    if not shutil.which("systemd-run"):
        raise SystemExit(
            "stress-under-load: systemd-run is not installed, so the load cannot be bounded"
        )
    properties = [
        argument for limit in SCOPE_LIMITS + disk_limits() for argument in ("-p", limit)
    ]
    os.environ[SCOPE_MARKER] = "1"
    command = ["nice", "-n", "19", "ionice", "-c", "3", sys.executable, *sys.argv]
    scope = [
        "systemd-run",
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--expand-environment=no",
    ]
    os.execvp("systemd-run", [*scope, *properties, "--", *command])


def burn(stop):
    block = b"BigSound CPU stress" * 256
    while not stop.is_set():
        hashlib.sha256(block).digest()


def main(binary, seconds):
    context = multiprocessing.get_context("fork")
    stop = context.Event()
    workers = [
        context.Process(target=burn, args=(stop,))
        for _ in range(min(4, max(1, (os.cpu_count() or 2) // 4)))
    ]
    peak_rss = 0
    proc = None
    start = time.monotonic()
    try:
        for worker in workers:
            worker.start()
        proc = subprocess.Popen([str(binary), str(seconds)])
        while proc.poll() is None:
            try:
                for line in Path(f"/proc/{proc.pid}/status").read_text().splitlines():
                    if line.startswith("VmRSS:"):
                        peak_rss = max(peak_rss, int(line.split()[1]))
            except FileNotFoundError:
                pass
            time.sleep(0.1)
        if proc.returncode:
            raise SystemExit(proc.returncode)
        print(
            f"CPU workers: {len(workers)}; wall seconds: {time.monotonic() - start:.2f}; peak DSP process RSS KiB: {peak_rss}",
            file=sys.stderr,
        )
    finally:
        if proc and proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)
        stop.set()
        for worker in workers:
            if worker.pid:
                worker.join(timeout=3)
                if worker.is_alive():
                    worker.terminate()
                    worker.join()


if __name__ == "__main__":
    if not os.environ.get(SCOPE_MARKER):
        run_in_scope()
    main(Path(sys.argv[1]).resolve(), int(sys.argv[2]) if len(sys.argv) > 2 else 600)
