//! Kitty graphics protocol framing and reply parsing for the 3D view.
//!
//! Pure encoding and parsing only: nothing here touches the terminal, the
//! filesystem or the GPU, so the framing is unit-tested headlessly.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::Write as _;

/// Fixed image id used for every 3D view frame.
pub const IMAGE_ID: u32 = 1;
/// Image id of the capability query; never displayed or stored.
pub const GRAPHICS_QUERY_ID: u32 = 31;
/// Kitty caps one base64 payload chunk at 4096 bytes.
pub const MAX_CHUNK: usize = 4096;
/// zlib level for the inline fallback: level 1 is the fast end (Spike 1).
pub const INLINE_ZLIB_LEVEL: u32 = 1;
/// DEC 2026 synchronized output: begin and end markers.
pub const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
pub const SYNC_END: &[u8] = b"\x1b[?2026l";
/// Removes every stored image and placement from the terminal.
pub const DELETE_ALL_IMAGES: &[u8] = b"\x1b_Ga=d,d=A\x1b\\";
/// Shows the cursor again after the 3D view hid it.
pub const SHOW_CURSOR: &[u8] = b"\x1b[?25h";
/// Kitty keyboard protocol query; the reply is `CSI ? <flags> u`.
pub const KEYBOARD_QUERY: &[u8] = b"\x1b[?u";

/// One `<ESC>_G ... <ESC>\` reply from the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub id: Option<u32>,
    pub message: String,
}

impl Reply {
    /// True for a Kitty `OK` acknowledgement.
    pub fn is_ok(&self) -> bool {
        self.message.starts_with("OK")
    }
}

/// Where the terminal reads the raw RGBA frame from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    /// POSIX shared memory: `t=s`, payload is the base64 object name.
    Shm,
    /// Temporary file: `t=t`, payload is the base64 file path.
    TmpFile,
    /// Direct inline transmission: `t=d`, payload is the base64 zlib bytes.
    Direct,
}

impl Medium {
    pub fn code(self) -> char {
        match self {
            Medium::Shm => 's',
            Medium::TmpFile => 't',
            Medium::Direct => 'd',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Medium::Shm => "shared memory",
            Medium::TmpFile => "temporary file",
            Medium::Direct => "inline zlib",
        }
    }
}

/// Base64 of `data`.
pub fn b64(data: &[u8]) -> String {
    BASE64.encode(data)
}

/// zlib-compresses `pixels` at `level` (1..=9).
pub fn zlib_compress(pixels: &[u8], level: u32) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(
        Vec::with_capacity(pixels.len() / 8 + 64),
        Compression::new(level.clamp(1, 9)),
    );
    // Writing into an in-memory Vec only fails on an invalid compression level.
    encoder
        .write_all(pixels)
        .expect("zlib level is clamped to 1..=9, so compression cannot fail");
    encoder
        .finish()
        .expect("zlib level is clamped to 1..=9, so compression cannot fail")
}

/// Pixel size and cell rectangle of one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
}

/// Frame header shared by every transport. `c`/`r` scale the image into a
/// fixed terminal cell rectangle; `C=1` keeps the cursor at the placement cell.
fn frame_params(id: u32, size: FrameSize, medium: Medium, quiet: bool) -> String {
    let FrameSize {
        width,
        height,
        cols,
        rows,
    } = size;
    let mut params = format!(
        "a=T,f=32,s={width},v={height},t={},i={id},C=1,c={cols},r={rows}",
        medium.code()
    );
    if quiet {
        params.push_str(",q=2");
    }
    params
}

/// `a=T` full-frame transmit and display for a medium whose payload is a
/// base64-encoded path or shared-memory name.
pub fn encode_local_frame(
    id: u32,
    size: FrameSize,
    medium: Medium,
    name: &str,
    quiet: bool,
) -> Vec<u8> {
    let params = frame_params(id, size, medium, quiet);
    format!("\x1b_G{params};{}\x1b\\", b64(name.as_bytes())).into_bytes()
}

/// `a=T` full-frame inline zlib transmission, base64 chunks of at most
/// `MAX_CHUNK` bytes. Returns the escape bytes and the compressed size.
pub fn encode_inline_frame(
    id: u32,
    size: FrameSize,
    pixels: &[u8],
    quiet: bool,
) -> (Vec<u8>, usize) {
    let compressed = zlib_compress(pixels, INLINE_ZLIB_LEVEL);
    let payload = b64(&compressed);
    let mut params = frame_params(id, size, Medium::Direct, quiet);
    params.push_str(",o=z");
    let mut out = Vec::with_capacity(payload.len() + payload.len() / MAX_CHUNK * 16 + 128);
    push_chunks(&mut out, &params, &payload);
    (out, compressed.len())
}

