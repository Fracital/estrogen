//! OXC-based JS/ESM pre-lowering for `StompRealm` and `StompVM`.
//!
//! [`prelower_for_realm`] performs a single OXC parse + semantic pass over a
//! script or ES module and produces clean JavaScript ready for native V8
//! Maglev/TurboFan JIT execution:
//!
//! 1. **Free-global lowering**: unresolved global references (from
//!    `oxc_semantic`) are rewritten to `__stomp_env__.<name>` (and
//!    `globalThis`/`self`/`window` to `__stomp_env__`), eliminating the
//!    `with (Proxy)` + direct `eval()` deopt in Worker/compartment realms.
//! 2. **ESM `import`/`export` lowering**: `import` and `export` declarations
//!    are lowered via the OXC AST (not regexes) into `__stomp_import__` calls
//!    and `__stomp_exports__` assignments, so single-line/minified modules work
//!    reliably.
//! 3. **Content-hash & metadata**: returns the input SHA-256 hex digest along
//!    with extracted `imports`, `exports`, and `free_globals` lists for
//!    pre-rewrite compile-cache keying.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BindingPattern, Declaration, ExportDefaultDeclarationKind, ImportDeclarationSpecifier,
    ModuleExportName, Statement,
};
use oxc_ast::AstKind;
use oxc_ast_visit::{walk, Visit};
use oxc_diagnostics::Severity;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::edit::{Edit, EditSet};
use crate::error::{Error, Result};
use crate::tsx::{transform_tsx, TsxOptions};

/// Options controlling [`prelower_for_realm`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RealmLowerOptions {
    /// Parse and lower as an ES module (`true`) or classic script (`false`).
    pub module: bool,
    /// Identifier of the virtualized global environment object. Defaults to
    /// `"__stomp_env__"`.
    pub env_ident: String,
    /// Identifier of the module import helper. Defaults to `"__stomp_import__"`.
    pub import_ident: String,
    /// Identifier of the module exports object. Defaults to `"__stomp_exports__"`.
    pub exports_ident: String,
    /// Rewrite unresolved global references to `<env_ident>.<name>`. Defaults to `true`.
    pub lower_globals: bool,
    /// Optional TSX/JSX/TypeScript transform options. When set, [`prelower_for_realm`]
    /// transforms TypeScript/JSX via OXC before lowering ESM and free globals.
    pub tsx: Option<TsxOptions>,
}

impl Default for RealmLowerOptions {
    fn default() -> Self {
        RealmLowerOptions {
            module: false,
            env_ident: "__stomp_env__".to_string(),
            import_ident: "__stomp_import__".to_string(),
            exports_ident: "__stomp_exports__".to_string(),
            lower_globals: true,
            tsx: None,
        }
    }
}

/// Output of [`prelower_for_realm`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoweredScript {
    /// Pre-lowered JavaScript ready for native JIT execution.
    pub code: String,
    /// Lowercase hex SHA-256 digest of the input source (for compile-cache keying).
    pub sha256: String,
    /// Static ESM import specifiers (deduplicated, in source order).
    pub imports: Vec<String>,
    /// Exported binding names (in source order).
    pub exports: Vec<String>,
    /// Unresolved global identifiers referenced by the script/module (sorted, unique).
    pub free_globals: Vec<String>,
    /// True when ESM syntax was lowered into `__stomp_import__` / `__stomp_exports__`.
    pub module_lowered: bool,
}

