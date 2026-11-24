//! Run reports.
//!
//! [`FileReport`] records what happened to one file; [`Report`] collects them
//! for a run and answers the two questions the CLI asks: did everything that
//! should be protected get protected, and what do I print. In `--check` mode the
//! CLI exits nonzero when [`Report::has_unprotected`] is true.

use std::path::PathBuf;

use crate::vm::{ChunkShape, StringifiedFunction};
use crate::walk::{FileKind, SkipReason};

/// What estrogen did with one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStatus {
    /// Eligible and obfuscated: a literal/name rewrite was spliced in, or the
    /// chunk was replaced by its VM bytecode.
    Obfuscated,
    /// Eligible and parsed, but no pass changed it: no literal, name or canary,
    /// and no source-map comment. `protected` is false: the file parsed but was
    /// not obfuscated, which is what `--check` flags.
    Unchanged,
    /// Copied into the dist by a `[[vendor]]` input. `obfuscated` is true when it
    /// was obfuscated on the way in, false when it was kept verbatim (a vendored
    /// transport runtime). A verbatim vendored file is intentional, not a miss,
    /// so it is not flagged as unprotected.
    Vendored {
        /// Whether the obfuscation pass ran over it.
        obfuscated: bool,
    },
    /// Not eligible, with the reason from the walk gate.
    Skipped(SkipReason),
}

/// How an obfuscated file was protected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protection {
    /// Compiled to the bytecode VM.
    Vm(ChunkShape),
    /// Literal pool and name passes, with why the VM did not run.
    Literals(Fallback),
    /// The proxy name rename of a `[proxy]` vendor file.
    Proxy,
    /// The HTML or SVG markup pass: inline scripts, text and proxy names.
    Markup,
    /// Minified only (a stylesheet or an image SVG). Size, not protection.
    Minified,
}

/// Why a JS chunk took the literal pool instead of the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fallback {
    /// The VM is off for the run (`vm = false` or `--no-vm`).
    VmOff,
    /// A `no_vm_globs` pattern matched the file.
    NoVmGlob,
    /// The VM declined the chunk, with the reason the compiler gave.
    Declined(String),
}

impl Protection {
    /// A short stable name for the report: `vm`, `vm-classic`, `vm-shared`,
    /// `literals`, `proxy`, `markup` or `minified`.
    pub fn label(&self) -> &'static str {
        match self {
            Protection::Vm(shape) if shape.classic_shell => "vm-classic",
            Protection::Vm(shape) if shape.shared_runtime => "vm-shared",
            Protection::Vm(_) => "vm",
            Protection::Literals(_) => "literals",
            Protection::Proxy => "proxy",
            Protection::Markup => "markup",
            Protection::Minified => "minified",
        }
    }

    /// Whether this is a VM chunk.
    pub fn is_vm(&self) -> bool {
        matches!(self, Protection::Vm(_))
    }
}

impl Fallback {
    /// The reason as report text.
    pub fn reason(&self) -> &str {
        match self {
            Fallback::VmOff => "vm off",
            Fallback::NoVmGlob => "no_vm_globs",
            Fallback::Declined(reason) => reason,
        }
    }
}

/// The outcome for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReport {
    /// The file this reports on.
    pub path: PathBuf,
    /// Its kind by extension.
    pub kind: FileKind,
    /// What estrogen did with it.
    pub status: FileStatus,
    /// The functions this VM chunk turns into strings: their source is kept
    /// as their `toString` text, or, with `function_source` off, they read as
    /// `[native code]`. Empty for any other file.
    pub stringified: Vec<StringifiedFunction>,
    /// For a VM chunk, the names its native wrapper keeps in plain text because
    /// other scripts link to them: a classic script's global declarations and
    /// a module's export names. Empty for any other file.
    pub plain_names: Vec<String>,
    /// How it was protected, for an obfuscated file or a vendored file that
    /// was obfuscated on the way in. `None` otherwise.
    pub protection: Option<Protection>,
    /// For a JS file skipped as already obfuscated in a `require_vm` run,
    /// whether its code is VM output from the earlier run rather than a
    /// literal pool. False for any other file.
    pub earlier_vm: bool,
}