/// Splits a base64 payload into Kitty chunks: the first carries the full
/// parameters, later chunks carry only `m`.
fn push_chunks(out: &mut Vec<u8>, first_params: &str, payload: &str) {
    let bytes = payload.as_bytes();
    let total = bytes.len();
    let mut offset = 0usize;
    let mut first = true;
    loop {
        let end = (offset + MAX_CHUNK).min(total);
        let more = end < total;
        let m = u8::from(more);
        out.extend_from_slice(b"\x1b_G");
        if first {
            out.extend_from_slice(first_params.as_bytes());
            let _ = write!(out, ",m={m};");
        } else {
            let _ = write!(out, "m={m};");
        }
        out.extend_from_slice(&bytes[offset..end]);
        out.extend_from_slice(b"\x1b\\");
        first = false;
        offset = end;
        if offset >= total {
            break;
        }
    }
}

/// A cheap graphics query used to probe support before any frame is shown:
/// `a=q` is never stored or displayed. The terminal answers `OK` when it
/// accepts Kitty graphics and an error message otherwise.
pub fn encode_graphics_query(id: u32) -> Vec<u8> {
    let payload = b64(&[0u8; 16]);
    format!("\x1b_Ga=q,i={id},s=2,v=2,f=32,t=d;{payload}\x1b\\").into_bytes()
}

