//! A VM function the chunk turns into a string keeps its own source as its
//! `toString` text (`function_source`, on by default), so code that rebuilds
//! it from that text in another context still runs. The Scramjet controller
//! does this: it writes `getInjectScripts.toString()` and its codec's
//! `encode.toString()` into a script for each proxied frame.
//!
//! Each case runs natively and through the VM in Node, and the two outputs
//! must match byte for byte.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-function-source-{}-{tag}.cjs",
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

fn compile(source: &str, seed: &[u8], function_source: bool) -> String {
    let options = Options {
        seed: Some(seed.to_vec()),
        function_source,
        ..Options::default()
    };
    try_compile_chunk(source, &options)
        .expect("compile error")
        .expect("VM fallback")
}

fn node_available() -> bool {
    Command::new("node").arg("--version").output().is_ok()
}

/// Every stringification form the scan finds, on every definition form it
/// resolves, plus a controller that rebuilds itself and its codec.
const CHUNK: &str = r#"(function(){
const out = {};
function decl(a, b) { return a + b; }
const arrow = (x) => x * 2;
const expr = function named(y) { return y - 1; };
var later; later = async function () { return 1; };
const obj = {
  method(z) { return z; },
  *gen() { yield 1; },
  async am() {},
  prop: (q) => q + 1,
  'quoted': function () { return 'q'; },
};
const config = { codec: {
  encode: e => e ? encodeURIComponent(e) : e,
  decode: e => e ? decodeURIComponent(e) : e,
} };
const ctl = { getInjectScripts: function e(t, i, n) {
  return 'self.__get=' + e.toString() + ';self.__enc=' + i.toString() + ';self.__dec=' + n + ';';
} };
globalThis.hook = function () { return 'h'; };
out.decl = decl.toString();
out.arrow = String(arrow);
out.expr = expr + '';
out.later = `${later}`;
out.method = Function.prototype.toString.call(obj.method);
out.gen = Reflect.apply(Function.prototype.toString, obj.gen, []);
out.am = ''.concat(obj.am);
out.prop = obj.prop.toString();
out.quoted = obj['quoted'].toString();
out.hook = '' + globalThis.hook;
let s = '<'; s += decl; out.plus = s;
out.direct = (() => 7).toString();
out.encoded = encodeURIComponent(arrow);
out.enc = config.codec.encode.toString();
out.dec = String(config.codec.decode);
out.script = ctl.getInjectScripts(1, config.codec.encode, config.codec.decode);
out.works = [decl(2, 3), arrow(4), expr(5), obj.method(6), obj.gen().next().value, obj.prop(7), obj.quoted(), globalThis.hook()];
// A function stringified only through a parameter is out of reach of a static
// scan, so the VM keeps it native.
function quiet() { return 0; }
const pick = (f) => f.toString();
globalThis.__quiet = pick(quiet);
globalThis.__out = out;
})();"#;

/// Rebuild the controller's script in a fresh context, as a proxied frame
/// would, and print everything.
const TAIL: &str = r#"
const vm = require('vm');
const ctx = { self: {} };
let rebuilt;
try {
  vm.runInNewContext(__out.script, ctx);
  rebuilt = [typeof ctx.self.__get, ctx.self.__enc('a b/c'), ctx.self.__dec('a%20b')];
} catch (e) { rebuilt = e.name; }
console.log(JSON.stringify({ ...__out, rebuilt }));
"#;

#[test]
fn stringified_functions_keep_their_source() {
    if !node_available() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let (ok, native, stderr) = node(&format!("{CHUNK}{TAIL}"), "native");
    assert!(ok, "native run failed: {stderr}");
    let vm = compile(CHUNK, b"function-source", true);
    // The kept text ships inside the encrypted program, not as plain source.
    assert!(!vm.contains("return a + b"), "kept source is in plain text");
    let (ok, got, stderr) = node(&format!("{vm}{TAIL}"), "vm");
    assert!(ok, "VM run failed: {stderr}");
    assert_eq!(got, native);

    let parsed: serde_json::Value = serde_json::from_str(&got).expect("json");
    assert_eq!(parsed["decl"], "function decl(a, b) { return a + b; }");
    assert_eq!(parsed["method"], "method(z) { return z; }");
    assert_eq!(
        parsed["rebuilt"],
        serde_json::json!(["function", "a%20b%2Fc", "a b"])
    );
}

#[test]
fn a_function_stringified_through_a_parameter_stays_native() {
    if !node_available() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let vm = compile(CHUNK, b"function-source-quiet", true);
    let (ok, got, stderr) = node(&format!("{vm}\nconsole.log(__quiet);"), "quiet");
    assert!(ok, "VM run failed: {stderr}");
    assert_eq!(got, "function quiet() { [native code] }");
}

#[test]
fn function_source_off_reads_native_and_the_rebuild_fails() {
    if !node_available() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let vm = compile(CHUNK, b"function-source-off", false);
    let (ok, got, stderr) = node(&format!("{vm}{TAIL}"), "off");
    assert!(ok, "VM run failed: {stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&got).expect("json");
    assert_eq!(parsed["decl"], "function decl() { [native code] }");
    assert_eq!(parsed["enc"], "function encode() { [native code] }");
    assert_eq!(parsed["rebuilt"], "SyntaxError");
    assert_eq!(
        parsed["works"],
        serde_json::json!([5, 8, 4, 6, 1, 8, "q", "h"])
    );
}
