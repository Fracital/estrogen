//! Native parity for labeled continuation across nested iterators.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};
fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-continue-{}-{tag}.mjs",
        std::process::id()
    ));
    fs::write(&path, source).expect("write fixture");
    let out = Command::new("node").arg(&path).output().expect("Node");
    fs::remove_file(path).ok();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().into(),
        String::from_utf8_lossy(&out.stderr).trim().into(),
    )
}
#[test]
fn labeled_continue_iterator_close_parity() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let scenarios = [
        ("nested-three", "outer:for(const a of it('a')){for(const b of it('b')){for(const c of it('c')){events.push('body');continue outer}}}"),
        ("numbered-outer", "outer:for(let i=0;i<3;i++){for(const b of it('b')){for(const c of it('c')){events.push('body:'+i);continue outer}}}"),
        ("outer-array", "outer:for(const i of [1,2,3]){for(const b of it('b')){for(const c of it('c')){events.push('body:'+i);continue outer}}}"),
        ("with-finally", "outer:for(const a of it('a')){try{for(const b of it('b')){try{for(const c of it('c')){continue outer}}finally{events.push('inner-finally')}}}finally{events.push('outer-finally')}}"),
        ("with-catch", "outer:for(const a of it('a')){for(const b of it('b')){try{try{continue outer}catch(e){events.push('catch')}}finally{events.push('finally')}}}"),
        ("throw-inner-close", "try{outer:for(const a of it('a')){for(const b of it('b')){for(const c of it('throw')){continue outer}}}}catch(e){events.push('caught:'+e.message)}"),
    ];
    let opts = Options {
        seed: Some(b"labeled-continue-native-parity".to_vec()),
        ..Options::default()
    };
    for (name, body) in scenarios {
        let source = format!(
            r#"globalThis.__observed=(()=>{{const events=[];function it(id){{return {{[Symbol.iterator](){{let n=0;return {{next(){{return n++===0?{{value:id,done:false}}:{{done:true}}}},return(){{events.push('close:'+id);if(id==='throw')throw Error('close-throw');return {{done:true}}}}}}}}}}}}{body}return events}})();"#
        );
        let observe = "\nconsole.log(JSON.stringify(globalThis.__observed));\n";
        let (ok, expected, error) = node(&format!("{source}{observe}"), &format!("native-{name}"));
        assert!(ok, "native {name} failed: {error}");
        let candidate = try_compile_chunk(&source, &opts).expect("compile error");
        if name == "with-finally" || name == "with-catch" {
            assert!(
                candidate.is_none(),
                "crossed try must retain fallback: {name}"
            );
            continue;
        }
        let vm = candidate.unwrap_or_else(|| panic!("VM fallback {name}"));
        let (ok, actual, error) = node(&format!("{vm}{observe}"), &format!("vm-{name}"));
        assert!(ok, "VM {name} failed: {error}");
        assert_eq!(actual, expected, "VM mismatch {name}");
    }
}
