//! Minimal PNG encoder for the screenshot gallery (RGBA8, no interlacing).

use std::io::Write as _;

use flate2::Compression;
use flate2::write::ZlibEncoder;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encodes tight RGBA8 rows as a PNG file.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let row_bytes = width as usize * 4;
    if rgba.len() != row_bytes * height as usize {
        return Err(format!(
            "RGBA buffer is {} bytes, expected {} for {width}x{height}",
            rgba.len(),
            row_bytes * height as usize
        ));
    }
    let mut filtered = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in rgba.chunks_exact(row_bytes) {
        filtered.push(0); // filter type 0 (None)
        filtered.extend_from_slice(row);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder
        .write_all(&filtered)
        .map_err(|err| format!("PNG deflate failed: {err}"))?;
    let idat = encoder
        .finish()
        .map_err(|err| format!("PNG deflate failed: {err}"))?;

    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA, deflate, no filter, no interlace
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{crc32, encode_png};
    use flate2::read::ZlibDecoder;
    use std::io::Read as _;

    fn read_chunk<'a>(bytes: &'a [u8], at: &mut usize) -> (String, &'a [u8]) {
        let len = u32::from_be_bytes(bytes[*at..*at + 4].try_into().unwrap()) as usize;
        let kind = String::from_utf8(bytes[*at + 4..*at + 8].to_vec()).unwrap();
        let data = &bytes[*at + 8..*at + 8 + len];
        let stored = u32::from_be_bytes(bytes[*at + 8 + len..*at + 12 + len].try_into().unwrap());
        assert_eq!(
            stored,
            crc32(&bytes[*at + 4..*at + 8 + len]),
            "CRC mismatch in {kind}"
        );
        *at += 12 + len;
        (kind, data)
    }

    #[test]
    fn png_has_valid_signature_chunks_and_scanlines() {
        let (w, h) = (3u32, 2u32);
        let mut rgba = Vec::new();
        for i in 0..(w * h * 4) {
            rgba.push((i * 7) as u8);
        }
        let png = encode_png(w, h, &rgba).expect("encode");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let mut at = 8usize;
        let (kind, ihdr) = read_chunk(&png, &mut at);
        assert_eq!(kind, "IHDR");
        assert_eq!(&ihdr[..8], &[0, 0, 0, 3, 0, 0, 0, 2]);
        assert_eq!(&ihdr[8..], &[8, 6, 0, 0, 0]);
        let (kind, idat) = read_chunk(&png, &mut at);
        assert_eq!(kind, "IDAT");
        let mut decoder = ZlibDecoder::new(idat);
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw).unwrap();
        assert_eq!(raw.len(), (w as usize * 4 + 1) * h as usize);
        for row in 0..h as usize {
            let start = row * (w as usize * 4 + 1);
            assert_eq!(raw[start], 0, "filter byte");
            assert_eq!(
                &raw[start + 1..start + 1 + w as usize * 4],
                &rgba[row * w as usize * 4..(row + 1) * w as usize * 4]
            );
        }
        let (kind, data) = read_chunk(&png, &mut at);
        assert_eq!(kind, "IEND");
        assert!(data.is_empty());
        assert_eq!(at, png.len());
    }

    #[test]
    fn wrong_buffer_size_is_an_error_not_a_panic() {
        assert!(encode_png(2, 2, &[0u8; 4]).is_err());
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
