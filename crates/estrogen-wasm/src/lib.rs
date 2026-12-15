//! WebAssembly binding for estrogen.
//!
//! [`obfuscate`] runs the app-chunk passes over a JavaScript source string and
//! returns the new source and edit count. It is the engine behind the web demo:
//! the same Rust code the CLI runs
//! over a built file, compiled to `wasm32-unknown-unknown` and called from the
//! browser. Nothing is read from or written to disk.
//!
//! This raises the cost of reading the code. It is not secrecy. The pool key
//! ships in the returned source, so the output runs back to the input in any JS
//! engine, devtools included.

use estrogen_core::options::Options;
use serde::Serialize;
use wasm_bindgen::prelude::*;

/// The result handed back to JavaScript, serialized as a plain object
/// `{ code, edits, map, vm, vmDeclined }`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    /// The obfuscated source, or the original if nothing changed.
    code: String,
    /// Number of byte-range edits. Zero means no changes.
    edits: usize,
    /// The V3 source map JSON, when the result came from the edit-and-splice
    /// path. Absent for a VM chunk (a whole-file replacement) and for unchanged
    /// input.
    #[serde(skip_serializing_if = "Option::is_none")]
    map: Option<String>,
    /// Whether `code` is a VM chunk.
    vm: bool,
    /// Why the VM declined the source, when the VM was on and the result fell
    /// back to the literal pool.
    #[serde(skip_serializing_if = "Option::is_none")]
    vm_declined: Option<String>,
}

/// Obfuscate one JavaScript source string.
///
/// `source` is the code to obfuscate. `seed`, when a non-empty string, makes the
/// output deterministic: the same source and seed give byte-identical output, so
/// the demo's seed field repeats a build. An empty or absent seed draws fresh
/// per-file keys from the browser's crypto. `vm`, when `Some(false)`, turns the
/// bytecode VM off so every chunk takes the edit-and-splice path; the default
/// (absent or `Some(true)`) compiles a covered chunk to bytecode. `top_level`,
/// when `Some(true)`, renames a classic script's top-level names too (the
/// edit-and-splice path only); the default keeps them, since they can be globals.
/// `header`, when `Some(false)`, drops the generated comment header; the default
/// keeps it.
///
/// Returns a JSON string `{"code":...,"edits":...,"map":...,"vm":...,
/// "vmDeclined":...}` for the caller to parse; `map` is present only on an
/// edit-and-splice result, and `vmDeclined` only when the VM was on and fell
/// back, with the reason. A parse error, a
/// pass failure, or a canary surviving in the output rejects with the engine's
/// error string; the demo shows it and keeps the previous output.
#[wasm_bindgen]
pub fn obfuscate(
    source: &str,
    seed: Option<String>,
    vm: Option<bool>,
    top_level: Option<bool>,
    header: Option<bool>,
) -> Result<String, JsValue> {
    let mut options = Options::default();
    if let Some(seed) = seed {
        if !seed.is_empty() {
            options.seed = Some(seed.into_bytes());
        }
    }
    options.vm = vm.unwrap_or(true);
    options.top_level_names = top_level.unwrap_or(false);
    options.header = header.unwrap_or(true);

    let out = estrogen_core::obfuscate_js(source, &options)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;

    let payload = Output {
        code: out.code,
        edits: out.edits,
        map: out.map,
        vm: out.vm,
        vm_declined: out.vm_declined,
    };
    serde_json::to_string(&payload).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Pre-lower a JavaScript script or ES module for `StompRealm` / `StompVM`.
///
/// Lowers ESM `import`/`export` declarations to `__stomp_import__` and
/// `__stomp_exports__` via OXC AST and rewrites unresolved global references
/// to `__stomp_env__.<name>` so Worker/compartment realms avoid `with (Proxy)`
/// and run at full V8 Maglev/TurboFan speed.
///
/// Returns a JSON string `{"code":...,"sha256":...,"imports":[...],
/// "exports":[...],"free_globals":[...],"module_lowered":...}`.
#[wasm_bindgen]
pub fn prelower_for_realm(
    source: &str,
    module: Option<bool>,
    lower_globals: Option<bool>,
) -> Result<String, JsValue> {
    let options = estrogen_core::RealmLowerOptions {
        module: module.unwrap_or(false),
        lower_globals: lower_globals.unwrap_or(true),
        ..estrogen_core::RealmLowerOptions::default()
    };
    let out = estrogen_core::prelower_for_realm(source, &options)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_json::to_string(&out).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Compile a JavaScript script or ES module through estrogen's AOT optimizer
/// (constant folding, algebraic simplification, dead-branch elimination, and
/// bytecode peephole folding) into an `ESTG` v1 `cachedData` binary blob.
#[wasm_bindgen]
pub fn compile_to_ir(source: &str, module: Option<bool>) -> Result<Vec<u8>, JsValue> {
    let ir = estrogen_core::compile_to_ir(source, module.unwrap_or(false))
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    ir.to_binary()
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Compile a JavaScript script or ES module through estrogen's AOT optimizer
/// and return the JSON representation of `StompIrModule` (including
/// `source_sha256`, `source_byte_len`, `aot_stats`, and `hot_loop_hints`).
#[wasm_bindgen]
pub fn compile_to_ir_json(source: &str, module: Option<bool>) -> Result<String, JsValue> {
    let ir = estrogen_core::compile_to_ir(source, module.unwrap_or(false))
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_json::to_string(&ir).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Transform TypeScript / JSX / TSX / React 18/19 source into clean JavaScript
/// via OXC (`oxc_transformer`) and return JSON `TsxOutput`.
#[wasm_bindgen]
pub fn transform_tsx(
    source: &str,
    filename: Option<String>,
    development: Option<bool>,
    refresh: Option<bool>,
) -> Result<String, JsValue> {
    let opts = estrogen_core::TsxOptions {
        filename: filename.unwrap_or_else(|| "index.tsx".to_string()),
        development: development.unwrap_or(false),
        refresh: refresh.unwrap_or(false),
        ..estrogen_core::TsxOptions::default()
    };
    let out = estrogen_core::transform_tsx(source, &opts)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_json::to_string(&out).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Compile TypeScript / JSX / TSX / React 18/19 source directly into an
/// AOT-optimized `ESTG` v1 `cachedData` binary blob (`Uint8Array`).
#[wasm_bindgen]
pub fn compile_tsx_to_ir(
    source: &str,
    filename: Option<String>,
    development: Option<bool>,
    refresh: Option<bool>,
) -> Result<Vec<u8>, JsValue> {
    let opts = estrogen_core::TsxOptions {
        filename: filename.unwrap_or_else(|| "index.tsx".to_string()),
        development: development.unwrap_or(false),
        refresh: refresh.unwrap_or(false),
        ..estrogen_core::TsxOptions::default()
    };
    let ir = estrogen_core::compile_tsx_to_ir(source, &opts)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    ir.to_binary()
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

/// estrogen's version, so the demo can print the engine it is running.
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
