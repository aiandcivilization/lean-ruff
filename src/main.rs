//! `lean-ruff` CLI. Analysis is parallel; writes and `--verify` are sequential
//! on purpose, because each Lean worker can allocate several gigabytes.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, ValueEnum};
use ignore::WalkBuilder;
use rayon::prelude::*;
use serde::Serialize;
use similar::TextDiff;
use wait_timeout::ChildExt;

use lean_ruff::diagnostics::{Applicability, Diagnostic, Severity};
use lean_ruff::fixer::{fix_file_loop, fix_file_loop_with_options, FixResult};
use lean_ruff::index::WorkspaceIndex;
use lean_ruff::rules::{check_source, check_source_with_options, CheckOptions};
use lean_ruff::text_size::LineIndex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
}

#[derive(Debug, Parser)]
#[command(
    name = "lean-ruff",
    version,
    about = "Ruff/ty-inspired ultra-fast linter, import minimizer and syntax auto-fixer for Lean 4",
    after_help = "Exit codes: 0 clean, 1 diagnostics remain, 2 usage error."
)]
struct Cli {
    /// Lean files or directories (default: lean/)
    #[arg(default_value = "lean")]
    paths: Vec<PathBuf>,

    /// Apply safe fixes
    #[arg(long)]
    fix: bool,

    /// Also apply heuristic fixes (umbrella split, leaf pruning, ₀ suffix)
    #[arg(long)]
    unsafe_fixes: bool,

    /// Re-elaborate each fixed file with lean-math-cli check --strict
    #[arg(long)]
    verify: bool,

    /// Print a unified diff instead of writing files
    #[arg(long)]
    diff: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,

    /// Rebuild the workspace index instead of using the binary cache
    #[arg(long)]
    no_cache: bool,

    /// Suppress the summary line on stderr
    #[arg(long)]
    quiet: bool,

    /// Enable heuristic unknown-symbol suggestions (TY001-C; noisy on core names)
    #[arg(long)]
    pedantic: bool,
}

#[derive(Debug, Serialize)]
struct JsonReport {
    version: u32,
    files: usize,
    fixed: usize,
    errors: usize,
    warnings: usize,
    diagnostics: Vec<JsonRow>,
}

#[derive(Debug, Serialize)]
struct JsonRow {
    file: String,
    line: usize,
    column: usize,
    code: &'static str,
    severity: Severity,
    message: String,
    fixable: bool,
    applicability: Option<Applicability>,
}

struct FileOutcome {
    path: PathBuf,
    original: String,
    fixed: Option<String>,
    diagnostics: Vec<Diagnostic>,
    applied: usize,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.unsafe_fixes && !cli.fix {
        eprintln!("error: --unsafe-fixes requires --fix");
        return ExitCode::from(2);
    }
    if cli.verify && !cli.fix {
        eprintln!("error: --verify requires --fix");
        return ExitCode::from(2);
    }
    if cli.diff && !cli.fix {
        eprintln!("error: --diff requires --fix");
        return ExitCode::from(2);
    }
    if cli.diff && cli.format == OutputFormat::Json {
        eprintln!("error: --diff cannot be combined with --format json");
        return ExitCode::from(2);
    }

    let started = Instant::now();
    let repo_root = find_repo_root(&cli.paths);
    let index = if cli.no_cache {
        WorkspaceIndex::build(&repo_root)
    } else {
        WorkspaceIndex::load_or_build(&repo_root)
    };

    let files = collect_lean_files(&cli.paths);
    if files.is_empty() {
        if !cli.quiet {
            eprintln!("lean-ruff: no .lean file found");
        }
        return ExitCode::SUCCESS;
    }

    let max_applicability = if cli.unsafe_fixes {
        Applicability::Unsafe
    } else {
        Applicability::Safe
    };
    let options = CheckOptions {
        pedantic: cli.pedantic,
    };
    let verify_binary = if cli.verify { find_verifier() } else { None };
    if cli.verify && verify_binary.is_none() {
        eprintln!(
            "warning: --verify requested but lean-math-cli/lean-cli was not found; fixes are kept unverified"
        );
    }

    let mut outcomes: Vec<FileOutcome> = files
        .par_iter()
        .map(|path| analyze_file(path, &index, cli.fix, max_applicability, options))
        .collect();
    outcomes.sort_by(|left, right| left.path.cmp(&right.path));

