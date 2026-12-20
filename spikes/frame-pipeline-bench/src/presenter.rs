//! THROWAWAY SPIKE (ticket 02, Spike 1): frame handoff media for the benchmark.
//! Temp files, POSIX shared memory and inline zlib payloads, plus the dirty-rect
//! patch path for `a=f,r=1` animation edits.
//!
//! Delete with the rest of `spikes/frame-pipeline-bench`.

use std::ffi::CString;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;

use crate::kitty;
use crate::render;

/// Dirty-rect comparison tile edge, in pixels. 32 px (128 RGBA bytes per row)
/// keeps a single changed digit from marking a whole 1080p frame dirty while
/// keeping the per-frame diff scan short. Benchmark choice, not a game value.
pub const PATCH_TILE_PX: u32 = 32;
/// Above this fraction of dirty tiles, a single full-frame `a=f,r=1` edit is
/// sent instead of many patch rectangles. Chosen from the kitty-motion and
/// terminal-browser notes in the 2026-12 graphics research: patches pay off
/// only for small changes, while a moving 3D view dirties most of the frame.
pub const PATCH_COVERAGE_THRESHOLD: f64 = 0.25;
/// zlib level used for inline-zlib and animation patches. Level 1 is the fast
/// end of the range; the research notes put level 6 at roughly twice the cost.
pub const DEFAULT_ZLIB_LEVEL: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    TmpFile,
    Shm,
    InlineZlib,
    AnimPatch,
}

impl Transport {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tmpfile" => Some(Self::TmpFile),
            "shm" => Some(Self::Shm),
            "inline-zlib" => Some(Self::InlineZlib),
            "anim-patch" => Some(Self::AnimPatch),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TmpFile => "tmpfile",
            Self::Shm => "shm",
            Self::InlineZlib => "inline-zlib",
            Self::AnimPatch => "anim-patch",
        }
    }
}

#[derive(Debug, Clone)]
pub struct EncodedFrame {
    /// Bytes to write to the terminal, including escape sequences.
    pub wire: Vec<u8>,
    /// Bytes handed to the medium before base64: raw RGBA for tmpfile/shm,
    /// zlib bytes for inline-zlib, sum of zlib patch bytes for anim-patch.
    pub payload_bytes: u64,
    /// Fraction of 32 px tiles that changed since the previous frame.
    pub dirty_fraction: f64,
    pub patch_rects: u32,
    pub full_frame_edit: bool,
}

pub struct Presenter {
    transport: Transport,
    width: u32,
    height: u32,
    zlib_level: u32,
    seq: u64,
    temp_dir: PathBuf,
    shm_prefix: String,
    shm_names: Vec<String>,
    prev_pixels: Option<Vec<u8>>,
}

impl Presenter {
    pub fn new(transport: Transport, width: u32, height: u32, zlib_level: u32) -> Self {
        let pid = std::process::id();
        // Kitty only deletes a temp file when its full path contains this
        // string and it sits in a known temp directory.
        let temp_dir =
            std::env::temp_dir().join(format!("130r-spike1-tty-graphics-protocol-{pid}"));
        // POSIX shm names start with a slash and macOS caps them at 31 bytes.
        let shm_prefix = format!("/130rb{:06}", pid % 1_000_000);
        Self {
            transport,
            width,
            height,
            zlib_level,
            seq: 0,
            temp_dir,
            shm_prefix,
            shm_names: Vec::new(),
            prev_pixels: None,
        }
    }