/// Wraps `bytes` in tmux's DCS passthrough envelope, doubling inner escapes.
/// tmux unwraps it when `allow-passthrough on` is set (best effort).
pub fn tmux_passthrough(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 8 + 16);
    out.extend_from_slice(b"\x1bPtmux;");
    for &byte in bytes {
        if byte == 0x1b {
            out.push(0x1b);
        }
        out.push(byte);
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

/// Pulls complete `<ESC>_G ... <ESC>\` replies out of `buffer`.
pub fn parse_replies(buffer: &mut Vec<u8>) -> Vec<Reply> {
    let mut out = Vec::new();
    loop {
        let Some(start) = find_apc_start(buffer) else {
            // Keep a trailing ESC that may start the next reply.
            if buffer.len() > 2 {
                let keep_from = buffer.len() - 2;
                if buffer[keep_from..].contains(&0x1b) {
                    buffer.drain(..keep_from);
                } else {
                    buffer.clear();
                }
            }
            break;
        };
        let Some((end, term_len)) = find_apc_end(buffer, start + 3) else {
            if start > 0 {
                buffer.drain(..start);
            }
            break;
        };
        let text = String::from_utf8_lossy(&buffer[start + 3..end]).into_owned();
        let (keys, message) = match text.split_once(';') {
            Some((keys, message)) => (keys, message.to_string()),
            None => (text.as_str(), String::new()),
        };
        let mut id = None;
        for pair in keys.split(',') {
            if let Some(value) = pair.strip_prefix("i=") {
                id = value.parse::<u32>().ok();
            }
        }
        out.push(Reply { id, message });
        buffer.drain(..end + term_len);
    }
    out
}

fn find_apc_start(buffer: &[u8]) -> Option<usize> {
    buffer.windows(3).position(|window| window == b"\x1b_G")
}

fn find_apc_end(buffer: &[u8], from: usize) -> Option<(usize, usize)> {
    buffer[from..]
        .iter()
        .enumerate()
        .find_map(|(offset, &byte)| {
            let index = from + offset;
            if byte == 0x07 {
                Some((index, 1))
            } else if byte == 0x1b && buffer.get(index + 1) == Some(&b'\\') {
                Some((index, 2))
            } else {
                None
            }
        })
}

/// True when `buffer` holds a Kitty keyboard protocol flags reply
/// (`CSI ? <digits> u`).
pub fn has_keyboard_flags_reply(buffer: &[u8]) -> bool {
    let mut index = 0usize;
    while let Some(offset) = buffer[index..].windows(3).position(|w| w == b"\x1b[?") {
        let start = index + offset + 3;
        let mut end = start;
        while end < buffer.len() && buffer[end].is_ascii_digit() {
            end += 1;
        }
        if end > start && buffer.get(end) == Some(&b'u') {
            return true;
        }
        index = start;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        FrameSize, IMAGE_ID, MAX_CHUNK, Medium, Reply, encode_graphics_query, encode_inline_frame,
        encode_local_frame, has_keyboard_flags_reply, parse_replies, tmux_passthrough,
    };

    fn size(width: u32, height: u32, cols: u32, rows: u32) -> FrameSize {
        FrameSize {
            width,
            height,
            cols,
            rows,
        }
    }

    #[test]
    fn shared_memory_frame_uses_fixed_id_cell_rect_and_shm_medium() {
        let wire = encode_local_frame(
            IMAGE_ID,
            size(960, 540, 81, 22),
            Medium::Shm,
            "/130r123",
            false,
        );
        let text = String::from_utf8_lossy(&wire).into_owned();
        assert!(text.starts_with("\x1b_Ga=T,f=32,s=960,v=540,t=s,i=1,C=1,c=81,r=22;"));
        assert!(text.ends_with("\x1b\\"));
        assert!(text.contains(&super::b64(b"/130r123")));
    }

    #[test]
    fn quiet_steady_state_frames_suppress_replies() {
        let wire = encode_local_frame(
            IMAGE_ID,
            size(960, 540, 81, 22),
            Medium::TmpFile,
            "/tmp/f",
            true,
        );
        let text = String::from_utf8_lossy(&wire).into_owned();
        assert!(text.contains(",q=2;"), "missing quiet flag in {text}");
        assert!(text.contains("t=t"));
    }

    #[test]
    fn inline_zlib_chunks_respect_kitty_limits() {
        // Every eighth pixel is pseudo-random and the rest repeat: zlib still
        // saves space, but the payload needs more than one 4096-byte chunk.
        let mut pixels = Vec::with_capacity(128 * 128 * 4);
        let mut state = 0x1234_5678u32;
        for i in 0..128 * 128 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if i % 8 == 0 {
                pixels.extend_from_slice(&[
                    state as u8,
                    (state >> 8) as u8,
                    (state >> 16) as u8,
                    255,
                ]);
            } else {
                pixels.extend_from_slice(&[40, 80, 120, 255]);
            }
        }
        let (wire, compressed) =
            encode_inline_frame(IMAGE_ID, size(128, 128, 20, 11), &pixels, false);
        assert!(
            compressed < pixels.len(),
            "compressed {compressed} vs raw {}",
            pixels.len()
        );
        let mut offset = 0usize;
        let mut chunks = 0usize;
        while offset < wire.len() {
            assert_eq!(&wire[offset..offset + 3], b"\x1b_G");
            let end = wire[offset..]
                .windows(2)
                .position(|w| w == b"\x1b\\")
                .expect("every escape sequence is terminated")
                + offset;
            let body = &wire[offset + 3..end];
            let semi = body
                .iter()
                .position(|&b| b == b';')
                .expect("every chunk has a payload separator");
            let header = String::from_utf8_lossy(&body[..semi]).into_owned();
            if chunks == 0 {
                for key in ["a=T", "f=32", "t=d", "o=z", "i=1", "C=1", "c=20", "r=11"] {
                    assert!(header.contains(key), "missing {key} in {header}");
                }
            }
            let data = &body[semi + 1..];
            assert!(data.len() <= MAX_CHUNK, "chunk too large: {}", data.len());
            assert_eq!(
                data.len() % 4,
                0,
                "base64 chunk length must be a multiple of 4"
            );
            let more = header.contains("m=1");
            assert_eq!(more, end + 2 < wire.len(), "continuation flag mismatch");
            chunks += 1;
            offset = end + 2;
        }
        assert!(
            chunks > 1,
            "patterned 128x128 frame should need several chunks"
        );
    }

    #[test]
    fn replies_parse_across_arbitrary_splits() {
        let input = b"junk\x1b_Gi=31;OK\x1b\\\x1b_Gi=1;ENOENT: no such file\x1b\\tail";
        let mut buffer = Vec::new();
        let mut replies = Vec::new();
        for &byte in input {
            buffer.push(byte);
            replies.extend(parse_replies(&mut buffer));
        }
        assert_eq!(
            replies,
            vec![
                Reply {
                    id: Some(31),
                    message: "OK".into(),
                },
                Reply {
                    id: Some(1),
                    message: "ENOENT: no such file".into(),
                },
            ]
        );
        assert!(replies[0].is_ok());
        assert!(!replies[1].is_ok());
    }

    #[test]
    fn graphics_query_is_a_quiet_non_displaying_round_trip() {
        let text = String::from_utf8_lossy(&encode_graphics_query(31)).into_owned();
        assert!(text.starts_with("\x1b_Ga=q,i=31,"));
        assert!(text.contains("f=32,t=d;"));
        assert!(text.ends_with("\x1b\\"));
    }

    #[test]
    fn sync_and_delete_markers_use_the_agreed_sequences() {
        assert_eq!(super::SYNC_BEGIN, b"\x1b[?2026h");
        assert_eq!(super::SYNC_END, b"\x1b[?2026l");
        assert_eq!(super::DELETE_ALL_IMAGES, b"\x1b_Ga=d,d=A\x1b\\");
    }

    #[test]
    fn tmux_passthrough_wraps_and_doubles_escapes() {
        let wrapped = tmux_passthrough(b"\x1b_Ga=d\x1b\\");
        assert_eq!(wrapped, b"\x1bPtmux;\x1b\x1b_Ga=d\x1b\x1b\\\x1b\\");
    }

    #[test]
    fn keyboard_flags_reply_is_recognised_only_with_digits_and_u() {
        assert!(has_keyboard_flags_reply(b"junk\x1b[?1u"));
        assert!(has_keyboard_flags_reply(b"\x1b[?31u"));
        assert!(!has_keyboard_flags_reply(b"\x1b[?u"));
        assert!(!has_keyboard_flags_reply(b"\x1b[?1A"));
    }
}
