//! Native OXC-powered JavaScript and TypeScript linter.
//!
//! Parses `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.mts`, `.cts`, and `.tsx` files
//! with `oxc_parser` and runs semantic analysis with `oxc_semantic`. Automatic
//! fixes are collected as disjoint byte-range edits via [`crate::edit::EditSet`]
//! so untouched source bytes, formatting, and comments remain intact.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BinaryExpression, BinaryOperator, BindingIdentifier, BindingPattern, BlockStatement,
    CallExpression, ChainElement, Expression, ObjectExpression, ObjectPropertyKind, Program,
    PropertyKey, PropertyKind, Statement, SwitchStatement, TSAnyKeyword, UnaryOperator,
    VariableDeclaration, VariableDeclarationKind,
};
use oxc_ast::AstKind;
use oxc_ast_visit::Visit;
use oxc_diagnostics::Severity as OxcSeverity;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, Scoping, SemanticBuilder, SymbolFlags};
use oxc_span::{GetSpan, SourceType, Span};
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::config::{
    build_glob_set, collect_files, relative_posix, Diagnostic, RestrictedMemberRule, RuleLevel,
    Severity, TidyConfig,
};
use crate::edit::{Edit, EditSet};

/// JavaScript and TypeScript file extensions checked by [`run_lint`].
const LINT_EXTENSIONS: &[&str] = &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"];

/// Options controlling a lint run over a workspace or path list.
#[derive(Debug, Clone, Default)]
pub struct LintOptions {
    /// Explicit files or directories to lint. When empty, the workspace root is walked.
    pub paths: Vec<PathBuf>,
    /// Apply safe automatic fixes in place when true.
    pub fix: bool,
}

/// Summary and diagnostics produced by [`run_lint`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintReport {
    /// Number of files parsed and checked.
    pub files_checked: usize,
    /// Number of files rewritten with automatic fixes.
    pub files_fixed: usize,
    /// Total count of error-level diagnostics.
    pub errors: usize,
    /// Total count of warning-level diagnostics.
    pub warnings: usize,
    /// All diagnostics collected across checked files, sorted deterministically.
    pub diagnostics: Vec<Diagnostic>,
    /// Wall-clock duration of the lint run in milliseconds.
    pub elapsed_ms: u64,
}

/// Run the linter across matching JS/TS files under `root` (or `opts.paths`).
///
/// Files are processed in parallel with Rayon. When `opts.fix` is true, files
/// with non-empty fix edits are rewritten in place. Diagnostics are sorted
/// deterministically by `(file, line, col, rule)`.
pub fn run_lint(
    root: &Path,
    config: &TidyConfig,
    opts: &LintOptions,
) -> Result<LintReport, String> {
    let start = Instant::now();
    let files = collect_files(&opts.paths, root, &config.ignores, LINT_EXTENSIONS);
    let restricted_rules = compile_restricted_rules(Some(root), &config.lint.restricted_members);

    let per_file: Vec<Result<(Vec<Diagnostic>, bool), String>> = files
        .par_iter()
        .map(|path| {
            let bytes = std::fs::read(path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            let Ok(source) = String::from_utf8(bytes) else {
                // Skip non-UTF-8 files (such as windows-1250 encoding fixtures).
                return Ok((Vec::new(), false));
            };
            let (diags, fixed) = lint_source_inner(
                Some(root),
                path,
                &source,
                config,
                opts.fix,
                &restricted_rules,
            );
            let mut wrote = false;
            if opts.fix {
                if let Some(rewritten) = fixed {
                    if rewritten != source {
                        std::fs::write(path, rewritten)
                            .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
                        wrote = true;
                    }
                }
            }
            Ok((diags, wrote))
        })
        .collect();

    let mut diagnostics = Vec::new();
    let mut files_fixed = 0usize;
    for result in per_file {
        let (file_diags, wrote) = result?;
        diagnostics.extend(file_diags);
        if wrote {
            files_fixed += 1;
        }
    }

    diagnostics.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then(a.line.cmp(&b.line))
            .then(a.col.cmp(&b.col))
            .then(a.rule.cmp(&b.rule))
    });

    let mut errors = 0usize;
    let mut warnings = 0usize;
    for diag in &diagnostics {
        match diag.severity {
            Severity::Error => errors += 1,
            Severity::Warn => warnings += 1,
        }
    }

    Ok(LintReport {
        files_checked: files.len(),
        files_fixed,
        errors,
        warnings,
        diagnostics,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

/// Lint a single source string for `path`, optionally returning fixed source text.
///
/// This pure entry point does not read or write the filesystem for `path`.
/// If `fix` is true and at least one safe automatic fix applies, the second
/// tuple element contains the rewritten source string.
pub fn lint_source(
    path: &Path,
    source: &str,
    config: &TidyConfig,
    fix: bool,
) -> (Vec<Diagnostic>, Option<String>) {
    let restricted_rules = compile_restricted_rules(None, &config.lint.restricted_members);
    lint_source_inner(None, path, source, config, fix, &restricted_rules)
}

/// Internal per-file linting pipeline shared by [`run_lint`] and [`lint_source`].
fn lint_source_inner(
    root: Option<&Path>,
    path: &Path,
    source: &str,
    config: &TidyConfig,
    fix: bool,
    restricted_rules: &[CompiledRestrictedRule],
) -> (Vec<Diagnostic>, Option<String>) {
    let line_index = LineIndex::new(source);
    let source_type = SourceType::from_path(path).unwrap_or_default();
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();

    let parse_errors: Vec<_> = parsed
        .diagnostics
        .iter()
        .filter(|d| d.severity == OxcSeverity::Error)
        .collect();
    if !parse_errors.is_empty() {
        let mut diagnostics = Vec::new();
        for err in parse_errors {
            let offset = err.labels.first().map_or(0, |l| l.offset() as usize);
            let (line, col) = line_index.line_col(offset);
            diagnostics.push(Diagnostic {
                file: path.to_path_buf(),
                line,
                col,
                rule: "parse-error".to_string(),
                severity: Severity::Error,
                message: err.message.to_string(),
                fixable: false,
            });
        }
        if diagnostics.is_empty() {
            diagnostics.push(Diagnostic {
                file: path.to_path_buf(),
                line: 1,
                col: 1,
                rule: "parse-error".to_string(),
                severity: Severity::Error,
                message: "parser panicked on input".to_string(),
                fixable: false,
            });
        }
        return (diagnostics, None);
    }

    let program = &parsed.program;
    let directives = DisableDirectives::parse(source, program, &line_index);
    let semantic = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(program)
        .semantic;
    let scoping = semantic.scoping();
    let nodes = semantic.nodes();

    let mut ctx = LintContext {
        path,
        source,
        config,
        line_index: &line_index,
        directives: &directives,
        scoping,
        nodes,
        program,
        fix,
        diagnostics: Vec::new(),
        edits: EditSet::new(),
    };

    // AST visitor pass covers syntax-level rules and prefer-const / no-var / no-console.
    let mut visitor = AstLintVisitor {
        ctx: &mut ctx,
        stack: Vec::new(),
    };
    visitor.visit_program(program);

    // Semantic passes cover unused variables, undefined globals, and restricted members.
    check_unused_vars(&mut ctx);
    check_no_undef(&mut ctx);
    check_restricted_members(&mut ctx, root, restricted_rules);

    ctx.diagnostics.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then(a.col.cmp(&b.col))
            .then(a.rule.cmp(&b.rule))
    });

    let fixed = if fix && !ctx.edits.is_empty() {
        ctx.edits.apply(source).ok()
    } else {
        None
    };

    (ctx.diagnostics, fixed)
}

/// Precomputed line-start byte offsets for fast `(line, col)` lookup.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(source: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    /// Return 1-based `(line, col)` for a byte offset in `source`.
    fn line_col(&self, offset: usize) -> (usize, usize) {
        let idx = self.starts.partition_point(|&start| start <= offset);
        let line_idx = idx.saturating_sub(1);
        let line_start = self.starts[line_idx];
        (line_idx + 1, offset.saturating_sub(line_start) + 1)
    }
}

/// Parsed inline disable comments for a single file.
#[derive(Default)]
struct DisableDirectives {
    /// Disable all rules for the entire file.
    file_all: bool,
    /// Disable specific rules for the entire file.
    file_rules: HashSet<String>,
    /// Disable all rules on the given 1-based line numbers.
    line_all: HashSet<usize>,
    /// Disable specific rules on the given 1-based line numbers.
    line_rules: HashMap<usize, HashSet<String>>,
}

