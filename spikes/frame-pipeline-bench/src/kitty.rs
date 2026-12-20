//! THROWAWAY SPIKE (ticket 02, Spike 1): Kitty graphics protocol framing and
//! reply parsing, just enough for the benchmark transports.
//!
//! Delete with the rest of `spikes/frame-pipeline-bench` once the production
//! presenter exists.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::Write;

/// Fixed image id used for every benchmark frame.
pub const IMAGE_ID: u32 = 1;
/// Kitty caps each base64 payload chunk at 4096 bytes.
pub const MAX_CHUNK: usize = 4096;
/// Byte that introduces an APC escape sequence.
const ESC: u8 = 0x1b;
const APC_INTRODUCER: &[u8] = b"\x1b_G";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub id: Option<u32>,
    pub message: String,
}

pub fn b64(data: &[u8]) -> String {
    BASE64.encode(data)
}

pub fn zlib_compress(pixels: &[u8], level: u32) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(
        Vec::with_capacity(pixels.len() / 4 + 64),
        Compression::new(level),
    );
    // Writing into an in-memory Vec only fails on an invalid compression level,
    // which `level` cannot be because it comes from a clamped CLI range.
    encoder
        .write_all(pixels)
        .expect("zlib level is clamped to 1..=9, so compression cannot fail");
    encoder
        .finish()
        .expect("zlib level is clamped to 1..=9, so compression cannot fail")
}

