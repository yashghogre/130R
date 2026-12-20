#!/usr/bin/env python3
"""THROWAWAY SPIKE helper — Ticket 02 (Spike 1).

Turns `perf_results.json` and `obs_results.json` from run_spike.py into flat
CSVs under docs/spikes/data/ (and prints a compact text view for the report).
"""

from __future__ import annotations

import argparse
import csv
import json
from pathlib import Path


def get(d: dict, *keys, default=None):
    cur = d
    for key in keys:
        if not isinstance(cur, dict) or key not in cur:
            return default
        cur = cur[key]
    return cur


def perf_row(item: dict) -> dict:
    report = item["report"]
    paced = report["phases"].get("paced", {})
    uncapped = report["phases"].get("uncapped", {})
    cpu = item.get("cpu") or {}
    st = paced.get("stages_ms", {})
    ust = uncapped.get("stages_ms", {})
    bytes_ = paced.get("bytes", {})
    payload = get(bytes_, "payload_p50") or 0.0
    raw = get(bytes_, "raw_rgba_pixels") or 0
    out = {
        "terminal": item["terminal"],
        "width": item["width"],
        "height": item["height"],
        "transport": item["transport"],
        "supported": report["support"]["supported"],
        "support_error": report["support"]["error"] or "",
        "adapter": get(report, "adapter", "name", default=""),
        "backend": get(report, "adapter", "backend", default=""),
        "paced_submit_fps": paced.get("avg_submit_fps"),
        "paced_e2e_fps": paced.get("end_to_end_fps"),
        "paced_work_p50_ms": get(st, "total_work", "p50"),
        "paced_work_p95_ms": get(st, "total_work", "p95"),
        "paced_work_max_ms": get(st, "total_work", "max"),
        "paced_render_submit_p50_ms": get(st, "render_submit", "p50"),
        "paced_render_submit_p95_ms": get(st, "render_submit", "p95"),
        "paced_gpu_readback_p50_ms": get(st, "gpu_readback", "p50"),
        "paced_gpu_readback_p95_ms": get(st, "gpu_readback", "p95"),
        "paced_copy_out_p50_ms": get(st, "copy_out", "p50"),
        "paced_copy_out_p95_ms": get(st, "copy_out", "p95"),
        "paced_encode_p50_ms": get(st, "encode", "p50"),
        "paced_encode_p95_ms": get(st, "encode", "p95"),
        "paced_handoff_p50_ms": get(st, "handoff", "p50"),
        "paced_handoff_p95_ms": get(st, "handoff", "p95"),
        "paced_interval_p50_ms": get(st, "interval", "p50"),
        "paced_interval_p95_ms": get(st, "interval", "p95"),
        "paced_lateness_p50_ms": get(st, "lateness", "p50"),
        "paced_lateness_p95_ms": get(st, "lateness", "p95"),
        "raw_rgba_bytes": raw,
        "payload_p50_bytes": get(bytes_, "payload_p50"),
        "payload_p95_bytes": get(bytes_, "payload_p95"),
        "wire_p50_bytes": get(bytes_, "wire_p50"),
        "wire_p95_bytes": get(bytes_, "wire_p95"),
        "ratio_p50": round(raw / payload, 2) if raw and payload else None,
        "acks_ok_paced": get(paced, "acks", "acks_ok"),
        "commands_paced": get(paced, "acks", "commands_sent"),
        "acks_match_paced": get(paced, "acks", "acks_match_commands"),
        "drain_paced_ms": get(paced, "acks", "drain_ms"),
        "partial_patch_frames": get(paced, "patch", "partial_patch_frames"),
        "full_frame_edit_frames": get(paced, "patch", "full_frame_edit_frames"),
        "empty_frames": get(paced, "patch", "empty_frames"),
        "dirty_tile_fraction_p50": get(paced, "patch", "dirty_fraction", "p50"),
        "patch_rects_p50": get(paced, "patch", "patch_rects", "p50"),
        "uncapped_submit_fps": uncapped.get("avg_submit_fps"),
        "uncapped_e2e_fps": uncapped.get("end_to_end_fps"),
        "uncapped_work_p50_ms": get(ust, "total_work", "p50"),
        "uncapped_work_p95_ms": get(ust, "total_work", "p95"),
        "uncapped_interval_p50_ms": get(ust, "interval", "p50"),
        "uncapped_acks_ok": get(uncapped, "acks", "acks_ok"),
        "uncapped_commands": get(uncapped, "acks", "commands_sent"),
        "uncapped_drain_ms": get(uncapped, "acks", "drain_ms"),
        "paced_cpu_percent": get(cpu, "paced", "cpu_percent"),
        "paced_cpu_seconds": get(cpu, "paced", "cpu_seconds"),
        "paced_wall_seconds": get(cpu, "paced", "wall_seconds"),
        "paced_phys_mib_mean": get(cpu, "paced", "phys_mib_mean"),
        "paced_phys_mib_max": get(cpu, "paced", "phys_mib_max"),
        "paced_rss_mib_mean": get(cpu, "paced", "rss_mib_mean"),
        "paced_rss_mib_max": get(cpu, "paced", "rss_mib_max"),
        "uncapped_cpu_percent": get(cpu, "uncapped", "cpu_percent"),
        "uncapped_phys_mib_max": get(cpu, "uncapped", "phys_mib_max"),
        "whole_cpu_percent": get(cpu, "whole_run", "cpu_percent"),
        "cpu_sample_source": get(cpu, "paced", "sample_source"),
        "paced_first_signature": get(paced, "first_signature"),
        "paced_last_signature": get(paced, "last_signature"),
    }
    return out


