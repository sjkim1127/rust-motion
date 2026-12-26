//! Repository automation, run as `cargo xtask <command>` (alias in `.cargo/config.toml`).
//!
//! `cargo xtask ci` runs the checks a pull request has to pass, in the same order and with the
//! same flags as `.github/workflows/ci.yml`, and reports each one as passed, failed, skipped or
//! not run.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

const USAGE: &str = "\
Usage: cargo xtask <command> [options]

Commands:
  ci           Run the pull-request checks locally:
                 L0  rustfmt, clippy
                 L1  workspace tests (nextest when installed), custom-harness tests, doctests
                 L2  cargo deny (licences, bans, sources) when cargo-deny is installed
                 L3  one run of every micro-benchmark (debug build, no timing)
  bench-smoke  Run every crate's micro-benchmarks once (debug build, no timing)
  help         Show this message

Options for `ci`:
  --quick        Only run L0 (rustfmt and clippy)
  --keep-going   Run every check even after one fails
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("ci") => ci(&args[1..]),
        Some("bench-smoke") => bench_smoke(),
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("error: unknown command `{other}`\n\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}

/// Outcome of one check, as reported in the summary.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed,
    Skipped,
    NotRun,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "FAILED",
            Outcome::Skipped => "skipped",
            Outcome::NotRun => "not run",
        }
    }
}

struct Check {
    name: &'static str,
    args: Vec<&'static str>,
    /// Why the check is skipped on this machine, if it is.
    skip: Option<&'static str>,
}

impl Check {
    fn new(name: &'static str, args: &[&'static str]) -> Self {
        Self {
            name,
            args: args.to_vec(),
            skip: None,
        }
    }

    fn skipped_unless(mut self, available: bool, reason: &'static str) -> Self {
        if !available {
            self.skip = Some(reason);
        }
        self
    }
}

fn ci(options: &[String]) -> ExitCode {
    let mut quick = false;
    let mut keep_going = false;
    for option in options {
        match option.as_str() {
            "--quick" => quick = true,
            "--keep-going" => keep_going = true,
            other => {
                eprintln!("error: unknown option `{other}` for `ci`\n\n{USAGE}");
                return ExitCode::FAILURE;
            }
        }
    }

    let nextest = cargo_subcommand_available("nextest");
    let mut checks = vec![
        Check::new("rustfmt", &["fmt", "--all", "--", "--check"]),
        Check::new(
            "clippy",
            &[
                "clippy",
                "--locked",
                "--workspace",
                "--all-targets",
                "--all-features",
                "--",
                "-D",
                "warnings",
            ],
        ),
        Check::new(
            "clippy (CLI without gpu)",
            &[
                "clippy",
                "--locked",
                "-p",
                "rust-motion-cli",
                "--no-default-features",
                "--features",
                "rhai",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ),
    ];
    if !quick {
        if nextest {
            // nextest skips doctests and `harness = false` targets, so those run separately,
            // exactly as in CI.
            checks.push(Check::new(
                "tests (nextest)",
                &[
                    "nextest",
                    "run",
                    "--locked",
                    "--workspace",
                    "--exclude",
                    "rust-motion-python",
                    "--profile",
                    "ci",
                ],
            ));
            checks.push(Check::new(
                "custom-harness tests",
                &[
                    "test",
                    "--locked",
                    "-p",
                    "rust-motion-tablet",
                    "--test",
                    "monitor_macos",
                ],
            ));
            checks.push(Check::new(
                "doctests",
                &[
                    "test",
                    "--locked",
                    "--workspace",
                    "--exclude",
                    "rust-motion-python",
                    "--doc",
                ],
            ));
        } else {
            // `cargo test` also runs doctests and custom-harness targets.
            checks.push(Check::new(
                "tests (cargo test)",
                &[
                    "test",
                    "--locked",
                    "--workspace",
                    "--exclude",
                    "rust-motion-python",
                ],
            ));
        }
        checks.push(
            Check::new(
                "cargo deny",
                &["deny", "--locked", "check", "licenses", "bans", "sources"],
            )
            .skipped_unless(
                cargo_subcommand_available("deny"),
                "cargo-deny is not installed",
            ),
        );
        checks.push(Check::new(
            "micro-benchmark smoke",
            &[
                "test",
                "--locked",
                "--workspace",
                "--exclude",
                "rust-motion-python",
                "--exclude",
                "rust-motion-affinity",
                "--bench",
                "micro",
            ],
        ));
        checks.push(Check::new(
            "micro-benchmark smoke (affinity)",
            &[
                "test",
                "--locked",
                "-p",
                "rust-motion-affinity",
                "--features",
                "synth",
                "--bench",
                "micro",
            ],
        ));
    }

    let root = workspace_root();
    let mut results = Vec::with_capacity(checks.len());
    let mut failed = false;
    for check in &checks {
        if failed && !keep_going {
            results.push((check, Outcome::NotRun, None));
            continue;
        }
        if let Some(reason) = check.skip {
            results.push((check, Outcome::Skipped, Some(reason.to_string())));
            continue;
        }
        eprintln!("\n==> {}: cargo {}", check.name, check.args.join(" "));
        let started = Instant::now();
        let status = Command::new(cargo())
            .args(&check.args)
            .current_dir(&root)
            .status();
        let elapsed = format!("{:.0} s", started.elapsed().as_secs_f64());
        match status {
            Ok(status) if status.success() => results.push((check, Outcome::Passed, Some(elapsed))),
            Ok(status) => {
                failed = true;
                results.push((check, Outcome::Failed, Some(format!("{status}, {elapsed}"))));
            }
            Err(error) => {
                failed = true;
                results.push((
                    check,
                    Outcome::Failed,
                    Some(format!("could not run cargo: {error}")),
                ));
            }
        }
    }

    eprintln!("\nSummary:");
    for (check, outcome, detail) in &results {
        match detail {
            Some(detail) => eprintln!("  {:<8} {} ({detail})", outcome.label(), check.name),
            None => eprintln!("  {:<8} {}", outcome.label(), check.name),
        }
    }
    if quick {
        eprintln!("  (--quick: L1-L3 checks were not run)");
    }

    if results
        .iter()
        .any(|(_, outcome, _)| *outcome == Outcome::Failed)
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn bench_smoke() -> ExitCode {
    let root = workspace_root();
    let commands: &[&[&str]] = &[
        &[
            "test",
            "--locked",
            "--workspace",
            "--exclude",
            "rust-motion-python",
            "--exclude",
            "rust-motion-affinity",
            "--bench",
            "micro",
        ],
        &[
            "test",
            "--locked",
            "-p",
            "rust-motion-affinity",
            "--features",
            "synth",
            "--bench",
            "micro",
        ],
    ];
    for args in commands {
        eprintln!("==> cargo {}", args.join(" "));
        match Command::new(cargo())
            .args(*args)
            .current_dir(&root)
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => {
                eprintln!("error: cargo {} failed with {status}", args.join(" "));
                return ExitCode::FAILURE;
            }
            Err(error) => {
                eprintln!("error: could not run cargo: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn cargo() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

/// Whether `cargo <name>` exists, for optional tools such as nextest and cargo-deny.
fn cargo_subcommand_available(name: &str) -> bool {
    Command::new(cargo())
        .args([name, "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives one level below the workspace root")
        .to_path_buf()
}
