//! Native parity for labeled breaks across nested iterators.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-labeled-break-{}-{tag}.mjs",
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

#[test]
fn labeled_break_iterator_close_matches_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let scenarios = [
        (
            "nested-three",
            "outer:for(const a of it('a')){for(const b of it('b')){for(const c of it('c')){events.push('body');break outer}}}events.push('after')",
        ),
        (
            "numbered-outer",
            "outer:for(let i=0;i<3;i++){for(const b of it('b')){for(const c of it('c')){events.push('body:'+i);break outer}}}events.push('after')",
        ),
        (
            "outer-for-of",
            "outer:for(const a of it('a')){for(const b of it('b')){events.push('body');break outer}}events.push('after')",
        ),
        (
            "labeled-block",
            "outer:{for(const a of it('a')){for(const b of it('b')){events.push('body');break outer}}}events.push('after')",
        ),
        (
            "throw-inner-close",
            "try{outer:for(const a of it('a')){for(const b of it('b')){for(const c of it('throw')){events.push('body');break outer}}}}catch(e){events.push('caught:'+e.message)}events.push('after')",
        ),
        (
            "with-finally",
            "outer:for(const a of it('a')){try{for(const b of it('b')){break outer}}finally{events.push('finally')}}events.push('after')",
        ),
        (
            "with-catch",
            "outer:for(const a of it('a')){try{for(const b of it('b')){break outer}}catch(e){events.push('catch')}}events.push('after')",
        ),
    ];
    let options = Options {
        seed: Some(b"labeled-break-native-parity".to_vec()),
        ..Options::default()
    };
    for (name, body) in scenarios {
        let source = format!(
            r#"globalThis.__observed=(()=>{{const events=[];function it(id){{return {{[Symbol.iterator](){{let n=0;return {{next(){{return n++===0?{{value:id,done:false}}:{{done:true}}}},return(){{events.push('close:'+id);if(id==='throw')throw Error('close-throw');return {{done:true}}}}}}}}}}}}{body};return events}})();"#
        );
        let tail = "\nconsole.log(JSON.stringify(globalThis.__observed));\n";
        let (ok, expected, error) = node(&format!("{source}{tail}"), &format!("native-{name}"));
        assert!(ok, "native {name} failed: {error}");
        let candidate = try_compile_chunk(&source, &options).expect("compile error");
        if matches!(name, "with-finally" | "with-catch") {
            assert!(candidate.is_none(), "crossed try must fall back: {name}");
            continue;
        }
        let vm = candidate.unwrap_or_else(|| panic!("VM fallback {name}"));
        let (ok, actual, error) = node(&format!("{vm}{tail}"), &format!("vm-{name}"));
        assert!(ok, "VM {name} failed: {error}");
        assert_eq!(actual, expected, "VM mismatch {name}");
    }
}