    let mut write_errors = 0usize;
    for outcome in &mut outcomes {
        let Some(fixed) = outcome.fixed.clone() else {
            continue;
        };
        if fixed == outcome.original {
            continue;
        }
        if cli.diff {
            print_diff(&outcome.path, &outcome.original, &fixed);
            continue;
        }
        if let Err(error) = fs::write(&outcome.path, &fixed) {
            eprintln!("error: cannot write {}: {error}", outcome.path.display());
            write_errors += 1;
            continue;
        }
        if cli.verify {
            if let Some(binary) = &verify_binary {
                match verify_file(binary, &repo_root, &outcome.path) {
                    VerifyOutcome::Ok => {}
                    VerifyOutcome::Failed(message) => {
                        rollback_verified(outcome, &index, binary, &repo_root, &message);
                    }
                    VerifyOutcome::Unavailable(message) => {
                        eprintln!(
                            "warning: could not verify {}: {message}",
                            outcome.path.display()
                        );
                    }
                }
            }
        }
    }

    let elapsed = started.elapsed();
    let error_count = outcomes
        .iter()
        .flat_map(|outcome| &outcome.diagnostics)
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .count();
    let warning_count = outcomes
        .iter()
        .flat_map(|outcome| &outcome.diagnostics)
        .filter(|diagnostic| diagnostic.severity == Severity::Warning)
        .count();
    let fixed_count: usize = outcomes.iter().map(|outcome| outcome.applied).sum();

    match cli.format {
        OutputFormat::Text => print_text(&outcomes),
        OutputFormat::Json => print_json(
            &outcomes,
            outcomes.len(),
            fixed_count,
            error_count,
            warning_count,
        ),
    }

    if !cli.quiet {
        eprintln!(
            "lean-ruff: {} file(s) in {:.2} ms, {} fix(es) applied, {} error(s), {} warning(s)",
            outcomes.len(),
            elapsed.as_secs_f64() * 1000.0,
            fixed_count,
            error_count,
            warning_count
        );
    }