impl DisableDirectives {
    fn parse(source: &str, program: &Program<'_>, line_index: &LineIndex) -> Self {
        let mut out = Self::default();
        for comment in &program.comments {
            let start = comment.span.start as usize;
            let end = comment.span.end as usize;
            if end > source.len() || start >= end {
                continue;
            }
            let raw = &source[start..end];
            let inner = if let Some(rest) = raw.strip_prefix("//") {
                rest.trim()
            } else if let Some(rest) = raw.strip_prefix("/*").and_then(|s| s.strip_suffix("*/")) {
                rest.trim()
            } else {
                continue;
            };

            let (end_line, _) = line_index.line_col(end.saturating_sub(1));

            if let Some(rest) = strip_directive_prefix(inner, "disable-next-line") {
                let target_line = end_line + 1;
                let rules = parse_directive_rules(rest);
                if rules.is_empty() {
                    out.line_all.insert(target_line);
                } else {
                    out.line_rules.entry(target_line).or_default().extend(rules);
                }
            } else if let Some(rest) = strip_directive_prefix(inner, "disable-line") {
                let rules = parse_directive_rules(rest);
                if rules.is_empty() {
                    out.line_all.insert(end_line);
                } else {
                    out.line_rules.entry(end_line).or_default().extend(rules);
                }
            } else if let Some(rest) = strip_directive_prefix(inner, "disable") {
                // Only block comments (`/* eslint-disable */` / `/* estrogen-disable */`)
                // act as file-wide disable directives.
                if raw.starts_with("/*") {
                    let rules = parse_directive_rules(rest);
                    if rules.is_empty() {
                        out.file_all = true;
                    } else {
                        out.file_rules.extend(rules);
                    }
                }
            }
        }
        out
    }

    fn is_disabled(&self, line: usize, rule: &str) -> bool {
        if self.file_all || self.file_rules.contains(rule) || self.line_all.contains(&line) {
            return true;
        }
        self.line_rules
            .get(&line)
            .is_some_and(|rules| rules.contains(rule))
    }
}

/// Strip `eslint-<kind>` or `estrogen-<kind>` prefix when followed by whitespace or end-of-text.
fn strip_directive_prefix<'a>(text: &'a str, kind: &str) -> Option<&'a str> {
    for tool in ["estrogen-", "eslint-"] {
        if let Some(after_tool) = text.strip_prefix(tool) {
            if let Some(rest) = after_tool.strip_prefix(kind) {
                if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace()) {
                    return Some(rest);
                }
            }
        }
    }
    None
}

/// Parse rule names following a disable directive, ignoring trailing `-- description`.
fn parse_directive_rules(rest: &str) -> Vec<String> {
    let before_desc = rest.split("--").next().unwrap_or(rest);
    before_desc
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Resolve the active [`Severity`] for `rule`, falling back to `default`.
fn rule_severity(config: &TidyConfig, rule: &str, default: RuleLevel) -> Option<Severity> {
    let level = config.lint.rules.get(rule).copied().unwrap_or(default);
    match level {
        RuleLevel::Off => None,
        RuleLevel::Warn => Some(Severity::Warn),
        RuleLevel::Error => Some(Severity::Error),
    }
}

/// Shared mutable state while linting a single file.
struct LintContext<'a> {
    path: &'a Path,
    source: &'a str,
    config: &'a TidyConfig,
    line_index: &'a LineIndex,
    directives: &'a DisableDirectives,
    scoping: &'a Scoping,
    nodes: &'a AstNodes<'a>,
    program: &'a Program<'a>,
    fix: bool,
    diagnostics: Vec<Diagnostic>,
    edits: EditSet,
}

impl<'a> LintContext<'a> {
    /// Emit a diagnostic if the rule is enabled and not suppressed by an inline comment.
    ///
    /// Returns `true` when the diagnostic was emitted (so callers know whether
    /// an associated fix edit should be queued).
    fn report(
        &mut self,
        rule: &str,
        default_level: RuleLevel,
        span: Span,
        message: impl Into<String>,
        fixable: bool,
    ) -> bool {
        let Some(severity) = rule_severity(self.config, rule, default_level) else {
            return false;
        };
        let (line, col) = self.line_index.line_col(span.start as usize);
        if self.directives.is_disabled(line, rule) {
            return false;
        }
        self.diagnostics.push(Diagnostic {
            file: self.path.to_path_buf(),
            line,
            col,
            rule: rule.to_string(),
            severity,
            message: message.into(),
            fixable,
        });
        true
    }

    fn push_fix(&mut self, edit: Edit) {
        if self.fix {
            self.edits.push(edit);
        }
    }
}

/// AST visitor implementing syntax-directed lint rules.
struct AstLintVisitor<'a, 'ctx> {
    ctx: &'ctx mut LintContext<'a>,
    stack: Vec<AstKind<'a>>,
}

