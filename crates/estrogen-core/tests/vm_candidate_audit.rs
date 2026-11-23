//! Execute candidate VM edge cases against Node, both native and compiled.
//! A decline is recorded as a fallback, not mislabeled as a VM regression.
//! This file stays independent of vm_node.rs, which owns the main parity corpus.

use std::fs;
use std::process::Command;

use estrogen_core::options::Options;
use estrogen_core::vm::try_compile_chunk_with_kind;

const CANDIDATES: &[(&str, &str)] = &[
    (
        "async-generator-await-catch",
        "globalThis.__audit=(async()=>{async function* gen(){try{yield await Promise.resolve(2);}catch(e){yield 7;}}const seen=[];for await(const item of gen()) seen.push(item);return seen;})();",
    ),
    (
        "async-generator-rejection-catch",
        "globalThis.__audit=(async()=>{async function* gen(){try{yield await Promise.reject(new Error('no'));}catch(e){yield e.message;}}const seen=[];for await(const item of gen()) seen.push(item);return seen;})();",
    ),
    (
        "async-generator-finally-return",
        "globalThis.__audit=(async()=>{const events=[];async function* gen(){try{yield 1;yield 2;}finally{events.push('finally');yield 3;}}const iter=gen();events.push((await iter.next()).value);events.push((await iter.return(9)).value);events.push((await iter.next()).value);return events;})();",
    ),
    (
        "for-await-destructuring",
        "globalThis.__audit=(async()=>{let sum=0;for await(const {value} of [{value:2},{value:4}])sum+=value;return sum;})();",
    ),
    (
        "for-await-member-target",
        "globalThis.__audit=(async()=>{const result={value:0};for await(result.value of [1,2,3]){}return result.value;})();",
    ),
    (
        "for-await-null-error",
        "globalThis.__audit=(async()=>{try{for await(const item of null){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "for-await-undefined-error",
        "globalThis.__audit=(async()=>{try{for await(const item of undefined){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "for-await-identifier-error",
        "globalThis.__audit=(async()=>{const things={};try{for await(const item of things){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "for-await-invalid-sync-iterator",
        "globalThis.__audit=(async()=>{const things={[Symbol.iterator]:42};try{for await(const item of things){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "for-await-literal-number-error",
        "globalThis.__audit=(async()=>{try{for await(const item of 42){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "private-optional-chain",
        "class Named { #value=4; get(other){ return other?.#value; }}globalThis.__audit=new Named().get(new Named());",
    ),
    (
        "optional-assignment-target",
        "const object={value:2};object?.value=5;globalThis.__audit=object.value;",
    ),
    (
        "label-across-catch",
        "globalThis.__audit=(()=>{let total=0;outer:for(let i=0;i<4;i++){try{if(i===1)continue outer;if(i===3)break outer;}catch(e){total=-1;}total+=i;}return total;})();",
    ),
    (
        "iterable-type-error-text",
        "globalThis.__audit=(()=>{try{for(const item of null){}return 'unexpected';}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "iterable-identifier-null",
        "globalThis.__audit=(()=>{const items=null;try{for(const item of items){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "iterable-identifier-noncallable",
        "globalThis.__audit=(()=>{const things={[Symbol.iterator]:42};try{for(const item of things){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "iterable-member-missing",
        "globalThis.__audit=(()=>{const things={};try{for(const item of things.missing){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "iterable-literal-number",
        "globalThis.__audit=(()=>{try{for(const item of 42){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "iterable-literal-boolean",
        "globalThis.__audit=(()=>{try{for(const item of false){}}catch(e){return e.name+':'+e.message;}})();",
    ),
    (
        "decorators",
        "function decorate(c){return c};@decorate class Fancy { value=5; }globalThis.__audit=new Fancy().value;",
    ),
];

fn run_node(source: &str, label: &str) -> (bool, String, String) {
    let file = std::env::temp_dir().join(format!(
        "estrogen-candidate-{}-{label}.mjs",
        std::process::id()
    ));
    fs::write(&file, source).expect("write candidate");
    let output = Command::new("node").arg(&file).output().expect("run Node");
    fs::remove_file(file).ok();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
        String::from_utf8_lossy(&output.stderr).trim().to_string(),
    )
}

#[test]
fn candidate_vm_behavior_matches_native_when_compiled() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable; candidate audit needs native execution");
        return;
    }
    let opts = Options {
        seed: Some(b"vm-candidate-audit-v1".to_vec()),
        ..Options::default()
    };
    const OBSERVE: &str = "\nconsole.log(JSON.stringify(await globalThis.__audit));\n";
    let mut compiled = 0;
    let mut declined = 0;
    let mut native_unsupported = 0;
    for &(label, source) in CANDIDATES {
        let (native_ok, native_stdout, native_stderr) =
            run_node(&format!("{source}{OBSERVE}"), &format!("native-{label}"));
        if !native_ok {
            native_unsupported += 1;
            eprintln!("SKIP {label}: native Node declined: {native_stderr}");
            continue;
        }
        // Native candidates run as .mjs files. Mark their VM chunks as known
        // modules too, or top-level class/var guards report false fallbacks.
        let Some(vm_source) =
            try_compile_chunk_with_kind(source, &opts, None, true).expect("compile candidate")
        else {
            declined += 1;
            eprintln!("FALLBACK {label}: VM declined, native={native_stdout}");
            continue;
        };
        compiled += 1;
        let (vm_ok, vm_stdout, vm_stderr) =
            run_node(&format!("{vm_source}{OBSERVE}"), &format!("vm-{label}"));
        assert!(vm_ok, "VM runtime failed {label}: {vm_stderr}");
        assert_eq!(vm_stdout, native_stdout, "VM output mismatch: {label}");
        eprintln!("PASS {label}: {vm_stdout}");
    }
    eprintln!(
        "candidate VM audit: {compiled} compiled, {declined} safe fallbacks, {native_unsupported} Node-unsupported"
    );
}