    pub fn encode(&mut self, pixels: &[u8]) -> io::Result<EncodedFrame> {
        self.seq += 1;
        let seq = self.seq;
        let raw = pixels.len() as u64;
        let (wire, payload_bytes, dirty_fraction, patch_rects, full_frame_edit) = match self
            .transport
        {
            Transport::TmpFile => {
                if !self.temp_dir.exists() {
                    std::fs::create_dir_all(&self.temp_dir)?;
                }
                let path = self.temp_dir.join(format!("frame-{seq:08}.rgba"));
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                file.write_all(pixels)?;
                drop(file);
                let name = path.to_string_lossy().into_owned();
                let wire =
                    kitty::encode_full_local(kitty::IMAGE_ID, self.width, self.height, 't', &name);
                (wire, raw, 0.0, 0, false)
            }
            Transport::Shm => {
                let name = format!("{}{seq:06}", self.shm_prefix);
                write_shm(&name, pixels)?;
                self.shm_names.push(name.clone());
                let wire =
                    kitty::encode_full_local(kitty::IMAGE_ID, self.width, self.height, 's', &name);
                (wire, raw, 0.0, 0, false)
            }
            Transport::InlineZlib => {
                let (wire, compressed) = kitty::encode_full_inline_zlib(
                    kitty::IMAGE_ID,
                    self.width,
                    self.height,
                    pixels,
                    self.zlib_level,
                );
                (wire, compressed as u64, 0.0, 0, false)
            }
            Transport::AnimPatch => {
                if let Some(prev) = self.prev_pixels.as_mut() {
                    let (rects, coverage) =
                        render::dirty_rects(pixels, prev, self.width, self.height, PATCH_TILE_PX);
                    if rects.is_empty() {
                        (Vec::new(), 0, coverage, 0, false)
                    } else if coverage > PATCH_COVERAGE_THRESHOLD {
                        let full = [0u32, 0, self.width, self.height];
                        let (wire, compressed) = kitty::encode_patch_zlib_rect(
                            kitty::IMAGE_ID,
                            full,
                            pixels,
                            self.zlib_level,
                        );
                        (wire, compressed as u64, coverage, 1, true)
                    } else {
                        let mut scratch = Vec::new();
                        let mut wire = Vec::new();
                        let mut payload = 0u64;
                        for rect in &rects {
                            extract_rect(pixels, self.width, *rect, &mut scratch);
                            let (part, compressed) = kitty::encode_patch_zlib_rect(
                                kitty::IMAGE_ID,
                                *rect,
                                &scratch,
                                self.zlib_level,
                            );
                            wire.extend_from_slice(&part);
                            payload += compressed as u64;
                        }
                        (wire, payload, coverage, rects.len() as u32, false)
                    }
                } else {
                    let (wire, compressed) = kitty::encode_full_inline_zlib(
                        kitty::IMAGE_ID,
                        self.width,
                        self.height,
                        pixels,
                        self.zlib_level,
                    );
                    self.prev_pixels = Some(pixels.to_vec());
                    (wire, compressed as u64, 0.0, 0, false)
                }
            }
        };
        Ok(EncodedFrame {
            wire,
            payload_bytes,
            dirty_fraction,
            patch_rects,
            full_frame_edit,
        })
    }

    /// Removes any temp files or shm names the terminal did not consume.
    pub fn cleanup(&mut self) {
        let _ = std::fs::remove_dir_all(&self.temp_dir);
        for name in self.shm_names.drain(..) {
            if let Ok(cname) = CString::new(name) {
                // SAFETY: `cname` is a valid NUL-terminated name for the lifetime
                // of the call; shm_unlink only reads it.
                unsafe {
                    libc::shm_unlink(cname.as_ptr());
                }
            }
        }
    }
}

fn extract_rect(pixels: &[u8], width: u32, rect: [u32; 4], out: &mut Vec<u8>) {
    let [x, y, w, h] = rect;
    let stride = width as usize * 4;
    let row = w as usize * 4;
    out.clear();
    out.reserve(row * h as usize);
    for yy in y..y + h {
        let start = yy as usize * stride + x as usize * 4;
        out.extend_from_slice(&pixels[start..start + row]);
    }
}

/// Creates a fresh POSIX shared-memory object, fills it with `data`, and
/// leaves it unlinked-by-terminal. Returns an `io::Error` on any OS failure.
fn write_shm(name: &str, data: &[u8]) -> io::Result<()> {
    let cname = CString::new(name).map_err(|_| io::Error::other("shm name contains NUL"))?;
    // SAFETY: every libc call below uses a valid NUL-terminated name, a valid
    // fd from shm_open, and a buffer length matching the mapping we created.
    // The object is unlinked on every error path and the terminal unlinks it
    // after reading on success (POSIX shm contract).
    unsafe {
        let fd = libc::shm_open(
            cname.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            0o600,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let len = libc::off_t::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large for shm"))?;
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

#[cfg(test)]
mod tests {
    use super::extract_rect;

    #[test]
    fn extract_rect_packs_rows_tightly() {
        let (w, h) = (4u32, 4u32);
        let pixels: Vec<u8> = (0..(w * h * 4)).map(|i| i as u8).collect();
        let mut out = Vec::new();
        extract_rect(&pixels, w, [1, 2, 2, 2], &mut out);
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(
            &out[0..4],
            &pixels[((2 * w + 1) * 4) as usize..((2 * w + 1) * 4 + 4) as usize]
        );
        assert_eq!(
            &out[4..8],
            &pixels[((2 * w + 2) * 4) as usize..((2 * w + 2) * 4 + 4) as usize]
        );
        assert_eq!(
            &out[8..12],
            &pixels[((3 * w + 1) * 4) as usize..((3 * w + 1) * 4 + 4) as usize]
        );
    }
}