impl<'a> AstLintVisitor<'a, '_> {
    fn parent(&self) -> Option<AstKind<'a>> {
        if self.stack.len() >= 2 {
            Some(self.stack[self.stack.len() - 2])
        } else {
            None
        }
    }

    fn check_binary_expression(&mut self, expr: &BinaryExpression<'a>) {
        let (expected, op_str) = match expr.operator {
            BinaryOperator::Equality => ("===", "=="),
            BinaryOperator::Inequality => ("!==", "!="),
            _ => return,
        };
        let involves_null = is_null_literal(&expr.left) || is_null_literal(&expr.right);
        let op_span = find_operator_span(
            self.ctx.source,
            expr.left.span().end as usize,
            expr.right.span().start as usize,
            op_str,
        );
        let can_fix = !involves_null && op_span.is_some();
        let report_span = op_span
            .map(|(s, e)| Span::new(s as u32, e as u32))
            .unwrap_or(expr.span);
        let emitted = self.ctx.report(
            "eqeqeq",
            RuleLevel::Error,
            report_span,
            format!("Expected '{expected}' and instead saw '{op_str}'"),
            can_fix,
        );
        if emitted && can_fix {
            if let Some((start, end)) = op_span {
                self.ctx.push_fix(Edit::replace(start, end, expected));
            }
        }
    }

    fn check_variable_declaration(&mut self, decl: &VariableDeclaration<'a>) {
        if decl.declare {
            return;
        }
        match decl.kind {
            VariableDeclarationKind::Var => {
                let start = decl.span.start as usize;
                let can_fix = self
                    .ctx
                    .source
                    .get(start..start + 3)
                    .is_some_and(|s| s == "var");
                let emitted = self.ctx.report(
                    "no-var",
                    RuleLevel::Error,
                    decl.span,
                    "Unexpected var, use let or const instead",
                    can_fix,
                );
                if emitted && can_fix {
                    self.ctx.push_fix(Edit::replace(start, start + 3, "let"));
                }
            }
            VariableDeclarationKind::Let => {
                self.check_prefer_const(decl);
            }
            _ => {}
        }
    }

    fn check_prefer_const(&mut self, decl: &VariableDeclaration<'a>) {
        if decl.declarations.is_empty() {
            return;
        }
        let mut all_const_candidates = true;
        let mut candidate_reports: Vec<(Span, String)> = Vec::new();

        for declarator in &decl.declarations {
            if declarator.init.is_none() {
                all_const_candidates = false;
                continue;
            }
            let mut ids = Vec::new();
            collect_binding_identifiers(&declarator.id, &mut ids);
            if ids.is_empty() {
                all_const_candidates = false;
                continue;
            }
            let mut declarator_reassigned = false;
            for id in &ids {
                let Some(sym_id) = id.symbol_id.get() else {
                    declarator_reassigned = true;
                    break;
                };
                if self
                    .ctx
                    .scoping
                    .get_resolved_references(sym_id)
                    .any(|r| r.is_write())
                {
                    declarator_reassigned = true;
                    break;
                }
            }
            if declarator_reassigned {
                all_const_candidates = false;
            } else {
                let first_name = ids[0].name.as_str().to_string();
                candidate_reports.push((declarator.id.span(), first_name));
            }
        }

        if candidate_reports.is_empty() {
            return;
        }

        let start = decl.span.start as usize;
        let has_let_keyword = self
            .ctx
            .source
            .get(start..start + 3)
            .is_some_and(|s| s == "let");
        let can_fix_decl = all_const_candidates && has_let_keyword;

        let mut all_emitted = true;
        for (span, name) in candidate_reports {
            let emitted = self.ctx.report(
                "prefer-const",
                RuleLevel::Error,
                span,
                format!("'{name}' is never reassigned; use 'const' instead"),
                can_fix_decl,
            );
            if !emitted {
                all_emitted = false;
            }
        }

        if can_fix_decl && all_emitted {
            self.ctx.push_fix(Edit::replace(start, start + 3, "const"));
        }
    }

    fn check_debugger(&mut self, span: Span) {
        let safe_to_remove = matches!(
            self.parent(),
            Some(
                AstKind::Program(_)
                    | AstKind::BlockStatement(_)
                    | AstKind::FunctionBody(_)
                    | AstKind::SwitchCase(_)
            )
        );
        let emitted = self.ctx.report(
            "no-debugger",
            RuleLevel::Error,
            span,
            "Unexpected 'debugger' statement",
            safe_to_remove,
        );
        if emitted && safe_to_remove {
            self.ctx
                .push_fix(Edit::replace(span.start as usize, span.end as usize, ""));
        }
    }

    fn check_dupe_keys(&mut self, obj: &ObjectExpression<'a>) {
        #[derive(Default)]
        struct KeyKinds {
            init: bool,
            get: bool,
            set: bool,
        }

        let mut seen: HashMap<String, KeyKinds> = HashMap::new();
        for prop_kind in &obj.properties {
            let ObjectPropertyKind::ObjectProperty(prop) = prop_kind else {
                continue;
            };
            if prop.computed {
                continue;
            }
            let Some(key_name) = static_property_key(&prop.key) else {
                continue;
            };
            let entry = seen.entry(key_name.clone()).or_default();
            let is_dup = match prop.kind {
                PropertyKind::Init => {
                    let dup = entry.init || entry.get || entry.set;
                    entry.init = true;
                    dup
                }
                PropertyKind::Get => {
                    let dup = entry.init || entry.get;
                    entry.get = true;
                    dup
                }
                PropertyKind::Set => {
                    let dup = entry.init || entry.set;
                    entry.set = true;
                    dup
                }
            };
            if is_dup {
                self.ctx.report(
                    "no-dupe-keys",
                    RuleLevel::Error,
                    prop.key.span(),
                    format!("Duplicate key '{key_name}'"),
                    false,
                );
            }
        }
    }

    fn check_duplicate_case(&mut self, stmt: &SwitchStatement<'a>) {
        let mut seen: HashSet<CaseLiteralKey> = HashSet::new();
        for case in &stmt.cases {
            let Some(test) = &case.test else {
                continue;
            };
            let Some(key) = extract_case_literal_key(test) else {
                continue;
            };
            if !seen.insert(key) {
                self.ctx.report(
                    "no-duplicate-case",
                    RuleLevel::Error,
                    test.span(),
                    "Duplicate case label",
                    false,
                );
            }
        }
    }

    fn check_empty_block(&mut self, block: &BlockStatement<'a>) {
        if !block.body.is_empty() {
            return;
        }
        // Ignore empty catch blocks (`try { ... } catch (e) {}`).
        if matches!(self.parent(), Some(AstKind::CatchClause(_))) {
            return;
        }
        // Ignore blocks that contain at least one comment inside their braces.
        let has_inner_comment = self.ctx.program.comments.iter().any(|comment| {
            comment.span.start >= block.span.start && comment.span.end <= block.span.end
        });
        if has_inner_comment {
            return;
        }
        self.ctx.report(
            "no-empty",
            RuleLevel::Error,
            block.span,
            "Empty block statement",
            false,
        );
    }

    fn check_constant_condition(&mut self, test: &Expression<'a>) {
        if is_constant_condition(test) {
            self.ctx.report(
                "no-constant-condition",
                RuleLevel::Error,
                test.span(),
                "Unexpected constant condition",
                false,
            );
        }
    }

    fn check_unreachable_statements(&mut self, statements: &[Statement<'a>]) {
        let mut terminated = false;
        for stmt in statements {
            if terminated {
                if is_hoisted_or_inert(stmt) {
                    continue;
                }
                self.ctx.report(
                    "no-unreachable",
                    RuleLevel::Error,
                    stmt.span(),
                    "Unreachable code",
                    false,
                );
                break;
            }
            if statement_terminates(stmt) {
                terminated = true;
            }
        }
    }

    fn check_no_console(&mut self, call: &CallExpression<'a>) {
        if rule_severity(self.ctx.config, "no-console", RuleLevel::Off).is_none() {
            return;
        }
        let is_console_call = match &call.callee {
            Expression::StaticMemberExpression(member) => {
                is_global_identifier(&member.object, "console", self.ctx.scoping)
            }
            Expression::ComputedMemberExpression(member) => {
                is_global_identifier(&member.object, "console", self.ctx.scoping)
            }
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::StaticMemberExpression(member) => {
                    is_global_identifier(&member.object, "console", self.ctx.scoping)
                }
                ChainElement::ComputedMemberExpression(member) => {
                    is_global_identifier(&member.object, "console", self.ctx.scoping)
                }
                _ => false,
            },
            _ => false,
        };
        if is_console_call {
            self.ctx.report(
                "no-console",
                RuleLevel::Off,
                call.callee.span(),
                "Unexpected console statement",
                false,
            );
        }
    }

    fn check_explicit_any(&mut self, kw: &TSAnyKeyword) {
        self.ctx.report(
            "no-explicit-any",
            RuleLevel::Off,
            kw.span,
            "Unexpected any; specify a different type",
            false,
        );
    }
}

impl<'a> Visit<'a> for AstLintVisitor<'a, '_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        self.stack.push(kind);
        match kind {
            AstKind::BinaryExpression(expr) => self.check_binary_expression(expr),
            AstKind::VariableDeclaration(decl) => self.check_variable_declaration(decl),
            AstKind::DebuggerStatement(stmt) => self.check_debugger(stmt.span),
            AstKind::ObjectExpression(obj) => self.check_dupe_keys(obj),
            AstKind::SwitchStatement(stmt) => self.check_duplicate_case(stmt),
            AstKind::BlockStatement(block) => {
                self.check_empty_block(block);
                self.check_unreachable_statements(&block.body);
            }
            AstKind::FunctionBody(body) => {
                self.check_unreachable_statements(&body.statements);
            }
            AstKind::SwitchCase(case) => {
                self.check_unreachable_statements(&case.consequent);
            }
            AstKind::IfStatement(stmt) => self.check_constant_condition(&stmt.test),
            AstKind::ConditionalExpression(expr) => self.check_constant_condition(&expr.test),
            AstKind::WhileStatement(stmt) if self.ctx.config.lint.check_loops => {
                self.check_constant_condition(&stmt.test);
            }
            AstKind::DoWhileStatement(stmt) if self.ctx.config.lint.check_loops => {
                self.check_constant_condition(&stmt.test);
            }
            AstKind::ForStatement(stmt) if self.ctx.config.lint.check_loops => {
                if let Some(test) = &stmt.test {
                    self.check_constant_condition(test);
                }
            }
            AstKind::CallExpression(call) => self.check_no_console(call),
            AstKind::TSAnyKeyword(kw) => self.check_explicit_any(kw),
            _ => {}
        }
    }

    fn leave_node(&mut self, _kind: AstKind<'a>) {
        self.stack.pop();
    }
}

/// Semantic rule `no-unused-vars`: flag declared bindings with zero read references.
fn check_unused_vars(ctx: &mut LintContext<'_>) {
    if rule_severity(ctx.config, "no-unused-vars", RuleLevel::Error).is_none() {
        return;
    }
    let ignore_re = if ctx.config.lint.args_ignore_pattern.is_empty() {
        None
    } else {
        Regex::new(&ctx.config.lint.args_ignore_pattern).ok()
    };

    let mut unused: Vec<(Span, String)> = Vec::new();
    for sym_id in ctx.scoping.symbol_ids() {
        let flags = ctx.scoping.symbol_flags(sym_id);

        // Ignore catch bindings (`catch (e)`), ambient `declare` bindings,
        // named function expressions, and pure TypeScript type declarations.
        if flags.contains(SymbolFlags::CatchVariable)
            || flags.contains(SymbolFlags::Ambient)
            || flags.contains(SymbolFlags::FunctionExpression)
            || flags.contains(SymbolFlags::TypeParameter)
            || flags.contains(SymbolFlags::Interface)
            || flags.contains(SymbolFlags::TypeAlias)
            || flags.contains(SymbolFlags::EnumMember)
            || flags.contains(SymbolFlags::NamespaceModule)
        {
            continue;
        }
        if flags.intersects(SymbolFlags::Type)
            && !flags.intersects(SymbolFlags::Value | SymbolFlags::Import)
        {
            continue;
        }

        let name = ctx.scoping.symbol_name(sym_id);
        if ignore_re.as_ref().is_some_and(|re| re.is_match(name)) {
            continue;
        }

        let decl_node_id = ctx.scoping.symbol_declaration(sym_id);
        if is_exported_or_ambient_decl(ctx.nodes, decl_node_id) {
            continue;
        }

        let has_read = ctx
            .scoping
            .get_resolved_references(sym_id)
            .any(|r| r.is_read() || r.is_type());
        if !has_read {
            unused.push((ctx.scoping.symbol_span(sym_id), name.to_string()));
        }
    }

    for (span, name) in unused {
        ctx.report(
            "no-unused-vars",
            RuleLevel::Error,
            span,
            format!("'{name}' is defined but never used"),
            false,
        );
    }
}

