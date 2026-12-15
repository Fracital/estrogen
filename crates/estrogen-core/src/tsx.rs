//! Full TypeScript, JSX, TSX, and React 18/19 transformation via OXC
//! (`oxc_transformer`).
//!
//! Compiles arbitrary TypeScript and React/JSX/TSX (automatic
//! `react/jsx-runtime`, `react/jsx-dev-runtime`, React Fast Refresh
//! `$RefreshReg$`/`$RefreshSig$`, generics, enums, legacy decorators,
//! `satisfies`, `import type`, Fragments `<>...</>`, SVG JSX, and
//! `'use client'`/`'use server'` directives) into clean JavaScript with zero
//! Node runtime, ready for `holyWisp` C11, `StompRealm`, or `ESTG` v1 IR.

use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_diagnostics::Severity;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{
    DecoratorOptions, JsxOptions, JsxRuntime, ReactRefreshOptions, TransformOptions, Transformer,
    TypeScriptOptions,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// JSX runtime mode for [`TsxOptions`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsxRuntimeMode {
    /// React 17/18/19 automatic runtime (`react/jsx-runtime` or `react/jsx-dev-runtime`).
    #[default]
    Automatic,
    /// Classic `React.createElement` runtime.
    Classic,
}

/// Configuration for [`transform_tsx`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TsxOptions {
    /// Virtual filename used to infer TS/JSX mode and source diagnostics
    /// (for example `"App.tsx"`, `"Component.jsx"`, `"util.ts"`).
    pub filename: String,
    /// Parse and strip TypeScript syntax (generics, enums, `import type`,
    /// `satisfies`, decorators). Inferred from `filename` if `None`.
    pub typescript: Option<bool>,
    /// Parse and lower JSX syntax. Inferred from `filename` if `None`.
    pub jsx: Option<bool>,
    /// JSX transform runtime (`automatic` or `classic`). Defaults to `automatic`.
    pub jsx_runtime: JsxRuntimeMode,
    /// Emit development JSX (`react/jsx-dev-runtime` / `jsxDEV`). Defaults to `false`.
    pub development: bool,
    /// Emit React Fast Refresh `$RefreshReg$` / `$RefreshSig$` instrumentation.
    /// Defaults to `false`.
    pub refresh: bool,
    /// Import source package for automatic JSX runtime. Defaults to `"react"`.
    pub import_source: String,
}

impl Default for TsxOptions {
    fn default() -> Self {
        TsxOptions {
            filename: "index.tsx".to_string(),
            typescript: None,
            jsx: None,
            jsx_runtime: JsxRuntimeMode::Automatic,
            development: false,
            refresh: false,
            import_source: "react".to_string(),
        }
    }
}

/// Output of [`transform_tsx`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsxOutput {
    /// Transformed ES2022+ JavaScript ready for V8, `StompRealm`, or `ESTG` v1 IR.
    pub code: String,
    /// Lowercase hex SHA-256 digest of the raw input source.
    pub sha256: String,
    /// Top-level directives preserved from the module (for example `["use client"]`).
    pub directives: Vec<String>,
    /// True when JSX parsing/lowering was enabled.
    pub is_jsx: bool,
    /// True when TypeScript stripping was enabled.
    pub is_typescript: bool,
}

/// Resolve OXC [`SourceType`] from [`TsxOptions`].
fn resolve_source_type(opts: &TsxOptions) -> (SourceType, bool, bool) {
    let lower = opts.filename.to_ascii_lowercase();
    let inferred_ts = lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".mts")
        || lower.ends_with(".cts");
    let inferred_jsx = lower.ends_with(".tsx") || lower.ends_with(".jsx");
    let is_ts = opts.typescript.unwrap_or(inferred_ts);
    let is_jsx = opts.jsx.unwrap_or(inferred_jsx);

    let st = match (is_ts, is_jsx) {
        (true, true) => SourceType::tsx(),
        (true, false) => SourceType::ts(),
        (false, true) => SourceType::jsx(),
        (false, false) => SourceType::mjs(),
    };
    (st, is_ts, is_jsx)
}

