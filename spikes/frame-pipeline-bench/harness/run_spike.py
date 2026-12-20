#!/usr/bin/env python3
"""THROWAWAY SPIKE harness — Ticket 02 (Spike 1: 3D view frame pipeline benchmark).

Launches the throwaway `spike-frame-bench` binary inside kitty and Ghostty,
samples the terminal process (CPU time, physical footprint) through
libproc's proc_pid_rusage, and — for observation runs — records the target
window region and takes still screenshots through Terminal.app (which already
holds macOS Screen Recording permission), then decodes the benchmark's visible
frame-id marker from those captures.

Nothing here is production code. Delete the directory after Spike 1.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

# ---------------------------------------------------------------------------
# Fixed layout and calibration (measured on the development Mac, 2026-12-20)

RESOLUTIONS = [(640, 360), (960, 540), (1280, 720), (1920, 1080)]
TRANSPORTS = ["tmpfile", "shm", "inline-zlib", "anim-patch"]
TERMINALS = ["kitty", "ghostty"]

# Both windows are positioned at logical (0, 38) with decorations hidden.
# Screen capture records logical region (0, 38, 1240, 789) at Retina 2x
# (2480x1578 pixels). Inside that region the image origin is:
#   kitty:   (1, 1)    (window 1201x666, 1 px border)
#   ghostty: (20, 20)  (window 1240x789, 10 px inset at 2x)
CAPTURE_REGION_LOGICAL = (0, 38, 1240, 789)
CAPTURE_REGION_PIXELS = (2480, 1578)
OVERLAY_ORIGIN_IN_REGION = {"kitty": (1, 1), "ghostty": (20, 20)}
FULLSCREEN_ORIGIN = {"kitty": (1, 77), "ghostty": (20, 96)}
EXPECTED_WINDOW_BOUNDS = {
    "kitty": (0, 38, 1201, 666),
    "ghostty": (0, 38, 1240, 789),
}
APP_BUNDLE_IDS = {
    "kitty": "net.kovidgoyal.kitty",
    "ghostty": "com.mitchellh.ghostty",
}
APP_PATHS = {
    "kitty": "/Applications/kitty.app/Contents/MacOS/kitty",
    "ghostty": "/Applications/Ghostty.app",
}

# Marker geometry inside the 512x48 overlay texture.
OVERLAY_WIDTH = 512
OVERLAY_HEIGHT = 48
DIGIT_PATTERNS = [
    [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110],
    [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
]
BRIGHT_THRESHOLD = 128


# ---------------------------------------------------------------------------
# Small process / OS helpers


def run_text(cmd: list[str], timeout: float = 10.0) -> str:
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    if result.returncode != 0:
        raise RuntimeError(f"command failed ({result.returncode}): {cmd}: {result.stderr.strip()}")
    return result.stdout.strip()


def osa(script: str) -> str:
    return run_text(["osascript", "-e", script])


def pgrep_exact(name: str) -> set[int]:
    result = subprocess.run(["pgrep", "-x", name], capture_output=True, text=True)
    if result.returncode not in (0, 1):
        raise RuntimeError(f"pgrep -x {name} failed: {result.stderr}")
    return {int(line) for line in result.stdout.split() if line.strip().isdigit()}


class RusageInfoV2(ctypes.Structure):
    _fields_ = [
        ("ri_uuid", ctypes.c_ubyte * 16),
        ("ri_user_time", ctypes.c_uint64),
        ("ri_system_time", ctypes.c_uint64),
        ("ri_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_interrupt_wkups", ctypes.c_uint64),
        ("ri_pageins", ctypes.c_uint64),
        ("ri_wired_size", ctypes.c_uint64),
        ("ri_resident_size", ctypes.c_uint64),
        ("ri_phys_footprint", ctypes.c_uint64),
        ("ri_proc_start_abstime", ctypes.c_uint64),
        ("ri_proc_exit_abstime", ctypes.c_uint64),
        ("ri_child_user_time", ctypes.c_uint64),
        ("ri_child_system_time", ctypes.c_uint64),
        ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_child_interrupt_wkups", ctypes.c_uint64),
        ("ri_child_pageins", ctypes.c_uint64),
        ("ri_child_elapsed_abstime", ctypes.c_uint64),
        ("ri_diskio_bytesread", ctypes.c_uint64),
        ("ri_diskio_byteswritten", ctypes.c_uint64),
    ]


try:
    _libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
    _libproc.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.POINTER(RusageInfoV2)]
    _libproc.proc_pid_rusage.restype = ctypes.c_int
except OSError:
    _libproc = None


def parse_ps_time_ns(text: str) -> int:
    # [[dd-]hh:]mm:ss(.ff)
    days = 0
    if "-" in text:
        day_part, text = text.split("-", 1)
        days = int(day_part)
    parts = text.split(":")
    if len(parts) == 2:
        hours = 0
        minutes, seconds = parts
    elif len(parts) == 3:
        hours, minutes, seconds = parts
    else:
        raise ValueError(f"unrecognised ps time: {text}")
    return int((((days * 24 + int(hours)) * 60 + int(minutes)) * 60 + float(seconds)) * 1e9)


def sample_process(pid: int) -> dict | None:
    """Returns cumulative CPU nanoseconds and memory bytes for `pid`.

    CPU comes from `ps -o time=` because on this macOS (27.2) the
    proc_pid_rusage ri_user_time/ri_system_time fields tracked roughly one
    thread's time (0.007 s where ps measured 0.28 s over the same 0.5 s).
    Memory comes from proc_pid_rusage's physical footprint, with ps RSS as the
    fallback.
    """
    epoch_ms = time.time() * 1000.0
    result = subprocess.run(
        ["ps", "-p", str(pid), "-o", "time=,rss="],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0 or not result.stdout.strip():
        return None
    fields = result.stdout.split()
    try:
        cpu_ns = parse_ps_time_ns(fields[0])
        rss = int(fields[1]) * 1024
    except (ValueError, IndexError):
        return None
    phys = rss
    source = "ps"
    if _libproc is not None:
        info = RusageInfoV2()
        if _libproc.proc_pid_rusage(pid, 2, ctypes.byref(info)) == 0 and info.ri_phys_footprint > 0:
            phys = int(info.ri_phys_footprint)
            source = "ps-time+rusage-footprint"
    return {
        "epoch_ms": epoch_ms,
        "cpu_ns": cpu_ns,
        "phys_bytes": phys,
        "rss_bytes": rss,
        "source": source,
    }


def summarize_cpu(samples: list[dict], start_ms: float | None, end_ms: float | None) -> dict | None:
    if not samples or start_ms is None or end_ms is None or end_ms <= start_ms:
        return None
    ordered = sorted(samples, key=lambda s: s["epoch_ms"])
    before = [s for s in ordered if s["epoch_ms"] <= start_ms]
    after = [s for s in ordered if s["epoch_ms"] >= end_ms]
    a = before[-1] if before else ordered[0]
    b = after[0] if after else ordered[-1]
    if b["epoch_ms"] <= a["epoch_ms"]:
        return None
    wall_ns = (b["epoch_ms"] - a["epoch_ms"]) * 1e6
    cpu_ns = b["cpu_ns"] - a["cpu_ns"]
    inside = [s for s in ordered if start_ms <= s["epoch_ms"] <= end_ms] or ordered
    phys = [s["phys_bytes"] / (1024.0 * 1024.0) for s in inside]
    rss = [s["rss_bytes"] / (1024.0 * 1024.0) for s in inside]
    return {
        "cpu_percent": round(cpu_ns / wall_ns * 100.0, 2),
        "cpu_seconds": round(cpu_ns / 1e9, 3),
        "wall_seconds": round(wall_ns / 1e9, 3),
        "phys_mib_mean": round(sum(phys) / len(phys), 2),
        "phys_mib_max": round(max(phys), 2),
        "rss_mib_mean": round(sum(rss) / len(rss), 2),
        "rss_mib_max": round(max(rss), 2),
        "samples": len(ordered),
        "sample_source": ordered[0].get("source", "unknown"),
    }


# ---------------------------------------------------------------------------
# Window list helper (compiled Swift binary next to this script when missing)

HARNESS_DIR = Path(__file__).resolve().parent


def ensure_winlist(work_dir: Path) -> Path:
    binary = work_dir / "winlist"
    if binary.exists():
        return binary
    source = work_dir / "winlist.swift"
    source.write_text(
        """import CoreGraphics
