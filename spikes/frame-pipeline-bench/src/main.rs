//! THROWAWAY SPIKE — Ticket 02 (Spike 1: frame pipeline benchmark).
//!
//! Runs inside a real terminal (Ghostty 1.4+ or kitty) and measures the whole
//! 3D frame path: wgpu/Metal offscreen render, readback, encode/handoff and the
//! Kitty graphics protocol. Reports JSON; the surrounding harness records the
//! terminal's CPU/RSS and (separately) screen-observes the visible frame counter.
//! Nothing here is production code; delete the directory after Spike 1.

mod kitty;
mod presenter;
mod render;
mod stats;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use presenter::{
    DEFAULT_ZLIB_LEVEL, EncodedFrame, PATCH_COVERAGE_THRESHOLD, PATCH_TILE_PX, Presenter, Transport,
};
use render::Renderer;
use serde::Serialize;
use stats::{Stats, round_stats, round3, summarize};

const USAGE: &str = "\
spike-frame-bench — THROWAWAY Spike 1 frame pipeline benchmark

Usage:
  spike-frame-bench --width W --height H --transport T --out report.json [options]

Transports: tmpfile, shm, inline-zlib, anim-patch
Options:
  --frames-log PATH       JSONL: ready event + one line per rendered frame
  --gate-file PATH        wait (after the ready frame) until this file exists
  --zlib-level N          zlib level for inline-zlib/anim-patch (default 1)
  --scene motion|static   camera/cars move (default motion) or stay still
  --warmup-frames N       default 20
  --paced-frames N        default 120
  --uncapped-frames N     default 90
  --fps N                 paced target, default 60
  --hold-ms N             final frame hold, default 800
  --probe-timeout-ms N    default 3000
  --drain-timeout-ms N    default 3000
  --gate-timeout-ms N     default 10000
  --label TEXT            copied into the report
";

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("spike-frame-bench: {err}");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("spike-frame-bench: {err}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Clone)]
struct Args {
    width: u32,
    height: u32,
    transport: Transport,
    out: Option<PathBuf>,
    frames_log: Option<PathBuf>,
    gate_file: Option<PathBuf>,
    zlib_level: u32,
    scene_static: bool,
    warmup_frames: usize,
    paced_frames: usize,
    uncapped_frames: usize,
    target_fps: f64,
    hold_ms: u64,
    probe_timeout_ms: u64,
    drain_timeout_ms: u64,
    gate_timeout_ms: u64,
    label: Option<String>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        width: 960,
        height: 540,
        transport: Transport::InlineZlib,
        out: None,
        frames_log: None,
        gate_file: None,
        zlib_level: DEFAULT_ZLIB_LEVEL,
        scene_static: false,
        warmup_frames: 20,
        paced_frames: 120,
        uncapped_frames: 90,
        target_fps: 60.0,
        hold_ms: 800,
        probe_timeout_ms: 3000,
        drain_timeout_ms: 3000,
        gate_timeout_ms: 10000,
        label: None,
    };
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() {
        return Ok(None);
    }
    let mut i = 0;
    while i < raw.len() {
        let key = raw[i].as_str();
        if key == "--help" || key == "-h" {
            return Ok(None);
        }
        let value = raw
            .get(i + 1)
            .ok_or_else(|| format!("missing value for {key}"))?;
        let parse_u32 = |v: &str| {
            v.parse::<u32>()
                .map_err(|_| format!("bad number for {key}: {v}"))
        };
        let parse_usize = |v: &str| {
            v.parse::<usize>()
                .map_err(|_| format!("bad number for {key}: {v}"))
        };
        match key {
            "--width" => args.width = parse_u32(value)?,
            "--height" => args.height = parse_u32(value)?,
            "--transport" => {
                args.transport =
                    Transport::parse(value).ok_or_else(|| format!("unknown transport: {value}"))?
            }
            "--out" => args.out = Some(PathBuf::from(value)),
            "--frames-log" => args.frames_log = Some(PathBuf::from(value)),
            "--gate-file" => args.gate_file = Some(PathBuf::from(value)),
            "--zlib-level" => args.zlib_level = parse_u32(value)?.clamp(1, 9),
            "--scene" => match value.as_str() {
                "motion" => args.scene_static = false,
                "static" => args.scene_static = true,
                other => return Err(format!("unknown scene: {other}")),
            },
            "--warmup-frames" => args.warmup_frames = parse_usize(value)?,
            "--paced-frames" => args.paced_frames = parse_usize(value)?,
            "--uncapped-frames" => args.uncapped_frames = parse_usize(value)?,
            "--fps" => args.target_fps = value.parse().map_err(|_| format!("bad fps: {value}"))?,
            "--hold-ms" => args.hold_ms = parse_u32(value)? as u64,
            "--probe-timeout-ms" => args.probe_timeout_ms = parse_u32(value)? as u64,
            "--drain-timeout-ms" => args.drain_timeout_ms = parse_u32(value)? as u64,
            "--gate-timeout-ms" => args.gate_timeout_ms = parse_u32(value)? as u64,
            "--label" => args.label = Some(value.clone()),
            other => return Err(format!("unknown flag: {other}")),
        }
        i += 2;
    }
    if args.width < 64 || args.height < 64 {
        return Err("width and height must be at least 64".into());
    }
    if !(args.target_fps > 0.0 && args.target_fps.is_finite()) {
        return Err("fps must be a positive finite number".into());
    }
    Ok(Some(args))
}

// ---------------------------------------------------------------------------
// Low-level terminal I/O
//
// These small safe wrappers are the only places the throwaway benchmark uses
// `unsafe`: termios raw mode, fd read/write and TIOCGWINSZ have no safe std
// equivalent. Every block carries a SAFETY comment; delete this file with the
// rest of the spike.

