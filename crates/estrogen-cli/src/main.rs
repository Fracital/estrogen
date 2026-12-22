//! The `estrogen` binary.
//!
//! estrogen rewrites an already-built output directory in place, hiding the
//! sensitive plaintext a site commits to not shipping verbatim. This front end
//! parses the arguments, loads the config and its overrides, walks each
//! directory through [`estrogen_core`], prints a report, and sets the exit code.
//! It fails closed: any file estrogen cannot handle aborts the run with a
//! nonzero exit.

mod cli;
mod tidy_cmd;
mod warning;
mod watch;

use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::Parser;
use estrogen_core::report::{run_json, skip_reason_label, FileStatus, GateFailure, Protection};
use estrogen_core::{Obfuscator, Report};

use cli::Cli;

/// Exit code for a run that completed with everything protected.
const EXIT_OK: u8 = 0;
/// Exit code for a failure: a parse error, a file that cannot be handled, or bad
/// arguments reaching the run.
const EXIT_FAILURE: u8 = 1;
/// Exit code for `--check` when something is unprotected.
const EXIT_UNPROTECTED: u8 = 2;
/// Exit code for a canary found in the output, plain or encoded.
const EXIT_CANARY: u8 = 3;
/// Exit code for `--require-vm` when a JS chunk is not a VM chunk.
const EXIT_NOT_VM: u8 = 4;
/// Exit code for `--max-function-source` when VM chunks stringify too many
/// functions.
const EXIT_FUNCTION_SOURCE: u8 = 5;

/// A run that stopped, with its exit code and message.
struct Failed {
    code: u8,
    message: String,
}