impl FileReport {
    /// A report for an eligible file that was obfuscated.
    pub fn obfuscated(path: impl Into<PathBuf>, kind: FileKind) -> Self {
        FileReport {
            path: path.into(),
            kind,
            status: FileStatus::Obfuscated,
            stringified: Vec::new(),
            plain_names: Vec::new(),
            protection: None,
            earlier_vm: false,
        }
    }

    /// Record how the file was protected.
    pub fn with_protection(mut self, protection: Protection) -> Self {
        self.protection = Some(protection);
        self
    }

    /// A report for an eligible file that parsed but was not changed.
    pub fn unchanged(path: impl Into<PathBuf>, kind: FileKind) -> Self {
        FileReport {
            path: path.into(),
            kind,
            status: FileStatus::Unchanged,
            stringified: Vec::new(),
            plain_names: Vec::new(),
            protection: None,
            earlier_vm: false,
        }
    }

    /// A report for a file that was skipped, with the reason.
    pub fn skipped(path: impl Into<PathBuf>, kind: FileKind, reason: SkipReason) -> Self {
        FileReport {
            path: path.into(),
            kind,
            status: FileStatus::Skipped(reason),
            stringified: Vec::new(),
            plain_names: Vec::new(),
            protection: None,
            earlier_vm: false,
        }
    }

    /// A report for a file copied in by a `[[vendor]]` input. `obfuscated` is
    /// true when the obfuscation pass ran over it, false when it was kept
    /// verbatim.
    pub fn vendored(path: impl Into<PathBuf>, kind: FileKind, obfuscated: bool) -> Self {
        FileReport {
            path: path.into(),
            kind,
            status: FileStatus::Vendored { obfuscated },
            stringified: Vec::new(),
            plain_names: Vec::new(),
            protection: None,
            earlier_vm: false,
        }
    }

    /// Record whether a JS file skipped as already obfuscated is VM output.
    pub fn with_earlier_vm(mut self, vm: bool) -> Self {
        self.earlier_vm = vm;
        self
    }

    /// Whether this file was considered for processing (not skipped).
    pub fn is_eligible(&self) -> bool {
        !matches!(self.status, FileStatus::Skipped(_))
    }

    /// Whether this file was actually obfuscated: an obfuscated chunk, or a
    /// vendored file that was obfuscated on the way in.
    pub fn is_protected(&self) -> bool {
        matches!(
            self.status,
            FileStatus::Obfuscated | FileStatus::Vendored { obfuscated: true }
        )
    }

    /// Whether this file should have been protected but was not: eligible, yet
    /// left unchanged. A skipped or verbatim-vendored file is deliberate, so
    /// only an unchanged eligible file counts. This is what `--check` fails on.
    pub fn is_unprotected(&self) -> bool {
        matches!(self.status, FileStatus::Unchanged)
    }

    /// Whether a `--check` over a finished output directory fails this file:
    /// it is unprotected, or a run would still obfuscate it. estrogen's own
    /// output comes back skipped as already obfuscated, so a file the check
    /// would obfuscate is one that never went through a run.
    pub fn fails_check(&self) -> bool {
        matches!(self.status, FileStatus::Unchanged | FileStatus::Obfuscated)
    }
}

/// Every file's outcome for one run, plus the roots that were walked.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// The input directories this run walked.
    pub roots: Vec<PathBuf>,
    /// One entry per file seen, in walk order.
    pub files: Vec<FileReport>,
}

