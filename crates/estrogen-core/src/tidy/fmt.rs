//! Native Rust formatter and deterministic ES module import sorter.
//!
//! Replaces `prettier` and `@ianvs/prettier-plugin-sort-imports` with a zero-Node
//! pass over JS/TS/JSX/TSX, JSON, CSS, HTML, Markdown, YAML, and TOML files.
//!
//! For JS/TS/JSX/TSX files, edits are computed from OXC AST byte spans and
//! spliced with [`crate::edit::EditSet`] so untouched code and comments stay
//! verbatim. Every formatting path is strictly idempotent.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::Instant;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    CommentKind, ImportDeclaration, ImportDeclarationSpecifier, ImportOrExportKind, ImportPhase,
    JSXAttribute, JSXAttributeValue, ModuleExportName, Program, Statement, StringLiteral,
    TemplateLiteral,
};
use oxc_ast_visit::{walk, Visit};
use oxc_diagnostics::Severity as OxcSeverity;
use oxc_parser::Parser;
use oxc_span::SourceType;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::edit::{Edit, EditSet};

use super::config::{collect_files, Diagnostic, Severity, TidyConfig};

/// Extensions handled by [`run_fmt`] and [`format_source`].
const FORMATTABLE_EXTS: &[&str] = &[
    "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "json", "css", "html", "md", "yml",
    "yaml", "toml",
];

/// Options for running the native formatter via [`run_fmt`].
#[derive(Debug, Clone, Default)]
pub struct FmtOptions {
    /// Specific files or directories to format. When empty, formats all
    /// matching files under the workspace root.
    pub paths: Vec<PathBuf>,
    /// Write formatted output back to disk when `true`; check-only when `false`.
    pub write: bool,
    /// Optional override for import sorting (`Some(true)` forces sorting,
    /// `Some(false)` disables it, `None` defers to `config.fmt.sort_imports`).
    pub sort_imports: Option<bool>,
}

/// Summary of a formatting run returned by [`run_fmt`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FmtReport {
    /// Total number of candidate files inspected.
    pub files_checked: usize,
    /// Number of files whose formatted output differed from the input.
    pub files_changed: usize,
    /// Sorted list of paths that changed (or would change in check mode).
    pub changed_files: Vec<PathBuf>,
    /// Parse, formatting, or I/O errors encountered during the run.
    pub errors: Vec<Diagnostic>,
    /// Wall-clock duration of the run in milliseconds.
    pub elapsed_ms: u64,
}

/// Classification of a file path by formatting strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatKind {
    /// JavaScript, TypeScript, JSX, or TSX parsed with the given OXC source type.
    JsTs(SourceType),
    /// Strict JSON parsed and pretty-printed via `serde_json`.
    Json,
    /// Markdown with two-space hard line breaks preserved.
    Markdown,
    /// Plain text formats (CSS, HTML, YAML, TOML) with newline and whitespace hygiene.
    TextHygiene,
    /// Unrecognized extension; returned unchanged.
    Unsupported,
}

/// Determine the formatting strategy for `path` from its lowercase extension.
fn classify_path(path: &Path) -> FormatKind {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return FormatKind::Unsupported;
    };
    match ext.to_ascii_lowercase().as_str() {
        "js" | "mjs" => FormatKind::JsTs(SourceType::mjs()),
        "cjs" => FormatKind::JsTs(SourceType::cjs()),
        "jsx" => FormatKind::JsTs(SourceType::jsx()),
        "ts" | "mts" | "cts" => FormatKind::JsTs(SourceType::ts()),
        "tsx" => FormatKind::JsTs(SourceType::tsx()),
        "json" => FormatKind::Json,
        "md" => FormatKind::Markdown,
        "css" | "html" | "yml" | "yaml" | "toml" => FormatKind::TextHygiene,
        _ => FormatKind::Unsupported,
    }
}

/// Format all matching files under `root` (or `opts.paths`) in parallel.
///
/// When `opts.write` is `true`, changed files are written back to disk in place.
/// When `opts.write` is `false`, files are checked without modifying disk and
/// `changed_files` lists every path that would change.
pub fn run_fmt(root: &Path, config: &TidyConfig, opts: &FmtOptions) -> Result<FmtReport, String> {
    let start = Instant::now();
    let files = collect_files(&opts.paths, root, &config.ignores, FORMATTABLE_EXTS);
    let files_checked = files.len();

    let outcomes: Vec<FileFmtOutcome> = files
        .par_iter()
        .map(|path| process_file(path, config, opts))
        .collect();

    let mut changed_files = Vec::new();
    let mut errors = Vec::new();

    for outcome in outcomes {
        match outcome {
            FileFmtOutcome::Unchanged => {}
            FileFmtOutcome::Changed(path) => changed_files.push(path),
            FileFmtOutcome::Error(diag) => errors.push(diag),
        }
    }

    changed_files.sort();
    errors.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then(a.line.cmp(&b.line))
            .then(a.col.cmp(&b.col))
            .then(a.message.cmp(&b.message))
    });

    let files_changed = changed_files.len();
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(FmtReport {
        files_checked,
        files_changed,
        changed_files,
        errors,
        elapsed_ms,
    })
}

