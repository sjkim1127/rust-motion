//! Web font container decoding (WOFF 1.0 and WOFF 2.0) to SFNT bytes.
//!
//! Native text rendering consumes SFNT (TrueType/OpenType) bytes through
//! `ab_glyph` and `rustybuzz`. WOFF 1.0 files are unwrapped here with `flate2`
//! (zlib tables rebuilt into an SFNT table directory); WOFF 2.0 files use the
//! pure-Rust `woff2-patched` decoder. That decoder neither bounds its output nor
//! returns an error for every malformed file, so [`check_woff2`] validates the
//! table directory and the size of the compressed stream first. A small
//! compressed file therefore cannot expand past [`MAX_FONT_BYTES`], the same
//! safety limit as a raw font.

use super::{FontDataError, MAX_FONT_BYTES};
use std::collections::HashSet;
use std::io::{Cursor, Read, Write};

const WOFF1_SIGNATURE: &[u8; 4] = b"wOFF";
const WOFF2_SIGNATURE: &[u8; 4] = b"wOF2";

/// Unpacks a WOFF or WOFF2 file to the TrueType or OpenType font inside it, and returns other
/// files unchanged. Files and fonts over 128 MiB are errors.
pub fn unpack_web_font(
    bytes: Vec<u8>,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    Ok(decode_webfont(bytes)?)
}

