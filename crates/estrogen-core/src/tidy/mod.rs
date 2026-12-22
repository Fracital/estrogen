//! Native Rust dev-tooling suite: formatting, linting, and repository hygiene checks.

pub mod check;
pub mod config;
pub mod fmt;
pub mod lint;

pub use check::{CheckOptions, CheckReport, FoldReport};
pub use config::{Diagnostic, RuleLevel, Severity, TidyConfig};
pub use fmt::{FmtOptions, FmtReport};
pub use lint::{LintOptions, LintReport};

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Options for running the unified `run_tidy` pipeline.
#[derive(Debug, Clone)]
pub struct TidyOptions {
    /// Explicit paths to inspect; when empty, inspects the whole repository root.
    pub paths: Vec<PathBuf>,
    /// Apply automatic formatting and lint fixes in place.
    pub fix: bool,
    /// Enable strict banned-phrase checking from `AGENTS.md`.
    pub strict_slop: bool,
    /// Sort ES module imports when formatting.
    pub sort_imports: bool,
}

impl Default for TidyOptions {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            fix: false,
            strict_slop: false,
            sort_imports: true,
        }
    }
}

/// Combined output of `fmt`, `lint`, and `check` from [`run_tidy`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TidyReport {
    /// Formatter report.
    pub fmt: fmt::FmtReport,
    /// Linter report.
    pub lint: lint::LintReport,
    /// Prose and changelog hygiene report.
    pub check: check::CheckReport,
    /// True when no error diagnostics exist and no files need formatting (unless `fix` is true).
    pub ok: bool,
    /// Total wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
}

/// Run formatting, linting, and repository hygiene checks in sequence and return a combined report.
pub fn run_tidy(
    root: &Path,
    config: &TidyConfig,
    opts: &TidyOptions,
) -> Result<TidyReport, String> {
    let start = Instant::now();

    let fmt_report = fmt::run_fmt(
        root,
        config,
        &fmt::FmtOptions {
            paths: opts.paths.clone(),
            write: opts.fix,
            sort_imports: Some(opts.sort_imports),
        },
    )?;

    let lint_report = lint::run_lint(
        root,
        config,
        &lint::LintOptions {
            paths: opts.paths.clone(),
            fix: opts.fix,
        },
    )?;

    let check_report = check::run_check(
        root,
        config,
        &check::CheckOptions {
            prose: true,
            changelog: true,
            strict_slop: opts.strict_slop,
            commits: None,
            paths: opts.paths.clone(),
        },
    )?;

    let fmt_ok = fmt_report.errors.is_empty() && (opts.fix || fmt_report.files_changed == 0);
    let lint_ok = lint_report.errors == 0;
    let check_ok = !check_report
        .diagnostics
        .iter()
        .any(|diag| diag.severity == Severity::Error);
    let ok = fmt_ok && lint_ok && check_ok;

    Ok(TidyReport {
        fmt: fmt_report,
        lint: lint_report,
        check: check_report,
        ok,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}
