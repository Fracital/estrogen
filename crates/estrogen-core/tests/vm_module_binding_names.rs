//! ES-module root bindings are private without changing the module interface.
use std::{fs, process::Command};

use estrogen_core::{options::Options, vm::try_compile_chunk};

fn compile(source: &str, seed: &str) -> String {
    try_compile_chunk(
        source,
        &Options {
            seed: Some(seed.as_bytes().to_vec()),
            ..Options::default()
        },
    )
    .expect("compile module")
    .unwrap_or_else(|| panic!("VM declined module: {source}"))
}

fn run_graph(files: &[(&str, &str)], entry: &str, tag: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "estrogen-vm-module-names-{}-{tag}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create module directory");
    for (name, source) in files {
        fs::write(dir.join(name), source).expect("write module");
    }
    let output = Command::new("node")
        .arg(dir.join(entry))
        .output()
        .expect("run Node");
    fs::remove_dir_all(&dir).ok();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().into(),
        String::from_utf8_lossy(&output.stderr).trim().into(),
    )
}

fn assert_graph_parity(files: &[(&str, &str)], entry: &str, tag: &str) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let native = run_graph(files, entry, &format!("{tag}-native"));
    assert!(native.0, "native module graph failed: {}", native.2);
    let protected: Vec<(String, String)> = files
        .iter()
        .map(|(name, source)| {
            (
                (*name).to_string(),
                if name.ends_with(".mjs") && *name != entry {
                    compile(source, &format!("{tag}-{name}"))
                } else {
                    (*source).to_string()
                },
            )
        })
        .collect();
    let protected_refs: Vec<(&str, &str)> = protected
        .iter()
        .map(|(name, source)| (name.as_str(), source.as_str()))
        .collect();
    let vm = run_graph(&protected_refs, entry, &format!("{tag}-vm"));
    assert!(
        vm.0,
        "VM module graph failed: {}\n{:?}",
        vm.2, protected_refs
    );
    assert_eq!(vm.1, native.1, "module graph behavior changed");
}

#[test]
fn exact_ultraviolet_canaries_leave_vm_module_output() {
    let dependency = "export const n = 1;\n";
    let source = "import { n as ultravioletScripts } from \"./x.mjs\";\nconst uvConfigPath = 3;\nfunction patchUltravioletWorker(s){return s+1}\nconsole.log(ultravioletScripts, uvConfigPath, patchUltravioletWorker(1));\n";
    let output = compile(source, "bug-45-exact-canaries");
    assert!(output.contains("JSON.parse("), "not VM bytecode");
    assert!(
        output.contains("n as $m0"),
        "import changed its public name: {output}"
    );
    let lowercase = output.to_lowercase();
    for canary in ["ultraviolet", "uvconfig"] {
        assert!(
            !lowercase.contains(canary),
            "case-insensitive canary {canary:?} remains in {output}"
        );
    }

    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let native_files = [("x.mjs", dependency), ("a.mjs", source)];
    let native = run_graph(&native_files, "a.mjs", "canary-native");
    assert!(native.0, "native repro failed: {}", native.2);
    let vm_files = [
        ("x.mjs", compile(dependency, "bug-45-canary-dependency")),
        ("a.mjs", output),
    ];
    let vm_refs: Vec<(&str, &str)> = vm_files
        .iter()
        .map(|(name, source)| (*name, source.as_str()))
        .collect();
    let vm = run_graph(&vm_refs, "a.mjs", "canary-vm");
    assert!(vm.0, "VM repro failed: {}", vm.2);
    assert_eq!(native.1, "1 3 2");
    assert_eq!(vm.1, native.1);
}