import Foundation
let opts: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
let list = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] ?? []
for w in list {
    let owner = w[kCGWindowOwnerName as String] as? String ?? ""
    let name = w[kCGWindowName as String] as? String ?? ""
    let pid = w[kCGWindowOwnerPID as String] as? Int ?? 0
    let num = w[kCGWindowNumber as String] as? Int ?? 0
    let layer = w[kCGWindowLayer as String] as? Int ?? 0
    var bs = ""
    if let b = w[kCGWindowBounds as String] as? [String: Any] {
        let x = b["X"] as? Double ?? 0
        let y = b["Y"] as? Double ?? 0
        let ww = b["Width"] as? Double ?? 0
        let hh = b["Height"] as? Double ?? 0
        bs = "\\(Int(x)),\\(Int(y)) \\(Int(ww))x\\(Int(hh))"
    }
    print("\\(owner)\\t\\(pid)\\t\\(num)\\tlayer=\\(layer)\\t\\(bs)\\t\\(name)")
}
"""
    )
    subprocess.run(["swiftc", "-O", str(source), "-o", str(binary)], check=True)
    return binary


def parse_winlist(text: str) -> list[dict]:
    windows = []
    for line in text.splitlines():
        parts = line.split("\t")
        if len(parts) < 6:
            continue
        owner, pid, num, layer, bounds, name = parts[:6]
        m = re.match(r"(-?\d+),(-?\d+) (\d+)x(\d+)", bounds)
        if not m:
            continue
        windows.append(
            {
                "owner": owner,
                "pid": int(pid),
                "number": int(num),
                "layer": layer,
                "bounds": tuple(int(v) for v in m.groups()),
                "name": name,
            }
        )
    return windows


def find_target_window(winlist: Path, terminal: str) -> dict | None:
    owner = "kitty" if terminal == "kitty" else "Ghostty"
    text = run_text([str(winlist)])
    for window in parse_winlist(text):
        if window["owner"] == owner and window["layer"] == "layer=0":
            if terminal == "kitty" and "130r-bench-kitty" in window["name"]:
                return window
            if terminal == "ghostty" and "spike-frame-bench" in window["name"]:
                return window
    return None


def first_front_window(winlist: Path) -> dict | None:
    """First normal (layer 0) window in CGWindowList's front-to-back order."""
    for window in parse_winlist(run_text([str(winlist)])):
        if window["layer"] == "layer=0":
            return window
    return None