    if error_count > 0 || write_errors > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn analyze_file(
    path: &Path,
    index: &WorkspaceIndex,
    fix: bool,
    max_applicability: Applicability,
    options: CheckOptions,
) -> FileOutcome {
    let original = fs::read_to_string(path).unwrap_or_default();
    if fix {
        let result: FixResult =
            fix_file_loop_with_options(&original, index, max_applicability, options);
        let fixed = (result.source != original).then_some(result.source);
        FileOutcome {
            path: path.to_path_buf(),
            original,
            fixed,
            diagnostics: result.diagnostics,
            applied: result.applied,
        }
    } else {
        FileOutcome {
            path: path.to_path_buf(),
            diagnostics: check_source_with_options(&original, index, options),
            original,
            fixed: None,
            applied: 0,
        }
    }
}

fn collect_lean_files(targets: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for target in targets {
        if target.is_file() {
            if target.extension().and_then(|value| value.to_str()) == Some("lean") {
                files.push(target.clone());
            }
        } else if target.is_dir() {
            for entry in WalkBuilder::new(target)
                .hidden(false)
                .follow_links(true)
                .filter_entry(|entry| !is_skipped(entry.path()))
                .build()
                .flatten()
            {
                let path = entry.path();
                if path.is_file()
                    && path.extension().and_then(|value| value.to_str()) == Some("lean")
                {
                    files.push(path.to_path_buf());
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

fn is_skipped(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name,
                ".git"
                    | ".lake"
                    | ".venv"
                    | "target"
                    | "node_modules"
                    | "__pycache__"
                    | ".pytest_cache"
                    | ".ruff_cache"
            )
        })
}

fn find_repo_root(paths: &[PathBuf]) -> PathBuf {
    let start = paths
        .first()
        .and_then(|path| {
            if path.is_dir() {
                Some(path.clone())
            } else {
                path.parent().map(Path::to_path_buf)
            }
        })
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    for ancestor in start.ancestors() {
        if ancestor.join("lake-manifest.json").is_file()
            || ancestor.join("lean-toolchain").is_file()
        {
            return ancestor.to_path_buf();
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn print_text(outcomes: &[FileOutcome]) {
    for outcome in outcomes {
        let source = outcome.fixed.as_deref().unwrap_or(&outcome.original);
        let lines = LineIndex::from_source(source);
        for diagnostic in &outcome.diagnostics {
            let (line, column) = lines.line_col(diagnostic.range.start);
            let marker = match diagnostic.fix.as_ref().map(|fix| fix.applicability) {
                Some(Applicability::Safe) => " [*]",
                Some(Applicability::Unsafe) => " [~]",
                _ => "",
            };
            println!(
                "{}:{}:{}: {}{} {}",
                outcome.path.display(),
                line,
                column,
                diagnostic.code,
                marker,
                diagnostic.message
            );
        }
    }
}

fn print_json(
    outcomes: &[FileOutcome],
    files: usize,
    fixed: usize,
    errors: usize,
    warnings: usize,
) {
    let mut rows = Vec::new();
    for outcome in outcomes {
        let source = outcome.fixed.as_deref().unwrap_or(&outcome.original);
        let lines = LineIndex::from_source(source);
        for diagnostic in &outcome.diagnostics {
            let (line, column) = lines.line_col(diagnostic.range.start);
            rows.push(JsonRow {
                file: outcome.path.display().to_string(),
                line,
                column,
                code: diagnostic.code,
                severity: diagnostic.severity,
                message: diagnostic.message.clone(),
                fixable: diagnostic.fix.is_some(),
                applicability: diagnostic.fix.as_ref().map(|fix| fix.applicability),
            });
        }
    }
    let report = JsonReport {
        version: 1,
        files,
        fixed,
        errors,
        warnings,
        diagnostics: rows,
    };
    match serde_json::to_string_pretty(&report) {
        Ok(json) => println!("{json}"),
        Err(error) => eprintln!("error: cannot serialize diagnostics: {error}"),
    }
}

fn print_diff(path: &Path, original: &str, fixed: &str) {
    let display = path.display().to_string();
    let diff = TextDiff::from_lines(original, fixed);
    print!(
        "{}",
        diff.unified_diff()
            .header(&format!("a/{display}"), &format!("b/{display}"))
    );
}

enum VerifyOutcome {
    Ok,
    Failed(String),
    Unavailable(String),
}

fn find_verifier() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("LEAN_MATH_CLI") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut directories: Vec<PathBuf> = env::var_os("PATH")
        .map(|value| env::split_paths(&value).collect())
        .unwrap_or_default();
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        directories.push(home.join(".elan").join("bin"));
        directories.push(home.join(".local").join("bin"));
    }
    for name in ["lean-math-cli", "lean-cli"] {
        for directory in &directories {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn verify_file(binary: &Path, repo_root: &Path, file: &Path) -> VerifyOutcome {
    let mut child = match Command::new(binary)
        .arg("check")
        .arg(file)
        .arg("--strict")
        .arg("--no-lint")
        .current_dir(repo_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return VerifyOutcome::Unavailable(format!("cannot spawn verifier: {error}")),
    };

    let status = match child.wait_timeout(Duration::from_secs(300)) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let _ = child.kill();
            return VerifyOutcome::Failed("verification timed out after 300 s".to_string());
        }
        Err(error) => return VerifyOutcome::Unavailable(format!("verifier wait failed: {error}")),
    };

    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }

    if status.success() && stdout.contains("ok: true") {
        VerifyOutcome::Ok
    } else {
        VerifyOutcome::Failed(format!(
            "lean check failed (status {status}): {}{}",
            stdout.trim(),
            if stderr.trim().is_empty() {
                String::new()
            } else {
                format!(" | {}", stderr.trim())
            }
        ))
    }
}

fn rollback_verified(
    outcome: &mut FileOutcome,
    index: &WorkspaceIndex,
    binary: &Path,
    repo_root: &Path,
    reason: &str,
) {
    eprintln!(
        "warning: --verify failed for {}: {reason}",
        outcome.path.display()
    );
    let safe = fix_file_loop(&outcome.original, index, Applicability::Safe);
    if safe.source != outcome.original && fs::write(&outcome.path, &safe.source).is_ok() {
        {
            match verify_file(binary, repo_root, &outcome.path) {
                VerifyOutcome::Ok => {
                    outcome.fixed = Some(safe.source);
                    outcome.diagnostics = safe.diagnostics;
                    outcome.applied = safe.applied;
                    eprintln!(
                        "warning: fell back to safe-only imports for {}",
                        outcome.path.display()
                    );
                    return;
                }
                VerifyOutcome::Failed(message) => {
                    eprintln!("warning: safe-only fallback also failed: {message}");
                }
                VerifyOutcome::Unavailable(message) => {
                    eprintln!("warning: could not verify the safe fallback: {message}");
                    outcome.fixed = Some(safe.source);
                    outcome.diagnostics = safe.diagnostics;
                    outcome.applied = safe.applied;
                    return;
                }
            }
        }
    }
    if fs::write(&outcome.path, &outcome.original).is_ok() {
        outcome.fixed = None;
        outcome.diagnostics = check_source(&outcome.original, index);
        outcome.applied = 0;
        eprintln!(
            "warning: restored the original source of {}",
            outcome.path.display()
        );
    }
}