/// Transform TypeScript / JSX / TSX / React 18/19 source into clean JavaScript.
pub fn transform_tsx(source: &str, opts: &TsxOptions) -> Result<TsxOutput> {
    let sha256 = sha256_hex(source.as_bytes());
    let (source_type, is_typescript, is_jsx) = resolve_source_type(opts);
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if let Some(err) = parsed
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(Error::Parse {
            path: PathBuf::from(&opts.filename),
            message: err.to_string(),
        });
    }

    let mut program = parsed.program;
    let directives: Vec<String> = program
        .directives
        .iter()
        .map(|d| d.expression.value.as_str().unwrap_or_default().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let scoping = SemanticBuilder::new()
        .with_excess_capacity(2.0)
        .with_enum_eval(true)
        .build(&program)
        .semantic
        .into_scoping();

    let transform_options = TransformOptions {
        typescript: TypeScriptOptions::default(),
        decorator: DecoratorOptions {
            legacy: true,
            emit_decorator_metadata: false,
            ..DecoratorOptions::default()
        },
        jsx: JsxOptions {
            runtime: match opts.jsx_runtime {
                JsxRuntimeMode::Automatic => JsxRuntime::Automatic,
                JsxRuntimeMode::Classic => JsxRuntime::Classic,
            },
            development: opts.development,
            import_source: Some(opts.import_source.clone()),
            refresh: opts.refresh.then(ReactRefreshOptions::default),
            ..JsxOptions::default()
        },
        ..TransformOptions::default()
    };

    let ret = Transformer::new(&allocator, Path::new(&opts.filename), &transform_options)
        .build_with_scoping(scoping, &mut program);
    if let Some(err) = ret
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(Error::Parse {
            path: PathBuf::from(&opts.filename),
            message: err.to_string(),
        });
    }

    let code = Codegen::new().build(&program).code;
    Ok(TsxOutput {
        code,
        sha256,
        directives,
        is_jsx,
        is_typescript,
    })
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
    fn transforms_exotic_react_18_19_tsx_generics_fragments_svg_and_directives() {
        let src = r#"'use client';
import type { ReactNode } from 'react';
import React, { Suspense, use, lazy } from 'react';
import { createPortal } from 'react-dom';

enum Theme { Dark = 'dark', Light = 'light' }
interface Props<T> { value: T; label?: string; children?: ReactNode; }

const LazyPanel = lazy(() => import('./Panel'));
const cfg = { theme: Theme.Dark, retries: 3 } satisfies Record<string, unknown>;

export const GenericBox = <T,>(props: Props<T>) => {
    const data = use(Promise.resolve(props.value));
    return (
        <>
            <Suspense fallback={<span>Loading...</span>}>
                <LazyPanel {...props} data={data} theme={cfg.theme} />
            </Suspense>
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <circle cx="12" cy="12" r="10" />
            </svg>
            {createPortal(<div>{String(data)}</div>, document.body)}
        </>
    );
};
"#;
        let out = transform_tsx(src, &TsxOptions::default()).unwrap();
        assert_eq!(out.directives, vec!["use client"]);
        assert!(out.code.contains("\"use client\";") || out.code.contains("'use client';"));
        assert!(out.code.contains("react/jsx-runtime"));
        assert!(!out.code.contains("import type"));
        assert!(!out.code.contains("interface Props"));
        assert!(!out.code.contains("satisfies"));
        assert!(out.code.contains("Theme"));
        assert!(out.code.contains("createPortal"));
        assert!(out.code.contains("viewBox"));
    }

    #[test]
    fn transforms_dev_jsx_and_react_fast_refresh() {
        let src = r#"
import { useState } from 'react';
export function Counter() {
    const [count, setCount] = useState<number>(0);
    return <button onClick={() => setCount(c => c + 1)}>{count}</button>;
}
"#;
        let out = transform_tsx(
            src,
            &TsxOptions {
                filename: "Counter.tsx".into(),
                development: true,
                refresh: true,
                ..TsxOptions::default()
            },
        )
        .unwrap();
        assert!(out.code.contains("react/jsx-dev-runtime"));
        assert!(out.code.contains("$RefreshReg$"));
        assert!(out.code.contains("$RefreshSig$"));
    }

    #[test]
    fn transforms_legacy_decorators_and_enums() {
        let src = r#"
function sealed(target: Function) { Object.seal(target); }
enum Mode { Fast = 1, Safe = 2 }
@sealed
export class Engine {
    mode: Mode = Mode.Fast;
}
"#;
        let out = transform_tsx(
            src,
            &TsxOptions {
                filename: "Engine.ts".into(),
                ..TsxOptions::default()
            },
        )
        .unwrap();
        assert!(out.is_typescript && !out.is_jsx);
        assert!(!out.code.contains("@sealed"));
        assert!(out.code.contains("sealed"));
        assert!(out.code.contains("Mode"));
    }

    #[test]
    fn transforms_namespaces_const_enums_static_blocks_and_async_generators() {
        let src = r#"
export namespace Utils {
    export const enum Flags { Read = 1, Write = 2 }
    export const mask: number = Flags.Read | Flags.Write;
}
export class Cache<T> {
    static ready = false;
    static {
        Cache.ready = true;
    }
    async *entries(items: T[]): AsyncGenerator<T> {
        for (const item of items) {
            yield await Promise.resolve(item);
        }
    }
}
"#;
        let out = transform_tsx(
            src,
            &TsxOptions {
                filename: "Utils.ts".into(),
                ..TsxOptions::default()
            },
        )
        .unwrap();
        assert!(out.code.contains("Utils"));
        assert!(out.code.contains("static {"));
        assert!(out.code.contains("async *entries"));
        assert!(!out.code.contains("AsyncGenerator"));
        // Output must reparse as valid ES module JS with zero TypeScript remaining.
        let alloc = Allocator::default();
        let reparsed = Parser::new(&alloc, &out.code, SourceType::mjs()).parse();
        assert!(
            !reparsed
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error),
            "transformed TS output must reparse as JS: {:?}",
            reparsed.diagnostics
        );
    }
}