def activate_target_frontmost(terminal: str, winlist: Path, timeout_s: float = 4.0) -> dict:
    """Brings the target terminal window to the front and proves it with the
    window server's ordering before any capture starts. Raises on failure so
    an observation can never silently record a different Space."""
    deadline = time.time() + timeout_s
    attempt = 0
    while time.time() < deadline:
        attempt += 1
        target = find_target_window(winlist, terminal)
        front = first_front_window(winlist)
        if (
            target is not None
            and front is not None
            and target["number"] == front["number"]
            and target["bounds"] == EXPECTED_WINDOW_BOUNDS[terminal]
        ):
            # Let the window server settle on the target before capturing.
            time.sleep(0.35)
            front = first_front_window(winlist)
            target = find_target_window(winlist, terminal)
            if (
                target is not None
                and front is not None
                and target["number"] == front["number"]
            ):
                return target
        osa(f'tell application id "{APP_BUNDLE_IDS[terminal]}" to activate')
        if attempt >= 2:
            app = APP_PATHS["kitty"] if terminal == "kitty" else APP_PATHS["ghostty"]
            subprocess.run(["open", "-a", app], capture_output=True)
            osa(f'tell application id "{APP_BUNDLE_IDS[terminal]}" to activate')
        time.sleep(0.25)
    raise RuntimeError(f"could not bring {terminal} window to the front")


# ---------------------------------------------------------------------------
# Launching the real terminals


def launch_target(terminal: str, bench_args: list[str], log_file: Path):
    if terminal == "kitty":
        args = [
            APP_PATHS["kitty"],
            "--config",
            "NONE",
            "-o",
            "font_size=8",
            "-o",
            "remember_window_size=no",
            "-o",
            "initial_window_width=240c",
            "-o",
            "initial_window_height=70c",
            "-o",
            "hide_window_decorations=yes",
            "-o",
            "window_padding_width=0",
            "-T",
            "130r-bench-kitty",
            "--position",
            "0x38",
            *bench_args,
        ]
        log = open(log_file, "wb")
        process = subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT)
        return {"terminal": "kitty", "process": process, "log": log, "pids": {process.pid}}
    args = [
        "open",
        "-na",
        APP_PATHS["ghostty"],
        "--args",
        "--font-size=8",
        "--window-width=240",
        "--window-height=70",
        "--window-position-x=0",
        "--window-position-y=0",
        "--window-decoration=none",
        "--window-save-state=never",
        "--confirm-close-surface=false",
        "-e",
        *bench_args,
    ]
    baseline = pgrep_exact("ghostty")
    subprocess.run(args, check=True)
    return {"terminal": "ghostty", "process": None, "log": None, "baseline": baseline, "pids": set()}


