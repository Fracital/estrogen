//! Native parity for the kind of a VM closure: async, generator and async
//! generator functions inherit from the matching intrinsic prototype.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-function-kind-{}-{tag}.mjs",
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

/// `k(fn)` records the constructor name, the toString tag, and whether the
/// prototype is the realm's own intrinsic, read from a Function-built literal.
const SCENARIOS: &[(&str, &str)] = &[
    ("plain", "log(k(function(){}),k(()=>1))"),
    ("async", "log(k(async function(){}),k(async()=>1))"),
    ("generator", "log(k(function*(){}))"),
    ("async-generator", "log(k(async function*(){}))"),
    (
        "methods",
        "const o={async a(){},*g(){},async *ag(){},m(){}};class C{async a(){}static *g(){}}log(k(o.a),k(o.g),k(o.ag),k(o.m),k(C.prototype.a),k(C.g))",
    ),
    (
        "bare-mux-loader",
        "const AsyncFunction=(async function(){}).constructor;const load=new AsyncFunction('x','return await x');await load(5).then(v=>log('loaded',v))",
    ),
    (
        "still-callable",
        "const f=async function(a){return a*2};const g=function*(){yield 1;yield 2};log(await f.call(null,4),[...g.apply(null,[])].join(),typeof f.bind,f.length,f.name)",
    ),
];

const PRELUDE: &str = r#"const events=[];const log=(...a)=>events.push(a.map(String).join(' '));const intrinsic={AsyncFunction:Object.getPrototypeOf(new Function('return async function(){}')()),GeneratorFunction:Object.getPrototypeOf(new Function('return function*(){}')()),AsyncGeneratorFunction:Object.getPrototypeOf(new Function('return async function*(){}')()),Function:Function.prototype};const k=(fn)=>{const c=fn.constructor.name;return JSON.stringify([c,Object.prototype.toString.call(fn),Object.getPrototypeOf(fn)===intrinsic[c]])};"#;

#[test]
fn closure_kinds_match_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"function-kind-native-parity".to_vec()),
        ..Options::default()
    };
    for (name, body) in SCENARIOS {
        let source = format!("{PRELUDE}{body};console.log(JSON.stringify(events));export {{}};");
        let (ok, expected, error) = node(&source, &format!("native-{name}"));
        assert!(ok, "native {name} failed: {error}");
        let vm = try_compile_chunk(&source, &options)
            .expect("compile error")
            .unwrap_or_else(|| panic!("VM fallback {name}"));
        let (ok, actual, error) = node(&vm, &format!("vm-{name}"));
        assert!(ok, "VM {name} failed: {error}");
        assert_eq!(actual, expected, "VM mismatch {name}");
    }
}
