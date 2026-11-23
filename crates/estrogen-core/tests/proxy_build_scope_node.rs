//! End-to-end check of `[proxy] scope = "build"`: one name map across every
//! file of a run, verified by running the output in `node`.
//!
//! The fixture is a small site whose scripts read each other's proxy names: a
//! classic script the VM compiles declares page globals, a proxy-path file
//! defines a controller global, one ES module exports a proxy-named binding
//! that another imports, the app instantiates a wasm module through
//! proxy-named imports and exports, and a page carries a proxy-named `<meta>`
//! that a script looks up by name. The test runs the original tree and the
//! protected tree through the same harness and requires the same result, so
//! every reference agrees only if the VM chunks, the proxy pass, the markup
//! and the wasm all got the same substitute. If `node` is absent it prints a
//! SKIP rather than passing as if it had verified anything.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use estrogen_core::{Obfuscator, Options, ProxyConfig, ProxyScope};

fn node_available(test: &str) -> bool {
    match Command::new("node").arg("--version").output() {
        Ok(out) if out.status.success() => true,
        _ => {
            eprintln!("SKIP: node not found on PATH, cannot verify {test}");
            false
        }
    }
}

fn tmp_dir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("estrogen-build-scope-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

/// A wasm section: its id, then its LEB128 size (all of these are under 128
/// bytes), then the content.
fn section(id: u8, content: &[u8]) -> Vec<u8> {
    assert!(content.len() < 128);
    let mut out = vec![id, content.len() as u8];
    out.extend_from_slice(content);
    out
}

/// A wasm name: its length, then its bytes.
fn name(s: &str) -> Vec<u8> {
    let mut out = vec![s.len() as u8];
    out.extend_from_slice(s.as_bytes());
    out
}

/// A module that imports `env.epoxy_log(i32)`, exports `epoxy_add(a, b)` which
/// logs `a` and returns `a + b`, and holds the data text `epoxy: link down`.
fn epoxy_wasm() -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    // Types: 0 is (i32, i32) -> i32, 1 is (i32) -> ().
    m.extend(section(
        1,
        &[2, 0x60, 2, 0x7f, 0x7f, 1, 0x7f, 0x60, 1, 0x7f, 0],
    ));
    let mut import = vec![1];
    import.extend(name("env"));
    import.extend(name("epoxy_log"));
    import.extend([0, 1]);
    m.extend(section(2, &import));
    m.extend(section(3, &[1, 0]));
    m.extend(section(5, &[1, 0, 1]));
    let mut export = vec![1];
    export.extend(name("epoxy_add"));
    export.extend([0, 1]);
    m.extend(section(7, &export));
    // local.get 0, call 0, local.get 0, local.get 1, i32.add, end
    let body = [0, 0x20, 0, 0x10, 0, 0x20, 0, 0x20, 1, 0x6a, 0x0b];
    let mut code = vec![1, body.len() as u8];
    code.extend(body);
    m.extend(section(10, &code));
    let text = b"epoxy: link down";
    let mut data = vec![1, 0, 0x41, 0, 0x0b, text.len() as u8];
    data.extend_from_slice(text);
    m.extend(section(11, &data));
    m
}

/// The fixture tree, written under `dir`.
fn write_site(dir: &Path) {
    fs::create_dir_all(dir.join("vendor")).unwrap();
    fs::create_dir_all(dir.join("rt")).unwrap();
    // A classic script: its top-level names are page globals, read by name
    // from the module below. The VM compiles it with a native global shell.
    fs::write(
        dir.join("rt/realm.js"),
        "var __stompActivation = { n: 41 };\nfunction stompBump(x) { return x + 1; }\n",
    )
    .unwrap();
    // The proxy-path file (`vendor/**`): renamed in place, not compiled.
    fs::write(
        dir.join("vendor/ctl.js"),
        "globalThis.StompController = function () { return { kind: \"stomp-ctl\", wire: \"wss://relay.example/stomp-wire\" }; };\n",
    )
    .unwrap();
    // An ES module that exports a proxy-named binding.
    fs::write(
        dir.join("rt/lib.mjs"),
        "export const epoxyInfo = { version: \"epoxy-2\" };\nexport function makeStomp() { return \"made\"; }\n",
    )
    .unwrap();
    // The app: reads the classic globals, the controller, the import, the wasm
    // and the meta name, and publishes what it saw on a plain global.
    fs::write(
        dir.join("rt/app.mjs"),
        r#"import { epoxyInfo, makeStomp } from "./lib.mjs";
let logged = 0;
const { instance } = await WebAssembly.instantiate(globalThis.WASM, {
	env: { epoxy_log: (x) => { logged = x; } },
});
const ctl = new globalThis.StompController();
const settings = { stompTheme: "dark" };
globalThis.OUT = {
	activation: __stompActivation.n,
	bumped: stompBump(1),
	kind: ctl.kind === "stomp-ctl",
	wire: ctl.wire,
	info: epoxyInfo.version === "epoxy-2",
	made: makeStomp(),
	sum: instance.exports.epoxy_add(2, 3),
	logged,
	theme: settings["stomp" + "Theme"],
	meta: document.metaName === "stomp-allowed-origins",
};
"#,
    )
    .unwrap();
    fs::write(
        dir.join("index.html"),
        "<!doctype html><html><head><title>Home</title><meta name=\"stomp-allowed-origins\" content=\"https://a.example\"></head><body><p>Hello</p></body></html>",
    )
    .unwrap();
    fs::write(dir.join("rt/e.wasm"), epoxy_wasm()).unwrap();
}

