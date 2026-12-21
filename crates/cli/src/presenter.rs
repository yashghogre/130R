//! 3D view presenter: hands full RGBA frames to the terminal through the Kitty
//! graphics protocol.
//!
//! Local media in preference order: POSIX shared memory (`t=s`), temp file
//! (`t=t`), then inline zlib (`t=d`). Remote links and tmux use inline zlib
//! (tmux wrapped in its DCS passthrough envelope, best effort). The first
//! frame on each medium is sent unquiet and its reply awaited; a refused or
//! unanswered medium is replaced by the next one.

#![allow(
    unsafe_code,
    reason = "Kitty shared-memory and terminal-probe calls use libc directly; every block carries a SAFETY comment"
)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::kitty::{self, FrameSize, IMAGE_ID, Medium};

/// How long the presenter waits for the first frame's `OK` reply. Generous
/// enough for a cold terminal window that is still loading its first image.
pub const FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(1200);
/// How many recent shared-memory names and temp files are kept before older
/// ones are pruned. 24 frames is about 0.4 s at 60 fps: long enough for a
/// healthy terminal to consume them, short enough not to leak storage.
const KEEP_RECENT: usize = 24;
/// Time to let the terminal consume the last frames before cleanup removes
/// shared-memory objects or temp files it may still be about to read.
const CLEANUP_GRACE: Duration = Duration::from_millis(40);

/// Shared-memory names created by this process and not yet known consumed.
/// The panic hook and normal exit both call [`cleanup_process_resources`].
static LIVE_SHM: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Removes leftover shared-memory objects and the temp directory of this
/// process. Safe to call from the panic hook; never panics.
pub fn cleanup_process_resources() {
    #[cfg(unix)]
    {
        let pending = LIVE_SHM
            .lock()
            .map(|names| !names.is_empty())
            .unwrap_or(false);
        if pending {
            std::thread::sleep(CLEANUP_GRACE);
        }
        if let Ok(mut names) = LIVE_SHM.lock() {
            for name in names.drain(..) {
                if let Ok(cname) = std::ffi::CString::new(name) {
                    // SAFETY: `cname` is a valid NUL-terminated name and
                    // shm_unlink only reads it; ENOENT is the normal case when
                    // the terminal already consumed and unlinked the object.
                    unsafe {
                        libc::shm_unlink(cname.as_ptr());
                    }
                }
            }
        }
    }
    let temp_dir = temp_dir_for(std::process::id());
    if temp_dir.exists() {
        std::thread::sleep(CLEANUP_GRACE);
        let _ = fs::remove_dir_all(temp_dir);
    }
}

fn temp_dir_for(pid: u32) -> PathBuf {
    // Kitty and Ghostty delete a temp file only when its full path contains
    // this string and sits under the temp directory.
    std::env::temp_dir().join(format!("130r-tty-graphics-protocol-{pid}"))
}

/// Which media the presenter may use, in order.
#[derive(Debug, Clone)]
pub struct PresenterConfig {
    pub candidates: Vec<Medium>,
    /// Wrap every escape in tmux's DCS passthrough envelope.
    pub tmux: bool,
    /// Timeout for the first frame's reply.
    pub reply_timeout: Duration,
    /// Base64/zlib image id (fixed at 1 in production).
    pub image_id: u32,
}

impl PresenterConfig {
    /// Local terminal: shared memory (Unix), temp file, then inline zlib.
    pub fn local(tmux: bool) -> Self {
        #[cfg(unix)]
        let candidates = vec![Medium::Shm, Medium::TmpFile, Medium::Direct];
        #[cfg(not(unix))]
        let candidates = vec![Medium::TmpFile, Medium::Direct];
        Self {
            candidates,
            tmux,
            reply_timeout: FIRST_FRAME_TIMEOUT,
            image_id: IMAGE_ID,
        }
    }

    /// Remote (SSH) or tmux: inline zlib only, best effort.
    pub fn remote(tmux: bool) -> Self {
        Self {
            candidates: vec![Medium::Direct],
            tmux,
            reply_timeout: FIRST_FRAME_TIMEOUT,
            image_id: IMAGE_ID,
        }
    }

    /// Forces one medium from `130R_TRANSPORT` (`shm`, `tmpfile`, `inline`).
    pub fn forced(medium: Medium, tmux: bool) -> Self {
        Self {
            candidates: vec![medium],
            tmux,
            reply_timeout: FIRST_FRAME_TIMEOUT,
            image_id: IMAGE_ID,
        }
    }
}

