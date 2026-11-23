//! Native parity for `super.x = v` writes in class and object literal methods.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    // `.cjs` keeps the chunk sloppy at the top level, so object literal methods
    // outside a class exercise the non-throwing write path.
    let path = std::env::temp_dir().join(format!(
        "estrogen-super-set-{}-{tag}.cjs",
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

const SCENARIOS: &[(&str, &str)] = &[
    (
        "monaco-setter",
        "class Base{set actionRunner(e){this._runner=e}get actionRunner(){return this._runner}}class Item extends Base{set actionRunner(e){super.actionRunner=e,log('menu',e)}}const i=new Item();i.actionRunner='r1';log(i._runner,Object.hasOwn(Item.prototype,'_runner'))",
    ),
    (
        "data-on-receiver",
        "class A{}A.prototype.x=1;class B extends A{m(){super.x=5;return[this.x,A.prototype.x,Object.hasOwn(this,'x')]}}log(JSON.stringify(new B().m()))",
    ),
    (
        "expression-value",
        "class A{}class B extends A{m(){const r=(super.y=7);return r}}log(new B().m())",
    ),
    (
        "strict-read-only",
        "class A{}Object.defineProperty(A.prototype,'z',{value:1,writable:false});class B extends A{m(){super.z=2}}try{new B().m();log('no throw')}catch(e){log(e.name)}",
    ),
    (
        "static-method",
        "class A{static set s(v){log('static set',v,this.name)}}class B extends A{static m(){super.s=9}}B.m()",
    ),
    (
        "this-before-rhs",
        "class A{}class B extends A{constructor(){try{super.q=(log('rhs'),1)}catch(e){log(e.name)}super()}}new B()",
    ),
    (
        "base-before-rhs",
        "class A{set k(v){log('A',v)}}class O{set k(v){log('O',v)}}class B extends A{m(){super.k=(Object.setPrototypeOf(B.prototype,O.prototype),1)}}new B().m();new B().m()",
    ),
    (
        "rhs-throws",
        "class A{set k(v){log('set',v)}}class B extends A{m(){super.k=(()=>{throw Error('rhs')})()}}try{new B().m()}catch(e){log(e.message)}",
    ),
];

#[test]
fn super_property_writes_match_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"super-set-native-parity".to_vec()),
        ..Options::default()
    };
    let tail = "\nconsole.log(JSON.stringify(globalThis.__observed));\n";
    for (name, body) in SCENARIOS {
        let source = format!(
            "globalThis.__observed=(function(){{const events=[];const log=(...a)=>events.push(a.map(String).join(' '));{body};return events}})();"
        );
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

/// An object literal method has no home object in the runtime yet, so any
/// `super` in one, read or write, falls back instead of failing at run time.
#[test]
fn object_literal_super_declines() {
    let options = Options {
        seed: Some(b"super-object-literal".to_vec()),
        ..Options::default()
    };
    for body in [
        "const o={__proto__:p,m(){return super.x}}",
        "const o={__proto__:p,m(){super.x=1}}",
        "const o={__proto__:p,get g(){return super.x}}",
        "const o={__proto__:p,m(a=super.x){return a}}",
        "const o={__proto__:p,m(){return()=>super.x}}",
    ] {
        let source = format!("(function(p){{{body};return o}})({{}});");
        assert!(
            try_compile_chunk(&source, &options)
                .expect("compile error")
                .is_none(),
            "expected a fallback for {body}"
        );
    }
    // A class method nested in an object literal method keeps its own home.
    let nested = "(function(){class A{get x(){return 4}}const o={m(){return class extends A{y(){return super.x}}}};return new(o.m())().y()})();";
    assert!(
        try_compile_chunk(nested, &options)
            .expect("compile error")
            .is_some(),
        "a nested class method's super should still compile"
    );
}

/// Forms this change does not lower still fall back rather than miscompile.
#[test]
fn computed_and_compound_super_writes_decline() {
    let options = Options {
        seed: Some(b"super-set-decline".to_vec()),
        ..Options::default()
    };
    for body in [
        "super['x']=1",
        "super.x+=1",
        "super.x++",
        "super.x||=1",
        "[super.x]=[1]",
    ] {
        let source =
            format!("(function(){{class A{{}}class B extends A{{m(){{{body}}}}}return B}})();");
        assert!(
            try_compile_chunk(&source, &options)
                .expect("compile error")
                .is_none(),
            "expected a fallback for {body}"
        );
    }
}