impl Report {
    /// An empty report for the given roots.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Report {
            roots,
            files: Vec::new(),
        }
    }

    /// Record one file's outcome.
    pub fn push(&mut self, file: FileReport) {
        self.files.push(file);
    }

    /// Merge another report's files into this one. The roots are kept as is.
    pub fn absorb(&mut self, other: Report) {
        self.files.extend(other.files);
    }

    /// How many files were seen in total, processed or not.
    pub fn total(&self) -> usize {
        self.files.len()
    }

    /// How many files were obfuscated in place (app chunks and shells). A
    /// vendored file that was obfuscated on the way in is counted by
    /// [`vendored`](Self::vendored), not here, so the two do not overlap.
    pub fn obfuscated(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.status, FileStatus::Obfuscated))
            .count()
    }

    /// How many eligible files were left unchanged.
    pub fn unchanged(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.status, FileStatus::Unchanged))
            .count()
    }

    /// How many files were skipped.
    pub fn skipped(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.status, FileStatus::Skipped(_)))
            .count()
    }

    /// How many files were copied in by a `[[vendor]]` input.
    pub fn vendored(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.status, FileStatus::Vendored { .. }))
            .count()
    }

    /// The eligible files that were not protected, if any. `--check` reports
    /// these and the run exits nonzero when the list is not empty.
    pub fn unprotected(&self) -> Vec<&FileReport> {
        self.files.iter().filter(|f| f.is_unprotected()).collect()
    }

    /// The files a `--check` fails, in walk order: see
    /// [`FileReport::fails_check`].
    pub fn check_failures(&self) -> Vec<&FileReport> {
        self.files.iter().filter(|f| f.fails_check()).collect()
    }

    /// Whether any eligible file went unprotected.
    pub fn has_unprotected(&self) -> bool {
        self.files.iter().any(|f| f.is_unprotected())
    }

    /// The JS files that were protected but not by the VM: a literal-pool
    /// fallback or a proxy rename, from this run or, for a file skipped as
    /// already obfuscated, from the earlier one. `--require-vm` fails on these.
    pub fn not_vm(&self) -> Vec<&FileReport> {
        self.files
            .iter()
            .filter(|f| f.kind == FileKind::Js)
            .filter(|f| {
                if f.is_protected() {
                    !f.protection.as_ref().is_some_and(Protection::is_vm)
                } else {
                    f.status == FileStatus::Skipped(SkipReason::AlreadyProcessed) && !f.earlier_vm
                }
            })
            .collect()
    }

    /// How many functions VM chunks turn into strings, across the run.
    pub fn stringified(&self) -> usize {
        self.files.iter().map(|f| f.stringified.len()).sum()
    }

    /// The files that were obfuscated, in walk order.
    pub fn protected_files(&self) -> impl Iterator<Item = &FileReport> {
        self.files.iter().filter(|f| f.is_protected())
    }
}

/// A gate that failed a run that otherwise completed, for the JSON report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateFailure {
    /// The gate: `unprotected`, `require-vm` or `max-function-source`.
    pub gate: &'static str,
    /// The exit code the CLI uses for it.
    pub exit: u8,
    /// One line on what failed.
    pub message: String,
    /// The files that failed it, if it is about files.
    pub paths: Vec<PathBuf>,
}

/// The version of the JSON run report's shape. It goes up when a field
/// changes meaning or goes away; new fields do not change it.
pub const REPORT_JSON_VERSION: u32 = 1;