/// Check whether `decl_node_id` is exported, declared ambient, or a parameter of a
/// bodyless TypeScript type/overload signature.
fn is_exported_or_ambient_decl(nodes: &AstNodes<'_>, decl_node_id: oxc_semantic::NodeId) -> bool {
    let is_ambient_or_type = |kind: AstKind<'_>| -> bool {
        match kind {
            AstKind::TSFunctionType(_)
            | AstKind::TSMethodSignature(_)
            | AstKind::TSCallSignatureDeclaration(_)
            | AstKind::TSConstructSignatureDeclaration(_)
            | AstKind::TSConstructorType(_)
            | AstKind::TSInterfaceDeclaration(_)
            | AstKind::TSTypeAliasDeclaration(_)
            | AstKind::TSExternalModuleDeclaration(_)
            | AstKind::TSNamespaceDeclaration(_)
            | AstKind::TSGlobalDeclaration(_) => true,
            AstKind::VariableDeclaration(v) => v.declare,
            AstKind::Function(f) => f.declare || f.body.is_none(),
            AstKind::Class(c) => c.declare,
            AstKind::MethodDefinition(m) => m.value.body.is_none(),
            _ => false,
        }
    };

    let is_export_wrapper = |kind: AstKind<'_>| -> bool {
        matches!(
            kind,
            AstKind::ExportDeclaration(_)
                | AstKind::ExportNamedDeclaration(_)
                | AstKind::ExportDefaultDeclaration(_)
                | AstKind::ExportAllDeclaration(_)
        )
    };

    let decl_kind = nodes.kind(decl_node_id);
    if is_ambient_or_type(decl_kind) || is_export_wrapper(decl_kind) {
        return true;
    }

    let mut crossed_scope = false;
    for ancestor in nodes.ancestor_kinds(decl_node_id) {
        if is_ambient_or_type(ancestor) {
            return true;
        }
        if !crossed_scope && is_export_wrapper(ancestor) {
            return true;
        }
        if matches!(
            ancestor,
            AstKind::FunctionBody(_) | AstKind::FormalParameters(_) | AstKind::BlockStatement(_)
        ) {
            crossed_scope = true;
        }
    }
    false
}

/// Semantic rule `no-undef`: flag unresolved identifier reads outside configured globals.
fn check_no_undef(ctx: &mut LintContext<'_>) {
    if rule_severity(ctx.config, "no-undef", RuleLevel::Error).is_none() {
        return;
    }

    let allowed = build_global_set(&ctx.config.lint.environments, &ctx.config.lint.globals);
    let mut undefs: Vec<(Span, String)> = Vec::new();

    for (name, ref_ids) in ctx.scoping.root_unresolved_references() {
        let name_str = name.as_str();
        if allowed.contains(name_str) {
            continue;
        }
        for &ref_id in ref_ids {
            let reference = ctx.scoping.get_reference(ref_id);
            // Skip TypeScript type-only references.
            if !reference.is_value() {
                continue;
            }
            let node_id = reference.node_id();
            // Skip `typeof x` expressions.
            if matches!(
                ctx.nodes.parent_kind(node_id),
                AstKind::UnaryExpression(u) if u.operator == UnaryOperator::Typeof
            ) {
                continue;
            }
            let span = ctx.nodes.kind(node_id).span();
            undefs.push((span, name_str.to_string()));
        }
    }

    for (span, name) in undefs {
        ctx.report(
            "no-undef",
            RuleLevel::Error,
            span,
            format!("'{name}' is not defined"),
            false,
        );
    }
}

/// Precompiled representation of a [`RestrictedMemberRule`] for reuse across files.
struct CompiledRestrictedRule {
    object: String,
    files: globset::GlobSet,
    ignores: globset::GlobSet,
    allowed: HashSet<String>,
    message: Option<String>,
}

/// Compile [`RestrictedMemberRule`] entries, loading any external allowed-member lists.
fn compile_restricted_rules(
    root: Option<&Path>,
    rules: &[RestrictedMemberRule],
) -> Vec<CompiledRestrictedRule> {
    rules
        .iter()
        .map(|rule| {
            let mut allowed: HashSet<String> = rule.allowed.iter().cloned().collect();
            if let Some(from_file) = &rule.allowed_from_file {
                let resolved = if from_file.is_absolute() {
                    from_file.clone()
                } else if let Some(base) = root {
                    base.join(from_file)
                } else {
                    from_file.clone()
                };
                if let Ok(content) = std::fs::read_to_string(&resolved) {
                    extract_allowed_from_text(
                        &content,
                        rule.allowed_regex.as_deref(),
                        &mut allowed,
                    );
                }
            }
            CompiledRestrictedRule {
                object: rule.object.clone(),
                files: build_glob_set(&rule.files),
                ignores: build_glob_set(&rule.ignores),
                allowed,
                message: rule.message.clone(),
            }
        })
        .collect()
}

/// Extract allowed member names from `content` using `pattern`.
///
/// Supports both a regex whose capture group 1 matches a JS/JSON array body of
/// quoted strings (`'userAgent', 'language'`) and a regex whose captures match
/// individual identifier names one by one.
fn extract_allowed_from_text(content: &str, pattern: Option<&str>, allowed: &mut HashSet<String>) {
    let string_lit_re = Regex::new(r#"['"]([^'"]+)['"]"#).ok();
    let Some(pat) = pattern else {
        if let Some(re) = &string_lit_re {
            for cap in re.captures_iter(content) {
                if let Some(m) = cap.get(1) {
                    allowed.insert(m.as_str().to_string());
                }
            }
        }
        return;
    };
    let Ok(re) = Regex::new(pat) else {
        return;
    };
    for cap in re.captures_iter(content) {
        let captured = cap.get(1).or_else(|| cap.get(0)).map(|m| m.as_str());
        let Some(text) = captured else {
            continue;
        };
        if text.contains('\'') || text.contains('"') {
            if let Some(lit_re) = &string_lit_re {
                for lit_cap in lit_re.captures_iter(text) {
                    if let Some(m) = lit_cap.get(1) {
                        allowed.insert(m.as_str().to_string());
                    }
                }
            }
        } else {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                allowed.insert(trimmed.to_string());
            }
        }
    }
}

/// Semantic rule `restricted-member-access`: enforce allowlisted property access on
/// configured global objects for matched file globs.
fn check_restricted_members(
    ctx: &mut LintContext<'_>,
    root: Option<&Path>,
    rules: &[CompiledRestrictedRule],
) {
    if rules.is_empty()
        || rule_severity(ctx.config, "restricted-member-access", RuleLevel::Error).is_none()
    {
        return;
    }

    let rel_path = match root {
        Some(base) => relative_posix(ctx.path, base),
        None => ctx
            .path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string(),
    };

    let mut violations: Vec<(Span, String)> = Vec::new();
    for rule in rules {
        if !rule.files.is_match(&rel_path) || rule.ignores.is_match(&rel_path) {
            continue;
        }
        let Some(ref_ids) = ctx
            .scoping
            .root_unresolved_references()
            .get(rule.object.as_str())
        else {
            continue;
        };
        for &ref_id in ref_ids {
            let reference = ctx.scoping.get_reference(ref_id);
            if !reference.is_value() {
                continue;
            }
            let node_id = reference.node_id();
            let node_span = ctx.nodes.kind(node_id).span();
            match ctx.nodes.parent_kind(node_id) {
                AstKind::UnaryExpression(u) if u.operator == UnaryOperator::Typeof => {
                    continue;
                }
                AstKind::StaticMemberExpression(member) if member.object.span() == node_span => {
                    let prop = member.property.name.as_str();
                    if !rule.allowed.contains(prop) {
                        let msg = rule.message.clone().unwrap_or_else(|| {
                            format!(
                                "Access to '{}.{prop}' is not in the allowed member list",
                                rule.object
                            )
                        });
                        violations.push((member.span, msg));
                    }
                }
                AstKind::ComputedMemberExpression(member) if member.object.span() == node_span => {
                    let is_allowed_literal = match &member.expression {
                        Expression::StringLiteral(s) => s
                            .value
                            .as_str()
                            .is_some_and(|prop| rule.allowed.contains(prop)),
                        _ => false,
                    };
                    if !is_allowed_literal {
                        let msg = rule.message.clone().unwrap_or_else(|| {
                            format!(
                                "Computed access on restricted object '{}' is not allowed",
                                rule.object
                            )
                        });
                        violations.push((member.span, msg));
                    }
                }
                _ => {
                    let msg = rule.message.clone().unwrap_or_else(|| {
                        format!(
                            "Bare reference to restricted global '{}' is not allowed",
                            rule.object
                        )
                    });
                    violations.push((node_span, msg));
                }
            }
        }
    }

    for (span, msg) in violations {
        ctx.report(
            "restricted-member-access",
            RuleLevel::Error,
            span,
            msg,
            false,
        );
    }
}