fn write_all_fd(fd: i32, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        // SAFETY: `data` is a valid readable slice for `data.len()` bytes and
        // `fd` is the already-open stdin/stdout descriptor.
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n > 0 {
            data = &data[n as usize..];
        } else if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
        } else {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
    }
    Ok(())
}

struct TerminalGuard {
    orig: Option<libc::termios>,
}

impl TerminalGuard {
    fn enter() -> Result<Self, String> {
        let mut orig = None;
        // SAFETY: termios calls use fd 0 and stack-owned termios values; the
        // saved settings are restored in Drop.
        unsafe {
            if libc::isatty(0) == 1 {
                let mut t: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(0, &mut t) == 0 {
                    let saved = t;
                    libc::cfmakeraw(&mut t);
                    libc::tcsetattr(0, libc::TCSANOW, &t);
                    orig = Some(saved);
                }
            }
        }
        let guard = Self { orig };
        write_all_fd(1, b"\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H").map_err(|e| e.to_string())?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = write_all_fd(1, b"\x1b_Ga=d,d=A\x1b\\\x1b[?25h\x1b[?1049l");
        if let Some(orig) = self.orig.as_ref() {
            // SAFETY: `orig` is the termios value saved from fd 0 in `enter`.
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, orig);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Terminal replies (Kitty graphics responses on stdin)

struct ReplyStore {
    history: Vec<(Instant, kitty::Reply)>,
    eof: bool,
}

struct ReplyReader {
    store: Arc<(Mutex<ReplyStore>, Condvar)>,
}

fn lock_store(mutex: &Mutex<ReplyStore>) -> std::sync::MutexGuard<'_, ReplyStore> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl ReplyReader {
    fn spawn() -> Self {
        let store = Arc::new((
            Mutex::new(ReplyStore {
                history: Vec::new(),
                eof: false,
            }),
            Condvar::new(),
        ));
        let thread_store = Arc::clone(&store);
        std::thread::spawn(move || {
            let mut buffer: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                // SAFETY: `chunk` is a valid writable buffer of `chunk.len()`
                // bytes and fd 0 is the terminal's input descriptor.
                let n = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
                if n > 0 {
                    buffer.extend_from_slice(&chunk[..n as usize]);
                    let replies = kitty::parse_replies(&mut buffer);
                    if !replies.is_empty() {
                        let now = Instant::now();
                        {
                            let mut guard = lock_store(&thread_store.0);
                            for reply in replies {
                                guard.history.push((now, reply));
                            }
                        }
                        thread_store.1.notify_all();
                    }
                } else if n == 0 {
                    break;
                } else {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
            }
            lock_store(&thread_store.0).eof = true;
            thread_store.1.notify_all();
        });
        Self { store }
    }

    fn wait_for(&self, id: u32, timeout: Duration) -> Option<kitty::Reply> {
        let (lock, cv) = &*self.store;
        let deadline = Instant::now() + timeout;
        let mut guard = lock_store(lock);
        loop {
            if let Some((_, reply)) = guard.history.iter().find(|(_, reply)| reply.id == Some(id)) {
                return Some(reply.clone());
            }
            if guard.eof {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = match cv.wait_timeout(guard, deadline - now) {
                Ok(result) => result,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next;
        }
    }

    fn counts(&self) -> (u64, u64) {
        let (lock, _) = &*self.store;
        let guard = lock_store(lock);
        let mut ok = 0u64;
        let mut err = 0u64;
        for (_, reply) in &guard.history {
            if reply.message.trim() == "OK" {
                ok += 1;
            } else {
                err += 1;
            }
        }
        (ok, err)
    }

    /// Waits until the reply count has been unchanged for `quiet_ms`, so
    /// replies that the terminal wrote just after the drain reply are counted.
    fn settle(&self, quiet_ms: u64, max_ms: u64) -> u64 {
        let start = Instant::now();
        let mut last = self.counts();
        let mut last_change = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(2));
            let now_counts = self.counts();
            if now_counts != last {
                last = now_counts;
                last_change = Instant::now();
            }
            let elapsed = start.elapsed().as_millis() as u64;
            if last_change.elapsed() >= Duration::from_millis(quiet_ms) || elapsed >= max_ms {
                return elapsed;
            }
        }
    }

    fn error_examples(&self, limit: usize) -> Vec<String> {
        let (lock, _) = &*self.store;
        let guard = lock_store(lock);
        guard
            .history
            .iter()
            .filter(|(_, reply)| reply.message.trim() != "OK")
            .map(|(_, reply)| format!("i={:?};{}", reply.id, reply.message))
            .take(limit)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Report types

#[derive(Serialize, Clone, Debug)]
struct StageStats {
    render_submit: Stats,
    gpu_readback: Stats,
    copy_out: Stats,
    encode: Stats,
    handoff: Stats,
    total_work: Stats,
    interval: Stats,
    #[serde(skip_serializing_if = "Option::is_none")]
    lateness: Option<Stats>,
}

#[derive(Serialize, Clone, Debug)]
struct ByteStats {
    raw_rgba_pixels: u64,
    payload: Stats,
    wire: Stats,
    payload_p50: f64,
    payload_p95: f64,
    wire_p50: f64,
    wire_p95: f64,
}

#[derive(Serialize, Clone, Debug)]
struct PatchStats {
    partial_patch_frames: usize,
    full_frame_edit_frames: usize,
    empty_frames: usize,
    commands_sent: u64,
    dirty_fraction: Stats,
    patch_rects: Stats,
}

#[derive(Serialize, Clone, Debug)]
struct AckStats {
    commands_sent: u64,
    acks_ok: u64,
    acks_error: u64,
    acks_match_commands: bool,
    drain_ms: f64,
    drain_reply_ok: bool,
    drain_reply: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
struct PhaseReport {
    phase: String,
    frames: usize,
    first_start_rel_ms: f64,
    last_start_rel_ms: f64,
    last_end_rel_ms: f64,
    drain_done_rel_ms: f64,
    duration_first_start_to_last_end_ms: f64,
    avg_interval_ms: Option<f64>,
    avg_submit_fps: Option<f64>,
    end_to_end_fps: Option<f64>,
    target_period_ms: Option<f64>,
    stages_ms: StageStats,
    bytes: ByteStats,
    patch: PatchStats,
    acks: AckStats,
    first_signature: Option<String>,
    last_signature: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
struct SupportReport {
    supported: bool,
    initial_reply: Option<String>,
    error: Option<String>,
    probe_ms: f64,
}

#[derive(Serialize, Clone, Debug)]
struct ConfigReport {
    label: Option<String>,
    width: u32,
    height: u32,
    transport: String,
    scene: String,
    zlib_level: u32,
    zlib_backend: &'static str,
    target_fps: f64,
    warmup_frames: usize,
    paced_frames: usize,
    uncapped_frames: usize,
    hold_ms: u64,
    image_id: u32,
    patch_tile_px: u32,
    patch_threshold: f64,
    renderer: &'static str,
    sequential_readback: bool,
    replies_enabled: bool,
}

#[derive(Serialize, Clone, Debug)]
struct AdapterReport {
    name: String,
    backend: String,
    device_type: String,
    driver: String,
    driver_info: String,
    vendor: u32,
    device: u32,
}

#[derive(Serialize, Clone, Debug)]
struct TtyReport {
    rows: u16,
    cols: u16,
    xpixel: u16,
    ypixel: u16,
}

#[derive(Serialize, Clone, Debug, Default)]
struct FrameIds {
    ready: u32,
    warmup_start: Option<u32>,
    warmup_end: Option<u32>,
    paced_start: Option<u32>,
    paced_end: Option<u32>,
    uncapped_start: Option<u32>,
    uncapped_end: Option<u32>,
}

#[derive(Serialize, Clone, Debug)]
struct Epochs {
    start: f64,
    ready: f64,
    gate_released: Option<f64>,
    warmup_start: Option<f64>,
    warmup_end: Option<f64>,
    paced_start: Option<f64>,
    paced_end: Option<f64>,
    uncapped_start: Option<f64>,
    uncapped_end: Option<f64>,
    drain_uncapped_done: Option<f64>,
    end: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
struct Signatures {
    ready: Option<String>,
    paced_first: Option<String>,
    paced_last: Option<String>,
    uncapped_first: Option<String>,
    uncapped_last: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
struct RepliesReport {
    total_ok: u64,
    total_errors: u64,
    error_examples: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
struct Report {
    spike: &'static str,
    throwaway: bool,
    created_epoch_ms: f64,
    label: Option<String>,
    config: ConfigReport,
    adapter: AdapterReport,
    tty: Option<TtyReport>,
    term_env: BTreeMap<String, String>,
    support: SupportReport,
    frame_ids: FrameIds,
    epochs_ms: Epochs,
    phases: BTreeMap<String, PhaseReport>,
    bytes: BytesReport,
    signatures: Signatures,
    replies: RepliesReport,
    visual_marker: String,
    notes: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
struct BytesReport {
    raw_rgba: u64,
    pixels: u64,
    width: u32,
    height: u32,
}

#[derive(Clone, Debug)]
struct FrameSample {
    start_rel_ms: f64,
    end_rel_ms: f64,
    start_epoch_ms: f64,
    lateness_ms: Option<f64>,
    render_submit_ms: f64,
    gpu_readback_ms: f64,
    copy_out_ms: f64,
    encode_ms: f64,
    handoff_ms: f64,
    total_work_ms: f64,
    wire_bytes: u64,
    payload_bytes: u64,
    dirty_fraction: f64,
    patch_rects: u32,
    full_frame_edit: bool,
    commands: u64,
}

struct SentFrame {
    sample: FrameSample,
    start: Instant,
    signature: Option<u64>,
}

fn epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_secs_f64()
        * 1000.0
}

struct FrameLog {
    writer: BufWriter<File>,
}

impl FrameLog {
    fn open(path: &PathBuf) -> io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        Ok(Self {
            writer: BufWriter::new(File::create(path)?),
        })
    }

    fn write_value(&mut self, value: &serde_json::Value) {
        let _ = serde_json::to_writer(&mut self.writer, value);
        let _ = self.writer.write_all(b"\n");
    }

    fn flush(&mut self) {
        let _ = self.writer.flush();
    }
}

fn commands_for(frame: &EncodedFrame, transport: Transport) -> u64 {
    if frame.wire.is_empty() {
        return 0;
    }
    match transport {
        Transport::AnimPatch if !frame.full_frame_edit && frame.patch_rects > 0 => {
            frame.patch_rects as u64
        }
        _ => 1,
    }
}

fn sleep_until(deadline: Instant) {
    let now = Instant::now();
    if deadline > now {
        std::thread::sleep(deadline - now);
    }
}

struct SendContext<'a> {
    run_start: Instant,
    log: Option<&'a mut FrameLog>,
    phase: &'static str,
    transport: Transport,
}

fn send_frame(
    renderer: &mut Renderer,
    presenter: &mut Presenter,
    frame_id: u32,
    prev_start: Option<Instant>,
    deadline: Option<Instant>,
    context: SendContext<'_>,
    want_signature: bool,
) -> Result<SentFrame, String> {
    if let Some(deadline) = deadline {
        sleep_until(deadline);
    }
    let start = Instant::now();
    let run_start = context.run_start;
    let start_rel_ms = (start - run_start).as_secs_f64() * 1000.0;
    let start_epoch_ms = epoch_ms();
    let lateness_ms = deadline.map(|d| (start.saturating_duration_since(d)).as_secs_f64() * 1000.0);
    let interval_ms = prev_start.map(|p| (start - p).as_secs_f64() * 1000.0);

    let (pixels, times) = renderer.render_frame(frame_id);
    let enc_start = Instant::now();
    let encoded = presenter
        .encode(&pixels)
        .map_err(|err| format!("encode frame {frame_id}: {err}"))?;
    let enc_done = Instant::now();
    write_all_fd(1, &encoded.wire).map_err(|err| format!("write frame {frame_id}: {err}"))?;
    let end = Instant::now();

    let encode_ms = (enc_done - enc_start).as_secs_f64() * 1000.0;
    let handoff_ms = (end - enc_done).as_secs_f64() * 1000.0;
    let total_work_ms =
        enc_done.saturating_duration_since(start).as_secs_f64() * 1000.0 + handoff_ms;
    let commands = commands_for(&encoded, context.transport);
    let signature = if want_signature {
        Some(render::frame_signature(&pixels))
    } else {
        None
    };
    let sample = FrameSample {
        start_rel_ms,
        end_rel_ms: (end - run_start).as_secs_f64() * 1000.0,
        start_epoch_ms,
        lateness_ms,
        render_submit_ms: times.render_submit_ms,
        gpu_readback_ms: times.gpu_readback_ms,
        copy_out_ms: times.copy_out_ms,
        encode_ms,
        handoff_ms,
        total_work_ms,
        wire_bytes: encoded.wire.len() as u64,
        payload_bytes: encoded.payload_bytes,
        dirty_fraction: encoded.dirty_fraction,
        patch_rects: encoded.patch_rects,
        full_frame_edit: encoded.full_frame_edit,
        commands,
    };
    if let Some(log) = context.log {
        let line = serde_json::json!({
            "event": "frame",
            "id": frame_id,
            "phase": context.phase,
            "start_rel_ms": round3(sample.start_rel_ms),
            "end_rel_ms": round3(sample.end_rel_ms),
            "start_epoch_ms": (sample.start_epoch_ms * 1000.0).round() / 1000.0,
            "lateness_ms": sample.lateness_ms.map(round3),
            "interval_ms": interval_ms.map(round3),
            "render_submit_ms": round3(sample.render_submit_ms),
            "gpu_readback_ms": round3(sample.gpu_readback_ms),
            "copy_out_ms": round3(sample.copy_out_ms),
            "encode_ms": round3(sample.encode_ms),
            "handoff_ms": round3(sample.handoff_ms),
            "total_work_ms": round3(sample.total_work_ms),
            "wire_bytes": sample.wire_bytes,
            "payload_bytes": sample.payload_bytes,
            "dirty_fraction": round3(sample.dirty_fraction),
            "patch_rects": sample.patch_rects,
            "full_frame_edit": sample.full_frame_edit,
            "commands": sample.commands,
        });
        log.write_value(&line);
    }
    Ok(SentFrame {
        sample,
        start,
        signature,
    })
}

/// Result of the FIFO-barrier query sent at the end of a phase.
struct DrainOutcome {
    drain_ms: f64,
    done_rel_ms: f64,
    reply: Option<String>,
    reply_ok: bool,
    /// Cumulative frame-command OK/error replies the terminal sent before the
    /// barrier reply (the barrier reply itself is excluded).
    cumulative_acks: (u64, u64),
}

fn send_drain(
    reply_reader: &ReplyReader,
    drain_id: u32,
    timeout_ms: u64,
    run_start: Instant,
) -> DrainOutcome {
    let t0 = Instant::now();
    let query = kitty::encode_drain_query(drain_id);
    let _ = write_all_fd(1, &query);
    let reply = reply_reader.wait_for(drain_id, Duration::from_millis(timeout_ms));
    let drain_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let done_rel_ms = (Instant::now() - run_start).as_secs_f64() * 1000.0;
    // The terminal answers the barrier after processing every earlier command,
    // but the last few OK replies can share the read with it; let the reader
    // thread drain the pipe before taking the cumulative snapshot.
    let _ = reply_reader.settle(20, 500);
    let after = reply_reader.counts();
    let message = reply.map(|r| r.message);
    let ok = matches!(&message, Some(m) if m.trim() == "OK");
    let mut cumulative_ok = after.0;
    let mut cumulative_err = after.1;
    if ok {
        cumulative_ok = cumulative_ok.saturating_sub(1);
    } else if message.is_some() {
        cumulative_err = cumulative_err.saturating_sub(1);
    }
    DrainOutcome {
        drain_ms,
        done_rel_ms,
        reply: message,
        reply_ok: ok,
        cumulative_acks: (cumulative_ok, cumulative_err),
    }
}

struct PhaseMeta {
    transport: Transport,
    raw_rgba: u64,
}

struct PhaseSignatures {
    first: Option<u64>,
    last: Option<u64>,
}

fn build_phase_report(
    phase: &str,
    samples: &[FrameSample],
    meta: &PhaseMeta,
    target_period_ms: Option<f64>,
    drain: &DrainOutcome,
    acks_delta: (u64, u64),
    signatures: &PhaseSignatures,
) -> PhaseReport {
    let raw_rgba = meta.raw_rgba;
    let drain_done_rel_ms = drain.done_rel_ms;
    let drain_ms = drain.drain_ms;
    let drain_reply = drain.reply.clone();
    let drain_reply_ok = drain.reply_ok;
    let first = &samples[0];
    let last = &samples[samples.len() - 1];
    let stage = |f: fn(&FrameSample) -> f64| -> Stats {
        let values: Vec<f64> = samples.iter().map(f).collect();
        summarize(&values)
    };
    let render_submit = stage(|s| s.render_submit_ms);
    let gpu_readback = stage(|s| s.gpu_readback_ms);
    let copy_out = stage(|s| s.copy_out_ms);
    let encode = stage(|s| s.encode_ms);
    let handoff = stage(|s| s.handoff_ms);
    let total_work = stage(|s| s.total_work_ms);
    let intervals: Vec<f64> = samples
        .windows(2)
        .map(|w| w[1].start_rel_ms - w[0].start_rel_ms)
        .collect();
    let interval = summarize(&intervals);
    let lateness = target_period_ms.map(|_| {
        let lates: Vec<f64> = samples.iter().filter_map(|s| s.lateness_ms).collect();
        summarize(&lates)
    });
    let payload_values: Vec<f64> = samples.iter().map(|s| s.payload_bytes as f64).collect();
    let wire_values: Vec<f64> = samples.iter().map(|s| s.wire_bytes as f64).collect();
    let payload = summarize(&payload_values);
    let wire = summarize(&wire_values);
    let dirty = summarize(&samples.iter().map(|s| s.dirty_fraction).collect::<Vec<_>>());
    let rects = summarize(
        &samples
            .iter()
            .map(|s| s.patch_rects as f64)
            .collect::<Vec<_>>(),
    );

    let avg_interval_ms = if samples.len() > 1 {
        Some((last.start_rel_ms - first.start_rel_ms) / (samples.len() - 1) as f64)
    } else {
        None
    };
    let avg_submit_fps = avg_interval_ms.map(|ms| 1000.0 / ms);
    let end_to_end_ms = drain_done_rel_ms - first.start_rel_ms;
    let end_to_end_fps = if end_to_end_ms > 0.0 {
        Some(samples.len() as f64 * 1000.0 / end_to_end_ms)
    } else {
        None
    };

    let commands_sent: u64 = samples.iter().map(|s| s.commands).sum();
    let partial_patch_frames = samples
        .iter()
        .filter(|s| {
            meta.transport == Transport::AnimPatch && !s.full_frame_edit && s.patch_rects > 0
        })
        .count();
    let full_frame_edit_frames = samples.iter().filter(|s| s.full_frame_edit).count();
    let empty_frames = samples.iter().filter(|s| s.wire_bytes == 0).count();

    PhaseReport {
        phase: phase.to_string(),
        frames: samples.len(),
        first_start_rel_ms: round3(first.start_rel_ms),
        last_start_rel_ms: round3(last.start_rel_ms),
        last_end_rel_ms: round3(last.end_rel_ms),
        drain_done_rel_ms: round3(drain_done_rel_ms),
        duration_first_start_to_last_end_ms: round3(last.end_rel_ms - first.start_rel_ms),
        avg_interval_ms: avg_interval_ms.map(round3),
        avg_submit_fps: avg_submit_fps.map(round3),
        end_to_end_fps: end_to_end_fps.map(round3),
        target_period_ms: target_period_ms.map(round3),
        stages_ms: StageStats {
            render_submit: round_stats(render_submit),
            gpu_readback: round_stats(gpu_readback),
            copy_out: round_stats(copy_out),
            encode: round_stats(encode),
            handoff: round_stats(handoff),
            total_work: round_stats(total_work),
            interval: round_stats(interval),
            lateness: lateness.map(round_stats),
        },
        bytes: ByteStats {
            raw_rgba_pixels: raw_rgba,
            payload: round_stats(payload),
            wire: round_stats(wire),
            payload_p50: round3(payload.p50),
            payload_p95: round3(payload.p95),
            wire_p50: round3(wire.p50),
            wire_p95: round3(wire.p95),
        },
        patch: PatchStats {
            partial_patch_frames,
            full_frame_edit_frames,
            empty_frames,
            commands_sent,
            dirty_fraction: round_stats(dirty),
            patch_rects: round_stats(rects),
        },
        acks: AckStats {
            commands_sent,
            acks_ok: acks_delta.0,
            acks_error: acks_delta.1,
            acks_match_commands: acks_delta.0 == commands_sent && acks_delta.1 == 0,
            drain_ms: round3(drain_ms),
            drain_reply_ok,
            drain_reply,
        },
        first_signature: signatures.first.map(|s| format!("{s:016x}")),
        last_signature: signatures.last.map(|s| format!("{s:016x}")),
    }
}

fn tty_size() -> Option<TtyReport> {
    // SAFETY: TIOCGWINSZ writes a winsize into the stack value `ws` for the
    // already-open stdout descriptor; failure is reported as `None`.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) == 0 {
            Some(TtyReport {
                rows: ws.ws_row,
                cols: ws.ws_col,
                xpixel: ws.ws_xpixel,
                ypixel: ws.ws_ypixel,
            })
        } else {
            None
        }
    }
}

fn term_env() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for key in [
        "TERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "COLORTERM",
        "KITTY_WINDOW_ID",
        "TERM_SESSION_ID",
        "TMUX",
        "SSH_CONNECTION",
        "GHOSTTY_RESOURCES_DIR",
        "GHOSTTY_BIN_DIR",
    ] {
        if let Ok(value) = std::env::var(key) {
            map.insert(key.to_string(), value);
        }
    }
    map
}

fn write_report(path: Option<&PathBuf>, report: &Report) -> Result<(), String> {
    let json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    match path {
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(path, json + "\n").map_err(|e| format!("write report: {e}"))
        }
        None => {
            println!("{json}");
            Ok(())
        }
    }
}

fn empty_report(args: &Args, adapter_info: &wgpu::AdapterInfo, replies: &ReplyReader) -> Report {
    let (ok, err) = replies.counts();
    Report {
        spike: "ticket-02-frame-pipeline-benchmark",
        throwaway: true,
        created_epoch_ms: epoch_ms(),
        label: args.label.clone(),
        config: ConfigReport {
            label: args.label.clone(),
            width: args.width,
            height: args.height,
            transport: args.transport.as_str().to_string(),
            scene: if args.scene_static {
                "static".into()
            } else {
                "motion".into()
            },
            zlib_level: args.zlib_level,
            zlib_backend: "flate2 + zlib-rs",
            target_fps: args.target_fps,
            warmup_frames: args.warmup_frames,
            paced_frames: args.paced_frames,
            uncapped_frames: args.uncapped_frames,
            hold_ms: args.hold_ms,
            image_id: kitty::IMAGE_ID,
            patch_tile_px: PATCH_TILE_PX,
            patch_threshold: PATCH_COVERAGE_THRESHOLD,
            renderer: "wgpu offscreen Metal Rgba8UnormSrgb, sequential map_async + device.poll(Wait) readback",
            sequential_readback: true,
            replies_enabled: true,
        },
        adapter: AdapterReport {
            name: adapter_info.name.clone(),
            backend: format!("{:?}", adapter_info.backend),
            device_type: format!("{:?}", adapter_info.device_type),
            driver: adapter_info.driver.clone(),
            driver_info: adapter_info.driver_info.clone(),
            vendor: adapter_info.vendor,
            device: adapter_info.device,
        },
        tty: tty_size(),
        term_env: term_env(),
        support: SupportReport {
            supported: false,
            initial_reply: None,
            error: None,
            probe_ms: 0.0,
        },
        frame_ids: FrameIds::default(),
        epochs_ms: Epochs {
            start: 0.0,
            ready: 0.0,
            gate_released: None,
            warmup_start: None,
            warmup_end: None,
            paced_start: None,
            paced_end: None,
            uncapped_start: None,
            uncapped_end: None,
            drain_uncapped_done: None,
            end: 0.0,
        },
        phases: BTreeMap::new(),
        bytes: BytesReport {
            raw_rgba: args.width as u64 * args.height as u64 * 4,
            pixels: args.width as u64 * args.height as u64,
            width: args.width,
            height: args.height,
        },
        signatures: Signatures::default(),
        replies: RepliesReport {
            total_ok: ok,
            total_errors: err,
            error_examples: replies.error_examples(6),
        },
        visual_marker: VISUAL_MARKER.into(),
        notes: NOTES.iter().map(|s| s.to_string()).collect(),
    }
}

const VISUAL_MARKER: &str = "Frame id marker: top-left 512x48 strip with six decimal digits plus 16 binary blocks (LSB at left, 10x20 px white=1 dark=0); the same strip is mirrored at half size in the bottom-right corner. A mismatch between the two corners in a capture indicates tearing. Bottom-right mirror: 256x24 px.";

const NOTES: &[&str] = &[
    "THROWAWAY spike code: only the frame pipeline is measured, not gameplay or final art.",
    "Stage times exclude frame-log writes; interval and end-to-end throughput include them (tiny).",
    "Warmup frames are paced and not reported. Each reported phase ends with an a=q FIFO-barrier query whose reply proves the terminal processed every earlier command; drains are excluded from stage stats.",
    "Readback waits synchronously per frame with one staging buffer (no overlap of GPU wait and encode); production should pipeline.",
    "Terminal replies stay enabled (q=0) so ACKs can be counted; production should silence them with q=1/2.",
    "Stages: render_submit = scene update + overlay bitmap + command encoding + queue.submit; gpu_readback = submit return until staging mapped; copy_out = mapped rows packed into tight RGBA; encode = medium write / zlib+base64 / dirty-tile diff + framing; handoff = write_all of escape bytes to the PTY (includes PTY backpressure).",
];

fn run(args: Args) -> Result<(), String> {
    let transport = args.transport;
    let run_start_epoch = epoch_ms();
    let dump_path = args.out.clone();
    let mut frames_log = match args.frames_log.as_ref() {
        Some(path) => Some(FrameLog::open(path).map_err(|e| format!("open frames log: {e}"))?),
        None => None,
    };

    // Enter the alternate screen and raw mode before creating the GPU device so
    // startup is hidden and unwind still restores the terminal.
    let _terminal = TerminalGuard::enter()?;
    let replies = ReplyReader::spawn();
    let mut renderer = Renderer::new(args.width, args.height, args.scene_static)?;
    let adapter_info = renderer.adapter_info().clone();
    let mut presenter = Presenter::new(transport, args.width, args.height, args.zlib_level);
    let run_start = Instant::now();
    let target_period_ms = 1000.0 / args.target_fps;
    let target_period = Duration::from_secs_f64(target_period_ms / 1000.0);
    let raw_rgba = args.width as u64 * args.height as u64 * 4;

    let mut report = empty_report(&args, &adapter_info, &replies);
    report.epochs_ms.start = run_start_epoch;
    let mut frame_id: u32 = 1;

    // ---- Ready frame (id 1): proves transport support and paints the marker.
    let sent = send_frame(
        &mut renderer,
        &mut presenter,
        frame_id,
        None,
        None,
        SendContext {
            run_start,
            log: frames_log.as_mut(),
            phase: "ready",
            transport,
        },
        true,
    );
    let ready_sent = match sent {
        Ok(sent) => sent,
        Err(err) => {
            report.support = SupportReport {
                supported: false,
                initial_reply: None,
                error: Some(err.clone()),
                probe_ms: 0.0,
            };
            report.epochs_ms.end = epoch_ms();
            write_report(dump_path.as_ref(), &report)?;
            presenter.cleanup();
            return Err(err);
        }
    };
    report.epochs_ms.ready = ready_sent.sample.start_epoch_ms;
    report.frame_ids.ready = frame_id;
    report.signatures.ready = ready_sent.signature.map(|s| format!("{s:016x}"));
    // Frames before the paced phase can emit more than one graphics command
    // each (dirty-rect patches), so count them instead of assuming one per frame.
    let mut pre_paced_commands = ready_sent.sample.commands;

    let probe_start = Instant::now();
    let probe_reply = replies.wait_for(
        kitty::IMAGE_ID,
        Duration::from_millis(args.probe_timeout_ms),
    );
    let probe_ms = probe_start.elapsed().as_secs_f64() * 1000.0;
    let supported = matches!(&probe_reply, Some(reply) if reply.message.trim() == "OK");
    report.support = if supported {
        SupportReport {
            supported: true,
            initial_reply: probe_reply.map(|r| r.message),
            error: None,
            probe_ms: round3(probe_ms),
        }
    } else {
        let error = match &probe_reply {
            Some(reply) => format!("terminal refused initial frame: {}", reply.message),
            None => format!("no terminal reply within {} ms", args.probe_timeout_ms),
        };
        SupportReport {
            supported: false,
            initial_reply: probe_reply.as_ref().map(|r| r.message.clone()),
            error: Some(error),
            probe_ms: round3(probe_ms),
        }
    };

    if let Some(log) = frames_log.as_mut() {
        log.write_value(&serde_json::json!({
            "event": "ready",
            "epoch_ms": (report.epochs_ms.ready * 1000.0).round() / 1000.0,
            "frame_id": frame_id,
            "support": report.support.supported,
            "initial_reply": report.support.initial_reply,
            "error": report.support.error,
            "transport": transport.as_str(),
            "width": args.width,
            "height": args.height,
            "label": args.label,
        }));
        log.flush();
    }
    if !report.support.supported {
        report.epochs_ms.end = epoch_ms();
        report.replies = RepliesReport {
            total_ok: replies.counts().0,
            total_errors: replies.counts().1,
            error_examples: replies.error_examples(6),
        };
        write_report(dump_path.as_ref(), &report)?;
        presenter.cleanup();
        return Ok(());
    }

    // ---- Gate: the observer starts screen recording, then releases us.
    if let Some(gate) = args.gate_file.as_ref() {
        let gate_start = Instant::now();
        while !gate.exists() {
            if gate_start.elapsed() > Duration::from_millis(args.gate_timeout_ms) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        report.epochs_ms.gate_released = Some(epoch_ms());
        if let Some(log) = frames_log.as_mut() {
            log.write_value(&serde_json::json!({
                "event": "gate_released",
                "epoch_ms": (epoch_ms() * 1000.0).round() / 1000.0,
                "waited_ms": round3(gate_start.elapsed().as_secs_f64() * 1000.0),
            }));
            log.flush();
        }
    }

    // ---- Warmup (paced, not reported).
    if args.warmup_frames > 0 {
        report.epochs_ms.warmup_start = Some(epoch_ms());
        report.frame_ids.warmup_start = Some(frame_id + 1);
        let anchor = Instant::now() + target_period;
        let mut prev_start: Option<Instant> = None;
        for k in 0..args.warmup_frames {
            frame_id += 1;
            let deadline = anchor + target_period * k as u32;
            let sent = send_frame(
                &mut renderer,
                &mut presenter,
                frame_id,
                prev_start,
                Some(deadline),
                SendContext {
                    run_start,
                    log: frames_log.as_mut(),
                    phase: "warmup",
                    transport,
                },
                false,
            )?;
            pre_paced_commands += sent.sample.commands;
            prev_start = Some(sent.start);
        }
        report.frame_ids.warmup_end = Some(frame_id);
        report.epochs_ms.warmup_end = Some(epoch_ms());
        if let Some(log) = frames_log.as_mut() {
            log.flush();
        }
    }

    // Cumulative frame-command replies, used to attribute ACKs to phases.
    let mut frame_acks_cum: (u64, u64) = (pre_paced_commands, 0);
    let mut prior_barrier_acks: (u64, u64) = (0, 0);

    // ---- Paced phase at the target cadence.
    if args.paced_frames > 0 {
        report.epochs_ms.paced_start = Some(epoch_ms());
        report.frame_ids.paced_start = Some(frame_id + 1);
        let mut samples = Vec::with_capacity(args.paced_frames);
        let anchor = Instant::now();
        let mut prev_start: Option<Instant> = None;
        for k in 0..args.paced_frames {
            frame_id += 1;
            let deadline = anchor + target_period * (k + 1) as u32;
            let want_sig = k == 0 || k + 1 == args.paced_frames;
            let sent = send_frame(
                &mut renderer,
                &mut presenter,
                frame_id,
                prev_start,
                Some(deadline),
                SendContext {
                    run_start,
                    log: frames_log.as_mut(),
                    phase: "paced",
                    transport,
                },
                want_sig,
            )?;
            prev_start = Some(sent.start);
            samples.push((sent.sample, sent.signature));
        }
        report.frame_ids.paced_end = Some(frame_id);
        report.epochs_ms.paced_end = Some(epoch_ms());
        let drain = send_drain(&replies, 1001, args.drain_timeout_ms, run_start);
        let frame_acks_now = (
            drain.cumulative_acks.0.saturating_sub(prior_barrier_acks.0),
            drain.cumulative_acks.1.saturating_sub(prior_barrier_acks.1),
        );
        let acks_delta = (
            frame_acks_now.0.saturating_sub(frame_acks_cum.0),
            frame_acks_now.1.saturating_sub(frame_acks_cum.1),
        );
        frame_acks_cum = frame_acks_now;
        prior_barrier_acks.0 += u64::from(drain.reply_ok);
        prior_barrier_acks.1 += u64::from(!drain.reply_ok && drain.reply.is_some());
        let first_sig = samples.first().and_then(|(_, sig)| *sig);
        let last_sig = samples.last().and_then(|(_, sig)| *sig);
        let plain: Vec<FrameSample> = samples.into_iter().map(|(s, _)| s).collect();
        let meta = PhaseMeta {
            transport,
            raw_rgba,
        };
        let signatures = PhaseSignatures {
            first: first_sig,
            last: last_sig,
        };
        let phase = build_phase_report(
            "paced",
            &plain,
            &meta,
            Some(target_period_ms),
            &drain,
            acks_delta,
            &signatures,
        );
        report.signatures.paced_first = first_sig.map(|s| format!("{s:016x}"));
        report.signatures.paced_last = last_sig.map(|s| format!("{s:016x}"));
        if let Some(log) = frames_log.as_mut() {
            log.write_value(&serde_json::json!({
                "event": "phase_end",
                "phase": "paced",
                "epoch_ms": (epoch_ms() * 1000.0).round() / 1000.0,
                "frames": phase.frames,
                "drain_ms": round3(drain.drain_ms),
                "drain_ok": drain.reply_ok,
            }));
            log.flush();
        }
        report.phases.insert("paced".into(), phase);
    }

    // ---- Uncapped phase: back-to-back submission.
    if args.uncapped_frames > 0 {
        report.epochs_ms.uncapped_start = Some(epoch_ms());
        report.frame_ids.uncapped_start = Some(frame_id + 1);
        let mut samples = Vec::with_capacity(args.uncapped_frames);
        let mut prev_start: Option<Instant> = None;
        for k in 0..args.uncapped_frames {
            frame_id += 1;
            let want_sig = k == 0 || k + 1 == args.uncapped_frames;
            let sent = send_frame(
                &mut renderer,
                &mut presenter,
                frame_id,
                prev_start,
                None,
                SendContext {
                    run_start,
                    log: frames_log.as_mut(),
                    phase: "uncapped",
                    transport,
                },
                want_sig,
            )?;
            prev_start = Some(sent.start);
            samples.push((sent.sample, sent.signature));
        }
        report.frame_ids.uncapped_end = Some(frame_id);
        report.epochs_ms.uncapped_end = Some(epoch_ms());
        let drain = send_drain(&replies, 1002, args.drain_timeout_ms, run_start);
        report.epochs_ms.drain_uncapped_done = Some(epoch_ms());
        let frame_acks_now = (
            drain.cumulative_acks.0.saturating_sub(prior_barrier_acks.0),
            drain.cumulative_acks.1.saturating_sub(prior_barrier_acks.1),
        );
        let acks_delta = (
            frame_acks_now.0.saturating_sub(frame_acks_cum.0),
            frame_acks_now.1.saturating_sub(frame_acks_cum.1),
        );
        let first_sig = samples.first().and_then(|(_, sig)| *sig);
        let last_sig = samples.last().and_then(|(_, sig)| *sig);
        let plain: Vec<FrameSample> = samples.into_iter().map(|(s, _)| s).collect();
        let meta = PhaseMeta {
            transport,
            raw_rgba,
        };
        let signatures = PhaseSignatures {
            first: first_sig,
            last: last_sig,
        };
        let phase = build_phase_report(
            "uncapped",
            &plain,
            &meta,
            None,
            &drain,
            acks_delta,
            &signatures,
        );
        report.signatures.uncapped_first = first_sig.map(|s| format!("{s:016x}"));
        report.signatures.uncapped_last = last_sig.map(|s| format!("{s:016x}"));
        if let Some(log) = frames_log.as_mut() {
            log.write_value(&serde_json::json!({
                "event": "phase_end",
                "phase": "uncapped",
                "epoch_ms": (epoch_ms() * 1000.0).round() / 1000.0,
                "frames": phase.frames,
                "drain_ms": round3(drain.drain_ms),
                "drain_ok": drain.reply_ok,
            }));
            log.flush();
        }
        report.phases.insert("uncapped".into(), phase);
    }

    // ---- Hold the last frame so still captures and a human can see it.
    if args.hold_ms > 0 {
        std::thread::sleep(Duration::from_millis(args.hold_ms));
    }

    // ---- Clean up the terminal image, report and media.
    let _ = write_all_fd(1, &kitty::encode_delete_image(kitty::IMAGE_ID));
    std::thread::sleep(Duration::from_millis(30));
    presenter.cleanup();
    report.epochs_ms.end = epoch_ms();
    let (ok, err) = replies.counts();
    report.replies = RepliesReport {
        total_ok: ok,
        total_errors: err,
        error_examples: replies.error_examples(6),
    };
    if let Some(log) = frames_log.as_mut() {
        log.flush();
    }
    write_report(dump_path.as_ref(), &report)?;
    Ok(())
}
