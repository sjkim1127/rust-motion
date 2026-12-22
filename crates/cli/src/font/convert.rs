//! `rust-motion font convert` — turn a font file into a smaller TrueType file.

use super::{reduce, sfnt, FontOutput};
use anyhow::{ensure, Context as _};
use rustybuzz::ttf_parser::{fonts_in_collection, name_id, Face, Permissions};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn run(
    input: &Path,
    output: &Path,
    index: u32,
    text: Option<&str>,
    text_files: &[PathBuf],
) -> anyhow::Result<FontOutput> {
    let original = std::fs::read(input)
        .with_context(|| format!("failed to read the font '{}'", input.display()))?;
    if let (Ok(input), Ok(output)) = (input.canonicalize(), output.canonicalize()) {
        ensure!(input != output, "the output would replace the input font");
    }
    let wanted = wanted_text(text, text_files)?;

    let input_bytes = original.len();
    let unpacked = rust_motion_rasterizer::unpack_web_font(original)
        .map_err(|error| anyhow::anyhow!("'{}': {error}", input.display()))?;
    let font = convert(&unpacked, index, wanted.as_deref())
        .with_context(|| format!("failed to convert '{}'", input.display()))?;
    std::fs::write(output, &font.bytes)
        .with_context(|| format!("failed to write '{}'", output.display()))?;

    let output = output.display().to_string();
    let mut human = format!(
        "Wrote {output}: {}, {} characters, {} (was {})",
        font.name,
        font.characters,
        size(font.bytes.len()),
        size(input_bytes)
    );
    if font.faces.len() > 1 {
        human += "\nThe input has several fonts; choose one with --face:";
        for (index, name) in font.faces.iter().enumerate() {
            human += &format!("\n  {index}  {name}");
        }
    }
    if !font.missing.is_empty() {
        human += &format!(
            "\nThe font does not have these characters: {}",
            font.missing
        );
    }
    if font.embedding == "restricted" {
        human += "\nThe font is marked as not to be embedded; check its licence before sharing it.";
    }
    Ok(FontOutput {
        human,
        json: json!({
            "ok": true,
            "output": output,
            "name": font.name,
            "face": index,
            "faces": font.faces,
            "characters": font.characters,
            "missing": font.missing,
            "embedding": font.embedding,
            "input_bytes": input_bytes,
            "bytes": font.bytes.len(),
        }),
    })
}

fn size(bytes: usize) -> String {
    if bytes < 100_000 {
        format!("{:.1} KB", bytes as f64 / 1e3)
    } else {
        format!("{:.1} MB", bytes as f64 / 1e6)
    }
}

/// The text whose characters are kept, or `None` to keep all of them.
fn wanted_text(text: Option<&str>, files: &[PathBuf]) -> anyhow::Result<Option<String>> {
    if text.is_none() && files.is_empty() {
        return Ok(None);
    }
    let mut wanted = text.unwrap_or_default().to_string();
    for file in files {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("failed to read '{}' as UTF-8 text", file.display()))?;
        wanted.push('\n');
        wanted.push_str(text.trim_start_matches('\u{FEFF}'));
    }
    ensure!(
        wanted.chars().any(|c| !c.is_control()),
        "the text to keep has no characters"
    );
    Ok(Some(wanted))
}

pub struct Converted {
    pub bytes: Vec<u8>,
    pub name: String,
    /// The names of all fonts in the input.
    pub faces: Vec<String>,
    pub characters: usize,
    /// Wanted characters that the font does not have.
    pub missing: String,
    pub embedding: &'static str,
}

/// Converts font `index` of an unpacked font file.
pub fn convert(bytes: &[u8], index: u32, wanted: Option<&str>) -> anyhow::Result<Converted> {
    let count = fonts_in_collection(bytes).unwrap_or(1);
    let faces: Vec<String> = (0..count)
        .map(|index| Face::parse(bytes, index).map_or_else(|_| "unreadable".into(), |f| name(&f)))
        .collect();
    ensure!(
        index < count,
        "there is no font {index}; the file has {count}, counted from 0"
    );
    let face = Face::parse(bytes, index).context("not a usable font file")?;

    let mut tables = sfnt::read(bytes, index)?;
    if let Some(cmap) = tables.get(b"cmap") {
        sfnt::check_character_map(cmap)?;
    }
    if tables.contains_key(b"CFF ") || tables.contains_key(b"CFF2") {
        tables = sfnt::cff_to_true_type(tables, &face)?;
    }
    ensure!(
        tables.contains_key(b"glyf"),
        "the font has only pictures, not outlines"
    );
    let whole = sfnt::write(tables)?;

    let available = characters(&face);
    let (bytes, kept, missing) = if let Some(text) = wanted {
        let (kept, missing): (BTreeSet<char>, BTreeSet<char>) = text
            .chars()
            .filter(|c| !c.is_control())
            .partition(|c| available.contains_key(c));
        ensure!(!kept.is_empty(), "the font has none of the characters");
        let reduced = reduce::reduce(&whole, &kept, text)?;
        (reduced, kept.len(), missing.into_iter().collect())
    } else {
        (whole, available.len(), String::new())
    };
    Ok(Converted {
        bytes,
        name: name(&face),
        faces,
        characters: kept,
        missing,
        embedding: match face.permissions() {
            Some(Permissions::Installable) => "installable",
            Some(Permissions::Restricted) => "restricted",
            Some(Permissions::PreviewAndPrint) => "preview_and_print",
            Some(Permissions::Editable) => "editable",
            None => "unknown",
        },
    })
}

/// The characters of a font and their glyphs.
pub fn characters(face: &Face) -> BTreeMap<char, u16> {
    let mut found = BTreeSet::new();
    for table in face.tables().cmap.iter().flat_map(|cmap| cmap.subtables) {
        if table.is_unicode() {
            table.codepoints(|code| found.extend(char::from_u32(code)));
        }
    }
    found
        .into_iter()
        .filter_map(|c| Some((c, face.glyph_index(c)?.0)))
        .collect()
}

fn name(face: &Face) -> String {
    [name_id::FULL_NAME, name_id::FAMILY]
        .into_iter()
        .find_map(|id| {
            face.names()
                .into_iter()
                .filter(|name| name.name_id == id)
                .find_map(|name| {
                    // Some fonts only have names in old Macintosh encodings.
                    let old = || std::str::from_utf8(name.name).ok().map(str::to_string);
                    name.to_string().or_else(old)
                })
        })
        .unwrap_or_else(|| "unnamed font".into())
}
