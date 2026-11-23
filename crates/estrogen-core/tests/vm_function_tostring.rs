//! A VM closure reports built-in source text, `function name() { [native code] }`,
//! through a hooked Function.prototype.toString that also looks built-in.
//!
//! These chunks stringify their own functions, which `function_source` would
//! keep as source (see `vm_function_source.rs`), so they compile with it off.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-function-tostring-{}-{tag}.cjs",
        std::process::id()
    ));
    fs::write(&path, source).expect("write fixture");
    let out = Command::new("node").arg(&path).output().expect("run Node");
    fs::remove_file(path).ok();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().into(),
        String::from_utf8_lossy(&out.stderr).trim().into(),
    )
}

fn compile(source: &str, seed: &[u8]) -> String {
    let options = Options {
        seed: Some(seed.to_vec()),
        function_source: false,
        ..Options::default()
    };
    try_compile_chunk(source, &options)
        .expect("compile error")
        .expect("VM fallback")
}

fn node_available() -> bool {
    Command::new("node").arg("--version").output().is_ok()
}

#[test]
fn vm_closures_report_native_source() {
    if !node_available() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let source = r#"(function(){
const out = {};
function named(a, b) { return a + b; }
const arrow = (x) => x * 2;
const k = 'computed';
const o = { [k]() {}, get [k + 'Get']() { return 1; }, async am() {}, *gen() {} };
class Shape { area() { return 0; } static make() { return new Shape(); } }
const renamed = function original() {};
Object.defineProperty(renamed, 'name', { value: 'later' });
out.named = named.toString();
out.arrow = String(arrow);
out.computed = `${o.computed}`;
out.getter = Object.getOwnPropertyDescriptor(o, 'computedGet').get.toString();
out.async = o.am.toString();
out.gen = o.gen.toString();
out.cls = Shape.toString();
out.method = Shape.prototype.area.toString();
out.static = Function.prototype.toString.call(Shape.make);
out.renamed = renamed.toString();
out.stillWorks = [named(2, 3), arrow(4), new Shape().area()];
globalThis.__vm = out;
})();"#;
    let tail = r#"
const t = Function.prototype.toString;
const realFn = new Function('return function real(a) { return a; }')();
let error;
try { t.call(1); } catch (e) { error = { name: e.name, message: e.message, top: e.stack.split('\n')[1] }; }
console.log(JSON.stringify({ ...globalThis.__vm,
  hook: [t.toString(), t.name, t.length, Object.hasOwn(t, 'prototype'), String(t.call(t))],
  real: realFn.toString(), builtin: Math.max.toString(), error }));
"#;
    let vm = compile(source, b"function-tostring");
    let (ok, stdout, stderr) = node(&format!("{vm}{tail}"), "vm");
    assert!(ok, "VM run failed: {stderr}");
    let got: serde_json::Value = serde_json::from_str(&stdout).expect("json");
    let native = |name: &str| format!("function {name}() {{ [native code] }}");
    assert_eq!(got["named"], native("named"));
    assert_eq!(got["arrow"], native("arrow"));
    assert_eq!(got["computed"], native("computed"));
    assert_eq!(got["getter"], native("get computedGet"));
    assert_eq!(got["async"], native("am"));
    assert_eq!(got["gen"], native("gen"));
    assert_eq!(got["cls"], native("Shape"));
    assert_eq!(got["method"], native("area"));
    assert_eq!(got["static"], native("make"));
    // An engine prints the initial name, not one defined later.
    assert_eq!(got["renamed"], native("original"));
    assert_eq!(got["stillWorks"], serde_json::json!([5, 8, 0]));
    assert_eq!(
        got["hook"],
        serde_json::json!([native("toString"), "toString", 0, false, native("toString")])
    );
    assert_eq!(got["real"], "function real(a) { return a; }");
    assert_eq!(got["builtin"], native("max"));

    // The non-function error matches the engine's own, and the hook's frame
    // shows no source location.
    let (ok, stdout, stderr) = node(
        "try{Function.prototype.toString.call(1)}catch(e){console.log(JSON.stringify({name:e.name,message:e.message}))}",
        "native-error",
    );
    assert!(ok, "native run failed: {stderr}");
    let native_error: serde_json::Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(got["error"]["name"], native_error["name"]);
    assert_eq!(got["error"]["message"], native_error["message"]);
    let top = got["error"]["top"].as_str().expect("stack frame");
    assert!(
        top.ends_with("(<anonymous>)"),
        "hook frame shows a location: {top}"
    );
}

/// Two VM chunks on one page each wrap the toString they find. Both chunks'
/// closures read as native, and other functions keep their real source. These
/// chunks never read `.name`, so the VM drops their function names, and the
/// text shows the same empty name `.name` would.
#[test]
fn several_vm_chunks_chain_their_hooks() {
    if !node_available() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let first = compile(
        "(function(){globalThis.__a=function alpha(){return 1};})();",
        b"chain-first",
    );
    let second = compile(
        "(function(){globalThis.__b=function beta(){return 2};})();",
        b"chain-second",
    );
    let tail = r#"
console.log(JSON.stringify([__a.toString(), __b.toString(), (function gamma(){}).toString(),
  Function.prototype.toString.toString(), __a() + __b()]));
"#;
    let (ok, stdout, stderr) = node(&format!("{first}\n{second}\n{tail}"), "chain");
    assert!(ok, "VM run failed: {stderr}");
    assert_eq!(
        stdout,
        r#"["function () { [native code] }","function () { [native code] }","function gamma(){}","function toString() { [native code] }",3]"#
    );
}