impl From<String> for Failed {
    fn from(message: String) -> Self {
        Failed {
            code: EXIT_FAILURE,
            message,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(Failed { code, message }) => {
            // One line per failure, each prefixed, so a run that failed in
            // several files names every one of them.
            for line in message.lines() {
                eprintln!("estrogen: {line}");
            }
            ExitCode::from(code)
        }
    }
}

/// Load options, run the obfuscator over every directory, print the report, and
/// return the exit code. Errors come back as a message for `main` to print.
fn run(cli: &Cli) -> Result<u8, Failed> {
    match &cli.command {
        Some(cli::Command::Lint(args)) => return tidy_cmd::handle_lint(args),
        Some(cli::Command::Fmt(args)) => return tidy_cmd::handle_fmt(args),
        Some(cli::Command::Check(args)) => return tidy_cmd::handle_check(args),
        Some(cli::Command::Tidy(args)) => return tidy_cmd::handle_tidy(args),
        Some(cli::Command::Build { .. }) | None => {}
    }

    let common = cli.common();
    let dirs = cli.dirs();
    if dirs.is_empty() {
        return Err("no directory given; pass one or more built directories"
            .to_string()
            .into());
    }

    // A report from an earlier run must not read as this one's if this run
    // stops before it writes one (a config error, say).
    let report_path = common.report.clone();
    if let Some(path) = &report_path {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(
                    format!("could not remove the old report {}: {e}", path.display()).into(),
                )
            }
        }
    }
    let options = cli.build_options().map_err(|e| e.to_string())?;
    if options.out_dir.is_some() && dirs.len() > 1 {
        return Err("--out-dir accepts a single input directory"
            .to_string()
            .into());
    }
    let check = options.check;
    let require_vm = options.require_vm;
    let max_function_source = options.max_function_source;
    let warn_function_source = options.function_source_warning;
    let quiet = common.quiet;
    let verbose = common.verbose;

    let obf = Obfuscator::new(options).map_err(|e| e.to_string())?;
    let is_build = cli.is_build();

    // Watch mode re-runs the pass on each debounced change and does not return
    // until the process is stopped with Ctrl-C.
    if common.watch {
        let paths = watch::watch_paths(&obf, &dirs, is_build);
        if paths.is_empty() {
            return Err("no existing directory to watch".to_string().into());
        }
        if !quiet {
            println!(
                "estrogen: watching {} path(s); press Ctrl-C to stop",
                paths.len()
            );
        }
        let never_stop = AtomicBool::new(false);
        watch::watch(
            &obf,
            &dirs,
            is_build,
            &paths,
            watch::DEBOUNCE,
            &never_stop,
            |result| match result {
                Ok(report) => {
                    if !quiet {
                        print_report(report, verbose);
                    }
                    if warn_function_source {
                        warning::print(report);
                    }
                }
                Err(message) => eprintln!("estrogen: {message}"),
            },
        )?;
        return Ok(EXIT_OK);
    }

    // `build` vendors the configured inputs into each dist, then obfuscates; the
    // default run only obfuscates what is already there.
    let result = if is_build {
        let mut combined = Report::new(dirs.clone());
        dirs.iter()
            .try_for_each(|dir| obf.build(dir).map(|r| combined.absorb(r)))
            .map(|()| combined)
    } else {
        obf.obfuscate_dirs(&dirs)
    };
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            if let Some(path) = &report_path {
                write_json(path, &run_json(None, Some(&error), &[]))?;
            }
            let code = if error.is_canary() {
                EXIT_CANARY
            } else {
                EXIT_FAILURE
            };
            // A run that fails writes nothing, and the message says so; under
            // --check nothing is ever written, so the clause would mislead.
            let mut message = error.to_string();
            if check {
                message = message.replacen(", so no file was written:", ":", 1);
            }
            return Err(Failed { code, message });
        }
    };

    if !quiet {
        print_report(&report, verbose);
    }
    // A warning, so it prints under --quiet too; only its own toggle hides it.
    if warn_function_source {
        warning::print(&report);
    }

    let gates = gates(&report, check, require_vm, max_function_source);
    if let Some(path) = &report_path {
        write_json(path, &run_json(Some(&report), None, &gates))?;
    }
    for gate in &gates {
        // The --check line has always followed --quiet; the opt-in gates are
        // errors and always print.
        if gate.gate == "unprotected" && quiet {
            continue;
        }
        eprintln!("estrogen: {}", gate.message);
        for path in &gate.paths {
            let file = report.files.iter().find(|f| &f.path == path);
            let why = if gate.gate == "unprotected" {
                match file.map(|f| &f.status) {
                    Some(FileStatus::Obfuscated) => "  (not obfuscated yet)".to_string(),
                    _ => "  (no pass would change it)".to_string(),
                }
            } else if file.is_some_and(|f| matches!(f.status, FileStatus::Skipped(_))) {
                "  (skipped as already obfuscated, not VM output)".to_string()
            } else {
                file.and_then(|f| f.protection.as_ref())
                    .map(protection_note)
                    .unwrap_or_default()
            };
            eprintln!("  {}{why}", display_path(path));
        }
    }
    Ok(gates.first().map_or(EXIT_OK, |g| g.exit))
}

/// The gates a finished run fails, in exit code order: `--check` with an
/// unprotected file, `--require-vm` with a non-VM chunk, and
/// `--max-function-source` over its cap.
fn gates(
    report: &Report,
    check: bool,
    require_vm: bool,
    max_function_source: Option<usize>,
) -> Vec<GateFailure> {
    let mut out = Vec::new();
    if check {
        // A file this check would obfuscate fails it as well as one no pass
        // would change: over a finished output directory both mean the file
        // is not protected, since estrogen's own output is skipped.
        let failed = report.check_failures();
        if !failed.is_empty() {
            let paths: Vec<_> = failed.iter().map(|f| f.path.clone()).collect();
            out.push(GateFailure {
                gate: "unprotected",
                exit: EXIT_UNPROTECTED,
                message: format!("--check: {} file(s) are unprotected", paths.len()),
                paths,
            });
        }
    }
    if require_vm {
        let paths: Vec<_> = report.not_vm().iter().map(|f| f.path.clone()).collect();
        if !paths.is_empty() {
            out.push(GateFailure {
                gate: "require-vm",
                exit: EXIT_NOT_VM,
                message: format!("--require-vm: {} JS file(s) are not VM chunks", paths.len()),
                paths,
            });
        }
    }
    if let Some(max) = max_function_source {
        let count = report.stringified();
        if count > max {
            let paths = report
                .files
                .iter()
                .filter(|f| !f.stringified.is_empty())
                .map(|f| f.path.clone())
                .collect();
            out.push(GateFailure {
                gate: "max-function-source",
                exit: EXIT_FUNCTION_SOURCE,
                message: format!(
                    "--max-function-source {max}: VM chunks turn {count} function(s) into strings"
                ),
                paths,
            });
        }
    }
    out
}