/// Unwrap any surrounding [`Expression::ParenthesizedExpression`] layers.
fn unwrap_parens<'a>(mut expr: &'a Expression<'a>) -> &'a Expression<'a> {
    while let Expression::ParenthesizedExpression(paren) = expr {
        expr = &paren.expression;
    }
    expr
}

/// Return true when `expr` (ignoring parentheses) is a `null` literal.
fn is_null_literal(expr: &Expression<'_>) -> bool {
    matches!(unwrap_parens(expr), Expression::NullLiteral(_))
}

/// Find the byte span `(start, end)` of `op` in `source[search_start..search_end]`,
/// skipping whitespace and JS comments.
fn find_operator_span(
    source: &str,
    search_start: usize,
    search_end: usize,
    op: &str,
) -> Option<(usize, usize)> {
    if search_start >= search_end || search_end > source.len() {
        return None;
    }
    let bytes = source.as_bytes();
    let op_bytes = op.as_bytes();
    let mut i = search_start;
    while i < search_end {
        // Skip line comments.
        if i + 1 < search_end && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < search_end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Skip block comments.
        if i + 1 < search_end && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < search_end && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(search_end);
            continue;
        }
        if i + op_bytes.len() <= search_end && &bytes[i..i + op_bytes.len()] == op_bytes {
            return Some((i, i + op_bytes.len()));
        }
        i += 1;
    }
    None
}