/// The JSON run report `--report` writes. `report` is `None` when an error
/// stopped the run before it finished; `error` is that error. `gates` lists
/// each gate a finished run failed.
pub fn run_json(
    report: Option<&Report>,
    error: Option<&crate::Error>,
    gates: &[GateFailure],
) -> serde_json::Value {
    use serde_json::{json, Value};
    let path = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
    let files: Vec<Value> = report
        .map(|r| r.files.iter().map(|f| file_json(f, &path)).collect())
        .unwrap_or_default();
    let summary = report.map(|r| {
        json!({
            "total": r.total(),
            "obfuscated": r.obfuscated(),
            "vendored": r.vendored(),
            "unchanged": r.unchanged(),
            "skipped": r.skipped(),
            "vm": r.files.iter().filter(|f| f.protection.as_ref().is_some_and(Protection::is_vm)).count(),
            "notVm": r.not_vm().len(),
            "stringified": r.stringified(),
        })
    });
    let error = error.map(|e| {
        let mut leaks = Vec::new();
        collect_leaks(e, &path, &mut leaks);
        json!({
            "kind": if e.is_canary() { "canary" } else { "error" },
            "message": e.to_string(),
            "canaries": leaks,
        })
    });
    let gates: Vec<Value> = gates
        .iter()
        .map(|g| {
            json!({
                "gate": g.gate,
                "exit": g.exit,
                "message": g.message,
                "paths": g.paths.iter().map(|p| path(p)).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "version": REPORT_JSON_VERSION,
        "estrogen": env!("CARGO_PKG_VERSION"),
        "ok": error.is_none() && gates.is_empty(),
        "roots": report.map(|r| r.roots.iter().map(|p| path(p)).collect::<Vec<_>>()),
        "summary": summary,
        "files": files,
        "error": error,
        "gates": gates,
    })
}

fn file_json(f: &FileReport, path: &dyn Fn(&std::path::Path) -> String) -> serde_json::Value {
    use serde_json::json;
    let kind = match f.kind {
        FileKind::Js => "js",
        FileKind::Html => "html",
        FileKind::Svg => "svg",
        FileKind::Wasm => "wasm",
        FileKind::Other => "other",
    };
    let (status, skip) = match &f.status {
        FileStatus::Obfuscated => ("obfuscated", None),
        FileStatus::Unchanged => ("unchanged", None),
        FileStatus::Vendored { obfuscated: true } => ("vendored", None),
        FileStatus::Vendored { obfuscated: false } => ("verbatim", None),
        FileStatus::Skipped(reason) => ("skipped", Some(skip_reason_label(*reason))),
    };
    let fallback = match &f.protection {
        Some(Protection::Literals(why)) => Some(why.reason()),
        _ => None,
    };
    let stringified: Vec<_> = f
        .stringified
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "line": s.line,
                "column": s.column,
                "via": s.via,
                "kept": s.kept,
            })
        })
        .collect();
    json!({
        "path": path(&f.path),
        "kind": kind,
        "status": status,
        "protection": f.protection.as_ref().map(Protection::label),
        "fallback": fallback,
        "skip": skip,
        "stringified": stringified,
        "plainNames": f.plain_names,
    })
}

fn collect_leaks(
    e: &crate::Error,
    path: &dyn Fn(&std::path::Path) -> String,
    out: &mut Vec<serde_json::Value>,
) {
    use serde_json::json;
    match e {
        crate::Error::Canary { path: p, literal } => {
            out.push(json!({ "path": path(p), "canary": literal, "form": "plain" }));
        }
        crate::Error::CanaryEncoded {
            path: p,
            literal,
            form,
        } => out.push(json!({ "path": path(p), "canary": literal, "form": form })),
        crate::Error::CanaryScan { path: p, message } => {
            out.push(json!({ "path": path(p), "canary": null, "form": null, "message": message }));
        }
        crate::Error::Canaries(all) | crate::Error::Many(all) => {
            all.iter().for_each(|e| collect_leaks(e, path, out))
        }
        _ => {}
    }
}

