//! Native parity for `super.x = v` writes in class and object literal methods.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    // `.cjs` keeps the chunk sloppy at the top level, so object literal methods
    // outside a class exercise the non-throwing write path.
    let safe_tag: String = tag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = std::env::temp_dir().join(format!(
        "estrogen-super-set-{}-{safe_tag}.cjs",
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

/// Run each `(name, body)` natively and as VM output and compare what the
/// body logs. Every scenario must compile.
fn check(scenarios: &[(&str, &str)], seed: &[u8]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(seed.to_vec()),
        ..Options::default()
    };
    let tail = "\nconsole.log(JSON.stringify(globalThis.__observed));\n";
    for (name, body) in scenarios {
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

#[test]
fn super_property_writes_match_native() {
    check(SCENARIOS, b"super-set-native-parity");
}

/// `super` in an object literal method, getter, setter, default parameter or
/// nested arrow takes the literal as its home object, read or write.
#[test]
fn object_literal_super_matches_native() {
    check(
        &[
            ("read", "const p={x:1};const o={__proto__:p,m(){return super.x}};log(o.m())"),
            (
                "write",
                "const p={x:1};const o={__proto__:p,m(){super.x=2;return this.x}};log(o.m(),p.x)",
            ),
            (
                "getter",
                "const p={x:3};const o={__proto__:p,get g(){return super.x}};log(o.g)",
            ),
            (
                "default-param",
                "const p={x:4};const o={__proto__:p,m(a=super.x){return a}};log(o.m())",
            ),
            (
                "arrow",
                "const p={x:5};const o={__proto__:p,m(){return()=>super.x}};log(o.m()())",
            ),
            (
                "nested-class",
                "class A{get x(){return 4}}const o={m(){return class extends A{y(){return super.x}}}};log(new(o.m())().y())",
            ),
        ],
        b"super-object-literal",
    );
}

/// Computed, compound, logical, update and destructuring writes through
/// `super` compile and write the receiver.
#[test]
fn computed_and_compound_super_writes_match_native() {
    let scenarios: Vec<(String, String)> = [
        "super['x']=1",
        "super.x+=1",
        "super.x++",
        "super.x||=1",
        "[super.x]=[1]",
    ]
    .iter()
    .map(|body| {
        (
            body.to_string(),
            format!(
                "class A{{}}A.prototype.x=0;class B extends A{{m(){{{body};return[this.x,A.prototype.x].join()}}}}log(new B().m())"
            ),
        )
    })
    .collect();
    let refs: Vec<(&str, &str)> = scenarios
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_str()))
        .collect();
    check(&refs, b"super-set-compound");
}