/// Parses the `130R_TRANSPORT` override: `shm`, `tmpfile`, `inline`.
pub fn parse_transport_override(value: &str) -> Option<Medium> {
    match value.trim().to_ascii_lowercase().as_str() {
        "shm" => Some(Medium::Shm),
        "tmpfile" => Some(Medium::TmpFile),
        "inline" | "zlib" | "direct" => Some(Medium::Direct),
        _ => None,
    }
}

/// Terminal frame presenter with transport negotiation and cleanup.
pub struct Presenter {
    config: PresenterConfig,
    candidate_index: usize,
    established: bool,
    seq: u64,
    temp_dir: PathBuf,
    shm_prefix: String,
    temp_files: VecDeque<PathBuf>,
    shm_names: VecDeque<String>,
    cleanup_registered: bool,
}

impl Presenter {
    pub fn new(config: PresenterConfig) -> Self {
        let pid = std::process::id();
        debug_assert!(
            !config.candidates.is_empty(),
            "at least one transport must be offered"
        );
        Self {
            config,
            candidate_index: 0,
            established: false,
            seq: 0,
            temp_dir: temp_dir_for(pid),
            // POSIX shm names start with `/`; macOS caps them at 31 bytes.
            shm_prefix: format!("/130r{:06}", pid % 1_000_000),
            temp_files: VecDeque::new(),
            shm_names: VecDeque::new(),
            cleanup_registered: false,
        }
    }

    /// The medium currently in use, or about to be tried before establishment.
    pub fn medium(&self) -> Medium {
        self.config.candidates[self.candidate_index.min(self.config.candidates.len() - 1)]
    }

    /// True until the terminal has acknowledged a frame on the current medium.
    pub fn needs_reply(&self) -> bool {
        !self.established
    }

    /// Number of media that were refused or silent so far.
    pub fn failed_media(&self) -> usize {
        self.candidate_index
    }

    /// Marks the current medium as accepted and switches to quiet frames.
    pub fn mark_established(&mut self) {
        self.established = true;
    }

    /// Moves to the next candidate medium. Returns false when none is left.
    pub fn next_medium(&mut self) -> bool {
        if self.candidate_index + 1 >= self.config.candidates.len() {
            return false;
        }
        self.candidate_index += 1;
        self.established = false;
        true
    }

    /// Encodes one full frame for the current medium. With `quiet` the terminal
    /// suppresses replies (`q=2`); the first frame on a medium is not quiet so
    /// its `OK` or error reply can be read.
    pub fn encode(&mut self, pixels: &[u8], size: FrameSize) -> io::Result<Vec<u8>> {
        self.seq += 1;
        let seq = self.seq;
        let quiet = self.established;
        let id = self.config.image_id;
        let wire = match self.medium() {
            Medium::Shm => {
                #[cfg(unix)]
                {
                    let name = format!("{}{:06}", self.shm_prefix, seq % 1_000_000);
                    write_shm(&name, pixels)?;
                    self.shm_names.push_back(name.clone());
                    if let Ok(mut live) = LIVE_SHM.lock() {
                        live.push(name.clone());
                    }
                    self.cleanup_registered = true;
                    if self.shm_names.len() > KEEP_RECENT
                        && let Some(old) = self.shm_names.pop_front()
                    {
                        unlink_shm(&old);
                        remove_live_shm(&old);
                    }
                    kitty::encode_local_frame(id, size, Medium::Shm, &name, quiet)
                }
                #[cfg(not(unix))]
                {
                    return Err(io::Error::other(
                        "shared memory is not available on this platform",
                    ));
                }
            }
            Medium::TmpFile => {
                if !self.temp_dir.exists() {
                    fs::create_dir_all(&self.temp_dir)?;
                }
                let path = self.temp_dir.join(format!("frame-{seq:08}.rgba"));
                fs::write(&path, pixels)?;
                self.temp_files.push_back(path.clone());
                self.cleanup_registered = true;
                if self.temp_files.len() > KEEP_RECENT
                    && let Some(old) = self.temp_files.pop_front()
                {
                    let _ = fs::remove_file(old);
                }
                let name = path.to_string_lossy().into_owned();
                kitty::encode_local_frame(id, size, Medium::TmpFile, &name, quiet)
            }
            Medium::Direct => {
                let (wire, _) = kitty::encode_inline_frame(id, size, pixels, quiet);
                wire
            }
        };
        if self.config.tmux {
            Ok(kitty::tmux_passthrough(&wire))
        } else {
            Ok(wire)
        }
    }