/// Outcome of formatting a single file inside [`run_fmt`].
enum FileFmtOutcome {
    Unchanged,
    Changed(PathBuf),
    Error(Diagnostic),
}

/// Read, format, and optionally write back a single file.
fn process_file(path: &Path, config: &TidyConfig, opts: &FmtOptions) -> FileFmtOutcome {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(err) => {
            return FileFmtOutcome::Error(make_error(
                path,
                0,
                0,
                "fmt/io",
                format!("failed to read file: {err}"),
            ));
        }
    };
    let Ok(original) = String::from_utf8(bytes) else {
        // Skip non-UTF-8 files (such as windows-1250 encoding fixtures).
        return FileFmtOutcome::Unchanged;
    };

    let formatted = match format_source(path, &original, config, opts.sort_imports) {
        Ok(out) => out,
        Err(diag) => return FileFmtOutcome::Error(diag),
    };

    if formatted == original {
        return FileFmtOutcome::Unchanged;
    }

    if opts.write {
        if let Err(err) = std::fs::write(path, &formatted) {
            return FileFmtOutcome::Error(make_error(
                path,
                0,
                0,
                "fmt/io",
                format!("failed to write formatted file: {err}"),
            ));
        }
    }

    FileFmtOutcome::Changed(path.to_path_buf())
}

/// Format a single file's source text without touching the filesystem.
///
/// The file extension of `path` selects the formatter (JS/TS/JSX/TSX, JSON,
/// Markdown, or CSS/HTML/YAML/TOML). Unrecognized extensions are returned
/// unchanged. `sort_imports_override` overrides `config.fmt.sort_imports` when
/// `Some`.
pub fn format_source(
    path: &Path,
    source: &str,
    config: &TidyConfig,
    sort_imports_override: Option<bool>,
) -> Result<String, Diagnostic> {
    match classify_path(path) {
        FormatKind::JsTs(source_type) => {
            let sort_imports = sort_imports_override.unwrap_or(config.fmt.sort_imports);
            format_js_ts(path, source, source_type, config, sort_imports)
        }
        FormatKind::Json => format_json(path, source, config),
        FormatKind::Markdown => Ok(format_text_hygiene(source, config, true)),
        FormatKind::TextHygiene => Ok(format_text_hygiene(source, config, false)),
        FormatKind::Unsupported => Ok(source.to_string()),
    }
}

/// Construct a standard error-severity [`Diagnostic`].
fn make_error(
    path: &Path,
    line: usize,
    col: usize,
    rule: &str,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        file: path.to_path_buf(),
        line,
        col,
        rule: rule.to_string(),
        severity: Severity::Error,
        message: message.into(),
        fixable: false,
    }
}