/// Write the JSON run report.
fn write_json(path: &Path, json: &impl std::fmt::Display) -> Result<(), Failed> {
    std::fs::write(path, format!("{json}\n"))
        .map_err(|e| format!("could not write the report to {}: {e}", path.display()).into())
}

/// The protection of a file for a report line: `  (vm)`, or
/// `  (literals: <why the VM did not run>)`.
fn protection_note(protection: &Protection) -> String {
    match protection {
        Protection::Literals(why) => format!("  (literals: {})", why.reason()),
        other => format!("  ({})", other.label()),
    }
}

/// Print the run summary, and per-file lines when `verbose` is set.
fn print_report(report: &Report, verbose: bool) {
    if verbose {
        for file in &report.files {
            let path = display_path(&file.path);
            match &file.status {
                FileStatus::Obfuscated => {
                    let note = file.protection.as_ref().map(protection_note);
                    println!("  obfuscated  {path}{}", note.unwrap_or_default());
                }
                FileStatus::Unchanged => {
                    println!("  unchanged   {path}");
                }
                FileStatus::Vendored { obfuscated } => {
                    let how = if *obfuscated {
                        "obfuscated"
                    } else {
                        "verbatim"
                    };
                    println!("  vendored    {path}  ({how})");
                }
                FileStatus::Skipped(reason) => {
                    println!("  skipped     {path}  ({})", skip_reason_label(*reason));
                }
            }
        }
    }

    println!(
        "estrogen: {} file(s): {} obfuscated, {} vendored, {} unchanged, {} skipped",
        report.total(),
        report.obfuscated(),
        report.vendored(),
        report.unchanged(),
        report.skipped()
    );

    if report.obfuscated() == 0 && report.unchanged() > 0 {
        println!(
            "estrogen: {} eligible file(s) had nothing to rewrite and were left \
             unchanged, not protected",
            report.unchanged()
        );
    }
}

/// A path for display, relative where it reads cleanly, else as given.
fn display_path(path: &Path) -> String {
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use estrogen_core::report::FileReport;
    use estrogen_core::walk::{FileKind, SkipReason};
    use std::path::PathBuf;

    fn report(files: Vec<FileReport>) -> Report {
        let mut r = Report::new(vec![PathBuf::from("dist")]);
        r.files = files;
        r
    }

    #[test]
    fn check_fails_a_raw_script_a_run_would_obfuscate() {
        let r = report(vec![
            FileReport::obfuscated("zz.js", FileKind::Js),
            FileReport::skipped("app.js", FileKind::Js, SkipReason::AlreadyProcessed),
        ]);
        let failed = gates(&r, true, false, None);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].exit, EXIT_UNPROTECTED);
        assert_eq!(failed[0].paths, [PathBuf::from("zz.js")]);
        // The same report from a real run is a success.
        assert!(gates(&r, false, false, None).is_empty());
    }

    #[test]
    fn require_vm_fails_a_skipped_literal_pool_and_passes_a_skipped_vm_chunk() {
        let r = report(vec![
            FileReport::skipped("vm.js", FileKind::Js, SkipReason::AlreadyProcessed)
                .with_earlier_vm(true),
            FileReport::skipped("pool.js", FileKind::Js, SkipReason::AlreadyProcessed),
            FileReport::skipped("app.css", FileKind::Other, SkipReason::Policy),
        ]);
        let failed = gates(&r, false, true, None);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].exit, EXIT_NOT_VM);
        assert_eq!(failed[0].paths, [PathBuf::from("pool.js")]);
        assert!(gates(&r, false, false, None).is_empty());
    }

    #[test]
    fn check_passes_finished_output() {
        let r = report(vec![
            FileReport::skipped("app.js", FileKind::Js, SkipReason::AlreadyProcessed),
            FileReport::vendored("lib.js", FileKind::Js, true),
        ]);
        assert!(gates(&r, true, false, None).is_empty());
    }
}
