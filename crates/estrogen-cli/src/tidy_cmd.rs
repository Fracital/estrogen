//! CLI handlers for `estrogen lint`, `estrogen fmt`, `estrogen check`, and `estrogen tidy`.

use std::path::PathBuf;

use estrogen_core::tidy::check::{fold_changelog, run_check, CheckOptions};
use estrogen_core::tidy::config::{Diagnostic, Severity, TidyConfig};
use estrogen_core::tidy::fmt::{run_fmt, FmtOptions};
use estrogen_core::tidy::lint::{run_lint, LintOptions};
use estrogen_core::tidy::{run_tidy, TidyOptions};

use crate::cli::{CheckArgs, FmtArgs, LintArgs, TidyArgs};
use crate::{Failed, EXIT_FAILURE, EXIT_OK};

fn current_root() -> Result<PathBuf, Failed> {
    std::env::current_dir().map_err(|e| format!("could not read current directory: {e}").into())
}

fn load_config(
    root: &std::path::Path,
    explicit: Option<&std::path::Path>,
) -> Result<TidyConfig, Failed> {
    TidyConfig::load(root, explicit).map_err(Failed::from)
}

fn print_diagnostic(d: &Diagnostic) {
    let sev = match d.severity {
        Severity::Error => "error",
        Severity::Warn => "warn",
    };
    let loc = if d.line > 0 && d.col > 0 {
        format!("{}:{}:{}", d.file.display(), d.line, d.col)
    } else if d.line > 0 {
        format!("{}:{}", d.file.display(), d.line)
    } else {
        d.file.display().to_string()
    };
    eprintln!("{loc}: {sev}[{}] {}", d.rule, d.message);
}

pub fn handle_lint(args: &LintArgs) -> Result<u8, Failed> {
    let root = current_root()?;
    let config = load_config(&root, args.config.as_deref())?;
    let report = run_lint(
        &root,
        &config,
        &LintOptions {
            paths: args.paths.clone(),
            fix: args.fix,
        },
    )
    .map_err(Failed::from)?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        for diag in &report.diagnostics {
            print_diagnostic(diag);
        }
        if !args.quiet {
            println!(
                "estrogen lint: {} file(s), {} error(s), {} warning(s), {} fixed ({} ms)",
                report.files_checked,
                report.errors,
                report.warnings,
                report.files_fixed,
                report.elapsed_ms
            );
        }
    }

    Ok(if report.errors > 0 {
        EXIT_FAILURE
    } else {
        EXIT_OK
    })
}

pub fn handle_fmt(args: &FmtArgs) -> Result<u8, Failed> {
    let root = current_root()?;
    let config = load_config(&root, args.config.as_deref())?;
    let write = !args.check;
    let sort_imports = if args.no_sort_imports {
        Some(false)
    } else {
        None
    };
    let report = run_fmt(
        &root,
        &config,
        &FmtOptions {
            paths: args.paths.clone(),
            write,
            sort_imports,
        },
    )
    .map_err(Failed::from)?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        for err in &report.errors {
            print_diagnostic(err);
        }
        if args.check {
            for file in &report.changed_files {
                eprintln!("needs formatting: {}", file.display());
            }
        }
        if !args.quiet {
            let verb = if args.check {
                "need formatting"
            } else {
                "formatted"
            };
            println!(
                "estrogen fmt: {} file(s) checked, {} {verb} ({} ms)",
                report.files_checked, report.files_changed, report.elapsed_ms
            );
        }
    }

    let failed = !report.errors.is_empty() || (args.check && report.files_changed > 0);
    Ok(if failed { EXIT_FAILURE } else { EXIT_OK })
}

pub fn handle_check(args: &CheckArgs) -> Result<u8, Failed> {
    let root = current_root()?;
    let config = load_config(&root, args.config.as_deref())?;

    if args.changelog_fold {
        let fold = fold_changelog(&root, &config, args.release.as_deref(), args.dry_run)
            .map_err(Failed::from)?;
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&fold).map_err(|e| e.to_string())?
            );
        } else if !args.quiet {
            if fold.folded_fragments.is_empty() {
                println!(
                    "estrogen check: no fragments in {}",
                    config.changelog.dir.display()
                );
            } else {
                for line in &fold.summary {
                    println!("{line}");
                }
                if fold.dry_run {
                    println!("(dry run: nothing written)");
                } else {
                    println!(
                        "estrogen check: folded {} fragment(s) into {}",
                        fold.folded_fragments.len(),
                        config.changelog.file.display()
                    );
                }
            }
        }
        return Ok(EXIT_OK);
    }

    let run_both = !args.prose && !args.changelog;
    let commits = args
        .commits
        .as_ref()
        .and_then(|v| (v.len() == 2).then(|| (v[0].clone(), v[1].clone())));
    let report = run_check(
        &root,
        &config,
        &CheckOptions {
            prose: run_both || args.prose || commits.is_some(),
            changelog: (run_both || args.changelog) && commits.is_none(),
            strict_slop: args.strict_slop,
            commits,
            paths: args.paths.clone(),
        },
    )
    .map_err(Failed::from)?;

    let error_count = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        for diag in &report.diagnostics {
            print_diagnostic(diag);
        }
        if !args.quiet {
            println!(
                "estrogen check: {} file(s), {} commit(s), {} fragment(s), {} issue(s) ({} ms)",
                report.files_checked,
                report.commits_checked,
                report.fragments_checked,
                report.diagnostics.len(),
                report.elapsed_ms
            );
        }
    }

    Ok(if error_count > 0 {
        EXIT_FAILURE
    } else {
        EXIT_OK
    })
}

pub fn handle_tidy(args: &TidyArgs) -> Result<u8, Failed> {
    let root = current_root()?;
    let config = load_config(&root, args.config.as_deref())?;
    let report = run_tidy(
        &root,
        &config,
        &TidyOptions {
            paths: args.paths.clone(),
            fix: args.fix,
            strict_slop: args.strict_slop,
            sort_imports: !args.no_sort_imports,
        },
    )
    .map_err(Failed::from)?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        for err in &report.fmt.errors {
            print_diagnostic(err);
        }
        if !args.fix {
            for file in &report.fmt.changed_files {
                eprintln!("needs formatting: {}", file.display());
            }
        }
        for diag in &report.lint.diagnostics {
            print_diagnostic(diag);
        }
        for diag in &report.check.diagnostics {
            print_diagnostic(diag);
        }
        if !args.quiet {
            let status = if report.ok { "ok" } else { "failed" };
            println!(
                "estrogen tidy ({status}): fmt {} checked/{} changed, lint {} checked/{} errors/{} warnings, check {} issues ({} ms)",
                report.fmt.files_checked,
                report.fmt.files_changed,
                report.lint.files_checked,
                report.lint.errors,
                report.lint.warnings,
                report.check.diagnostics.len(),
                report.elapsed_ms
            );
        }
    }

    Ok(if report.ok { EXIT_OK } else { EXIT_FAILURE })
}
