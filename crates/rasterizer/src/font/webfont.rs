//! Web font container decoding (WOFF 1.0 and WOFF 2.0) to SFNT bytes.
//!
//! Native text rendering consumes SFNT (TrueType/OpenType) bytes through
//! `ab_glyph` and `rustybuzz`. WOFF 1.0 files are unwrapped here with `flate2`
//! (zlib tables rebuilt into an SFNT table directory); WOFF 2.0 files use the
//! pure-Rust `woff2-patched` decoder. Both paths reject data larger than
//! [`MAX_FONT_BYTES`] before or after decompression so a small compressed file
//! cannot expand past the same safety limit as a raw font.

use super::{FontDataError, MAX_FONT_BYTES};
use std::io::{Cursor, Read};

const WOFF1_SIGNATURE: &[u8; 4] = b"wOFF";
const WOFF2_SIGNATURE: &[u8; 4] = b"wOF2";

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
    let decoded = woff2_patched::convert_woff2_to_ttf(&mut Cursor::new(bytes))
        .map_err(|error| FontDataError::WebFont(format!("WOFF2 decode failed: {error:?}")))?;
    if decoded.len() as u64 > MAX_FONT_BYTES {
        return Err(FontDataError::TooLarge {
            actual: decoded.len() as u64,
            limit: MAX_FONT_BYTES,
        });
    }
    Ok(decoded)
}

fn truncated(part: &str) -> FontDataError {
    FontDataError::WebFont(format!("{part} is truncated"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_woff_headers_are_rejected() {
        assert!(decode_webfont(b"wOFF".to_vec()).is_err());
        assert!(decode_webfont(b"wOF2".to_vec()).is_err());
    }
}
