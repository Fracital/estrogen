//! A VM chunk spells a free global or an export name only where the native
//! code around the VM needs it: once in the accessor that reaches the global,
//! once in the `export` statement. Neither is repeated as a plain property key
//! (`__fooSecret:[()=>__fooSecret]`, `export const a=e["a"]`); the encrypted
//! program maps each table slot and export slot to its name. Each case runs
//! native and protected in node and must agree.

use estrogen_core::{options::Options, vm::try_compile_chunk_with_kind};
use std::{fs, path::PathBuf, process::Command};

fn node_available() -> bool {
    match Command::new("node").arg("--version").output() {
        Ok(out) if out.status.success() => true,
        _ => {
            eprintln!("SKIP: node not found on PATH");
            false
        }
    }
}

fn options() -> Options {
    Options {
        seed: Some(b"vm-names-once".to_vec()),
        ..Options::default()
    }
}

fn tmp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("estrogen-names-once-{}-{name}", std::process::id()))
}

fn run(file: &PathBuf, source: &str) -> String {
    fs::write(file, source).unwrap();
    let out = Command::new("node").arg(file).output().unwrap();
    fs::remove_file(file).ok();
    assert!(
        out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_classic_script_spells_each_free_global_only_in_its_accessors() {
    // `__fooSecret` is read, written and probed with typeof; `__barSecret` is
    // a global `let` from another script, which only a native accessor finds.
    let script = "\"use strict\";globalThis.out=[__fooSecret.n,typeof __bazSecret,__barSecret];__fooSecret={n:2};globalThis.out.push(__fooSecret.n);";
    let code = try_compile_chunk_with_kind(script, &options(), None, false)
        .unwrap()
        .expect("the VM takes the script");
    for name in ["__fooSecret", "__barSecret", "__bazSecret"] {
        assert!(
            !code.contains(&format!("{name}:")) && !code.contains(&format!("\"{name}\"")),
            "{name} is a plain key in {code}"
        );
    }
    if !node_available() {
        return;
    }
    let harness = |body: &str| {
        format!(
            "const vm=require('node:vm');const c=vm.createContext({{atob,TextDecoder}});\
             vm.runInContext('var __fooSecret={{n:1}};let __barSecret=\"lex\";',c);\
             vm.runInContext({},c);console.log(JSON.stringify(c.out));",
            serde_json::to_string(body).unwrap()
        )
    };
    let native = run(&tmp("classic-native.cjs"), &harness(script));
    assert_eq!(native, r#"[1,"undefined","lex",2]"#);
    let protected = run(&tmp("classic-vm.cjs"), &harness(&code));
    assert_eq!(protected, native);
}

#[test]
fn an_export_name_ships_once_and_still_links() {
    let module =
        "export const epoxyInfo={version:'epoxy-2'};export function BareClient(){return 'bare'}\
                  const hidden=5;export{hidden as 'not an identifier'};export default 42;";
    let code = try_compile_chunk_with_kind(module, &options(), None, true)
        .unwrap()
        .expect("the VM takes the module");
    for name in ["epoxyInfo", "BareClient"] {
        assert_eq!(
            code.matches(name).count(),
            1,
            "{name} is not spelled exactly once in {code}"
        );
    }
    if !node_available() {
        return;
    }
    let lib = tmp("lib.mjs");
    let main = tmp("main.mjs");
    let probe = format!(
        "import d,*as m from {};console.log(JSON.stringify([m.epoxyInfo.version,m.BareClient(),m['not an identifier'],d,Object.keys(m).sort()]));",
        serde_json::to_string(&format!("./{}", lib.file_name().unwrap().to_string_lossy())).unwrap()
    );
    fs::write(&lib, module).unwrap();
    let native = run(&main, &probe);
    assert_eq!(
        native,
        r#"["epoxy-2","bare",5,42,["BareClient","default","epoxyInfo","not an identifier"]]"#
    );
    fs::write(&lib, &code).unwrap();
    let protected = run(&main, &probe);
    fs::remove_file(&lib).ok();
    assert_eq!(protected, native);
}

#[test]
fn an_import_binding_is_not_repeated_as_a_property_key() {
    // The importer reads the binding and a real global through the overlay;
    // assigning to the import throws.
    let lib = tmp("dep.mjs");
    let lib_spec =
        serde_json::to_string(&format!("./{}", lib.file_name().unwrap().to_string_lossy()))
            .unwrap();
    let module = format!(
        "import {{ wispServer }} from {lib_spec};\
         globalThis.OUT=[wispServer.port,typeof JSON];\
         try{{wispServer=2}}catch(e){{globalThis.OUT.push(e.constructor.name)}}\
         export const done=true;"
    );
    let code = try_compile_chunk_with_kind(&module, &options(), None, true)
        .unwrap()
        .expect("the VM takes the module");
    assert!(
        !code.contains("\"wispServer\""),
        "an import binding is a plain key in {code}"
    );
    assert_eq!(
        code.matches("wispServer").count(),
        1,
        "expected the public import name only; the getter uses the private local: {code}"
    );
    if !node_available() {
        return;
    }
    fs::write(&lib, "export const wispServer={port:4};").unwrap();
    let main = tmp("app.mjs");
    let native = run(
        &main,
        &format!("{module}console.log(JSON.stringify(globalThis.OUT));"),
    );
    assert_eq!(native, r#"[4,"object","TypeError"]"#);
    let protected = run(
        &main,
        &format!("{code};console.log(JSON.stringify(globalThis.OUT));"),
    );
    fs::remove_file(&lib).ok();
    assert_eq!(protected, native);
}