def obs_row(item: dict) -> dict:
    report = item["report"]
    video = item["video"]
    paced = video.get("paced", {})
    uncapped = video.get("uncapped", {})
    still = item["still"]
    return {
        "terminal": item["terminal"],
        "width": item["width"],
        "height": item["height"],
        "transport": item["transport"],
        "still_frame_id": still["frame_id"],
        "still_phase": still["phase"],
        "still_consistent": still["consistent"],
        "still_digits": still["digits"],
        "still_bits": still["bits"],
        "still_bottom_right": still["bottom_right"],
        "paced_submitted": paced.get("submitted_ids"),
        "paced_observed_unique": paced.get("observed_unique_ids"),
        "paced_observed_pct": paced.get("observed_id_pct"),
        "paced_display_fps": paced.get("observed_display_fps"),
        "paced_recorder_fps": paced.get("recorder_fps_in_window"),
        "paced_recorder_frames": paced.get("recorder_frames_in_window"),
        "paced_recorder_dt_p50_ms": paced.get("recorder_dt_ms_p50"),
        "paced_recorder_dt_max_ms": paced.get("recorder_dt_ms_max"),
        "paced_recorder_over25ms": paced.get("recorder_frames_over_25ms"),
        "paced_display_gap_p50_ms": paced.get("display_gap_ms_p50"),
        "paced_display_gap_p95_ms": paced.get("display_gap_ms_p95"),
        "paced_display_gap_max_ms": paced.get("display_gap_ms_max"),
        "paced_stale_gaps": paced.get("stale_gaps_over_period_x1_5"),
        "paced_missing_count": paced.get("missing_id_count"),
        "paced_missing_ids": ";".join(str(v) for v in paced.get("missing_ids", [])),
        "paced_id_step_counts": json.dumps(paced.get("id_step_counts", {})),
        "paced_blank_frames": paced.get("blank_frames_in_window"),
        "paced_tear_frames": paced.get("tear_frames_in_window"),
        "paced_out_of_order": paced.get("out_of_order_transitions"),
        "paced_under_recording_submit_fps": get(report, "phases", "paced", "avg_submit_fps"),
        "paced_under_recording_work_p50_ms": get(report, "phases", "paced", "stages_ms", "total_work", "p50"),
        "uncapped_submitted": uncapped.get("submitted_ids"),
        "uncapped_observed_unique": uncapped.get("observed_unique_ids"),
        "uncapped_observed_pct": uncapped.get("observed_id_pct"),
        "video_overall_fps": video.get("overall_video_fps"),
        "video_decoded_frames": video.get("decoded_frames"),
        "video_duration_s": video.get("video_duration_s"),
        "video_ok": get(video, "overall_kinds", "ok"),
        "video_blank": get(video, "overall_kinds", "blank"),
        "video_tear": get(video, "overall_kinds", "tear"),
        "video_invalid": get(video, "overall_kinds", "invalid"),
    }


def write_csv(path: Path, rows: list[dict]) -> None:
    if not rows:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=list(rows[0].keys()))
        writer.writeheader()
        writer.writerows(rows)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--csv-dir", required=True)
    args = parser.parse_args()
    out_dir = Path(args.out_dir)
    csv_dir = Path(args.csv_dir)
    perf_items = json.loads((out_dir / "perf_results.json").read_text())
    obs_items = json.loads((out_dir / "obs_results.json").read_text()) if (out_dir / "obs_results.json").exists() else []
    perf = [perf_row(i) for i in perf_items]
    obs = [obs_row(i) for i in obs_items]
    order = {"kitty": 0, "ghostty": 1}
    transport_order = {"tmpfile": 0, "shm": 1, "inline-zlib": 2, "anim-patch": 3}
    perf.sort(key=lambda r: (order.get(r["terminal"], 9), r["width"], transport_order.get(r["transport"], 9)))
    obs.sort(key=lambda r: (order.get(r["terminal"], 9), r["width"], transport_order.get(r["transport"], 9)))
    write_csv(csv_dir / "spike-01-perf.csv", perf)
    write_csv(csv_dir / "spike-01-observed.csv", obs)
    print(f"wrote {csv_dir / 'spike-01-perf.csv'} ({len(perf)} rows)")
    print(f"wrote {csv_dir / 'spike-01-observed.csv'} ({len(obs)} rows)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