def terminate_target(handle: dict, kill_pids: set[int] | None = None) -> None:
    terminal = handle["terminal"]
    if terminal == "kitty":
        process = handle["process"]
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=2)
        if handle.get("log"):
            handle["log"].close()
    else:
        pids = set(handle.get("pids", set())) | (kill_pids or set())
        for pid in pids:
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        deadline = time.time() + 2.5
        while time.time() < deadline:
            alive = {p for p in pids if p in pgrep_exact("ghostty")}
            if not alive:
                break
            time.sleep(0.05)
        for pid in {p for p in pids if p in pgrep_exact("ghostty")}:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def wait_for_window_and_report(
    handle: dict,
    terminal: str,
    out_path: Path,
    frames_log: Path,
    gate: Path,
    winlist: Path,
    timeout_s: float,
):
    """Waits for the window and the ready frame, brings the terminal to the
    front, releases the benchmark gate, samples CPU/RSS and waits for the report."""
    start = time.time()
    kitty_pid = handle["process"].pid if terminal == "kitty" else None
    samples: list[dict] = []
    window = None
    pid = kitty_pid
    report = None
    activated = False
    gate_released_at = None
    while time.time() - start < timeout_s:
        if terminal == "ghostty" and window is None:
            current = pgrep_exact("ghostty") - handle.get("baseline", set())
            if current:
                handle["pids"] |= current
        if window is None and (pid is not None or terminal == "ghostty"):
            candidate = find_target_window(winlist, terminal)
            # Ignore the first frames of the macOS window-open animation.
            if candidate is not None and candidate["bounds"] == EXPECTED_WINDOW_BOUNDS[terminal]:
                window = candidate
                pid = window["pid"]
                handle["pids"].add(pid)
        if pid is not None:
            sample = sample_process(pid)
            if sample is not None:
                samples.append(sample)
        if window is not None and not activated and frames_log.exists():
            if '"event":"ready"' in frames_log.read_text(errors="replace"):
                activated_window = activate_target_frontmost(terminal, winlist)
                if activated_window["bounds"] != EXPECTED_WINDOW_BOUNDS[terminal]:
                    raise RuntimeError(f"unexpected window bounds during activation: {activated_window}")
                activated = True
                gate_released_at = time.time() + 0.1
        if gate_released_at is not None and not gate.exists() and time.time() >= gate_released_at:
            gate.touch()
        if out_path.exists():
            try:
                report = json.loads(out_path.read_text())
                if pid is not None:
                    sample = sample_process(pid)
                    if sample is not None:
                        samples.append(sample)
                break
            except json.JSONDecodeError:
                pass
        time.sleep(0.015)
    return report, samples, window


# ---------------------------------------------------------------------------
# Performance runs


def bench_base_args(bench_bin: str, width: int, height: int, transport: str, out: Path, log: Path) -> list[str]:
    return [
        bench_bin,
        "--width",
        str(width),
        "--height",
        str(height),
        "--transport",
        transport,
        "--out",
        str(out),
        "--frames-log",
        str(log),
        "--label",
        f"{width}x{height}-{transport}",
    ]


def run_perf(
    terminal: str,
    width: int,
    height: int,
    transport: str,
    bench_bin: str,
    work: Path,
    winlist: Path,
    extra_bench_args: list[str] | None = None,
) -> dict:
    tag = f"perf-{terminal}-{width}x{height}-{transport}"
    run_dir = work / "perf" / tag
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    out = run_dir / "report.json"
    log = run_dir / "frames.jsonl"
    gate = run_dir / "gate"
    args = bench_base_args(bench_bin, width, height, transport, out, log) + [
        "--gate-file",
        str(gate),
        "--hold-ms",
        "200",
        "--probe-timeout-ms",
        "3000",
        "--drain-timeout-ms",
        "5000",
        *(extra_bench_args or []),
    ]
    handle = launch_target(terminal, args, run_dir / "terminal.log")
    try:
        report, samples, window = wait_for_window_and_report(
            handle, terminal, out, log, gate, winlist, timeout_s=35.0
        )
    finally:
        terminate_target(handle)
    if report is None:
        raise RuntimeError(f"{tag}: no report within timeout; see {run_dir}")
    if window is None:
        raise RuntimeError(f"{tag}: window not found")
    bounds = window["bounds"]
    if bounds != EXPECTED_WINDOW_BOUNDS[terminal]:
        raise RuntimeError(f"{tag}: unexpected window bounds {bounds}, expected {EXPECTED_WINDOW_BOUNDS[terminal]}")
    epochs = report["epochs_ms"]
    cpu = {
        "paced": summarize_cpu(samples, epochs.get("paced_start"), epochs.get("paced_end")),
        "uncapped": summarize_cpu(samples, epochs.get("uncapped_start"), epochs.get("drain_uncapped_done")),
        "whole_run": summarize_cpu(samples, epochs.get("start"), epochs.get("end")),
    }
    if terminal == "ghostty":
        # Ghostty exits itself when the command ends; make sure no stray remains.
        pass
    return {
        "key": tag,
        "kind": "perf",
        "terminal": terminal,
        "width": width,
        "height": height,
        "transport": transport,
        "window_bounds": bounds,
        "report": report,
        "cpu": cpu,
    }


# ---------------------------------------------------------------------------
# Screen-observation runs (capture happens through Terminal.app)