/// A human-readable name for a skip reason, for report lines.
pub fn skip_reason_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::SourceMap => "source map",
        SkipReason::Policy => "not a processed type",
        SkipReason::AlreadyProcessed => "already obfuscated",
        SkipReason::NothingToHide => "nothing to hide",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_with(files: Vec<FileReport>) -> Report {
        let mut r = Report::new(vec![PathBuf::from("dist")]);
        for f in files {
            r.push(f);
        }
        r
    }

    #[test]
    fn counts_add_up() {
        let r = report_with(vec![
            FileReport::obfuscated("a.js", FileKind::Js),
            FileReport::unchanged("b.js", FileKind::Js),
            FileReport::skipped("c.css", FileKind::Other, SkipReason::Policy),
            FileReport::skipped("d.js.map", FileKind::Other, SkipReason::SourceMap),
        ]);
        assert_eq!(r.total(), 4);
        assert_eq!(r.obfuscated(), 1);
        assert_eq!(r.unchanged(), 1);
        assert_eq!(r.skipped(), 2);
    }

    #[test]
    fn unchanged_eligible_file_is_unprotected() {
        let r = report_with(vec![FileReport::unchanged("b.js", FileKind::Js)]);
        assert!(r.has_unprotected());
        assert_eq!(r.unprotected().len(), 1);
    }

    #[test]
    fn obfuscated_file_is_protected() {
        let r = report_with(vec![FileReport::obfuscated("a.js", FileKind::Js)]);
        assert!(!r.has_unprotected());
        assert_eq!(r.obfuscated(), 1);
    }

    #[test]
    fn a_check_fails_files_a_run_would_still_obfuscate() {
        let r = report_with(vec![
            FileReport::obfuscated("a.js", FileKind::Js),
            FileReport::unchanged("b.js", FileKind::Js),
            FileReport::skipped("c.js", FileKind::Js, SkipReason::AlreadyProcessed),
            FileReport::vendored("d.js", FileKind::Js, true),
        ]);
        let failed: Vec<_> = r.check_failures().iter().map(|f| f.path.clone()).collect();
        assert_eq!(failed, [PathBuf::from("a.js"), PathBuf::from("b.js")]);
    }

    #[test]
    fn skipped_files_are_not_unprotected() {
        let r = report_with(vec![
            FileReport::skipped("c.css", FileKind::Other, SkipReason::Policy),
            FileReport::skipped("d.js.map", FileKind::Other, SkipReason::SourceMap),
        ]);
        assert!(!r.has_unprotected());
    }

    #[test]
    fn the_json_report_names_each_file_and_its_protection() {
        use crate::vm::ChunkShape;
        let r = report_with(vec![
            FileReport::obfuscated("a.js", FileKind::Js).with_protection(Protection::Vm(
                ChunkShape {
                    classic_shell: true,
                    shared_runtime: false,
                },
            )),
            FileReport::obfuscated("b.js", FileKind::Js).with_protection(Protection::Literals(
                Fallback::Declined("decorated class".to_string()),
            )),
            FileReport::skipped("c.css", FileKind::Other, SkipReason::NothingToHide),
        ]);
        let json = run_json(Some(&r), None, &[]);
        assert_eq!(json["ok"], true);
        assert_eq!(json["summary"]["vm"], 1);
        assert_eq!(json["summary"]["notVm"], 1);
        assert_eq!(json["files"][0]["protection"], "vm-classic");
        assert_eq!(json["files"][1]["protection"], "literals");
        assert_eq!(json["files"][1]["fallback"], "decorated class");
        assert_eq!(json["files"][2]["status"], "skipped");
        assert_eq!(json["files"][2]["skip"], "nothing to hide");
        assert_eq!(r.not_vm().len(), 1);
        assert_eq!(r.not_vm()[0].path, PathBuf::from("b.js"));
    }

    #[test]
    fn the_json_report_lists_every_canary_leak() {
        let err = crate::Error::Canaries(vec![
            crate::Error::Canary {
                path: PathBuf::from("dist/a.js"),
                literal: "secret".to_string(),
            },
            crate::Error::CanaryEncoded {
                path: PathBuf::from("dist/b.html"),
                literal: "secret".to_string(),
                form: "base64".to_string(),
            },
        ]);
        let json = run_json(None, Some(&err), &[]);
        assert_eq!(json["ok"], false);
        assert_eq!(json["error"]["kind"], "canary");
        assert_eq!(json["error"]["canaries"][0]["path"], "dist/a.js");
        assert_eq!(json["error"]["canaries"][0]["form"], "plain");
        assert_eq!(json["error"]["canaries"][1]["form"], "base64");
        assert!(json["files"].as_array().unwrap().is_empty());
    }

    #[test]
    fn the_json_report_lists_canary_leaks_among_other_failures() {
        let err = crate::Error::Many(vec![
            crate::Error::Canary {
                path: PathBuf::from("dist/a.js"),
                literal: "secret".to_string(),
            },
            crate::Error::Proxy {
                message: "dist/b.css: carries a proxy name".to_string(),
            },
        ]);
        let json = run_json(None, Some(&err), &[]);
        assert_eq!(json["error"]["kind"], "error");
        assert_eq!(json["error"]["canaries"][0]["path"], "dist/a.js");
        assert_eq!(json["error"]["canaries"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn absorb_merges_files() {
        let mut a = report_with(vec![FileReport::obfuscated("a.js", FileKind::Js)]);
        let b = report_with(vec![FileReport::unchanged("b.js", FileKind::Js)]);
        a.absorb(b);
        assert_eq!(a.total(), 2);
    }
}