fn push_chunked(out: &mut Vec<u8>, first_params: &str, continuation_prefix: &str, payload: &str) {
    let bytes = payload.as_bytes();
    let total = bytes.len();
    let mut offset = 0usize;
    let mut first = true;
    loop {
        let end = (offset + MAX_CHUNK).min(total);
        let more = end < total;
        let m = if more { 1 } else { 0 };
        out.extend_from_slice(b"\x1b_G");
        if first {
            out.extend_from_slice(first_params.as_bytes());
            out.extend_from_slice(format!(",m={m};").as_bytes());
        } else {
            out.extend_from_slice(continuation_prefix.as_bytes());
            out.extend_from_slice(format!("m={m};").as_bytes());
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

/// `a=T` full-frame transmit + display, raw RGBA through a file, shm object or
/// any medium whose payload is a base64-encoded path/name.
pub fn encode_full_local(id: u32, width: u32, height: u32, medium: char, name: &str) -> Vec<u8> {
    let payload = b64(name.as_bytes());
    format!("\x1b_Ga=T,f=32,s={width},v={height},t={medium},i={id},C=1;{payload}\x1b\\")
        .into_bytes()
}

/// `a=T` full-frame inline zlib (base64 chunked at 4096 bytes).
/// Returns (wire bytes, compressed payload bytes before base64).
pub fn encode_full_inline_zlib(
    id: u32,
    width: u32,
    height: u32,
    pixels: &[u8],
    level: u32,
) -> (Vec<u8>, usize) {
    let compressed = zlib_compress(pixels, level);
    let payload = b64(&compressed);
    let params = format!("a=T,f=32,s={width},v={height},o=z,t=d,i={id},C=1");
    let mut out = Vec::with_capacity(payload.len() + payload.len() / MAX_CHUNK * 16 + 256);
    push_chunked(&mut out, &params, "", &payload);
    (out, compressed.len())
}

/// In-place root-frame edit: `a=f,i=<id>,r=1,x,y,s,v,X=1` with zlib rect data.
/// Used both for dirty-rect patches and for full-frame animation edits.
/// Returns wire bytes and compressed bytes.
pub fn encode_patch_zlib_rect(
    id: u32,
    rect: [u32; 4],
    rect_pixels: &[u8],
    level: u32,
) -> (Vec<u8>, usize) {
    let [x, y, w, h] = rect;
    let compressed = zlib_compress(rect_pixels, level);
    let payload = b64(&compressed);
    let params = format!("a=f,i={id},r=1,x={x},y={y},s={w},v={h},X=1,f=32,o=z,t=d");
    let mut out = Vec::with_capacity(payload.len() + payload.len() / MAX_CHUNK * 16 + 256);
    push_chunked(&mut out, &params, "a=f,", &payload);
    (out, compressed.len())
}

/// `a=q` query used as a FIFO barrier: when its reply arrives, the terminal has
/// finished every earlier graphics command. It is not stored or displayed.
pub fn encode_drain_query(id: u32) -> Vec<u8> {
    let payload = b64(&[0u8; 16]);
    format!("\x1b_Ga=q,i={id},s=2,v=2,f=32,t=d;{payload}\x1b\\").into_bytes()
}

pub fn encode_delete_image(id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=I,i={id}\x1b\\").into_bytes()
}

/// Pulls complete `<ESC>_G ... <ESC>\` replies out of `buffer`.
pub fn parse_replies(buffer: &mut Vec<u8>) -> Vec<Reply> {
    let mut out = Vec::new();
    loop {
        let Some(start) = find_apc_start(buffer) else {
            // Keep at most a trailing ESC that may begin the next reply.
            if buffer.len() > 2 {
                let keep_from = buffer.len() - 2;
                if buffer[keep_from..].contains(&ESC) {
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
        let body = &buffer[start + 3..end];
        let text = String::from_utf8_lossy(body).into_owned();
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
    buffer
        .windows(APC_INTRODUCER.len())
        .position(|window| window == APC_INTRODUCER)
}

fn find_apc_end(buffer: &[u8], from: usize) -> Option<(usize, usize)> {
    buffer[from..]
        .iter()
        .enumerate()
        .find_map(|(offset, &byte)| {
            let index = from + offset;
            if byte == 0x07 {
                Some((index, 1))
            } else if byte == ESC && buffer.get(index + 1) == Some(&b'\\') {
                Some((index, 2))
            } else {
                None
            }
        })
}

#[cfg(test)]
mod tests {
    use super::{
        IMAGE_ID, MAX_CHUNK, Reply, encode_drain_query, encode_full_inline_zlib,
        encode_patch_zlib_rect, parse_replies,
    };

    #[test]
    fn inline_zlib_chunks_respect_kitty_limits() {
        let mut state = 0x1234_5678u32;
        let mut pixels = Vec::with_capacity(256 * 256 * 4);
        for y in 0..256u32 {
            for x in 0..256u32 {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let base = ((x + y) as u8).wrapping_add((state >> 24) as u8 & 0x0f);
                pixels.extend_from_slice(&[base, base / 2, base / 3, 255]);
            }
        }
        let (wire, compressed) = encode_full_inline_zlib(IMAGE_ID, 256, 256, &pixels, 1);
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
            let data = &body[semi + 1..];
            assert!(data.len() <= MAX_CHUNK, "chunk too large: {}", data.len());
            assert_eq!(
                data.len() % 4,
                0,
                "base64 chunk length must be a multiple of 4"
            );
            chunks += 1;
            offset = end + 2;
        }
        assert!(
            chunks > 4,
            "256x256 patterned RGBA should need many chunks at L1"
        );
    }

    #[test]
    fn replies_parse_across_arbitrary_splits() {
        let input = b"junk\x1b_Gi=1;OK\x1b\\\x1b_Gi=1001;ENOENT: no such file\x1b\\tail";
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
                    id: Some(1),
                    message: "OK".into(),
                },
                Reply {
                    id: Some(1001),
                    message: "ENOENT: no such file".into(),
                },
            ]
        );
    }

    #[test]
    fn patch_header_targets_the_root_frame_in_place() {
        let pixels = vec![0u8; 32 * 16 * 4];
        let (wire, _) = encode_patch_zlib_rect(IMAGE_ID, [32, 16, 32, 16], &pixels, 1);
        let header_end = wire
            .iter()
            .position(|&b| b == b';')
            .expect("patch escape has a payload separator");
        let head = String::from_utf8_lossy(&wire[..header_end]).into_owned();
        for key in [
            "a=f", "i=1", "r=1", "x=32", "y=16", "s=32", "v=16", "X=1", "o=z", "t=d",
        ] {
            assert!(head.contains(key), "missing {key} in {head}");
        }
    }

    #[test]
    fn drain_query_is_a_quiet_2x2_query_with_unique_id() {
        let wire = encode_drain_query(1001);
        let text = String::from_utf8_lossy(&wire).into_owned();
        assert!(text.starts_with("\x1b_Ga=q,i=1001,s=2,v=2,f=32,t=d;"));
        assert!(text.ends_with("\x1b\\"));
    }
}
