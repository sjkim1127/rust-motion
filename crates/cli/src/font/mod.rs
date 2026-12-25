//! `rust-motion font` — write the built-in typeface to a font file, and convert other fonts.

mod convert;
mod reduce;
mod sfnt;
#[cfg(test)]
mod tests;

use crate::args::FontCommands;
use anyhow::Context as _;
use rust_motion_typeface::{complete_font, Style};
use serde_json::{json, Value};

/// What a font command did, for people and as JSON.
pub struct FontOutput {
    pub human: String,
    pub json: Value,
}

pub fn run(command: &FontCommands) -> anyhow::Result<FontOutput> {
    match command {
        FontCommands::Build {
            weight,
            width,
            name,
            output,
        } => {
            let name = name.trim();
            // Font names are limited to 63 characters where PostScript names are used.
            anyhow::ensure!(
                !name.is_empty() && name.chars().count() <= 40 && name.is_ascii(),
                "the font name must have 1 to 40 ASCII characters"
            );
            anyhow::ensure!(
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || " -_".contains(c)),
                "the font name may have letters, digits, spaces, '-' and '_'"
            );
            let bytes = complete_font(Style::new(*weight, *width)?, name);
            std::fs::write(output, &bytes)
                .with_context(|| format!("failed to write '{}'", output.display()))?;
            let output = output.display().to_string();
            Ok(FontOutput {
                human: format!(
                    "Wrote {output}: {name}, weight {weight}, width {width}% ({:.1} MB)",
                    bytes.len() as f64 / 1e6
                ),
                json: json!({
                    "ok": true,
                    "output": output,
                    "name": name,
                    "weight": weight,
                    "width": width,
                    "bytes": bytes.len(),
                }),
            })
        }
        FontCommands::Convert {
            input,
            output,
            face,
            text,
            text_file,
        } => convert::run(input, output, *face, text.as_deref(), text_file),
    }
}