/// Convert a UTF-8 byte offset into 1-based `(line, col)` coordinates.
fn byte_offset_to_line_col(source: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(source.len());
    let prefix = &source[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = match prefix.rfind('\n') {
        Some(nl) => prefix[nl + 1..].chars().count() + 1,
        None => prefix.chars().count() + 1,
    };
    (line, col)
}

/// Normalize CRLF and stray CR line endings to LF.
fn normalize_line_endings(source: &str) -> String {
    if !source.contains('\r') {
        return source.to_string();
    }
    source.replace("\r\n", "\n").replace('\r', "\n")
}

/// Ensure a non-empty document ends with a single `\n` when configured.
fn finalize_trailing_newline(mut text: String, trailing_newline: bool) -> String {
    if !trailing_newline {
        return text;
    }
    while text.ends_with("\n\n") {
        text.pop();
    }
    if text == "\n" {
        text.clear();
        return text;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Format JSON using `serde_json::ser::PrettyFormatter`.
fn format_json(path: &Path, source: &str, config: &TidyConfig) -> Result<String, Diagnostic> {
    let value: serde_json::Value = serde_json::from_str(source).map_err(|err| {
        make_error(
            path,
            err.line(),
            err.column(),
            "fmt/json-parse",
            err.to_string(),
        )
    })?;

    let tab_width = config.fmt.tab_width.max(1);
    let space_indent = vec![b' '; tab_width];
    let indent: &[u8] = if config.fmt.use_tabs {
        b"\t"
    } else {
        &space_indent
    };

    let mut buf = Vec::with_capacity(source.len());
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent);
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    serde::Serialize::serialize(&value, &mut ser).map_err(|err| {
        make_error(
            path,
            0,
            0,
            "fmt/json-serialize",
            format!("failed to format JSON: {err}"),
        )
    })?;

    let mut out = String::from_utf8(buf).map_err(|err| {
        make_error(
            path,
            0,
            0,
            "fmt/json-utf8",
            format!("invalid UTF-8 produced during JSON formatting: {err}"),
        )
    })?;

    if config.fmt.trailing_newline && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// Format plain text files (CSS, HTML, Markdown, YAML, TOML) with line ending
/// and trailing whitespace hygiene.
fn format_text_hygiene(source: &str, config: &TidyConfig, preserve_md_hard_breaks: bool) -> String {
    let normalized = normalize_line_endings(source);
    if normalized.is_empty() {
        return normalized;
    }

    let had_trailing_nl = normalized.ends_with('\n');
    let mut out = String::with_capacity(normalized.len());

    for (idx, raw_line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if config.fmt.trim_trailing_whitespace {
            out.push_str(trim_line_trailing(raw_line, preserve_md_hard_breaks));
        } else {
            out.push_str(raw_line);
        }
    }

    if !had_trailing_nl && !config.fmt.trailing_newline {
        return out;
    }

    finalize_trailing_newline(out, config.fmt.trailing_newline)
}

/// Strip trailing spaces and tabs from a line, preserving Markdown two-space
/// hard line breaks (`  `) when `preserve_md_hard_breaks` is `true`.
fn trim_line_trailing(line: &str, preserve_md_hard_breaks: bool) -> &str {
    if preserve_md_hard_breaks {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if !trimmed.is_empty() && line.ends_with("  ") {
            let suffix = &line[trimmed.len()..];
            // Keep exactly two trailing spaces when the trailing run ends
            // with spaces (not a tab) and has at least two spaces.
            if !suffix.contains('\t') && suffix.len() >= 2 {
                return &line[..trimmed.len() + 2];
            }
        }
        return trimmed;
    }
    line.trim_end_matches([' ', '\t'])
}

/// Format a JS/TS/JSX/TSX source string via OXC AST passes and whitespace hygiene.
fn format_js_ts(
    path: &Path,
    source: &str,
    source_type: SourceType,
    config: &TidyConfig,
    sort_imports: bool,
) -> Result<String, Diagnostic> {
    let mut current = normalize_line_endings(source);
    if current.is_empty() {
        return Ok(current);
    }

    // Pass 1: deterministic import sorting.
    if sort_imports {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &current, source_type).parse();
        if let Some(err) = first_parse_error(path, &current, &parsed.diagnostics) {
            return Err(err);
        }
        let edits = collect_import_sort_edits(&current, &parsed.program, config);
        if !edits.is_empty() {
            current = edits.apply(&current).map_err(|err| {
                make_error(
                    path,
                    0,
                    0,
                    "fmt/edit-splice",
                    format!("import sort edit splice failed: {err}"),
                )
            })?;
        }
    }

    // Pass 2: AST-safe quote normalization + protected span collection.
    let (next, template_spans, block_comment_spans) =
        normalize_quotes_and_collect_spans(path, &current, source_type, config)?;
    current = next;

    // Pass 3: indentation and whitespace hygiene outside template literals and
    // block comments.
    current = apply_js_whitespace_hygiene(&current, config, &template_spans, &block_comment_spans);

    Ok(current)
}

/// Extract the first error-severity OXC parser diagnostic, if any.
fn first_parse_error(
    path: &Path,
    source: &str,
    diagnostics: &[oxc_diagnostics::OxcDiagnostic],
) -> Option<Diagnostic> {
    let err = diagnostics
        .iter()
        .find(|d| d.severity == OxcSeverity::Error)?;
    let (line, col) = err.labels.first().map_or((1, 1), |label| {
        byte_offset_to_line_col(source, label.offset() as usize)
    });
    Some(make_error(path, line, col, "fmt/parse", err.to_string()))
}

/// Canonical import group matching `@ianvs/prettier-plugin-sort-imports`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ImportGroup {
    /// Node built-in modules (`node:*`).
    NodeBuiltin = 0,
    /// Third-party / bare package specifiers.
    ThirdParty = 1,
    /// Parent directory relative imports (`../...`).
    ParentRelative = 2,
    /// Sibling or index relative imports (`./...`).
    SiblingRelative = 3,
}

/// Classify a module specifier into its canonical sort group.
fn classify_import_group(specifier: &str) -> ImportGroup {
    if specifier.starts_with("node:") {
        ImportGroup::NodeBuiltin
    } else if specifier == ".." || specifier.starts_with("../") {
        ImportGroup::ParentRelative
    } else if specifier == "." || specifier.starts_with("./") {
        ImportGroup::SiblingRelative
    } else {
        ImportGroup::ThirdParty
    }
}

/// One named specifier inside `import { ... } from '...'`.
#[derive(Debug, Clone)]
struct NamedImportItem {
    is_type: bool,
    imported_key: String,
    imported_rendered: String,
    imported_is_string: bool,
    local: String,
}

/// Extracted sortable import declaration within a contiguous import run.
#[derive(Debug, Clone)]
struct SortableImport {
    group: ImportGroup,
    specifier: String,
    specifier_lower: String,
    is_type_only: bool,
    original_index: usize,
    has_semi: bool,
    rendered: String,
}

/// Collect byte-range edits for every contiguous sortable run of top-level
/// `ImportDeclaration` statements in `program`.
fn collect_import_sort_edits(source: &str, program: &Program<'_>, config: &TidyConfig) -> EditSet {
    let mut edits = EditSet::new();
    let mut current_run: Vec<&ImportDeclaration<'_>> = Vec::new();

    for stmt in &program.body {
        if let Statement::ImportDeclaration(decl) = stmt {
            // Side-effect imports (`import './polyfill.js'`) have `specifiers == None`
            // and act as execution-order barriers.
            if decl.specifiers.is_none() {
                flush_import_run(source, program, &current_run, config, &mut edits);
                current_run.clear();
                continue;
            }

            if let Some(prev) = current_run.last() {
                let prev_end = prev.span.end as usize;
                let curr_start = decl.span.start as usize;
                let gap = source.get(prev_end..curr_start).unwrap_or("");
                // Any comment or non-whitespace token between imports starts a
                // new section so section header comments and inline comments
                // stay attached to their imports.
                if !gap.bytes().all(|b| b.is_ascii_whitespace()) {
                    flush_import_run(source, program, &current_run, config, &mut edits);
                    current_run.clear();
                }
            }

            current_run.push(decl);
        } else {
            flush_import_run(source, program, &current_run, config, &mut edits);
            current_run.clear();
        }
    }

    flush_import_run(source, program, &current_run, config, &mut edits);
    edits
}

/// Sort and re-emit one contiguous run of sortable `ImportDeclaration` nodes.
fn flush_import_run(
    source: &str,
    program: &Program<'_>,
    run: &[&ImportDeclaration<'_>],
    config: &TidyConfig,
    edits: &mut EditSet,
) {
    if run.is_empty() {
        return;
    }

    let run_start = run[0].span.start as usize;
    let run_end = run[run.len() - 1].span.end as usize;
    let Some(original_slice) = source.get(run_start..run_end) else {
        return;
    };

    let any_semi = run.iter().any(|decl| {
        source
            .get(decl.span.start as usize..decl.span.end as usize)
            .is_some_and(|raw| raw.trim_end().ends_with(';'))
    });

    let mut items: Vec<SortableImport> = Vec::with_capacity(run.len());
    for (idx, decl) in run.iter().enumerate() {
        let spec = decl.source.value.as_str().unwrap_or_default().to_string();
        let group = classify_import_group(&spec);
        let is_type_only = decl.import_kind == ImportOrExportKind::Type;
        let has_semi = source
            .get(decl.span.start as usize..decl.span.end as usize)
            .is_some_and(|raw| raw.trim_end().ends_with(';'));

        let rendered = if has_internal_comment(program, decl) {
            source
                .get(decl.span.start as usize..decl.span.end as usize)
                .unwrap_or("")
                .to_string()
        } else {
            render_import_declaration(source, decl, config, any_semi)
        };

        items.push(SortableImport {
            group,
            specifier_lower: spec.to_ascii_lowercase(),
            specifier: spec,
            is_type_only,
            original_index: idx,
            has_semi,
            rendered,
        });
    }

    items.sort_by(|a, b| {
        a.group
            .cmp(&b.group)
            .then_with(|| a.specifier_lower.cmp(&b.specifier_lower))
            .then_with(|| a.specifier.cmp(&b.specifier))
            .then_with(|| a.is_type_only.cmp(&b.is_type_only))
            .then_with(|| a.has_semi.cmp(&b.has_semi))
            .then_with(|| a.original_index.cmp(&b.original_index))
    });

    let replacement: String = items
        .iter()
        .map(|item| item.rendered.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    if replacement != original_slice {
        edits.push(Edit::replace(run_start, run_end, replacement));
    }
}

/// Return `true` if `program.comments` contains any comment inside `decl.span`.
fn has_internal_comment(program: &Program<'_>, decl: &ImportDeclaration<'_>) -> bool {
    program
        .comments
        .iter()
        .any(|c| c.span.start >= decl.span.start && c.span.end <= decl.span.end)
}

/// Re-emit a single `ImportDeclaration` with deterministically sorted named
/// specifiers and configured quotes and indentation.
fn render_import_declaration(
    source: &str,
    decl: &ImportDeclaration<'_>,
    config: &TidyConfig,
    use_semi: bool,
) -> String {
    let mut prefix = String::from("import ");
    if decl.import_kind == ImportOrExportKind::Type {
        prefix.push_str("type ");
    }
    if let Some(phase) = decl.phase {
        match phase {
            ImportPhase::Source => prefix.push_str("source "),
            ImportPhase::Defer => prefix.push_str("defer "),
        }
    }

    let mut default_spec: Option<&str> = None;
    let mut namespace_spec: Option<&str> = None;
    let mut named_specs: Vec<NamedImportItem> = Vec::new();
    let mut has_named_braces = false;

    if let Some(specifiers) = &decl.specifiers {
        if specifiers.is_empty() {
            has_named_braces = true;
        }
        for spec in specifiers {
            match spec {
                ImportDeclarationSpecifier::ImportDefaultSpecifier(d) => {
                    default_spec = Some(d.local.name.as_str());
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(ns) => {
                    namespace_spec = Some(ns.local.name.as_str());
                }
                ImportDeclarationSpecifier::ImportSpecifier(named) => {
                    has_named_braces = true;
                    let is_type = named.import_kind == ImportOrExportKind::Type;
                    let (imported_key, imported_rendered, imported_is_string) =
                        match &named.imported {
                            ModuleExportName::IdentifierName(id) => {
                                let s = id.name.as_str().to_string();
                                (s.clone(), s, false)
                            }
                            ModuleExportName::IdentifierReference(id) => {
                                let s = id.name.as_str().to_string();
                                (s.clone(), s, false)
                            }
                            ModuleExportName::StringLiteral(lit) => {
                                let raw = source
                                    .get(lit.span.start as usize..lit.span.end as usize)
                                    .unwrap_or("\"\"");
                                let formatted = format_string_raw(raw, config.fmt.single_quote);
                                (
                                    lit.value.as_str().unwrap_or_default().to_string(),
                                    formatted,
                                    true,
                                )
                            }
                        };
                    named_specs.push(NamedImportItem {
                        is_type,
                        imported_key,
                        imported_rendered,
                        imported_is_string,
                        local: named.local.name.as_str().to_string(),
                    });
                }
            }
        }
    }

    named_specs.sort_by(compare_named_import);

    let raw_source = source
        .get(decl.source.span.start as usize..decl.source.span.end as usize)
        .unwrap_or("\"\"");
    let rendered_source = format_string_raw(raw_source, config.fmt.single_quote);

    let with_suffix = decl
        .with_clause
        .as_ref()
        .and_then(|wc| source.get(wc.span.start as usize..wc.span.end as usize))
        .map_or_else(String::new, |wc_raw| format!(" {wc_raw}"));

    let semi = if use_semi { ";" } else { "" };
    let tail = format!(" from {rendered_source}{with_suffix}{semi}");

    let rendered_named: Vec<String> = named_specs
        .iter()
        .map(|item| {
            let type_kw = if item.is_type { "type " } else { "" };
            if !item.imported_is_string && item.imported_key == item.local {
                format!("{type_kw}{}", item.imported_rendered)
            } else {
                format!("{type_kw}{} as {}", item.imported_rendered, item.local)
            }
        })
        .collect();

    let single_line_clause = build_import_clause(
        default_spec,
        namespace_spec,
        has_named_braces,
        &rendered_named,
        None,
    );
    let single_line = format!("{prefix}{single_line_clause}{tail}");

    let print_width = config.fmt.print_width.max(20);
    if single_line.chars().count() > print_width && rendered_named.len() > 1 {
        let indent = if config.fmt.use_tabs {
            "\t".to_string()
        } else {
            " ".repeat(config.fmt.tab_width.max(1))
        };
        let multi_clause = build_import_clause(
            default_spec,
            namespace_spec,
            has_named_braces,
            &rendered_named,
            Some(&indent),
        );
        format!("{prefix}{multi_clause}{tail}")
    } else {
        single_line
    }
}

/// Deterministic ordering for named import specifiers: value specifiers first,
/// then inline `type` specifiers, each sorted case-insensitively with a
/// case-sensitive tiebreak.
fn compare_named_import(a: &NamedImportItem, b: &NamedImportItem) -> Ordering {
    a.is_type
        .cmp(&b.is_type)
        .then_with(|| {
            a.imported_key
                .to_ascii_lowercase()
                .cmp(&b.imported_key.to_ascii_lowercase())
        })
        .then_with(|| a.imported_key.cmp(&b.imported_key))
        .then_with(|| {
            a.local
                .to_ascii_lowercase()
                .cmp(&b.local.to_ascii_lowercase())
        })
        .then_with(|| a.local.cmp(&b.local))
}

/// Assemble the import clause (`default`, `* as ns`, `{ ... }`).
fn build_import_clause(
    default_spec: Option<&str>,
    namespace_spec: Option<&str>,
    has_named_braces: bool,
    rendered_named: &[String],
    multiline_indent: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(def) = default_spec {
        parts.push(def.to_string());
    }
    if let Some(ns) = namespace_spec {
        parts.push(format!("* as {ns}"));
    }
    if has_named_braces {
        if rendered_named.is_empty() {
            parts.push("{}".to_string());
        } else if let Some(indent) = multiline_indent {
            let mut block = String::from("{\n");
            for item in rendered_named {
                block.push_str(indent);
                block.push_str(item);
                block.push_str(",\n");
            }
            block.push('}');
            parts.push(block);
        } else {
            parts.push(format!("{{ {} }}", rendered_named.join(", ")));
        }
    }
    parts.join(", ")
}

/// Normalize a raw JS string literal token (`"..."` or `'...'`) to single
/// quotes when `single_quote` is `true` and the string contains no unescaped
/// single quotes.
fn format_string_raw(raw: &str, single_quote: bool) -> String {
    if !single_quote {
        return raw.to_string();
    }
    convert_double_to_single_quote(raw).unwrap_or_else(|| raw.to_string())
}

/// Convert a double-quoted raw JS string literal `"..."` into `'...'` unless
/// its body contains an unescaped `'`. Unescapes `\"` to `"` inside the body.
fn convert_double_to_single_quote(raw: &str) -> Option<String> {
    if raw.len() < 2 || !raw.starts_with('"') || !raw.ends_with('"') {
        return None;
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(raw.len());
    out.push('\'');

    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if next == '"' {
                    out.push('"');
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                out.push('\\');
            }
        } else if ch == '\'' {
            // Contains an unescaped single quote; keep original double quotes.
            return None;
        } else {
            out.push(ch);
        }
    }

    out.push('\'');
    Some(out)
}

/// AST visitor that collects double-to-single quote edits (skipping JSX
/// attribute string values) and records template literal byte spans.
struct QuoteAndSpanVisitor<'a> {
    source: &'a str,
    normalize_quotes: bool,
    edits: EditSet,
    template_spans: Vec<(usize, usize)>,
}

impl<'a> Visit<'a> for QuoteAndSpanVisitor<'a> {
    fn visit_jsx_attribute(&mut self, it: &JSXAttribute<'a>) {
        self.visit_jsx_attribute_name(&it.name);
        if let Some(value) = &it.value {
            match value {
                // JSX attribute string literals (`<div className="x" />`) stay
                // double-quoted.
                JSXAttributeValue::StringLiteral(_) => {}
                _ => self.visit_jsx_attribute_value(value),
            }
        }
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if !self.normalize_quotes {
            return;
        }
        let start = it.span.start as usize;
        let end = it.span.end as usize;
        let Some(raw) = self.source.get(start..end) else {
            return;
        };
        if let Some(converted) = convert_double_to_single_quote(raw) {
            if converted != raw {
                self.edits.push(Edit::replace(start, end, converted));
            }
        }
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        self.template_spans
            .push((it.span.start as usize, it.span.end as usize));
        walk::walk_template_literal(self, it);
    }
}

/// Collect block comment spans from `program.comments`.
fn collect_block_comment_spans(program: &Program<'_>) -> Vec<(usize, usize)> {
    program
        .comments
        .iter()
        .filter(|c| {
            matches!(
                c.kind,
                CommentKind::SingleLineBlock | CommentKind::MultiLineBlock
            )
        })
        .map(|c| (c.span.start as usize, c.span.end as usize))
        .collect()
}

/// `(start, end)` byte-range span list.
type ByteSpans = Vec<(usize, usize)>;

/// Normalize double-quoted string literals to single quotes (when enabled) and
/// return the resulting source along with accurate template-literal and
/// block-comment byte spans for the post-edit text.
fn normalize_quotes_and_collect_spans(
    path: &Path,
    source: &str,
    source_type: SourceType,
    config: &TidyConfig,
) -> Result<(String, ByteSpans, ByteSpans), Diagnostic> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if let Some(err) = first_parse_error(path, source, &parsed.diagnostics) {
        return Err(err);
    }

    let mut visitor = QuoteAndSpanVisitor {
        source,
        normalize_quotes: config.fmt.single_quote,
        edits: EditSet::new(),
        template_spans: Vec::new(),
    };
    visitor.visit_program(&parsed.program);

    if visitor.edits.is_empty() {
        let block_comments = collect_block_comment_spans(&parsed.program);
        return Ok((source.to_string(), visitor.template_spans, block_comments));
    }

    let updated = visitor.edits.apply(source).map_err(|err| {
        make_error(
            path,
            0,
            0,
            "fmt/edit-splice",
            format!("quote normalization edit splice failed: {err}"),
        )
    })?;

    // Re-parse after quote edits so template and block-comment byte spans match
    // the updated offsets exactly.
    let (template_spans, block_comments) = {
        let allocator2 = Allocator::default();
        let parsed2 = Parser::new(&allocator2, &updated, source_type).parse();
        if let Some(err) = first_parse_error(path, &updated, &parsed2.diagnostics) {
            return Err(err);
        }
        let mut span_visitor = QuoteAndSpanVisitor {
            source: &updated,
            normalize_quotes: false,
            edits: EditSet::new(),
            template_spans: Vec::new(),
        };
        span_visitor.visit_program(&parsed2.program);
        let block_comments = collect_block_comment_spans(&parsed2.program);
        (span_visitor.template_spans, block_comments)
    };

    Ok((updated, template_spans, block_comments))
}

