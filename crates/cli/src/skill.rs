//! `rust-motion skill` — instructions that teach coding agents to use this version of the CLI.

use crate::args::SkillCommands;
use anyhow::{bail, Context as _};
use std::path::PathBuf;

pub const SKILL: &str = include_str!("../skill/SKILL.md");

/// Where the skill was installed, and whether that changed the file.
#[derive(Debug, PartialEq)]
pub struct Installed {
    pub path: PathBuf,
    pub changed: bool,
}

/// Prints the skill (`None`) or installs it.
pub fn run(command: &SkillCommands) -> anyhow::Result<Option<Installed>> {
    let SkillCommands::Install { dir, force } = command else {
        return Ok(None);
    };
    let folder = dir.join("rust-motion");
    let path = folder.join("SKILL.md");
    match std::fs::read(&path) {
        Ok(current) if current == SKILL.as_bytes() => {
            return Ok(Some(Installed {
                path,
                changed: false,
            }));
        }
        Ok(_) if !force => bail!(
            "'{}' already exists and is different; replace it with --force",
            path.display()
        ),
        _ => {}
    }
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&path, SKILL))
        .with_context(|| format!("failed to write '{}'", path.display()))?;
    Ok(Some(Installed {
        path,
        changed: true,
    }))
}