class ScreenCapture:
    def __init__(self, work: Path):
        self.work = work
        self.window_id: str | None = None
        self.window_ids: list[str] = []

    def start_script(self, script_path: Path) -> str:
        text = osa(f'tell application "Terminal" to do script "{script_path}"')
        match = re.search(r"window id (\d+)", text)
        if not match:
            raise RuntimeError(f"could not parse Terminal window id from {text!r}")
        self.window_id = match.group(1)
        self.window_ids.append(self.window_id)
        osa(f'tell application "Terminal" to set miniaturized of window id {self.window_id} to true')
        return self.window_id

    def close_last(self) -> None:
        if self.window_id:
            subprocess.run(
                ["osascript", "-e", f'tell application "Terminal" to close window id {self.window_id}'],
                capture_output=True,
            )
            self.window_id = None


def decode_top_left(buf: bytes, stride: int, x0: int, y0: int) -> dict:
    def lum(x: int, y: int) -> int:
        return buf[(y * stride + x) * 3]

    bits = 0
    for j in range(16):
        if lum(x0 + 200 + j * 12 + 5, y0 + 14 + 10) > BRIGHT_THRESHOLD:
            bits |= 1 << j
    digits = 0
    digits_ok = True
    for d in range(6):
        value = None
        for candidate in range(10):
            matches = True
            for r in range(7):
                for c in range(5):
                    expected = 1 if (DIGIT_PATTERNS[candidate][r] & (1 << (4 - c))) else 0
                    got = 1 if lum(x0 + 8 + d * 30 + c * 5 + 2, y0 + 5 + r * 5 + 2) > BRIGHT_THRESHOLD else 0
                    if got != expected:
                        matches = False
                        break
                if not matches:
                    break
            if matches:
                value = candidate
                break
        if value is None:
            digits_ok = False
            value = 0
        digits = digits * 10 + value
    return {"digits": digits, "digits_ok": digits_ok, "bits": bits}


def decode_bottom_right(buf: bytes, stride: int) -> int:
    def lum(x: int, y: int) -> int:
        return buf[(y * stride + x) * 3]

    bits = 0
    for j in range(16):
        if lum(102 + j * 6, 12) > BRIGHT_THRESHOLD:
            bits |= 1 << j
    return bits


def classify_marker(digits: int, digits_ok: bool, bits: int, br: int) -> dict:
    tl_consistent = digits_ok and digits == bits
    valid = tl_consistent and bits == br and bits != 0
    if valid:
        kind = "ok"
    elif not digits_ok or (digits == 0 and bits == 0 and br == 0):
        kind = "blank"
    elif bits != br or digits != bits:
        kind = "tear"
    else:
        kind = "invalid"
    return {"id": bits if valid else None, "kind": kind, "digits": digits, "digits_ok": digits_ok, "bits": bits, "br": br}


def crop_raw(image: Path, crop: str, width: int, height: int) -> bytes:
    result = subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-i",
            str(image),
            "-vf",
            f"crop={crop}",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ],
        capture_output=True,
        check=True,
    )
    return result.stdout


def analyze_still(still: Path, terminal: str, width: int, height: int, report: dict, crop_out: Path) -> dict:
    raw = crop_raw(still, f"{width}:{height}:{FULLSCREEN_ORIGIN[terminal][0]}:{FULLSCREEN_ORIGIN[terminal][1]}", width, height)
    tl = decode_top_left(raw, width, 0, 0)
    mirror_offset_x = width - 256
    mirror_offset_y = height - 24
    # decode bottom-right mirror from the cropped full frame
    br_buf = bytearray()
    for yy in range(24):
        start = ((mirror_offset_y + yy) * width + mirror_offset_x) * 3
        br_buf.extend(raw[start : start + 256 * 3])
    br = decode_bottom_right(bytes(br_buf), 256)
    marker = classify_marker(tl["digits"], tl["digits_ok"], tl["bits"], br)
    frame_ids = report.get("frame_ids", {})
    phase = "outside"
    if marker["id"] is not None:
        for name in ("paced", "uncapped", "warmup"):
            lo_key = f"{name}_start"
            hi_key = f"{name}_end"
            lo = frame_ids.get(lo_key)
            hi = frame_ids.get(hi_key)
            if lo is not None and hi is not None and lo <= marker["id"] <= hi:
                phase = name
                break
        if marker["id"] == frame_ids.get("ready"):
            phase = "ready"
    # Crop the displayed image itself (native WxH pixels) as evidence.
    subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-y",
            "-i",
            str(still),
            "-vf",
            f"crop={width}:{height}:{FULLSCREEN_ORIGIN[terminal][0]}:{FULLSCREEN_ORIGIN[terminal][1]}",
            str(crop_out),
        ],
        check=True,
    )
    return {
        "frame_id": marker["id"],
        "kind": marker["kind"],
        "phase": phase,
        "digits": tl["digits"],
        "bits": tl["bits"],
        "bottom_right": br,
        "consistent": marker["kind"] == "ok",
        "crop": str(crop_out),
    }