pub(super) fn decode_webfont(bytes: Vec<u8>) -> Result<Vec<u8>, FontDataError> {
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err(FontDataError::TooLarge {
            actual: bytes.len() as u64,
            limit: MAX_FONT_BYTES,
        });
    }
    if bytes.starts_with(WOFF1_SIGNATURE) {
        decode_woff1(&bytes)
    } else if bytes.starts_with(WOFF2_SIGNATURE) {
        decode_woff2(&bytes)
    } else {
        Ok(bytes)
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn align4(value: usize) -> Option<usize> {
    value.checked_add(3).map(|v| v & !3)
}

struct Woff1Table {
    tag: [u8; 4],
    offset: usize,
    comp_length: usize,
    orig_length: usize,
    checksum: u32,
}

fn decode_woff1(bytes: &[u8]) -> Result<Vec<u8>, FontDataError> {
    if bytes.len() < 44 {
        return Err(FontDataError::WebFont("WOFF header is truncated".into()));
    }
    let flavor = read_u32(bytes, 4).ok_or_else(|| truncated("WOFF flavor"))?;
    let declared_length = read_u32(bytes, 8).ok_or_else(|| truncated("WOFF length"))? as usize;
    if declared_length > bytes.len() {
        return Err(FontDataError::WebFont(format!(
            "WOFF length {declared_length} exceeds the file size {}",
            bytes.len()
        )));
    }
    if flavor == u32::from_be_bytes(*b"ttcf") {
        return Err(FontDataError::WebFont(
            "WOFF collections (TTC) are not supported".into(),
        ));
    }
    let num_tables = read_u16(bytes, 12).ok_or_else(|| truncated("WOFF table count"))? as usize;
    if num_tables == 0 {
        return Err(FontDataError::WebFont("WOFF has no tables".into()));
    }
    let declared_sfnt_size = read_u32(bytes, 16).ok_or_else(|| truncated("WOFF sfnt size"))? as u64;
    if declared_sfnt_size > MAX_FONT_BYTES {
        return Err(FontDataError::TooLarge {
            actual: declared_sfnt_size,
            limit: MAX_FONT_BYTES,
        });
    }

    let directory_end =
        44usize
            .checked_add(num_tables.checked_mul(20).ok_or_else(|| {
                FontDataError::WebFont("WOFF table directory is too large".into())
            })?)
            .ok_or_else(|| FontDataError::WebFont("WOFF table directory overflows".into()))?;
    if directory_end > bytes.len() {
        return Err(FontDataError::WebFont(
            "WOFF table directory is truncated".into(),
        ));
    }

    let mut tables = Vec::with_capacity(num_tables);
    for index in 0..num_tables {
        let entry = 44 + index * 20;
        let tag_slice = bytes
            .get(entry..entry + 4)
            .ok_or_else(|| truncated("WOFF table tag"))?;
        let tag = [tag_slice[0], tag_slice[1], tag_slice[2], tag_slice[3]];
        let offset =
            read_u32(bytes, entry + 4).ok_or_else(|| truncated("WOFF table offset"))? as usize;
        let comp_length = read_u32(bytes, entry + 8)
            .ok_or_else(|| truncated("WOFF table compressed length"))?
            as usize;
        let orig_length = read_u32(bytes, entry + 12)
            .ok_or_else(|| truncated("WOFF table original length"))?
            as usize;
        let checksum = read_u32(bytes, entry + 16).ok_or_else(|| truncated("WOFF checksum"))?;
        if orig_length as u64 > MAX_FONT_BYTES {
            return Err(FontDataError::TooLarge {
                actual: orig_length as u64,
                limit: MAX_FONT_BYTES,
            });
        }
        if comp_length > orig_length {
            return Err(FontDataError::WebFont(format!(
                "WOFF table {:?} has compressed length {comp_length} larger than original {orig_length}",
                String::from_utf8_lossy(&tag)
            )));
        }
        let end = offset
            .checked_add(comp_length)
            .ok_or_else(|| FontDataError::WebFont("WOFF table range overflows".into()))?;
        if end > bytes.len() {
            return Err(FontDataError::WebFont(format!(
                "WOFF table {:?} data is out of bounds",
                String::from_utf8_lossy(&tag)
            )));
        }
        tables.push(Woff1Table {
            tag,
            offset,
            comp_length,
            orig_length,
            checksum,
        });
    }
    tables.sort_by_key(|table| table.tag);

    let header_len = 12usize
        .checked_add(num_tables.checked_mul(16).ok_or_else(|| {
            FontDataError::WebFont("WOFF SFNT table directory is too large".into())
        })?)
        .ok_or_else(|| FontDataError::WebFont("WOFF SFNT table directory overflows".into()))?;
    let mut sfnt_size = header_len;
    let mut table_offsets = Vec::with_capacity(num_tables);
    for table in &tables {
        let aligned = align4(sfnt_size)
            .ok_or_else(|| FontDataError::WebFont("WOFF output size overflows".into()))?;
        table_offsets.push(aligned);
        sfnt_size = aligned
            .checked_add(table.orig_length)
            .ok_or_else(|| FontDataError::WebFont("WOFF output size overflows".into()))?;
        if sfnt_size as u64 > MAX_FONT_BYTES {
            return Err(FontDataError::TooLarge {
                actual: sfnt_size as u64,
                limit: MAX_FONT_BYTES,
            });
        }
    }

    let mut sfnt = Vec::with_capacity(sfnt_size);
    sfnt.extend_from_slice(&flavor.to_be_bytes());
    sfnt.extend_from_slice(&(num_tables as u16).to_be_bytes());
    let mut max_power = 0usize;
    while (1usize << (max_power + 1)) <= num_tables {
        max_power += 1;
    }
    let search_range = ((1usize << max_power) * 16) as u16;
    let entry_selector = max_power as u16;
    let range_shift = (num_tables * 16 - search_range as usize) as u16;
    sfnt.extend_from_slice(&search_range.to_be_bytes());
    sfnt.extend_from_slice(&entry_selector.to_be_bytes());
    sfnt.extend_from_slice(&range_shift.to_be_bytes());

    for (table, offset) in tables.iter().zip(&table_offsets) {
        sfnt.extend_from_slice(&table.tag);
        sfnt.extend_from_slice(&table.checksum.to_be_bytes());
        sfnt.extend_from_slice(&(*offset as u32).to_be_bytes());
        sfnt.extend_from_slice(&(table.orig_length as u32).to_be_bytes());
    }

    for (table, offset) in tables.iter().zip(&table_offsets) {
        if sfnt.len() < *offset {
            sfnt.resize(*offset, 0);
        }
        let compressed = &bytes[table.offset..table.offset + table.comp_length];
        if table.comp_length == table.orig_length {
            sfnt.extend_from_slice(compressed);
        } else {
            let mut decoded = Vec::with_capacity(table.orig_length);
            let mut decoder = flate2::read::ZlibDecoder::new(compressed)
                .take((MAX_FONT_BYTES + 1).min(table.orig_length as u64 + 1));
            decoder.read_to_end(&mut decoded).map_err(|error| {
                FontDataError::WebFont(format!(
                    "WOFF table {:?} could not be decompressed: {error}",
                    String::from_utf8_lossy(&table.tag)
                ))
            })?;
            if decoded.len() != table.orig_length {
                return Err(FontDataError::WebFont(format!(
                    "WOFF table {:?} decompressed to {} bytes, expected {}",
                    String::from_utf8_lossy(&table.tag),
                    decoded.len(),
                    table.orig_length
                )));
            }
            sfnt.extend_from_slice(&decoded);
        }
    }
    let padded = align4(sfnt.len())
        .ok_or_else(|| FontDataError::WebFont("WOFF output size overflows".into()))?;
    sfnt.resize(padded, 0);
    Ok(sfnt)
}

fn decode_woff2(bytes: &[u8]) -> Result<Vec<u8>, FontDataError> {
    if bytes.len() < 48 {
        return Err(FontDataError::WebFont("WOFF2 header is truncated".into()));
    }
    let declared_sfnt_size =
        read_u32(bytes, 16).ok_or_else(|| truncated("WOFF2 sfnt size"))? as u64;
    if declared_sfnt_size > MAX_FONT_BYTES {
        return Err(FontDataError::TooLarge {
            actual: declared_sfnt_size,
            limit: MAX_FONT_BYTES,
        });
    }
    check_woff2(bytes)?;
    // The decoder still panics on some malformed `glyf` data that passes the checks above.
    let decoded =
        std::panic::catch_unwind(|| woff2_patched::convert_woff2_to_ttf(&mut Cursor::new(bytes)))
            .map_err(|_| FontDataError::WebFont("WOFF2 decode failed: malformed font data".into()))?
            .map_err(|error| FontDataError::WebFont(format!("WOFF2 decode failed: {error}")))?;
    if decoded.len() as u64 > MAX_FONT_BYTES {
        return Err(FontDataError::TooLarge {
            actual: decoded.len() as u64,
            limit: MAX_FONT_BYTES,
        });
    }
    Ok(decoded)
}

/// Check a WOFF2 table directory and the size its compressed stream expands to.
///
/// `woff2-patched` slices the decompressed stream by the lengths in the directory, and copies
/// `loca` once for every `glyf` entry, so the lengths must match the stream and each table may
/// appear only once.
fn check_woff2(bytes: &[u8]) -> Result<(), FontDataError> {
    if bytes.get(4..8) == Some(b"ttcf") {
        return Err(FontDataError::WebFont(
            "WOFF2 collections (TTC) are not supported".into(),
        ));
    }
    let num_tables = read_u16(bytes, 12).ok_or_else(|| truncated("WOFF2 table count"))?;
    let mut position = 48;
    let mut tables = HashSet::new();
    let mut stream_length = 0_u64;
    for _ in 0..num_tables {
        let flags = *bytes
            .get(position)
            .ok_or_else(|| truncated("WOFF2 table directory"))?;
        position += 1;
        let known_tag = flags & 0x3F;
        let custom_tag = if known_tag == 0x3F {
            let tag = bytes
                .get(position..position + 4)
                .ok_or_else(|| truncated("WOFF2 table tag"))?;
            position += 4;
            Some(tag)
        } else {
            None
        };
        if !tables.insert((known_tag, custom_tag)) {
            return Err(FontDataError::WebFont("WOFF2 repeats a table".into()));
        }
        let is_glyf_or_loca =
            matches!(known_tag, 10 | 11) || matches!(custom_tag, Some(b"glyf" | b"loca"));
        let null_transform = if is_glyf_or_loca { 0xC0 } else { 0x00 };
        let mut length = read_base_128(bytes, &mut position)?;
        if flags & 0xC0 != null_transform {
            length = read_base_128(bytes, &mut position)?;
        }
        stream_length += u64::from(length);
        if stream_length > MAX_FONT_BYTES {
            return Err(FontDataError::TooLarge {
                actual: stream_length,
                limit: MAX_FONT_BYTES,
            });
        }
    }

    let mut remaining = RemainingBytes(stream_length);
    brotli::BrotliDecompress(&mut Cursor::new(&bytes[position..]), &mut remaining).map_err(
        |error| FontDataError::WebFont(format!("WOFF2 data could not be decompressed: {error}")),
    )?;
    if remaining.0 != 0 {
        return Err(FontDataError::WebFont(
            "WOFF2 data is shorter than its table directory declares".into(),
        ));
    }
    Ok(())
}

/// Read a WOFF2 `UIntBase128` value.
fn read_base_128(bytes: &[u8], position: &mut usize) -> Result<u32, FontDataError> {
    let mut value = 0_u32;
    for _ in 0..5 {
        let byte = *bytes
            .get(*position)
            .ok_or_else(|| truncated("WOFF2 table length"))?;
        *position += 1;
        if value >> 25 != 0 {
            break;
        }
        value = (value << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(FontDataError::WebFont(
        "WOFF2 table length is invalid".into(),
    ))
}

/// A writer that discards its input and fails once more than the expected bytes arrive.
struct RemainingBytes(u64);

impl Write for RemainingBytes {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(buffer.len() as u64)
            .ok_or_else(|| std::io::Error::other("more data than the table directory declares"))?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn truncated(part: &str) -> FontDataError {
    FontDataError::WebFont(format!("{part} is truncated"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WOFF2_FIXTURE: &[u8] = include_bytes!("../../tests/fonts/latin.woff2");
    const TRUE_TYPE: [u8; 4] = [0, 1, 0, 0];

    fn base_128(mut value: u32) -> Vec<u8> {
        let mut bytes = vec![(value & 0x7F) as u8];
        value >>= 7;
        while value > 0 {
            bytes.insert(0, (value & 0x7F) as u8 | 0x80);
            value >>= 7;
        }
        bytes
    }

    /// Build a WOFF2 file from `(flags, declared length)` entries and the uncompressed table data.
    fn woff2(flavor: [u8; 4], tables: &[(u8, u32)], data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0_u8; 48];
        bytes[..4].copy_from_slice(WOFF2_SIGNATURE);
        bytes[4..8].copy_from_slice(&flavor);
        bytes[12..14].copy_from_slice(&(tables.len() as u16).to_be_bytes());
        bytes[16..20].copy_from_slice(&1024_u32.to_be_bytes());
        for (flags, length) in tables {
            bytes.push(*flags);
            bytes.extend(base_128(*length));
        }
        let params = brotli::enc::BrotliEncoderParams {
            quality: 1,
            ..Default::default()
        };
        brotli::BrotliCompress(&mut Cursor::new(data), &mut bytes, &params).unwrap();
        bytes
    }

    const CMAP: u8 = 0;
    const HEAD: u8 = 1;
    /// `glyf` and `loca` with transformation version 3, the null transform.
    const GLYF: u8 = 0xC0 | 10;
    const LOCA: u8 = 0xC0 | 11;

    #[test]
    fn truncated_woff_headers_are_rejected() {
        assert!(decode_webfont(b"wOFF".to_vec()).is_err());
        assert!(decode_webfont(b"wOF2".to_vec()).is_err());
    }

    #[test]
    fn woff2_with_matching_table_lengths_is_accepted() {
        let file = woff2(TRUE_TYPE, &[(HEAD, 54), (CMAP, 100)], &[0; 154]);
        assert!(decode_webfont(file).is_ok());
    }

    #[test]
    fn woff2_stream_that_expands_past_its_table_directory_is_rejected() {
        let expanded = 4 << 20;
        let file = woff2(TRUE_TYPE, &[(HEAD, 54)], &vec![0; expanded]);
        assert!(file.len() * 100 < expanded, "{} bytes", file.len());
        assert!(decode_webfont(file).is_err());
    }

    #[test]
    fn woff2_table_lengths_past_the_limit_are_rejected() {
        let half = (MAX_FONT_BYTES / 2) as u32 + 1;
        let file = woff2(TRUE_TYPE, &[(HEAD, half), (CMAP, half)], &[0; 16]);
        assert!(matches!(
            decode_webfont(file),
            Err(FontDataError::TooLarge { .. })
        ));
    }

    #[test]
    fn woff2_stream_shorter_than_its_table_directory_is_an_error() {
        let file = woff2(TRUE_TYPE, &[(HEAD, 54), (CMAP, 1000)], &[0; 60]);
        assert!(decode_webfont(file).is_err());
    }

    #[test]
    fn woff2_repeated_tables_are_an_error() {
        let file = woff2(
            TRUE_TYPE,
            &[(HEAD, 54), (GLYF, 0), (GLYF, 0), (LOCA, 1000)],
            &[0; 1054],
        );
        assert!(decode_webfont(file).is_err());
    }

    #[test]
    fn woff2_collections_are_rejected() {
        let file = woff2(*b"ttcf", &[(HEAD, 54)], &[0; 54]);
        let error = decode_webfont(file).unwrap_err().to_string();
        assert!(error.contains("not supported"), "{error}");
    }

    #[test]
    fn damaged_woff2_files_never_panic() {
        for length in (0..WOFF2_FIXTURE.len()).step_by(97) {
            let _ = decode_webfont(WOFF2_FIXTURE[..length].to_vec());
        }
        for index in (0..200).chain((200..WOFF2_FIXTURE.len()).step_by(41)) {
            for mask in [0x01, 0x80, 0xFF] {
                let mut bytes = WOFF2_FIXTURE.to_vec();
                bytes[index] ^= mask;
                let _ = decode_webfont(bytes);
            }
        }
    }
}
