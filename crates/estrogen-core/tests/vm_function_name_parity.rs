//! Native parity for SetFunctionName under computed keys: methods, accessors,
//! anonymous function and arrow values, Symbol keys, and key side effects.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-function-name-{}-{tag}.mjs",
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

/// Each body runs inside a function with `log` (an event list) and `d(fn)`,
/// which records a function's name and its `name` descriptor flags.
const SCENARIOS: &[(&str, &str)] = &[
    ("string-method", "const k='from';const o={[k](){}};log(d(o[k]))"),
    ("number-method", "const o={[1+1](){}};log(d(o[2]))"),
    ("symbol-description", "const s=Symbol('tag');const o={[s](){}};log(d(o[s]))"),
    ("symbol-empty-description", "const s=Symbol('');const o={[s](){}};log(d(o[s]))"),
    ("symbol-no-description", "const s=Symbol();const o={[s](){}};log(d(o[s]))"),
    ("symbol-iterator", "const o={*[Symbol.iterator](){}};log(d(o[Symbol.iterator]))"),
    ("async-method", "const k='am';const o={async [k](){}};log(d(o.am))"),
    ("async-generator-method", "const k='ag';const o={async *[k](){}};log(d(o.ag))"),
    (
        "getter-setter",
        "const k='acc';const o={get [k](){return 1},set [k](v){}};const p=Object.getOwnPropertyDescriptor(o,k);log(d(p.get),d(p.set))",
    ),
    (
        "symbol-accessors",
        "const s=Symbol('sa');const n=Symbol();const o={get [s](){return 1},set [n](v){}};log(d(Object.getOwnPropertyDescriptor(o,s).get),d(Object.getOwnPropertyDescriptor(o,n).set))",
    ),
    ("anonymous-arrow", "const k='arrow';const o={[k]:()=>1};log(d(o.arrow))"),
    ("async-arrow", "const k='aa';const o={[k]:async()=>1};log(d(o.aa))"),
    ("anonymous-function", "const k='fe';const o={[k]:function(){}};log(d(o.fe))"),
    ("named-function", "const k='slot';const o={[k]:function own(){}};log(d(o.slot))"),
    (
        "existing-function-value",
        "function keep(){}const k='other';const o={[k]:keep};log(d(o.other))",
    ),
    ("number-value", "const k='n';const o={[k]:5};log(o.n)"),
    (
        "key-side-effects",
        "let calls=0;const key={toString(){calls++;log('key');return 'fx'}};const o={[key](){log('body')}};o.fx();log(calls,d(o.fx))",
    ),
    (
        "key-before-value",
        "const key={toString(){log('key');return 'kv'}};const o={[key]:(log('value'),7)};log(o.kv)",
    ),
    (
        "key-before-arrow",
        "const key={toString(){log('key');return 'ka'}};const o={[(log('expr'),key)]:()=>0};log(d(o.ka))",
    ),
    (
        "accessor-key-order",
        "const key={toString(){log('key');return 'ak'}};const o={get [(log('expr'),key)](){return 3}};log(o.ak)",
    ),
    (
        "class-key-order",
        "const mk=(n)=>({toString(){log('key '+n);return n}});class A{[(log('expr a'),mk('a'))](){}static [(log('expr b'),mk('b'))]=1;[(log('expr c'),mk('c'))]=2}log(d(A.prototype.a),A.b,new A().c)",
    ),
    (
        "throwing-key",
        "const key={toString(){throw Error('bad key')}};try{({[key](){}})}catch(e){log(e.message)}",
    ),
    (
        "class-computed-method",
        "const k='cm';class A{[k](){}static [k+'s'](){}}log(d(A.prototype.cm),d(A.cms))",
    ),
    (
        "class-computed-accessor",
        "const k='ca';class A{get [k](){return 1}}log(d(Object.getOwnPropertyDescriptor(A.prototype,k).get))",
    ),
    (
        "stomp-typedarray-hook",
        "const name='from';const original=Uint8Array.from;const hook={[name](...a){return original.apply(this,a)}}[name];log(d(hook),typeof Uint8Array[hook.name],Array.from(hook.call(Uint8Array,[1,2])).join())",
    ),
];

const PRELUDE: &str = r#"globalThis.__observed=(()=>{const events=[];const log=(...a)=>events.push(a.map(String).join(' '));const d=(fn)=>{const p=Object.getOwnPropertyDescriptor(fn,'name');return JSON.stringify([fn.name,p.writable,p.enumerable,p.configurable])};"#;

#[test]
fn computed_function_names_match_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"function-name-native-parity".to_vec()),
        ..Options::default()
    };
    let tail = "\nconsole.log(JSON.stringify(globalThis.__observed));\n";
    for (name, body) in SCENARIOS {
        let source = format!("{PRELUDE}{body};return events}})();");
        let (ok, expected, error) = node(&format!("{source}{tail}"), &format!("native-{name}"));
        assert!(ok, "native {name} failed: {error}");
        let vm = try_compile_chunk(&source, &options)
            .expect("compile error")
            .unwrap_or_else(|| panic!("VM fallback {name}"));
        let (ok, actual, error) = node(&format!("{vm}{tail}"), &format!("vm-{name}"));
        assert!(ok, "VM {name} failed: {error}");
        assert_eq!(actual, expected, "VM mismatch {name}");
    }
}