/// Pre-lower a JavaScript script or ES module for `StompRealm` / `StompVM`.
pub fn prelower_for_realm(source: &str, options: &RealmLowerOptions) -> Result<LoweredScript> {
    let sha256 = sha256_hex(source.as_bytes());
    let transformed_storage: Option<String> = match &options.tsx {
        Some(tsx_opts) => Some(transform_tsx(source, tsx_opts)?.code),
        None => None,
    };
    let source = transformed_storage.as_deref().unwrap_or(source);
    let allocator = Allocator::default();
    let source_type = if options.module {
        SourceType::mjs()
    } else {
        SourceType::cjs()
    };
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if let Some(err) = parsed
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(Error::Parse {
            path: PathBuf::from("<realm>"),
            message: err.to_string(),
        });
    }

    let semantic_ret = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(&parsed.program);
    let semantic = &semantic_ret.semantic;
    let scoping = semantic.scoping();

    let mut edits = EditSet::new();
    let mut free_globals_set: BTreeSet<String> = BTreeSet::new();

    // 1. Collect ESM module lowering edits first so free-global edits never
    // overlap replaced import/export statements.
    let mut imports: Vec<String> = Vec::new();
    let mut seen_imports: HashSet<String> = HashSet::new();
    let mut exports: Vec<String> = Vec::new();
    let mut export_footer: Vec<String> = Vec::new();
    let mut import_seq = 0usize;
    let mut has_async_imports = options.module && has_top_level_await(&parsed.program);
    let mut replaced_ranges: Vec<(usize, usize)> = Vec::new();

    if options.module {
        for stmt in &parsed.program.body {
            match stmt {
                Statement::ImportDeclaration(decl) => {
                    let span = decl.span;
                    let spec = decl.source.value.as_str().unwrap_or_default().to_string();
                    if seen_imports.insert(spec.clone()) {
                        imports.push(spec.clone());
                    }
                    has_async_imports = true;
                    let spec_json = serde_json::to_string(&spec).unwrap_or_default();
                    let replacement = match &decl.specifiers {
                        None => format!("await {}({});", options.import_ident, spec_json),
                        Some(specs) if specs.is_empty() => {
                            format!("await {}({});", options.import_ident, spec_json)
                        }
                        Some(specs) => {
                            let mod_var = format!("__stomp_m{import_seq}");
                            import_seq += 1;
                            let mut parts = vec![format!(
                                "const {mod_var} = await {}({});",
                                options.import_ident, spec_json
                            )];
                            for s in specs {
                                match s {
                                    ImportDeclarationSpecifier::ImportDefaultSpecifier(d) => {
                                        parts.push(format!(
                                            "const {} = {mod_var}.default;",
                                            d.local.name
                                        ));
                                    }
                                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(ns) => {
                                        parts.push(format!("const {} = {mod_var};", ns.local.name));
                                    }
                                    ImportDeclarationSpecifier::ImportSpecifier(named) => {
                                        let imported = module_export_name(&named.imported);
                                        let imp_json =
                                            serde_json::to_string(&imported).unwrap_or_default();
                                        parts.push(format!(
                                            "const {} = {mod_var}[{imp_json}];",
                                            named.local.name
                                        ));
                                    }
                                }
                            }
                            parts.join(" ")
                        }
                    };
                    replaced_ranges.push((span.start as usize, span.end as usize));
                    edits.push(Edit::replace(
                        span.start as usize,
                        span.end as usize,
                        replacement,
                    ));
                }
                Statement::ExportDefaultDeclaration(decl) => {
                    let span = decl.span;
                    exports.push("default".to_string());
                    match &decl.declaration {
                        ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                            if let Some(id) = &f.id {
                                let name = id.name.as_str();
                                let fn_start = f.span.start as usize;
                                edits.push(Edit::replace(span.start as usize, fn_start, ""));
                                replaced_ranges.push((span.start as usize, fn_start));
                                export_footer
                                    .push(format!("{}.default = {name};", options.exports_ident));
                            } else {
                                let fn_start = f.span.start as usize;
                                edits.push(Edit::replace(
                                    span.start as usize,
                                    fn_start,
                                    format!("{}.default = ", options.exports_ident),
                                ));
                                replaced_ranges.push((span.start as usize, fn_start));
                            }
                        }
                        ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                            if let Some(id) = &c.id {
                                let name = id.name.as_str();
                                let cls_start = c.span.start as usize;
                                edits.push(Edit::replace(span.start as usize, cls_start, ""));
                                replaced_ranges.push((span.start as usize, cls_start));
                                export_footer
                                    .push(format!("{}.default = {name};", options.exports_ident));
                            } else {
                                let cls_start = c.span.start as usize;
                                edits.push(Edit::replace(
                                    span.start as usize,
                                    cls_start,
                                    format!("{}.default = ", options.exports_ident),
                                ));
                                replaced_ranges.push((span.start as usize, cls_start));
                            }
                        }
                        _ => {
                            let expr_start = decl.declaration.span().start as usize;
                            edits.push(Edit::replace(
                                span.start as usize,
                                expr_start,
                                format!("{}.default = ", options.exports_ident),
                            ));
                            replaced_ranges.push((span.start as usize, expr_start));
                        }
                    }
                }
                Statement::ExportFromDeclaration(decl) => {
                    let span = decl.span;
                    let spec = decl.source.value.as_str().unwrap_or_default().to_string();
                    if seen_imports.insert(spec.clone()) {
                        imports.push(spec.clone());
                    }
                    has_async_imports = true;
                    let spec_json = serde_json::to_string(&spec).unwrap_or_default();
                    let mod_var = format!("__stomp_m{import_seq}");
                    import_seq += 1;
                    let mut parts = vec![format!(
                        "const {mod_var} = await {}({});",
                        options.import_ident, spec_json
                    )];
                    for s in &decl.specifiers {
                        let local = module_export_name(&s.local);
                        let exported = module_export_name(&s.exported);
                        exports.push(exported.clone());
                        let local_json = serde_json::to_string(&local).unwrap_or_default();
                        let exp_json = serde_json::to_string(&exported).unwrap_or_default();
                        parts.push(format!(
                            "{}[{exp_json}] = {mod_var}[{local_json}];",
                            options.exports_ident
                        ));
                    }
                    replaced_ranges.push((span.start as usize, span.end as usize));
                    edits.push(Edit::replace(
                        span.start as usize,
                        span.end as usize,
                        parts.join(" "),
                    ));
                }
                Statement::ExportDeclaration(decl) => {
                    let span = decl.span;
                    let inner_start = decl.declaration.span().start as usize;
                    edits.push(Edit::replace(span.start as usize, inner_start, ""));
                    replaced_ranges.push((span.start as usize, inner_start));
                    let mut names = Vec::new();
                    collect_decl_names(&decl.declaration, &mut names);
                    for name in names {
                        let exp_json = serde_json::to_string(&name).unwrap_or_default();
                        exports.push(name.clone());
                        export_footer
                            .push(format!("{}[{exp_json}] = {name};", options.exports_ident));
                    }
                }
                Statement::ExportNamedDeclaration(decl) => {
                    let span = decl.span;
                    for s in &decl.specifiers {
                        let local = module_export_name(&s.local);
                        let exported = module_export_name(&s.exported);
                        let exp_json = serde_json::to_string(&exported).unwrap_or_default();
                        exports.push(exported);
                        export_footer
                            .push(format!("{}[{exp_json}] = {local};", options.exports_ident));
                    }
                    replaced_ranges.push((span.start as usize, span.end as usize));
                    edits.push(Edit::replace(span.start as usize, span.end as usize, ""));
                }
                Statement::ExportAllDeclaration(decl) => {
                    let span = decl.span;
                    let spec = decl.source.value.as_str().unwrap_or_default().to_string();
                    if seen_imports.insert(spec.clone()) {
                        imports.push(spec.clone());
                    }
                    has_async_imports = true;
                    let spec_json = serde_json::to_string(&spec).unwrap_or_default();
                    let replacement = if let Some(exported) = &decl.exported {
                        let name = module_export_name(exported);
                        exports.push(name.clone());
                        let name_json = serde_json::to_string(&name).unwrap_or_default();
                        format!(
                            "{}[{name_json}] = await {}({});",
                            options.exports_ident, options.import_ident, spec_json
                        )
                    } else {
                        format!(
                            "Object.assign({}, await {}({}));",
                            options.exports_ident, options.import_ident, spec_json
                        )
                    };
                    replaced_ranges.push((span.start as usize, span.end as usize));
                    edits.push(Edit::replace(
                        span.start as usize,
                        span.end as usize,
                        replacement,
                    ));
                }
                _ => {}
            }
        }
    }

    // 2. Collect free-global references from `oxc_semantic` and rewrite them
    // to `<env_ident>.<name>` (or `<env_ident>` for `globalThis`/`self`/`window`).
    for (name, ref_ids) in scoping.root_unresolved_references() {
        let ident = name.as_str();
        if matches!(ident, "undefined" | "NaN" | "Infinity" | "arguments")
            || ident == options.env_ident
            || ident == options.import_ident
            || ident == options.exports_ident
        {
            continue;
        }
        free_globals_set.insert(ident.to_string());
        if !options.lower_globals {
            continue;
        }
        let target = if matches!(ident, "globalThis" | "self" | "window") {
            options.env_ident.clone()
        } else {
            format!("{}.{ident}", options.env_ident)
        };
        for &ref_id in ref_ids {
            let reference = scoping.get_reference(ref_id);
            let node_id = reference.node_id();
            let node = semantic.nodes().get_node(node_id);
            let span = node.kind().span();
            let start = span.start as usize;
            let end = span.end as usize;
            if replaced_ranges
                .iter()
                .any(|&(rs, re)| start >= rs && end <= re)
            {
                continue;
            }
            // Preserve property key name for shorthand object properties (`{ fetch }` -> `{ fetch: __stomp_env__.fetch }`).
            let parent = semantic.nodes().parent_node(node_id);
            let replacement = if matches!(
                parent.kind(),
                AstKind::ObjectProperty(prop) if prop.shorthand
            ) {
                format!("{ident}: {target}")
            } else {
                target.clone()
            };
            edits.push(Edit::replace(start, end, replacement));
        }
    }

    let body = edits.apply(source)?;
    let code = if options.module {
        let async_kw = if has_async_imports { "async " } else { "" };
        let footer = if export_footer.is_empty() {
            String::new()
        } else {
            format!("\n{}", export_footer.join("\n"))
        };
        format!(
            "({async_kw}function({env}, {imp}) {{\n'use strict';\nconst {exp} = Object.create(null);\n{body}{footer}\nreturn {exp};\n}})",
            env = options.env_ident,
            imp = options.import_ident,
            exp = options.exports_ident,
        )
    } else {
        body
    };

    Ok(LoweredScript {
        code,
        sha256,
        imports,
        exports,
        free_globals: free_globals_set.into_iter().collect(),
        module_lowered: options.module,
    })
}