    /// Waits for the reply to the unquiet first frame on the current medium.
    /// `Ok(true)` means the terminal answered `OK`.
    pub fn await_first_frame_reply(&mut self) -> bool {
        let started = Instant::now();
        let accepted = read_reply(self.config.image_id, self.config.reply_timeout).unwrap_or(false);
        crate::debug_log::log(&format!(
            "first frame on {}: {} in {:.0} ms",
            self.medium().label(),
            if accepted { "OK" } else { "refused or silent" },
            started.elapsed().as_secs_f64() * 1000.0
        ));
        accepted
    }

    /// Removes temp files and shared-memory objects this presenter created.
    pub fn cleanup(&mut self) {
        if self.cleanup_registered {
            cleanup_process_resources();
            self.temp_files.clear();
            self.shm_names.clear();
            self.cleanup_registered = false;
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn remove_live_shm(name: &str) {
    if let Ok(mut live) = LIVE_SHM.lock() {
        live.retain(|entry| entry != name);
    }
}

#[cfg(unix)]
fn unlink_shm(name: &str) {
    if let Ok(cname) = std::ffi::CString::new(name) {
        // SAFETY: `cname` is a valid NUL-terminated name for the call;
        // shm_unlink only reads it.
        unsafe {
            libc::shm_unlink(cname.as_ptr());
        }
    }
}

/// Creates a fresh POSIX shared memory object, fills it with `data`, and
/// leaves it for the terminal to read and unlink.
#[cfg(unix)]
fn write_shm(name: &str, data: &[u8]) -> io::Result<()> {
    let cname =
        std::ffi::CString::new(name).map_err(|_| io::Error::other("shm name contains NUL"))?;
    // SAFETY: every call below uses a valid NUL-terminated name, a valid fd
    // from shm_open and a buffer length matching the mapping we just created;
    // the object is unlinked on every error path.
    unsafe {
        let fd = libc::shm_open(
            cname.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            0o600,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let Ok(len) = libc::off_t::try_from(data.len()) else {
            libc::close(fd);
            libc::shm_unlink(cname.as_ptr());
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "frame too large for shared memory",
            ));
        };
        if libc::ftruncate(fd, len) != 0 {
            let err = io::Error::last_os_error();
            libc::close(fd);
            libc::shm_unlink(cname.as_ptr());
            return Err(err);
        }
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            data.len(),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        if ptr == libc::MAP_FAILED {
            let err = io::Error::last_os_error();
            libc::close(fd);
            libc::shm_unlink(cname.as_ptr());
            return Err(err);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
        libc::munmap(ptr, data.len());
        libc::close(fd);
    }
    Ok(())
}

/// Reads stdin until a Kitty graphics reply for `image_id` arrives or the
/// timeout expires. Returns `Some(true)` for `OK`, `Some(false)` for an error
/// reply and `None` when no reply arrived.
#[cfg(unix)]
fn read_reply(image_id: u32, timeout: Duration) -> Option<bool> {
    let deadline = Instant::now() + timeout;
    let mut buffer: Vec<u8> = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        {
            let mut copy = buffer.clone();
            let replies = kitty::parse_replies(&mut copy);
            if let Some(reply) = replies.iter().find(|reply| reply.id == Some(image_id)) {
                return Some(reply.is_ok());
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining_ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut poll_fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll_fd` is a valid, initialised pollfd for this call.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, remaining_ms) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if ready == 0 {
            return None;
        }
        // SAFETY: `byte` is a valid writable one-byte buffer. Reading one byte
        // at a time leaves input queued after the reply (such as an immediate
        // Escape key press) unread for crossterm.
        let read = unsafe { libc::read(0, byte.as_mut_ptr().cast(), 1) };
        if read <= 0 {
            return None;
        }
        buffer.push(byte[0]);
        if buffer.len() > 4096 {
            let keep_from = buffer.len() - 256;
            buffer.drain(..keep_from);
        }
    }
}

#[cfg(not(unix))]
fn read_reply(_image_id: u32, _timeout: Duration) -> Option<bool> {
    None
}

/// Writes the image escape for one frame and flushes stdout.
#[cfg(test)]
mod tests {
    use super::{Presenter, PresenterConfig, parse_transport_override};
    use crate::kitty::{FrameSize, IMAGE_ID, Medium};

    #[test]
    fn local_candidates_prefer_shared_memory_then_temp_file_then_inline() {
        let config = PresenterConfig::local(false);
        assert_eq!(
            config.candidates,
            vec![Medium::Shm, Medium::TmpFile, Medium::Direct]
        );
        let remote = PresenterConfig::remote(true);
        assert_eq!(remote.candidates, vec![Medium::Direct]);
        assert!(remote.tmux);
    }

    #[test]
    fn transport_override_parses_known_names_only() {
        assert_eq!(parse_transport_override("shm"), Some(Medium::Shm));
        assert_eq!(parse_transport_override(" TMPFILE "), Some(Medium::TmpFile));
        assert_eq!(parse_transport_override("inline"), Some(Medium::Direct));
        assert_eq!(parse_transport_override("sixel"), None);
    }

    #[test]
    fn temp_file_frames_are_reused_inline_payloads_with_cell_rect_and_id() {
        let mut presenter = Presenter::new(PresenterConfig::forced(Medium::TmpFile, false));
        assert!(presenter.needs_reply());
        let pixels = vec![10u8; 16 * 16 * 4];
        let first = presenter
            .encode(
                &pixels,
                FrameSize {
                    width: 16,
                    height: 16,
                    cols: 8,
                    rows: 4,
                },
            )
            .expect("encode");
        let text = String::from_utf8_lossy(&first).into_owned();
        assert!(
            text.starts_with("\x1b_Ga=T,f=32,s=16,v=16,t=t,i=1,C=1,c=8,r=4;"),
            "{text}"
        );
        assert!(
            !text.contains("q=2"),
            "first frame must be unquiet to get a reply"
        );
        let payload = text
            .trim_start_matches("\x1b_G")
            .split_once(';')
            .and_then(|(_, rest)| rest.strip_suffix("\x1b\\"))
            .expect("frame escape has a payload");
        let path = String::from_utf8(
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, payload)
                .expect("payload is base64"),
        )
        .expect("temp path is UTF-8");
        assert!(
            path.contains("tty-graphics-protocol"),
            "temp path must be accepted by the terminal"
        );
        assert!(
            std::path::Path::new(&path).is_file(),
            "frame file exists before the terminal reads it"
        );
        presenter.mark_established();
        let second = presenter
            .encode(
                &pixels,
                FrameSize {
                    width: 16,
                    height: 16,
                    cols: 8,
                    rows: 4,
                },
            )
            .expect("encode");
        let text = String::from_utf8_lossy(&second).into_owned();
        assert!(text.contains(",q=2;"), "steady frames are quiet");
        presenter.cleanup();
    }

    #[test]
    fn inline_media_chunk_large_frames_and_keep_the_fixed_id() {
        let mut presenter = Presenter::new(PresenterConfig::forced(Medium::Direct, false));
        // Pseudo-random pixels so zlib output needs more than one 4096-byte chunk.
        let mut state = 0x4321_8765u32;
        let mut pixels: Vec<u8> = Vec::with_capacity(64 * 72 * 4);
        for _ in 0..64 * 72 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            pixels.extend_from_slice(&[state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]);
        }
        let wire = presenter
            .encode(
                &pixels,
                FrameSize {
                    width: 64,
                    height: 72,
                    cols: 32,
                    rows: 18,
                },
            )
            .expect("encode");
        assert!(wire.windows(3).filter(|w| *w == b"\x1b_G").count() >= 2);
        let text = String::from_utf8_lossy(&wire).into_owned();
        assert!(text.contains(&format!("i={IMAGE_ID}")));
        assert!(
            text.contains("t=d") && text.contains("o=z"),
            "inline zlib header: {text}"
        );
        presenter.cleanup();
    }

    #[test]
    fn tmux_wraps_every_escape_in_passthrough() {
        let mut presenter = Presenter::new(PresenterConfig::forced(Medium::Direct, true));
        let pixels = vec![0u8; 8 * 8 * 4];
        let wire = presenter
            .encode(
                &pixels,
                FrameSize {
                    width: 8,
                    height: 8,
                    cols: 4,
                    rows: 2,
                },
            )
            .expect("encode");
        assert!(wire.starts_with(b"\x1bPtmux;\x1b\x1b_G"));
        assert!(wire.ends_with(b"\x1b\x1b\\\x1b\\"));
    }

    #[test]
    fn refused_medium_steps_to_the_next_candidate() {
        let mut presenter = Presenter::new(PresenterConfig::forced(Medium::Direct, false));
        presenter.mark_established();
        assert!(
            !presenter.next_medium(),
            "no candidate left after a forced medium"
        );
        let mut config = PresenterConfig::local(false);
        config.candidates = vec![Medium::Shm, Medium::TmpFile];
        let mut presenter = Presenter::new(config);
        assert_eq!(presenter.medium(), Medium::Shm);
        assert!(presenter.next_medium());
        assert_eq!(presenter.medium(), Medium::TmpFile);
        assert!(
            presenter.needs_reply(),
            "a new medium needs its own first-frame reply"
        );
        assert!(!presenter.next_medium());
    }
}