def analyze_video(mov: Path, terminal: str, width: int, height: int, report: dict) -> dict:
    probe = run_text(
        [
            "ffprobe",
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,avg_frame_rate:format=duration",
            "-of",
            "json",
            str(mov),
        ]
    )
    meta = json.loads(probe)
    stream = meta["streams"][0]
    video_width = int(stream["width"])
    video_height = int(stream["height"])
    duration_s = float(meta.get("format", {}).get("duration", 0.0))
    if (video_width, video_height) != CAPTURE_REGION_PIXELS:
        raise RuntimeError(f"unexpected recording size {(video_width, video_height)} in {mov}")
    pts_text = run_text(
        [
            "ffprobe",
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame=pts_time",
            "-of",
            "csv=p=0",
            str(mov),
        ]
    )
    pts = [float(line.strip().rstrip(",")) for line in pts_text.splitlines() if line.strip().rstrip(",")]
    ox, oy = OVERLAY_ORIGIN_IN_REGION[terminal]
    region_w, region_h = CAPTURE_REGION_PIXELS
    tl_raw = crop_raw(mov, f"{OVERLAY_WIDTH}:{OVERLAY_HEIGHT}:{ox}:{oy}", OVERLAY_WIDTH, OVERLAY_HEIGHT)
    bx = ox + width - 256
    by = oy + height - 24
    br_raw = crop_raw(mov, f"256:24:{bx}:{by}", 256, 24)
    tl_size = OVERLAY_WIDTH * OVERLAY_HEIGHT * 3
    br_size = 256 * 24 * 3
    n = min(len(pts), len(tl_raw) // tl_size, len(br_raw) // br_size)
    frames = []
    for i in range(n):
        tl = decode_top_left(tl_raw[i * tl_size : (i + 1) * tl_size], OVERLAY_WIDTH, 0, 0)
        br = decode_bottom_right(br_raw[i * br_size : (i + 1) * br_size], 256)
        marker = classify_marker(tl["digits"], tl["digits_ok"], tl["bits"], br)
        frames.append({"pts": pts[i], "kind": marker["kind"], "id": marker["id"], "br": br})

    frame_ids = report.get("frame_ids", {})
    period_ms = 1000.0 / report.get("config", {}).get("target_fps", 60.0)
    result = {
        "video_width": video_width,
        "video_height": video_height,
        "video_duration_s": round(duration_s, 3),
        "decoded_frames": n,
        "pts_frames": len(pts),
        "overall_video_fps": round(n / duration_s, 2) if duration_s > 0 else None,
        "overall_kinds": {
            "ok": sum(1 for f in frames if f["kind"] == "ok"),
            "blank": sum(1 for f in frames if f["kind"] == "blank"),
            "tear": sum(1 for f in frames if f["kind"] == "tear"),
            "invalid": sum(1 for f in frames if f["kind"] == "invalid"),
        },
    }
    for phase in ("paced", "uncapped"):
        start_id = frame_ids.get(f"{phase}_start")
        end_id = frame_ids.get(f"{phase}_end")
        if start_id is None or end_id is None:
            continue
        observed_indices = [i for i, f in enumerate(frames) if f["id"] is not None and start_id <= f["id"] <= end_id]
        if not observed_indices:
            result[phase] = {
                "submitted_ids": end_id - start_id + 1,
                "observed_unique_ids": 0,
                "observed_id_pct": 0.0,
                "observed_display_fps": None,
            }
            continue
        first_idx = observed_indices[0]
        last_idx = observed_indices[-1]
        window = frames[first_idx : last_idx + 1]
        span_s = window[-1]["pts"] - window[0]["pts"]
        transitions = []
        last_id = None
        for f in window:
            if f["id"] is not None and f["id"] != last_id:
                transitions.append((f["pts"], f["id"]))
                last_id = f["id"]
        observed_ids = [i for _, i in transitions]
        missing = sorted(set(range(start_id, end_id + 1)) - set(observed_ids))
        regressions = sum(
            1 for a, b in zip(observed_ids, observed_ids[1:]) if b < a
        )
        gaps_ms = [(b[0] - a[0]) * 1000.0 for a, b in zip(transitions, transitions[1:])]
        id_deltas = [b[1] - a[1] for a, b in zip(transitions, transitions[1:])]
        frame_dts_ms = [(b["pts"] - a["pts"]) * 1000.0 for a, b in zip(window, window[1:])]
        sorted_dts = sorted(frame_dts_ms)
        sorted_gaps = sorted(gaps_ms)
        stale_gap_threshold_ms = period_ms * 1.5
        result[phase] = {
            "submitted_ids": end_id - start_id + 1,
            "observed_unique_ids": len(observed_ids),
            "observed_id_pct": round(100.0 * len(observed_ids) / (end_id - start_id + 1), 1),
            "first_id": observed_ids[0],
            "last_id": observed_ids[-1],
            "window_s": round(span_s, 3),
            "observed_display_fps": round((len(transitions) - 1) / span_s, 2) if span_s > 0 and len(transitions) > 1 else None,
            "recorder_frames_in_window": len(window),
            "recorder_fps_in_window": round((len(window) - 1) / span_s, 2) if span_s > 0 and len(window) > 1 else None,
            "recorder_dt_ms_min": round(sorted_dts[0], 2) if sorted_dts else None,
            "recorder_dt_ms_p50": round(sorted_dts[len(sorted_dts) // 2], 2) if sorted_dts else None,
            "recorder_dt_ms_max": round(sorted_dts[-1], 2) if sorted_dts else None,
            "recorder_frames_over_25ms": sum(1 for d in frame_dts_ms if d > 25.0),
            "display_gap_ms_p50": round(sorted_gaps[len(sorted_gaps) // 2], 2) if sorted_gaps else None,
            "display_gap_ms_p95": round(sorted_gaps[min(len(sorted_gaps) - 1, int(len(sorted_gaps) * 0.95))], 2) if sorted_gaps else None,
            "display_gap_ms_max": round(sorted_gaps[-1], 2) if sorted_gaps else None,
            "stale_gaps_over_period_x1_5": sum(1 for g in gaps_ms if g > stale_gap_threshold_ms),
            "id_step_counts": {str(step): id_deltas.count(step) for step in sorted(set(id_deltas))},
            "missing_ids": missing,
            "missing_id_count": len(missing),
            "out_of_order_transitions": regressions,
            "blank_frames_in_window": sum(1 for f in window if f["kind"] == "blank"),
            "tear_frames_in_window": sum(1 for f in window if f["kind"] in ("tear", "invalid")),
        }
    return result


def run_observe(
    terminal: str,
    width: int,
    height: int,
    transport: str,
    bench_bin: str,
    work: Path,
    winlist: Path,
    capture: ScreenCapture,
    extra_bench_args: list[str] | None = None,
) -> dict:
    tag = f"obs-{terminal}-{width}x{height}-{transport}"
    run_dir = work / "observe" / tag
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    out = run_dir / "report.json"
    log = run_dir / "frames.jsonl"
    gate = run_dir / "gate"
    trigger = run_dir / "trigger"
    exit_file = run_dir / "capture.exit"
    mov = run_dir / "capture.mov"
    still = run_dir / "still.png"
    script = run_dir / "capture.sh"
    script.write_text(
        f"""#!/bin/zsh
while [ ! -f "{trigger}" ]; do sleep 0.01; done
/usr/sbin/screencapture -x -v -V6 -R0,38,1240,789 "{mov}" &
REC=$!
sleep 1.4
/usr/sbin/screencapture -x "{still}"
wait $REC
echo $? > "{exit_file}"
"""
    )
    script.chmod(0o755)
    args = bench_base_args(bench_bin, width, height, transport, out, log) + [
        "--gate-file",
        str(gate),
        "--warmup-frames",
        "10",
        "--paced-frames",
        "120",
        "--uncapped-frames",
        "30",
        "--hold-ms",
        "600",
        "--probe-timeout-ms",
        "3000",
        "--drain-timeout-ms",
        "5000",
        *(extra_bench_args or []),
    ]
    handle = launch_target(terminal, args, run_dir / "terminal.log")
    ok = False
    try:
        # wait for ready marker (bench is now waiting at the gate)
        deadline = time.time() + 15.0
        ready = False
        window = None
        while time.time() < deadline:
            if log.exists():
                text = log.read_text(errors="replace")
                if '"event":"ready"' in text or '"event": "ready"' in text:
                    ready = True
                    break
            time.sleep(0.03)
        if not ready:
            raise RuntimeError(f"{tag}: benchmark never reported ready")
        window = None
        settle_deadline = time.time() + 3.0
        while time.time() < settle_deadline:
            candidate = find_target_window(winlist, terminal)
            if candidate is not None and candidate["bounds"] == EXPECTED_WINDOW_BOUNDS[terminal]:
                window = candidate
                break
            time.sleep(0.05)
        if window is None:
            raise RuntimeError(f"{tag}: target window not found at expected bounds")
        bounds = window["bounds"]
        handle["pids"].add(window["pid"])
        if bounds != EXPECTED_WINDOW_BOUNDS[terminal]:
            raise RuntimeError(f"{tag}: unexpected window bounds {bounds}, expected {EXPECTED_WINDOW_BOUNDS[terminal]}")
        # start capture from Terminal.app, hide it, prove the target is frontmost
        capture.start_script(script)
        activate_target_frontmost(terminal, winlist)
        trigger.touch()
        time.sleep(0.5)
        gate.touch()
        deadline = time.time() + 20.0
        while time.time() < deadline and not exit_file.exists():
            time.sleep(0.05)
        if not exit_file.exists():
            raise RuntimeError(f"{tag}: capture script timed out")
        capture.close_last()
        deadline = time.time() + 10.0
        while time.time() < deadline and not out.exists():
            time.sleep(0.05)
        if not out.exists():
            raise RuntimeError(f"{tag}: benchmark report missing after capture")
        time.sleep(0.1)
        ok = True
    finally:
        if capture.window_id:
            capture.close_last()
        terminate_target(handle)
    report = json.loads(out.read_text())
    crop_out = run_dir / "displayed-frame.png"
    still_info = analyze_still(still, terminal, width, height, report, crop_out)
    video_info = analyze_video(mov, terminal, width, height, report)
    return {
        "key": tag,
        "kind": "obs",
        "terminal": terminal,
        "width": width,
        "height": height,
        "transport": transport,
        "window_bounds": window["bounds"],
        "report": report,
        "still": still_info,
        "video": video_info,
    }


# ---------------------------------------------------------------------------
# Main


def load_rows(path: Path) -> dict:
    if path.exists():
        try:
            rows = json.loads(path.read_text())
            return {row["key"]: row for row in rows}
        except (json.JSONDecodeError, KeyError):
            return {}
    return {}


def save_rows(path: Path, rows: dict) -> None:
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(list(rows.values()), indent=1))
    tmp.replace(path)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bench-bin", required=True)
    parser.add_argument("--work-dir", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--terminals", default="kitty,ghostty")
    parser.add_argument("--transports", default=",".join(TRANSPORTS))
    parser.add_argument("--resolutions", default=",".join(f"{w}x{h}" for w, h in RESOLUTIONS))
    parser.add_argument("--stage", choices=["perf", "observe", "both"], default="both")
    parser.add_argument("--skip-existing", action="store_true")
    args = parser.parse_args()

    bench_bin = str(Path(args.bench_bin).resolve())
    work = Path(args.work_dir).resolve()
    out_dir = Path(args.out_dir).resolve()
    work.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    winlist = ensure_winlist(work)

    terminals = [t for t in args.terminals.split(",") if t]
    transports = [t for t in args.transports.split(",") if t]
    resolutions = [tuple(int(v) for v in r.split("x")) for r in args.resolutions.split(",") if r]

    terminal_was_running = bool(pgrep_exact("Terminal"))
    caffeinate = subprocess.Popen(["caffeinate", "-d", "-u"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    capture = ScreenCapture(work)
    perf_path = out_dir / "perf_results.json"
    obs_path = out_dir / "obs_results.json"
    perf_rows = load_rows(perf_path)
    obs_rows = load_rows(obs_path)

    try:
        if args.stage in ("perf", "both"):
            for terminal in terminals:
                for width, height in resolutions:
                    for transport in transports:
                        key = f"perf-{terminal}-{width}x{height}-{transport}"
                        if args.skip_existing and key in perf_rows:
                            continue
                        started = time.time()
                        print(f"[perf] {terminal} {width}x{height} {transport} ...", flush=True)
                        row = run_perf(terminal, width, height, transport, bench_bin, work, winlist)
                        row["elapsed_s"] = round(time.time() - started, 2)
                        perf_rows[key] = row
                        save_rows(perf_path, perf_rows)
                        support = row["report"]["support"]
                        print(f"  supported={support['supported']} error={support['error']} ({row['elapsed_s']}s)", flush=True)
        if args.stage in ("observe", "both"):
            for terminal in terminals:
                for width, height in resolutions:
                    for transport in transports:
                        key = f"obs-{terminal}-{width}x{height}-{transport}"
                        if args.skip_existing and key in obs_rows:
                            continue
                        started = time.time()
                        print(f"[observe] {terminal} {width}x{height} {transport} ...", flush=True)
                        row = run_observe(terminal, width, height, transport, bench_bin, work, winlist, capture)
                        row["elapsed_s"] = round(time.time() - started, 2)
                        obs_rows[key] = row
                        save_rows(obs_path, obs_rows)
                        paced = row["video"].get("paced", {})
                        print(
                            f"  still={row['still']['frame_id']} ({row['still']['phase']}) "
                            f"paced_display_fps={paced.get('observed_display_fps')} "
                            f"ids={paced.get('observed_unique_ids')}/{paced.get('submitted_ids')} "
                            f"({row['elapsed_s']}s)",
                            flush=True,
                        )
    finally:
        try:
            caffeinate.terminate()
            caffeinate.wait(timeout=2)
        except Exception:
            caffeinate.kill()
        # Close any capture windows and quit Terminal only if we started it.
        for win in capture.window_ids:
            subprocess.run(
                ["osascript", "-e", f'tell application "Terminal" to close window id {win}'],
                capture_output=True,
            )
        if not terminal_was_running and pgrep_exact("Terminal"):
            subprocess.run(["osascript", "-e", 'tell application "Terminal" to quit'], capture_output=True)
    print(f"perf rows: {len(perf_rows)} -> {perf_path}")
    print(f"obs rows: {len(obs_rows)} -> {obs_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