/// Run the site under `dir` in node: the classic script as a script, the
/// proxy file, then the app module, with the page's meta name and the wasm
/// bytes read from disk the way a browser would see them. Prints `OUT`.
fn run_site(dir: &Path) -> String {
    let harness = r#"
import { readFileSync } from 'node:fs';
import { runInThisContext } from 'node:vm';
import { pathToFileURL } from 'node:url';
const dir = process.argv[2];
const html = readFileSync(dir + '/index.html', 'utf8');
globalThis.document = { metaName: /<meta name=["']?([^"'\s>]+)/.exec(html)?.[1] };
globalThis.WASM = readFileSync(dir + '/rt/e.wasm');
runInThisContext(readFileSync(dir + '/rt/realm.js', 'utf8'));
runInThisContext(readFileSync(dir + '/vendor/ctl.js', 'utf8'));
await import(pathToFileURL(dir + '/rt/app.mjs').href);
console.log(JSON.stringify(globalThis.OUT));
"#;
    let script = dir.with_extension("harness.mjs");
    fs::write(&script, harness).unwrap();
    let out = Command::new("node").arg(&script).arg(dir).output().unwrap();
    fs::remove_file(&script).ok();
    assert!(
        out.status.success(),
        "node failed on {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn build_scope_options() -> Options {
    Options {
        seed: Some(b"build-scope-node".to_vec()),
        proxy: ProxyConfig {
            scope: ProxyScope::Build,
            names: vec!["stomp".to_string(), "epoxy".to_string()],
            vendor: vec!["vendor/**".to_string()],
            keep: vec!["wss://relay.example/stomp-wire".to_string()],
            ..ProxyConfig::default()
        },
        ..Options::default()
    }
}

#[test]
fn every_file_of_a_build_agrees_on_the_renamed_names() {
    if !node_available("every_file_of_a_build_agrees_on_the_renamed_names") {
        return;
    }
    let native = tmp_dir("native");
    let protected = tmp_dir("protected");
    write_site(&native);
    write_site(&protected);

    let expected = run_site(&native);
    assert_eq!(
        expected,
        r#"{"activation":41,"bumped":2,"kind":true,"wire":"wss://relay.example/stomp-wire","info":true,"made":"made","sum":5,"logged":2,"theme":"dark","meta":true}"#,
        "the fixture itself changed"
    );

    let report = Obfuscator::new(build_scope_options())
        .unwrap()
        .obfuscate_dir(&protected)
        .unwrap();
    assert!(
        report.unprotected().is_empty(),
        "a file was left unprotected"
    );

    // The scripts went where they should: the three app scripts to the VM, the
    // vendor file to the proxy pass (renamed in place, readable).
    for vm in ["rt/realm.js", "rt/lib.mjs", "rt/app.mjs"] {
        let text = fs::read_to_string(protected.join(vm)).unwrap();
        assert!(text.contains("JSON.parse("), "{vm} is not a VM chunk");
    }
    let ctl = fs::read_to_string(protected.join("vendor/ctl.js")).unwrap();
    assert!(
        !ctl.contains("JSON.parse("),
        "the vendor file left the proxy path"
    );

    // No proxy name is left in plain text anywhere, except the kept relay URL,
    // which the proxy pass encrypts.
    for file in [
        "rt/realm.js",
        "rt/lib.mjs",
        "rt/app.mjs",
        "vendor/ctl.js",
        "index.html",
    ] {
        let text = fs::read_to_string(protected.join(file)).unwrap();
        for name in [
            "__stompActivation",
            "stompBump",
            "StompController",
            "epoxyInfo",
            "makeStomp",
            "epoxy_add",
            "epoxy_log",
            "stomp-allowed-origins",
            "stomp-ctl",
            "relay.example",
        ] {
            assert!(!text.contains(name), "{name} survived in {file}");
        }
    }
    let wasm = fs::read(protected.join("rt/e.wasm")).unwrap();
    assert_eq!(wasm.len(), epoxy_wasm().len(), "the wasm changed length");
    assert!(
        !wasm.windows(5).any(|w| w.eq_ignore_ascii_case(b"epoxy")),
        "a proxy name survived in the wasm"
    );

    // And it still runs the same: each global, export, wasm import and export,
    // and the meta name agree across the files.
    assert_eq!(run_site(&protected), expected);

    fs::remove_dir_all(&native).ok();
    fs::remove_dir_all(&protected).ok();
}

#[test]
fn the_vendor_scope_leaves_app_chunks_alone_and_breaks_the_link() {
    // The reference behaviour this scope fixes: with only `vendor/**` renamed,
    // the VM chunk still reads the original controller name, which the
    // renamed proxy file no longer defines.
    if !node_available("the_vendor_scope_leaves_app_chunks_alone_and_breaks_the_link") {
        return;
    }
    let dir = tmp_dir("vendor-scope");
    write_site(&dir);
    let mut options = build_scope_options();
    options.proxy.scope = ProxyScope::Vendor;
    Obfuscator::new(options)
        .unwrap()
        .obfuscate_dir(&dir)
        .unwrap();
    let harness = dir.with_extension("probe.mjs");
    fs::write(
        &harness,
        "import { readFileSync } from 'node:fs'; import { runInThisContext } from 'node:vm';\n\
         runInThisContext(readFileSync(process.argv[2] + '/vendor/ctl.js', 'utf8'));\n\
         console.log(typeof globalThis.StompController);\n",
    )
    .unwrap();
    let out = Command::new("node")
        .arg(&harness)
        .arg(&dir)
        .output()
        .unwrap();
    fs::remove_file(&harness).ok();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "undefined");
    fs::remove_dir_all(&dir).ok();
}