fn module_export_name(name: &ModuleExportName<'_>) -> String {
    match name {
        ModuleExportName::IdentifierName(id) => id.name.as_str().to_string(),
        ModuleExportName::IdentifierReference(id) => id.name.as_str().to_string(),
        ModuleExportName::StringLiteral(s) => s.value.as_str().unwrap_or_default().to_string(),
    }
}

fn collect_decl_names(decl: &Declaration<'_>, out: &mut Vec<String>) {
    match decl {
        Declaration::VariableDeclaration(var) => {
            for d in &var.declarations {
                collect_binding_names(&d.id, out);
            }
        }
        Declaration::FunctionDeclaration(f) => {
            if let Some(id) = &f.id {
                out.push(id.name.as_str().to_string());
            }
        }
        Declaration::ClassDeclaration(c) => {
            if let Some(id) = &c.id {
                out.push(id.name.as_str().to_string());
            }
        }
        _ => {}
    }
}

fn collect_binding_names(pat: &BindingPattern<'_>, out: &mut Vec<String>) {
    match pat {
        BindingPattern::BindingIdentifier(id) => out.push(id.name.as_str().to_string()),
        BindingPattern::ObjectPattern(obj) => {
            for p in &obj.properties {
                collect_binding_names(&p.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in arr.elements.iter().flatten() {
                collect_binding_names(elem, out);
            }
            if let Some(rest) = &arr.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            collect_binding_names(&assign.left, out);
        }
    }
}

/// Returns true when `program` contains a top-level `await` (or `for await`)
/// outside nested function boundaries, so module lowering emits `async function`.
fn has_top_level_await(program: &oxc_ast::ast::Program<'_>) -> bool {
    struct AwaitFinder {
        found: bool,
    }
    impl<'a> Visit<'a> for AwaitFinder {
        fn visit_await_expression(&mut self, _: &oxc_ast::ast::AwaitExpression<'a>) {
            self.found = true;
        }
        fn visit_for_of_statement(&mut self, stmt: &oxc_ast::ast::ForOfStatement<'a>) {
            if stmt.r#await {
                self.found = true;
            }
            walk::walk_for_of_statement(self, stmt);
        }
        fn visit_function(&mut self, _: &oxc_ast::ast::Function<'a>, _: oxc_semantic::ScopeFlags) {
            // Do not descend into nested functions.
        }
        fn visit_arrow_function_expression(
            &mut self,
            _: &oxc_ast::ast::ArrowFunctionExpression<'a>,
        ) {
            // Do not descend into nested arrows.
        }
    }
    let mut finder = AwaitFinder { found: false };
    finder.visit_program(program);
    finder.found
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowers_free_globals_without_touching_local_bindings() {
        let src = "const local = 10; const obj = { fetch }; console.log(local, window.location.href, obj.fetch);";
        let out = prelower_for_realm(src, &RealmLowerOptions::default()).unwrap();
        assert!(out.code.contains("{ fetch: __stomp_env__.fetch }"));
        assert!(out.code.contains("__stomp_env__.console.log"));
        assert!(out.code.contains("__stomp_env__.location.href"));
        assert!(!out.code.contains("__stomp_env__.local"));
        assert_eq!(out.sha256.len(), 64);
        assert!(out.free_globals.contains(&"fetch".to_string()));
        assert!(out.free_globals.contains(&"console".to_string()));
        assert!(out.free_globals.contains(&"window".to_string()));
        assert!(!out.module_lowered);
    }

    #[test]
    fn lowers_single_line_esm_imports_and_exports_via_ast() {
        let src = r#"import def, { a as b } from "./dep.js";export const x = b + 1;export function run(){return fetch(x);}export default def;"#;
        let out = prelower_for_realm(
            src,
            &RealmLowerOptions {
                module: true,
                ..RealmLowerOptions::default()
            },
        )
        .unwrap();
        assert!(out.module_lowered);
        assert_eq!(out.imports, vec!["./dep.js"]);
        assert_eq!(out.exports, vec!["x", "run", "default"]);
        assert!(out
            .code
            .starts_with("(async function(__stomp_env__, __stomp_import__)"));
        assert!(out.code.contains(r#"await __stomp_import__("./dep.js")"#));
        assert!(out.code.contains("__stomp_env__.fetch(x)"));
        assert!(out.code.contains(r#"__stomp_exports__["x"] = x;"#));
        assert!(out.code.contains(r#"__stomp_exports__["run"] = run;"#));
        assert!(out.code.contains("__stomp_exports__.default = def;"));
    }

    #[test]
    fn syntax_error_fails_closed() {
        let err = prelower_for_realm("function (", &RealmLowerOptions::default());
        assert!(err.is_err());
    }

    #[test]
    fn handles_top_level_await_class_static_blocks_and_async_generators() {
        let tla = "const res = await fetch('/tla'); export const ok = res.ok;";
        let out = prelower_for_realm(
            tla,
            &RealmLowerOptions {
                module: true,
                ..RealmLowerOptions::default()
            },
        )
        .unwrap();
        assert!(
            out.code
                .starts_with("(async function(__stomp_env__, __stomp_import__)"),
            "top-level await without imports must still emit async wrapper: {}",
            out.code
        );

        let exotic = r#"
export class Store {
    static items = [];
    static {
        Store.items.push(location.origin);
    }
}
export async function* stream(urls) {
    for (const u of urls) {
        yield await fetch(u);
    }
}
"#;
        let out2 = prelower_for_realm(
            exotic,
            &RealmLowerOptions {
                module: true,
                ..RealmLowerOptions::default()
            },
        )
        .unwrap();
        assert_eq!(out2.exports, vec!["Store", "stream"]);
        assert!(out2.code.contains("__stomp_env__.location.origin"));
        assert!(out2.code.contains("__stomp_env__.fetch(u)"));
        // Verify the lowered module reparses cleanly as standard JS.
        let alloc = Allocator::default();
        let reparsed = Parser::new(&alloc, &out2.code, SourceType::cjs()).parse();
        assert!(
            !reparsed
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error),
            "lowered output must reparse cleanly: {:?}",
            reparsed.diagnostics
        );
    }
}
