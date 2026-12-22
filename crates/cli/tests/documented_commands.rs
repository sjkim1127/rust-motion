//! Runs the first-run commands and Rhai scripts from the documentation in an empty directory, the
//! way a user with only the installed binary would.

#![cfg(feature = "rhai")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const READMES: [&str; 4] = [
    "README.md",
    "README.ko.md",
    "README.ja.md",
    "README.zh-CN.md",
];
const RAW_EXAMPLES: &str =
    "https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    fs::read_to_string(workspace().join(path))
        .unwrap()
        .replace("\r\n", "\n")
}

/// The contents of every fenced code block of `language`.
fn code_blocks(markdown: &str, language: &str) -> Vec<String> {
    let fence = format!("```{language}\n");
    markdown
        .split(&fence)
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap().to_string())
        .collect()
}

/// The commands of a shell block, with line continuations joined and comments dropped.
fn commands(block: &str) -> Vec<Vec<String>> {
    block
        .replace("\\\n", " ")
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| line.split_whitespace().map(str::to_string).collect())
        .filter(|words: &Vec<String>| !words.is_empty())
        .collect()
}

/// Runs a documented command in `dir`. Renders are cut to one small frame, and downloads of
/// bundled examples are served from this checkout.
fn run(dir: &Path, words: &[String]) {
    match words[0].as_str() {
        "curl" => {
            let name = words
                .last()
                .unwrap()
                .strip_prefix(RAW_EXAMPLES)
                .unwrap_or_else(|| panic!("unexpected download: {words:?}"));
            fs::copy(workspace().join("examples").join(name), dir.join(name)).unwrap();
        }
        "rust-motion" => {
            let mut command = Command::new(env!("CARGO_BIN_EXE_rust-motion"));
            command.current_dir(dir).args(&words[1..]);
            if words[1] == "render" && !words.contains(&"--frame-start".to_string()) {
                command.args(["--frame-start", "0", "--frame-end", "0"]);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{words:?} failed:\n{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if let Some(flag) = words.iter().position(|w| w == "-o" || w == "--output") {
                assert!(fs::metadata(dir.join(&words[flag + 1])).unwrap().len() > 0);
            }
        }
        other => panic!("no runner for `{other}`: {words:?}"),
    }
}

/// The section of `markdown` whose shell blocks contain `marker`.
fn section_with<'a>(markdown: &'a str, marker: &str) -> &'a str {
    markdown
        .split("\n## ")
        .find(|section| section.contains(marker))
        .unwrap_or_else(|| panic!("no section contains `{marker}`"))
}

#[test]
fn readme_quick_start_runs_without_a_checkout() {
    let readme = read("README.md");
    let quick_start = code_blocks(section_with(&readme, "--script hello.rhai"), "bash");
    let dir = tempfile::tempdir().unwrap();
    let steps: Vec<_> = quick_start.iter().flat_map(|b| commands(b)).collect();
    assert_eq!(steps.len(), 5, "{steps:?}");
    for step in &steps {
        run(dir.path(), step);
    }
}

#[test]
fn translated_readmes_have_the_same_commands_and_scripts() {
    let english = read(READMES[0]);
    let quick_start = |readme: &str| -> Vec<_> {
        code_blocks(section_with(readme, "--script hello.rhai"), "bash")
            .iter()
            .flat_map(|b| commands(b))
            .collect()
    };
    let example = read("examples/hello.rhai");
    for name in READMES {
        let readme = read(name);
        assert_eq!(quick_start(&readme), quick_start(&english), "{name}");
        assert_eq!(code_blocks(&readme, "rhai")[0], example, "{name}");
    }
}

#[test]
fn quickstart_guide_commands_run() {
    let guide = read("docs/user-guide/quickstart.md");
    let dir = tempfile::tempdir().unwrap();
    let steps: Vec<_> = code_blocks(section_with(&guide, "--composition HelloWorld"), "bash")
        .iter()
        .flat_map(|b| commands(b))
        .collect();
    assert!(!steps.is_empty());
    for step in &steps {
        run(dir.path(), step);
    }
}

#[test]
fn hello_world_tutorial_script_renders() {
    let tutorial = read("docs/user-guide/hello-world.md");
    let dir = tempfile::tempdir().unwrap();
    let script = &code_blocks(&tutorial, "rhai")[0];
    fs::write(dir.path().join("my_video.rhai"), script).unwrap();
    fs::write(
        dir.path().join("props.json"),
        &code_blocks(&tutorial, "json")[0],
    )
    .unwrap();
    let steps: Vec<_> = code_blocks(&tutorial, "bash")
        .iter()
        .flat_map(|b| commands(b))
        // These need the optional `ffmpeg-cli` feature, as the tutorial says.
        .filter(|words| words[0] != "cargo" && !words.contains(&"--codec".to_string()))
        .collect();
    assert_eq!(steps.len(), 2, "{steps:?}");
    for step in &steps {
        run(dir.path(), step);
    }
}

/// Renders frame 60 of a script and returns it.
fn frame(script: &str) -> image::RgbaImage {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("video.rhai"), script).unwrap();
    let command = "rust-motion render --script video.rhai --codec png --frame-start 60 \
                   --frame-end 60 -o frame.png";
    run(dir.path(), &commands(command)[0]);
    image::open(dir.path().join("frame.png"))
        .unwrap()
        .to_rgba8()
}

#[test]
fn skill_commands_and_scripts_run() {
    let skill = rust_motion_cli::skill::SKILL;
    let scripts = code_blocks(skill, "rhai");
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("video.rhai"), &scripts[0]).unwrap();
    fs::write(
        dir.path().join("props.json"),
        &code_blocks(skill, "json")[0],
    )
    .unwrap();
    fs::write(
        dir.path().join("input.otf"),
        common::layout_font(common::Outlines::Cff),
    )
    .unwrap();
    let steps: Vec<_> = code_blocks(skill, "bash")
        .iter()
        .flat_map(|b| commands(b))
        .collect();
    assert_eq!(steps.len(), 6, "{steps:?}");
    for step in &steps {
        run(dir.path(), step);
    }
    assert_eq!(scripts.len(), 3);
    frame(&scripts[2]);
}

#[test]
fn skill_helper_places_a_turned_group_by_its_centre() {
    let picture = frame(&code_blocks(rust_motion_cli::skill::SKILL, "rhai")[1]);
    let card: Vec<_> = picture
        .enumerate_pixels()
        .filter(|(_, _, pixel)| pixel.0[0] > 200)
        .map(|(x, y, _)| (f64::from(x), f64::from(y)))
        .collect();
    let count = card.len() as f64;
    assert!(count > 40_000.0, "{count}");
    let x = card.iter().map(|p| p.0).sum::<f64>() / count;
    let y = card.iter().map(|p| p.1).sum::<f64>() / count;
    assert!(
        (x - 960.0).abs() < 1.5 && (y - 540.0).abs() < 1.5,
        "{x} {y}"
    );
}