#[test]
fn public_exports_and_named_default_bindings_match_native() {
    let main = concat!(
        "export const n = 1;\n",
        "const local = 2;\n",
        "function helper() { return n + local; }\n",
        "export { local as publicValue, helper as renamedHelper, n as reexportedN };\n",
        "export { value as remoteValue } from 'data:text/javascript,export const value=9';\n",
        "export * as remoteSpace from 'data:text/javascript,export const value=10';\n",
    );
    let output = compile(main, "bug-45-public-exports");
    for public in ["n", "publicValue", "renamedHelper", "reexportedN"] {
        assert!(
            output.contains(&format!(" as {public}")),
            "public export {public} is not an alias: {output}"
        );
    }
    assert!(
        !output.contains("export const n"),
        "export exposes a root local"
    );
    let runner = concat!(
        "import * as m from './main.mjs';\n",
        "console.log(JSON.stringify({keys:Object.keys(m).sort(),values:[m.n,m.publicValue,m.renamedHelper(),m.reexportedN,m.remoteValue,m.remoteSpace.value]}));\n",
    );
    assert_graph_parity(
        &[("main.mjs", main), ("runner.mjs", runner)],
        "runner.mjs",
        "public-exports",
    );

    for (tag, source) in [
        (
            "default-function",
            "export const before = namedDefault(1); export default function namedDefault(x) { return x + 1; } export const observed = namedDefault.name;",
        ),
        (
            "default-class",
            "export default class NamedDefault { m() { return 7; } } export const observed = [new NamedDefault().m(), NamedDefault.name];",
        ),
    ] {
        let runner = "import * as m from './main.mjs'; console.log(JSON.stringify([m.default,m.observed,m.before]));";
        assert_graph_parity(
            &[("main.mjs", source), ("runner.mjs", runner)],
            "runner.mjs",
            tag,
        );
    }
}

#[test]
fn named_default_class_methods_capture_the_inner_const_binding() {
    let main = concat!(
        "export default class C {\n",
        "  static reassign() { C = 0; }\n",
        "  static original() { return C; }\n",
        "}\n",
        "export function clearOuter() { C = 0; }\n",
    );
    let runner = concat!(
        "import C, { clearOuter } from './main.mjs';\n",
        "const Original = C;\n",
        "const readOriginal = C.original;\n",
        "const errors = [];\n",
        "try { C.reassign(); } catch (e) { errors.push(e.name); }\n",
        "const before = readOriginal() === Original;\n",
        "clearOuter();\n",
        "const after = readOriginal() === Original;\n",
        "try { Original.reassign(); } catch (e) { errors.push(e.name); }\n",
        "console.log(JSON.stringify([errors, before, after]));\n",
    );
    assert_graph_parity(
        &[("main.mjs", main), ("runner.mjs", runner)],
        "runner.mjs",
        "default-class-inner-binding",
    );
}

#[test]
fn imported_live_bindings_tdz_and_inner_shadowing_match_native() {
    let main = concat!(
        "import { value as imported, bump } from 'data:text/javascript,export let value=3;export function bump(){value+=1}';\n",
        "const log = [];\n",
        "function readLater() { return later; }\n",
        "try { readLater(); } catch (e) { log.push(e.name); }\n",
        "let later = 7;\n",
        "function shadow(later) { return later + 1; }\n",
        "bump();\n",
        "export const result = [imported, readLater(), shadow(10), log];\n",
    );
    let runner = "import { result } from './main.mjs'; console.log(JSON.stringify(result));";
    assert_graph_parity(
        &[("main.mjs", main), ("runner.mjs", runner)],
        "runner.mjs",
        "imports-tdz-shadowing",
    );
}

#[test]
fn classic_script_globals_keep_their_original_names() {
    let source = concat!(
        "const ultravioletScripts = 1;\n",
        "const uvConfigPath = 3;\n",
        "function patchUltravioletWorker(s) { return s + 1; }\n",
        "console.log(ultravioletScripts, uvConfigPath, patchUltravioletWorker(1));\n",
    );
    let output = compile(source, "bug-45-classic-globals");
    for name in [
        "ultravioletScripts",
        "uvConfigPath",
        "patchUltravioletWorker",
    ] {
        assert!(output.contains(name), "classic global {name} was renamed");
    }
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let native = run_graph(&[("main.cjs", source)], "main.cjs", "classic-native");
    let vm = run_graph(&[("main.cjs", &output)], "main.cjs", "classic-vm");
    assert!(native.0, "native classic script failed: {}", native.2);
    assert!(vm.0, "VM classic script failed: {}", vm.2);
    assert_eq!(native.1, "1 3 2");
    assert_eq!(vm.1, native.1);
}
