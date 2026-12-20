#!/usr/bin/env python3
"""THROWAWAY SPIKE helper — Ticket 02 (Spike 1).

Runs the animation-patch transport on the static 3D scene (only the frame-id
overlay changes) in each terminal, so the partial dirty-rectangle `a=f,r=1`
path is actually exercised and screen-observed instead of always collapsing to
a full-frame edit as it does on the moving scene.

Usage:
  python3 validate_static_patch.py --bench-bin target/release/spike-frame-bench \
      --work-dir /tmp/spike1-static --out docs/spikes/data/spike-01-static-patch.json
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_spike as rs  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bench-bin", required=True)
    parser.add_argument("--work-dir", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--width", type=int, default=960)
    parser.add_argument("--height", type=int, default=540)
    parser.add_argument("--terminals", default="kitty,ghostty")
    args = parser.parse_args()

    bench_bin = str(Path(args.bench_bin).resolve())
    work = Path(args.work_dir).resolve()
    work.mkdir(parents=True, exist_ok=True)
    winlist = rs.ensure_winlist(work)
    terminal_was_running = bool(rs.pgrep_exact("Terminal"))
    caffeinate = subprocess.Popen(
        ["caffeinate", "-d", "-u"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    capture = rs.ScreenCapture(work)
    results = []
    try:
        for terminal in [t for t in args.terminals.split(",") if t]:
            row = rs.run_observe(
                terminal,
                args.width,
                args.height,
                "anim-patch",
                bench_bin,
                work,
                winlist,
                capture,
                extra_bench_args=["--scene", "static"],
            )
            report = row["report"]
            paced = report["phases"]["paced"]
            results.append(
                {
                    "terminal": terminal,
                    "width": args.width,
                    "height": args.height,
                    "transport": "anim-patch",
                    "scene": "static",
                    "paced_frames": paced["frames"],
                    "partial_patch_frames": paced["patch"]["partial_patch_frames"],
                    "full_frame_edit_frames": paced["patch"]["full_frame_edit_frames"],
                    "empty_frames": paced["patch"]["empty_frames"],
                    "commands_sent": paced["patch"]["commands_sent"],
                    "acks_ok": paced["acks"]["acks_ok"],
                    "acks_error": paced["acks"]["acks_error"],
                    "acks_match_commands": paced["acks"]["acks_match_commands"],
                    "drain_ms": paced["acks"]["drain_ms"],
                    "patch_rects_p50": paced["patch"]["patch_rects"]["p50"],
                    "patch_rects_max": paced["patch"]["patch_rects"]["max"],
                    "dirty_tile_fraction_p50": paced["patch"]["dirty_fraction"]["p50"],
                    "work_ms_p50": paced["stages_ms"]["total_work"]["p50"],
                    "work_ms_p95": paced["stages_ms"]["total_work"]["p95"],
                    "payload_p50_bytes": paced["bytes"]["payload_p50"],
                    "wire_p50_bytes": paced["bytes"]["wire_p50"],
                    "still": row["still"],
                    "video_paced": row["video"].get("paced", {}),
                }
            )
            print(
                f"{terminal}: partial_frames={paced['patch']['partial_patch_frames']}/"
                f"{paced['frames']} full_edits={paced['patch']['full_frame_edit_frames']} "
                f"rects_p50={paced['patch']['patch_rects']['p50']} "
                f"acks={paced['acks']['acks_ok']}/{paced['patch']['commands_sent']}",
                flush=True,
            )
    finally:
        caffeinate.terminate()
        try:
            caffeinate.wait(timeout=2)
        except Exception:
            caffeinate.kill()
        for win in capture.window_ids:
            subprocess.run(
                ["osascript", "-e", f'tell application "Terminal" to close window id {win}'],
                capture_output=True,
            )
        if not terminal_was_running and rs.pgrep_exact("Terminal"):
            subprocess.run(["osascript", "-e", 'tell application "Terminal" to quit'], capture_output=True)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(results, indent=2) + "\n")
    print(f"wrote {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
