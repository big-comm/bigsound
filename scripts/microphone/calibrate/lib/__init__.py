"""Calibration library: audio loading, chain emulator, metrics, DNSMOS wrapper.

Reproducible offline scoring of the BigLinux noise-reduction filter
chain. The Python emulator is exact for the biquad/EQ stages (same
math as the PipeWire builtins) and calls the GTCRN ONNX model
directly so denoiser scoring matches the live plugin.
"""

import os
from pathlib import Path

from . import chain, dnsmos, metrics, signals

__all__ = ["cache_root", "chain", "dnsmos", "metrics", "signals"]


def cache_root() -> Path:
    """Where `setup.sh` puts datasets and models.

    Every script needs this and each carried its own copy, all of which had
    to be edited together for the last rename. One of them read `~/.cache`
    unconditionally, so with `XDG_CACHE_HOME` set it reported the dataset
    missing right after `setup.sh` had downloaded it.
    """
    # An empty XDG_CACHE_HOME counts as unset, as the specification and
    # `setup.sh` read it.
    return (
        Path(os.environ.get("XDG_CACHE_HOME") or str(Path.home() / ".cache"))
        / "biglinux-microphone/calibration"
    )


def onnx_path(system: dict) -> Path:
    """The ONNX model of `system`: `systems.toml` holds paths relative to the
    cache, so it carries no developer's absolute paths; an absolute one is
    kept."""
    onnx = Path(system["onnx"]).expanduser()
    return onnx if onnx.is_absolute() else cache_root() / onnx


def gtcrn_models() -> Path:
    """The ONNX models of a gtcrn-ladspa checkout: `$GTCRN_LADSPA_ROOT`, else
    the checkout beside this repository, wherever the script runs from."""
    root = os.environ.get("GTCRN_LADSPA_ROOT") or Path(__file__).resolve().parents[5] / "gtcrn-ladspa"
    return Path(root) / "stream/onnx_models"