/// Return `true` when byte offset `pos` lies strictly inside any `(start, end)`
/// span in `spans`.
fn offset_strictly_inside(pos: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(start, end)| start < pos && pos < end)
}

/// Apply leading-space-to-tab conversion, trailing horizontal whitespace
/// trimming, and trailing newline hygiene to JS/TS source without altering
/// lines inside template literals (or leading indentation inside block
/// comments).
fn apply_js_whitespace_hygiene(
    source: &str,
    config: &TidyConfig,
    template_spans: &[(usize, usize)],
    block_comment_spans: &[(usize, usize)],
) -> String {
    let tab_width = config.fmt.tab_width.max(1);
    let mut out = String::with_capacity(source.len());
    let mut offset = 0usize;

    for (idx, line) in source.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
            offset += 1;
        }
        let line_start = offset;
        let line_end = offset + line.len();
        offset = line_end;

        let start_in_template = offset_strictly_inside(line_start, template_spans);
        let end_in_template = offset_strictly_inside(line_end, template_spans);
        let start_in_block_comment = offset_strictly_inside(line_start, block_comment_spans);

        let trimmed = if config.fmt.trim_trailing_whitespace && !end_in_template {
            line.trim_end_matches([' ', '\t'])
        } else {
            line
        };

        if config.fmt.use_tabs && !start_in_template && !start_in_block_comment {
            let leading_spaces = trimmed.bytes().take_while(|&b| b == b' ').count();
            if leading_spaces >= tab_width && leading_spaces % tab_width == 0 {
                let tabs = leading_spaces / tab_width;
                for _ in 0..tabs {
                    out.push('\t');
                }
                out.push_str(&trimmed[leading_spaces..]);
                continue;
            }
        }

        out.push_str(trimmed);
    }

    finalize_trailing_newline(out, config.fmt.trailing_newline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_config() -> TidyConfig {
        TidyConfig::default()
    }

    #[test]
    fn sorts_imports_into_canonical_groups_and_named_specifiers() {
        let src = concat!(
            "import { z, a, type B, type A } from './local.js';\n",
            "import parent from '../parent.js';\n",
            "import esbuild from 'esbuild';\n",
            "import path from 'node:path';\n",
            "import fs from 'node:fs';\n",
            "import { beta, alpha } from '@sysce/estrogen';\n",
            "\n",
            "export const x = [fs, path, esbuild, parent, alpha, beta, a, z];\n",
        );

        let cfg = default_config();
        let out = format_source(Path::new("test.ts"), src, &cfg, None).unwrap();

        let expected = concat!(
            "import fs from 'node:fs';\n",
            "import path from 'node:path';\n",
            "import { alpha, beta } from '@sysce/estrogen';\n",
            "import esbuild from 'esbuild';\n",
            "import parent from '../parent.js';\n",
            "import { a, z, type A, type B } from './local.js';\n",
            "\n",
            "export const x = [fs, path, esbuild, parent, alpha, beta, a, z];\n",
        );
        assert_eq!(out, expected);

        // Strict idempotency check.
        let second = format_source(Path::new("test.ts"), &out, &cfg, None).unwrap();
        assert_eq!(second, out);
    }

    #[test]
    fn preserves_side_effect_and_comment_barriers() {
        let src = concat!(
            "import z from './z.js';\n",
            "import a from './a.js';\n",
            "import './polyfill.js';\n",
            "import d from './d.js';\n",
            "import b from './b.js';\n",
            "// Section 2\n",
            "import y from './y.js';\n",
            "import c from './c.js';\n",
        );

        let cfg = default_config();
        let out = format_source(Path::new("barriers.js"), src, &cfg, None).unwrap();

        let expected = concat!(
            "import a from './a.js';\n",
            "import z from './z.js';\n",
            "import './polyfill.js';\n",
            "import b from './b.js';\n",
            "import d from './d.js';\n",
            "// Section 2\n",
            "import c from './c.js';\n",
            "import y from './y.js';\n",
        );
        assert_eq!(out, expected);
        assert_eq!(
            format_source(Path::new("barriers.js"), &out, &cfg, None).unwrap(),
            out
        );
    }

    #[test]
    fn normalizes_quotes_and_preserves_jsx_and_apostrophes() {
        let src = concat!(
            "const a = \"hello\";\n",
            "const b = \"it's fine\";\n",
            "const c = \"say \\\"hi\\\"\";\n",
            "export const View = () => <div className=\"box\" data-label={\"inner\"}>{a}{b}{c}</div>;\n",
        );

        let cfg = default_config();
        let out = format_source(Path::new("View.tsx"), src, &cfg, None).unwrap();

        let expected = concat!(
            "const a = 'hello';\n",
            "const b = \"it's fine\";\n",
            "const c = 'say \"hi\"';\n",
            "export const View = () => <div className=\"box\" data-label={'inner'}>{a}{b}{c}</div>;\n",
        );
        assert_eq!(out, expected);
        assert_eq!(
            format_source(Path::new("View.tsx"), &out, &cfg, None).unwrap(),
            out
        );
    }

    #[test]
    fn converts_space_indent_to_tabs_outside_template_literals() {
        let src = "function f() {\r\n  const s = `\r\n  keep spaces  \r\n  `;\r\n    return s;   \r\n}\r\n";
        let cfg = default_config();
        let out = format_source(Path::new("indent.js"), src, &cfg, None).unwrap();

        let expected = "function f() {\n\tconst s = `\n  keep spaces  \n  `;\n\t\treturn s;\n}\n";
        assert_eq!(out, expected);
        assert_eq!(
            format_source(Path::new("indent.js"), &out, &cfg, None).unwrap(),
            out
        );
    }

    #[test]
    fn formats_json_with_tabs_and_spaces() {
        let src = "{\"b\":1,\"a\":[true,false]}";

        let mut tab_cfg = default_config();
        tab_cfg.fmt.use_tabs = true;
        let tab_out = format_source(Path::new("pkg.json"), src, &tab_cfg, None).unwrap();
        assert!(tab_out.contains("\n\t\"a\": [\n\t\ttrue,"));
        assert!(tab_out.ends_with('\n'));
        assert_eq!(
            format_source(Path::new("pkg.json"), &tab_out, &tab_cfg, None).unwrap(),
            tab_out
        );

        let mut space_cfg = default_config();
        space_cfg.fmt.use_tabs = false;
        space_cfg.fmt.tab_width = 2;
        let space_out = format_source(Path::new("pkg.json"), src, &space_cfg, None).unwrap();
        assert!(space_out.contains("\n  \"a\": [\n    true,"));
        assert!(space_out.ends_with('\n'));
        assert_eq!(
            format_source(Path::new("pkg.json"), &space_out, &space_cfg, None).unwrap(),
            space_out
        );
    }

    #[test]
    fn invalid_json_returns_diagnostic() {
        let cfg = default_config();
        let err = format_source(Path::new("bad.json"), "{ invalid", &cfg, None).unwrap_err();
        assert_eq!(err.severity, Severity::Error);
        assert_eq!(err.rule, "fmt/json-parse");
        assert!(err.line >= 1);
    }

    #[test]
    fn markdown_preserves_two_space_hard_breaks_and_css_strips_trailing() {
        let cfg = default_config();

        let md = "line one  \r\nline two   \r\nplain \r\ntab\t\r\n\r\n";
        let md_out = format_source(Path::new("README.md"), md, &cfg, None).unwrap();
        assert_eq!(md_out, "line one  \nline two  \nplain\ntab\n");
        assert_eq!(
            format_source(Path::new("README.md"), &md_out, &cfg, None).unwrap(),
            md_out
        );

        let css = ".a {   \r\n  color: red;\t \r\n}\r\n\r\n";
        let css_out = format_source(Path::new("style.css"), css, &cfg, None).unwrap();
        assert_eq!(css_out, ".a {\n  color: red;\n}\n");
        assert_eq!(
            format_source(Path::new("style.css"), &css_out, &cfg, None).unwrap(),
            css_out
        );
    }

    #[test]
    fn sort_imports_override_disables_sorting() {
        let src = "import b from './b.js';\nimport a from './a.js';\n";
        let cfg = default_config();
        let out = format_source(Path::new("keep.js"), src, &cfg, Some(false)).unwrap();
        assert_eq!(out, src);
    }

    #[test]
    fn run_fmt_skips_non_utf8_files() {
        let dir = std::env::temp_dir().join(format!(
            "estrogen-fmt-utf8-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("legacy.js"), [0x8a_u8, 0x9a, 0x61, 0x0a]).unwrap();
        let report = run_fmt(
            &dir,
            &default_config(),
            &FmtOptions {
                paths: vec![],
                write: false,
                sort_imports: None,
            },
        )
        .unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.files_changed, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