/// Collect every [`BindingIdentifier`] nested inside a [`BindingPattern`].
fn collect_binding_identifiers<'a>(
    pattern: &'a BindingPattern<'a>,
    out: &mut Vec<&'a BindingIdentifier<'a>>,
) {
    match pattern {
        BindingPattern::BindingIdentifier(id) => out.push(id),
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_binding_identifiers(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_identifiers(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in arr.elements.iter().flatten() {
                collect_binding_identifiers(elem, out);
            }
            if let Some(rest) = &arr.rest {
                collect_binding_identifiers(&rest.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            collect_binding_identifiers(&assign.left, out);
        }
    }
}

/// Extract a static property key string for `no-dupe-keys`.
fn static_property_key(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(str::to_string),
        PropertyKey::NumericLiteral(n) => Some(format_js_number(n.value)),
        PropertyKey::BigIntLiteral(b) => Some(b.value.to_string()),
        _ => None,
    }
}

/// Format an `f64` key the way JavaScript coerces numeric property keys.
fn format_js_number(v: f64) -> String {
    if v == 0.0 {
        "0".to_string()
    } else if v.fract() == 0.0 && v.abs() < 1e20 {
        format!("{}", v as i128)
    } else {
        format!("{v}")
    }
}

/// Comparable literal key for `no-duplicate-case`.
#[derive(Debug, PartialEq, Eq, Hash)]
enum CaseLiteralKey {
    String(String),
    Number(u64),
    Bool(bool),
    Null,
    Undefined,
    BigInt(String),
}

/// Extract a static literal key from a `case` test expression.
fn extract_case_literal_key(expr: &Expression<'_>) -> Option<CaseLiteralKey> {
    match unwrap_parens(expr) {
        Expression::StringLiteral(s) => s
            .value
            .as_str()
            .map(|v| CaseLiteralKey::String(v.to_string())),
        Expression::NumericLiteral(n) => {
            let normalized = if n.value == 0.0 { 0.0 } else { n.value };
            Some(CaseLiteralKey::Number(normalized.to_bits()))
        }
        Expression::BooleanLiteral(b) => Some(CaseLiteralKey::Bool(b.value)),
        Expression::NullLiteral(_) => Some(CaseLiteralKey::Null),
        Expression::BigIntLiteral(b) => Some(CaseLiteralKey::BigInt(b.value.to_string())),
        Expression::Identifier(id) if id.name == "undefined" => Some(CaseLiteralKey::Undefined),
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::UnaryNegation => {
            if let Expression::NumericLiteral(n) = unwrap_parens(&u.argument) {
                let val = -n.value;
                let normalized = if val == 0.0 { 0.0 } else { val };
                Some(CaseLiteralKey::Number(normalized.to_bits()))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Return true if `expr` is statically constant in a boolean test position.
fn is_constant_condition(expr: &Expression<'_>) -> bool {
    match unwrap_parens(expr) {
        Expression::BooleanLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::BigIntLiteral(_) => true,
        Expression::Identifier(id) => id.name == "undefined",
        Expression::TemplateLiteral(t) => t.expressions.is_empty(),
        Expression::UnaryExpression(u) => {
            matches!(
                u.operator,
                UnaryOperator::LogicalNot
                    | UnaryOperator::UnaryPlus
                    | UnaryOperator::UnaryNegation
                    | UnaryOperator::BitwiseNot
                    | UnaryOperator::Void
            ) && is_constant_condition(&u.argument)
        }
        _ => false,
    }
}

/// Return true if `stmt` unconditionally exits the current statement list.
fn statement_terminates(stmt: &Statement<'_>) -> bool {
    match stmt {
        Statement::ReturnStatement(_)
        | Statement::ThrowStatement(_)
        | Statement::BreakStatement(_)
        | Statement::ContinueStatement(_) => true,
        Statement::BlockStatement(block) => block.body.iter().any(statement_terminates),
        Statement::IfStatement(if_stmt) => if_stmt.alternate.as_ref().is_some_and(|alt| {
            statement_terminates(&if_stmt.consequent) && statement_terminates(alt)
        }),
        _ => false,
    }
}

/// Return true for statements that are hoisted or compile-time only and therefore
/// not flagged by `no-unreachable`.
fn is_hoisted_or_inert(stmt: &Statement<'_>) -> bool {
    match stmt {
        Statement::FunctionDeclaration(_)
        | Statement::EmptyStatement(_)
        | Statement::TSTypeAliasDeclaration(_)
        | Statement::TSInterfaceDeclaration(_) => true,
        Statement::VariableDeclaration(v) => v.kind == VariableDeclarationKind::Var,
        _ => false,
    }
}

/// Check whether `expr` is an unresolved (non-shadowed) reference to global `name`.
fn is_global_identifier(expr: &Expression<'_>, name: &str, scoping: &Scoping) -> bool {
    let Expression::Identifier(id) = unwrap_parens(expr) else {
        return false;
    };
    if id.name != name {
        return false;
    }
    id.reference_id
        .get()
        .is_none_or(|ref_id| scoping.get_reference(ref_id).symbol_id().is_none())
}

/// Build the set of allowed global identifier names for the active environments and
/// custom `globals` list.
fn build_global_set<'a>(environments: &[String], extra_globals: &'a [String]) -> HashSet<&'a str> {
    let mut set: HashSet<&'a str> = HashSet::new();
    let envs: Vec<&str> = if environments.is_empty() {
        vec!["es2024"]
    } else {
        environments.iter().map(String::as_str).collect()
    };

    for env in envs {
        match env.to_ascii_lowercase().as_str() {
            "es2024" | "es2023" | "es2022" | "es2021" | "es2020" | "es6" | "esnext" => {
                set.extend(GLOBALS_ES2024.iter().copied());
            }
            "browser" => {
                set.extend(GLOBALS_ES2024.iter().copied());
                set.extend(GLOBALS_BROWSER.iter().copied());
            }
            "worker" => {
                set.extend(GLOBALS_ES2024.iter().copied());
                set.extend(GLOBALS_WORKER.iter().copied());
            }
            "serviceworker" => {
                set.extend(GLOBALS_ES2024.iter().copied());
                set.extend(GLOBALS_WORKER.iter().copied());
                set.extend(GLOBALS_SERVICEWORKER.iter().copied());
            }
            "node" | "commonjs" => {
                set.extend(GLOBALS_ES2024.iter().copied());
                set.extend(GLOBALS_NODE.iter().copied());
            }
            _ => {}
        }
    }

    for g in extra_globals {
        set.insert(g.as_str());
    }
    set
}

/// Standard ECMAScript 2024 built-in globals.
const GLOBALS_ES2024: &[&str] = &[
    "AggregateError",
    "Array",
    "ArrayBuffer",
    "AsyncDisposableStack",
    "Atomics",
    "BigInt",
    "BigInt64Array",
    "BigUint64Array",
    "Boolean",
    "DataView",
    "Date",
    "DisposableStack",
    "Error",
    "EvalError",
    "FinalizationRegistry",
    "Float16Array",
    "Float32Array",
    "Float64Array",
    "Function",
    "Infinity",
    "Int16Array",
    "Int32Array",
    "Int8Array",
    "Intl",
    "Iterator",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "Reflect",
    "RegExp",
    "Set",
    "SharedArrayBuffer",
    "String",
    "SuppressedError",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "URIError",
    "Uint16Array",
    "Uint32Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "arguments",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "escape",
    "eval",
    "globalThis",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "undefined",
    "unescape",
];

/// Standard browser DOM and Web API globals.
const GLOBALS_BROWSER: &[&str] = &[
    "AbortController",
    "AbortSignal",
    "Animation",
    "AnimationEvent",
    "Attr",
    "Audio",
    "AudioBuffer",
    "AudioContext",
    "AudioData",
    "AudioDecoder",
    "AudioEncoder",
    "AudioNode",
    "AudioWorkletNode",
    "BeforeUnloadEvent",
    "Blob",
    "BroadcastChannel",
    "ByteLengthQueuingStrategy",
    "CSS",
    "CSSKeyframesRule",
    "CSSMediaRule",
    "CSSRule",
    "CSSStyleDeclaration",
    "CSSStyleRule",
    "CSSStyleSheet",
    "Cache",
    "CacheStorage",
    "CanvasGradient",
    "CanvasPattern",
    "CanvasRenderingContext2D",
    "CharacterData",
    "Clipboard",
    "ClipboardEvent",
    "ClipboardItem",
    "CloseEvent",
    "Comment",
    "CompositionEvent",
    "CompressionStream",
    "CountQueuingStrategy",
    "Crypto",
    "CryptoKey",
    "CustomElementRegistry",
    "CustomEvent",
    "DOMException",
    "DOMMatrix",
    "DOMMatrixReadOnly",
    "DOMParser",
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMQuad",
    "DOMRect",
    "DOMRectList",
    "DOMRectReadOnly",
    "DOMStringList",
    "DOMStringMap",
    "DOMTokenList",
    "DataTransfer",
    "DataTransferItem",
    "DataTransferItemList",
    "DecompressionStream",
    "Document",
    "DocumentFragment",
    "DocumentType",
    "DragEvent",
    "Element",
    "EncodedAudioChunk",
    "EncodedVideoChunk",
    "ErrorEvent",
    "Event",
    "EventSource",
    "EventTarget",
    "File",
    "FileList",
    "FileReader",
    "FileSystemDirectoryHandle",
    "FileSystemFileHandle",
    "FileSystemHandle",
    "FocusEvent",
    "FontFace",
    "FontFaceSet",
    "FormData",
    "FormDataEvent",
    "GPU",
    "GPUBufferUsage",
    "GPUColorWrite",
    "GPUMapMode",
    "GPUShaderStage",
    "GPUTextureUsage",
    "Gamepad",
    "GamepadEvent",
    "Geolocation",
    "HTMLAllCollection",
    "HTMLAnchorElement",
    "HTMLAreaElement",
    "HTMLAudioElement",
    "HTMLBRElement",
    "HTMLBaseElement",
    "HTMLBodyElement",
    "HTMLButtonElement",
    "HTMLCanvasElement",
    "HTMLCollection",
    "HTMLDListElement",
    "HTMLDataElement",
    "HTMLDataListElement",
    "HTMLDetailsElement",
    "HTMLDialogElement",
    "HTMLDivElement",
    "HTMLDocument",
    "HTMLElement",
    "HTMLEmbedElement",
    "HTMLFieldSetElement",
    "HTMLFormControlsCollection",
    "HTMLFormElement",
    "HTMLHRElement",
    "HTMLHeadElement",
    "HTMLHeadingElement",
    "HTMLHtmlElement",
    "HTMLIFrameElement",
    "HTMLImageElement",
    "HTMLInputElement",
    "HTMLLIElement",
    "HTMLLabelElement",
    "HTMLLegendElement",
    "HTMLLinkElement",
    "HTMLMapElement",
    "HTMLMediaElement",
    "HTMLMenuElement",
    "HTMLMetaElement",
    "HTMLMeterElement",
    "HTMLModElement",
    "HTMLOListElement",
    "HTMLObjectElement",
    "HTMLOptGroupElement",
    "HTMLOptionElement",
    "HTMLOptionsCollection",
    "HTMLOutputElement",
    "HTMLParagraphElement",
    "HTMLPictureElement",
    "HTMLPreElement",
    "HTMLProgressElement",
    "HTMLQuoteElement",
    "HTMLScriptElement",
    "HTMLSelectElement",
    "HTMLSlotElement",
    "HTMLSourceElement",
    "HTMLSpanElement",
    "HTMLStyleElement",
    "HTMLTableCaptionElement",
    "HTMLTableCellElement",
    "HTMLTableColElement",
    "HTMLTableElement",
    "HTMLTableRowElement",
    "HTMLTableSectionElement",
    "HTMLTemplateElement",
    "HTMLTextAreaElement",
    "HTMLTimeElement",
    "HTMLTitleElement",
    "HTMLTrackElement",
    "HTMLUListElement",
    "HTMLUnknownElement",
    "HTMLVideoElement",
    "HashChangeEvent",
    "Headers",
    "Highlight",
    "History",
    "IDBCursor",
    "IDBDatabase",
    "IDBFactory",
    "IDBIndex",
    "IDBKeyRange",
    "IDBObjectStore",
    "IDBOpenDBRequest",
    "IDBRequest",
    "IDBTransaction",
    "IDBVersionChangeEvent",
    "Image",
    "ImageBitmap",
    "ImageBitmapRenderingContext",
    "ImageData",
    "InputEvent",
    "IntersectionObserver",
    "IntersectionObserverEntry",
    "KeyboardEvent",
    "Location",
    "LockManager",
    "MathMLElement",
    "MediaDevices",
    "MediaElementAudioSourceNode",
    "MediaError",
    "MediaKeySession",
    "MediaList",
    "MediaQueryList",
    "MediaQueryListEvent",
    "MediaRecorder",
    "MediaSource",
    "MediaStream",
    "MediaStreamTrack",
    "MessageChannel",
    "MessageEvent",
    "MessagePort",
    "MimeType",
    "MimeTypeArray",
    "MouseEvent",
    "MutationObserver",
    "MutationRecord",
    "NamedNodeMap",
    "Navigation",
    "Navigator",
    "Node",
    "NodeFilter",
    "NodeIterator",
    "NodeList",
    "Notification",
    "OfflineAudioContext",
    "OffscreenCanvas",
    "OffscreenCanvasRenderingContext2D",
    "Option",
    "PageTransitionEvent",
    "Path2D",
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceNavigationTiming",
    "PerformanceObserver",
    "PerformanceResourceTiming",
    "Permissions",
    "Plugin",
    "PluginArray",
    "PointerEvent",
    "PopStateEvent",
    "ProgressEvent",
    "PromiseRejectionEvent",
    "RTCDataChannel",
    "RTCIceCandidate",
    "RTCPeerConnection",
    "RTCSessionDescription",
    "RadioNodeList",
    "Range",
    "ReadableByteStreamController",
    "ReadableStream",
    "ReadableStreamBYOBReader",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "ReportingObserver",
    "Request",
    "ResizeObserver",
    "ResizeObserverEntry",
    "Response",
    "SVGAElement",
    "SVGElement",
    "SVGGElement",
    "SVGPathElement",
    "SVGSVGElement",
    "Screen",
    "SecurityPolicyViolationEvent",
    "Selection",
    "ServiceWorker",
    "ServiceWorkerContainer",
    "ServiceWorkerRegistration",
    "ShadowRoot",
    "SharedWorker",
    "SpeechSynthesisUtterance",
    "Storage",
    "StorageEvent",
    "StyleSheet",
    "StyleSheetList",
    "SubmitEvent",
    "SubtleCrypto",
    "Text",
    "TextDecoder",
    "TextDecoderStream",
    "TextEncoder",
    "TextEncoderStream",
    "TextMetrics",
    "TimeRanges",
    "Touch",
    "TouchEvent",
    "TouchList",
    "TransformStream",
    "TransitionEvent",
    "TreeWalker",
    "TrustedHTML",
    "TrustedScript",
    "TrustedScriptURL",
    "TrustedTypePolicy",
    "TrustedTypePolicyFactory",
    "UIEvent",
    "URL",
    "URLPattern",
    "URLSearchParams",
    "ValidityState",
    "VideoDecoder",
    "VideoEncoder",
    "VideoFrame",
    "ViewTransition",
    "VisualViewport",
    "WakeLock",
    "WebAssembly",
    "WebGL2RenderingContext",
    "WebGLRenderingContext",
    "WebSocket",
    "WebTransport",
    "WheelEvent",
    "Window",
    "Worker",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
    "XMLDocument",
    "XMLHttpRequest",
    "XMLHttpRequestEventTarget",
    "XMLHttpRequestUpload",
    "XMLSerializer",
    "XPathEvaluator",
    "XPathExpression",
    "XPathResult",
    "addEventListener",
    "alert",
    "atob",
    "blur",
    "btoa",
    "caches",
    "cancelAnimationFrame",
    "cancelIdleCallback",
    "clearInterval",
    "clearTimeout",
    "close",
    "closed",
    "confirm",
    "console",
    "cookieStore",
    "createImageBitmap",
    "crossOriginIsolated",
    "crypto",
    "customElements",
    "devicePixelRatio",
    "dispatchEvent",
    "document",
    "fetch",
    "focus",
    "frameElement",
    "frames",
    "getComputedStyle",
    "getSelection",
    "history",
    "indexedDB",
    "innerHeight",
    "innerWidth",
    "isSecureContext",
    "length",
    "localStorage",
    "location",
    "matchMedia",
    "name",
    "navigation",
    "navigator",
    "open",
    "opener",
    "origin",
    "outerHeight",
    "outerWidth",
    "pageXOffset",
    "pageYOffset",
    "parent",
    "performance",
    "postMessage",
    "print",
    "prompt",
    "queueMicrotask",
    "removeEventListener",
    "reportError",
    "requestAnimationFrame",
    "requestIdleCallback",
    "scheduler",
    "screen",
    "screenLeft",
    "screenTop",
    "screenX",
    "screenY",
    "scroll",
    "scrollBy",
    "scrollTo",
    "scrollX",
    "scrollY",
    "self",
    "sessionStorage",
    "setInterval",
    "setTimeout",
    "speechSynthesis",
    "status",
    "structuredClone",
    "top",
    "trustedTypes",
    "visualViewport",
    "window",
];

/// Standard Web Worker globals.
const GLOBALS_WORKER: &[&str] = &[
    "AbortController",
    "AbortSignal",
    "Blob",
    "BroadcastChannel",
    "ByteLengthQueuingStrategy",
    "Cache",
    "CacheStorage",
    "CloseEvent",
    "CompressionStream",
    "CountQueuingStrategy",
    "Crypto",
    "CryptoKey",
    "CustomEvent",
    "DOMException",
    "DecompressionStream",
    "DedicatedWorkerGlobalScope",
    "ErrorEvent",
    "Event",
    "EventSource",
    "EventTarget",
    "File",
    "FileReader",
    "FileReaderSync",
    "FormData",
    "Headers",
    "IDBCursor",
    "IDBDatabase",
    "IDBFactory",
    "IDBIndex",
    "IDBKeyRange",
    "IDBObjectStore",
    "IDBOpenDBRequest",
    "IDBRequest",
    "IDBTransaction",
    "ImageBitmap",
    "ImageData",
    "MessageChannel",
    "MessageEvent",
    "MessagePort",
    "Notification",
    "OffscreenCanvas",
    "OffscreenCanvasRenderingContext2D",
    "Path2D",
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceObserver",
    "ProgressEvent",
    "PromiseRejectionEvent",
    "ReadableStream",
    "Request",
    "Response",
    "SharedWorkerGlobalScope",
    "SubtleCrypto",
    "TextDecoder",
    "TextDecoderStream",
    "TextEncoder",
    "TextEncoderStream",
    "TransformStream",
    "URL",
    "URLPattern",
    "URLSearchParams",
    "WebAssembly",
    "WebSocket",
    "WebTransport",
    "Worker",
    "WorkerGlobalScope",
    "WorkerLocation",
    "WorkerNavigator",
    "WritableStream",
    "XMLHttpRequest",
    "addEventListener",
    "atob",
    "btoa",
    "caches",
    "clearInterval",
    "clearTimeout",
    "close",
    "console",
    "createImageBitmap",
    "crossOriginIsolated",
    "crypto",
    "dispatchEvent",
    "fetch",
    "importScripts",
    "indexedDB",
    "isSecureContext",
    "location",
    "name",
    "navigator",
    "onerror",
    "onmessage",
    "onmessageerror",
    "origin",
    "performance",
    "postMessage",
    "queueMicrotask",
    "removeEventListener",
    "reportError",
    "scheduler",
    "self",
    "setInterval",
    "setTimeout",
    "structuredClone",
];

/// Additional Service Worker globals (extends `worker`).
const GLOBALS_SERVICEWORKER: &[&str] = &[
    "BackgroundFetchEvent",
    "Client",
    "Clients",
    "ExtendableEvent",
    "ExtendableMessageEvent",
    "FetchEvent",
    "NavigationPreloadManager",
    "NotificationEvent",
    "PushEvent",
    "ServiceWorker",
    "ServiceWorkerGlobalScope",
    "ServiceWorkerRegistration",
    "SyncEvent",
    "WindowClient",
    "clients",
    "cookieStore",
    "registration",
    "skipWaiting",
];

/// Standard Node.js globals.
const GLOBALS_NODE: &[&str] = &[
    "AbortController",
    "AbortSignal",
    "Blob",
    "BroadcastChannel",
    "Buffer",
    "ByteLengthQueuingStrategy",
    "CloseEvent",
    "CompressionStream",
    "CountQueuingStrategy",
    "Crypto",
    "CryptoKey",
    "CustomEvent",
    "DOMException",
    "DecompressionStream",
    "Event",
    "EventSource",
    "EventTarget",
    "File",
    "FormData",
    "Headers",
    "MessageChannel",
    "MessageEvent",
    "MessagePort",
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceObserver",
    "ReadableStream",
    "Request",
    "Response",
    "SubtleCrypto",
    "TextDecoder",
    "TextDecoderStream",
    "TextEncoder",
    "TextEncoderStream",
    "TransformStream",
    "URL",
    "URLPattern",
    "URLSearchParams",
    "WebAssembly",
    "WebSocket",
    "WritableStream",
    "__dirname",
    "__filename",
    "atob",
    "btoa",
    "clearImmediate",
    "clearInterval",
    "clearTimeout",
    "console",
    "crypto",
    "exports",
    "fetch",
    "global",
    "module",
    "navigator",
    "performance",
    "process",
    "queueMicrotask",
    "require",
    "setImmediate",
    "setInterval",
    "setTimeout",
    "structuredClone",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn default_cfg() -> TidyConfig {
        TidyConfig::default()
    }

    fn lint_js(src: &str) -> Vec<Diagnostic> {
        lint_source(Path::new("test.js"), src, &default_cfg(), false).0
    }

    fn lint_js_fix(src: &str) -> (Vec<Diagnostic>, Option<String>) {
        lint_source(Path::new("test.js"), src, &default_cfg(), true)
    }

    fn lint_ts(src: &str, cfg: &TidyConfig) -> Vec<Diagnostic> {
        lint_source(Path::new("test.ts"), src, cfg, false).0
    }

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("estrogen_lint_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn eqeqeq_flags_and_fixes_non_null() {
        let src = "export function f(a, b) {\n  if (a == b) return 1;\n  if (a != null) return 2;\n  return 0;\n}\n";
        let (diags, fixed) = lint_js_fix(src);
        let eq_diags: Vec<_> = diags.iter().filter(|d| d.rule == "eqeqeq").collect();
        assert_eq!(eq_diags.len(), 2);
        assert!(eq_diags[0].fixable);
        assert!(!eq_diags[1].fixable);
        let out = fixed.expect("expected fix output");
        assert!(out.contains("a === b"));
        assert!(out.contains("a != null"));
    }

    #[test]
    fn no_var_flags_and_fixes() {
        let src = "export function f() {\n  var x = 1;\n  return x;\n}\n";
        let (diags, fixed) = lint_js_fix(src);
        assert!(diags.iter().any(|d| d.rule == "no-var" && d.fixable));
        let out = fixed.expect("expected fix output");
        assert!(out.contains("let x = 1;"));
    }

    #[test]
    fn prefer_const_flags_and_fixes_when_all_declarators_unmutated() {
        let src = "export function f() {\n  let a = 1, b = 2;\n  let c = 3;\n  c = 4;\n  return a + b + c;\n}\n";
        let (diags, fixed) = lint_js_fix(src);
        let pc: Vec<_> = diags.iter().filter(|d| d.rule == "prefer-const").collect();
        assert_eq!(pc.len(), 2);
        let out = fixed.expect("expected fix output");
        assert!(out.contains("const a = 1, b = 2;"));
        assert!(out.contains("let c = 3;"));
    }

    #[test]
    fn prefer_const_skips_fix_when_mixed_declarators() {
        let src = "export function f() {\n  let a = 1, b = 2;\n  b = 3;\n  return a + b;\n}\n";
        let (diags, fixed) = lint_js_fix(src);
        let pc: Vec<_> = diags.iter().filter(|d| d.rule == "prefer-const").collect();
        assert_eq!(pc.len(), 1);
        assert!(!pc[0].fixable);
        assert!(fixed.is_none());
    }

    #[test]
    fn no_unused_vars_respects_ignore_pattern_catch_and_exports() {
        let src = "\
import { used, unusedImport } from './mod.js';
export const exported = 1;
export function exportedFn(_ignored, usedParam, unusedParam) {
  const localUnused = 42;
  try {
    return used(usedParam);
  } catch (err) {
    return 0;
  }
}
";
        let diags = lint_js(src);
        let unused: Vec<_> = diags
            .iter()
            .filter(|d| d.rule == "no-unused-vars")
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(unused.len(), 3, "got: {unused:?}");
        assert!(unused.iter().any(|m| m.contains("unusedImport")));
        assert!(unused.iter().any(|m| m.contains("unusedParam")));
        assert!(unused.iter().any(|m| m.contains("localUnused")));
    }

    #[test]
    fn no_debugger_flags_and_fixes() {
        let src = "export function f() {\n  debugger;\n  return 1;\n}\n";
        let (diags, fixed) = lint_js_fix(src);
        assert!(diags.iter().any(|d| d.rule == "no-debugger" && d.fixable));
        let out = fixed.expect("expected fix output");
        assert!(!out.contains("debugger"));
    }

    #[test]
    fn no_dupe_keys_allows_get_set_pair() {
        let src = "\
export const ok = {
  get x() { return 1; },
  set x(v) { console.log(v); },
};
export const bad = {
  a: 1,
  a: 2,
  1: 'one',
  '1': 'dup',
};
";
        let diags = lint_js(src);
        let dups: Vec<_> = diags.iter().filter(|d| d.rule == "no-dupe-keys").collect();
        assert_eq!(dups.len(), 2, "got: {dups:?}");
    }

    #[test]
    fn no_duplicate_case_flags_literals() {
        let src = "\
export function f(x) {
  switch (x) {
    case 1:
      return 'a';
    case 'hi':
      return 'b';
    case 1:
      return 'c';
    case 'hi':
      return 'd';
    default:
      return 'e';
  }
}
";
        let diags = lint_js(src);
        let dups: Vec<_> = diags
            .iter()
            .filter(|d| d.rule == "no-duplicate-case")
            .collect();
        assert_eq!(dups.len(), 2);
    }

    #[test]
    fn no_empty_allows_comments_and_catch() {
        let src = "\
export function f(x) {
  if (x) {}
  if (x) { /* intentional */ }
  try {
    return 1;
  } catch (e) {}
  return 0;
}
";
        let diags = lint_js(src);
        let empty: Vec<_> = diags.iter().filter(|d| d.rule == "no-empty").collect();
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].line, 2);
    }

    #[test]
    fn no_constant_condition_respects_check_loops() {
        let src = "\
export function f() {
  if (true) {
    return 1;
  }
  while (true) {
    break;
  }
  return 'yes' ? 1 : 2;
}
";
        let default_diags = lint_js(src);
        let cc_default: Vec<_> = default_diags
            .iter()
            .filter(|d| d.rule == "no-constant-condition")
            .collect();
        assert_eq!(cc_default.len(), 2);

        let mut cfg = default_cfg();
        cfg.lint.check_loops = true;
        let loop_diags = lint_source(Path::new("test.js"), src, &cfg, false).0;
        let cc_loops: Vec<_> = loop_diags
            .iter()
            .filter(|d| d.rule == "no-constant-condition")
            .collect();
        assert_eq!(cc_loops.len(), 3);
    }

    #[test]
    fn no_unreachable_excludes_hoisted_decls() {
        let src = "\
export function f() {
  return helper();
  function helper() { return 1; }
  var hoisted;
}
export function g() {
  return 1;
  const dead = 2;
  return dead;
}
";
        let diags = lint_js(src);
        let unreach: Vec<_> = diags
            .iter()
            .filter(|d| d.rule == "no-unreachable")
            .collect();
        assert_eq!(unreach.len(), 1);
        assert_eq!(unreach[0].line, 8);
    }

    #[test]
    fn no_undef_handles_globals_typeof_and_ts_types() {
        let src = "\
export type Alias = CustomType;
export function f(): number {
  const ok = typeof mysteryVar === 'undefined' ? window.location.href : process.cwd();
  const bad = completelyUnknownSymbol;
  return ok.length + bad;
}
";
        let cfg = default_cfg();
        let diags = lint_ts(src, &cfg);
        let undefs: Vec<_> = diags.iter().filter(|d| d.rule == "no-undef").collect();
        assert_eq!(undefs.len(), 1, "got: {undefs:?}");
        assert!(undefs[0].message.contains("completelyUnknownSymbol"));
    }

    #[test]
    fn no_console_and_no_explicit_any_when_enabled() {
        let src = "export function f(x: any) {\n  console.log(x);\n}\n";
        // Both rules are off by default.
        let default_diags = lint_ts(src, &default_cfg());
        assert!(default_diags.is_empty(), "got: {default_diags:?}");

        let mut cfg = default_cfg();
        cfg.lint
            .rules
            .insert("no-console".to_string(), RuleLevel::Warn);
        cfg.lint
            .rules
            .insert("no-explicit-any".to_string(), RuleLevel::Error);
        let diags = lint_ts(src, &cfg);
        assert!(diags
            .iter()
            .any(|d| d.rule == "no-console" && d.severity == Severity::Warn));
        assert!(diags
            .iter()
            .any(|d| d.rule == "no-explicit-any" && d.severity == Severity::Error));
    }

    #[test]
    fn inline_disable_directives_suppress_rules() {
        let src = "\
export function f(a, b) {
  // estrogen-disable-next-line eqeqeq
  const x = a == b;
  /* eslint-disable-next-line no-debugger */
  debugger;
  // eslint-disable-next-line
  const y = a != b;
  return x && y;
}
";
        let diags = lint_js(src);
        assert!(diags.is_empty(), "got: {diags:?}");

        let file_disabled =
            "/* eslint-disable */\nexport function f(a, b) { debugger; return a == b; }\n";
        assert!(lint_js(file_disabled).is_empty());

        let file_estrogen =
            "/* estrogen-disable eqeqeq */\nexport function f(a, b) { return a == b; }\n";
        assert!(lint_js(file_estrogen).is_empty());
    }

    #[test]
    fn restricted_member_access_enforces_allowlist_and_from_file() {
        let dir = make_temp_dir("restricted");
        let snapshot_file = dir.join("snapshot.js");
        fs::write(
            &snapshot_file,
            "export const SNAPSHOT_NAVIGATOR_KEYS = ['userAgent', 'language'];\n",
        )
        .unwrap();

        let target_dir = dir.join("src");
        fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("client.js");
        fs::write(
            &target_file,
            "\
export function readNav() {
  const ua = navigator.userAgent;
  const lang = navigator.language;
  const plat = navigator.platform;
  const bad = navigator.hardwareConcurrency;
  const bare = navigator;
  return [ua, lang, plat, bad, bare];
}
",
        )
        .unwrap();

        let mut cfg = default_cfg();
        cfg.lint.restricted_members.push(RestrictedMemberRule {
            object: "navigator".to_string(),
            files: vec!["src/**/*.js".to_string()],
            ignores: vec![],
            allowed: vec!["platform".to_string()],
            allowed_from_file: Some(PathBuf::from("snapshot.js")),
            allowed_regex: Some(r"SNAPSHOT_NAVIGATOR_KEYS\s*=\s*\[([\s\S]*?)\]".to_string()),
            message: None,
        });

        let report = run_lint(&dir, &cfg, &LintOptions::default()).unwrap();
        let restricted: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.rule == "restricted-member-access")
            .collect();
        assert_eq!(restricted.len(), 2, "got: {restricted:?}");
        assert!(restricted[0].message.contains("hardwareConcurrency"));
        assert!(restricted[1].message.contains("Bare reference"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_error_emits_diagnostic_without_panicking() {
        let diags = lint_js("export const x = (((;");
        assert!(!diags.is_empty());
        assert_eq!(diags[0].rule, "parse-error");
        assert_eq!(diags[0].severity, Severity::Error);
    }

    #[test]
    fn arguments_is_allowed_in_no_undef() {
        let src = "export function f() {\n  return arguments.length;\n}\n";
        let diags = lint_js(src);
        assert!(
            !diags.iter().any(|d| d.rule == "no-undef"),
            "unexpected no-undef: {diags:?}"
        );
    }

    #[test]
    fn run_lint_skips_non_utf8_files() {
        let dir = std::env::temp_dir().join(format!(
            "estrogen-lint-utf8-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("legacy.js"), [0x8a_u8, 0x9a, 0x61, 0x0a]).unwrap();
        let report = run_lint(&dir, &default_cfg(), &LintOptions::default()).unwrap();
        assert_eq!(report.errors, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
