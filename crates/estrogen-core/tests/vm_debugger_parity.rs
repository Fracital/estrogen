//! A VM debugger statement must pause a connected inspector, not disappear.

use std::io::Write;
use std::path::Path;
use std::process::Command;

use estrogen_core::options::Options;
use estrogen_core::vm::try_compile_chunk_with_kind;
use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;

#[derive(Default)]
struct DebuggerStatements(usize);

impl<'a> Visit<'a> for DebuggerStatements {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        if matches!(kind, AstKind::DebuggerStatement(_)) {
            self.0 += 1;
        }
    }
}

fn vm(source: &str, module: bool) -> String {
    let output = try_compile_chunk_with_kind(
        source,
        &Options {
            seed: Some(b"debugger-native-pause-parity".to_vec()),
            ..Options::default()
        },
        None,
        module,
    )
    .expect("VM compile returned an error")
    .expect("debugger statement must compile instead of falling back");
    assert!(
        output.contains("JSON.parse("),
        "expected actual VM bytecode"
    );
    output
}

fn node(source: &str, suffix: &str, inspector: bool) -> serde_json::Value {
    let script_path = std::env::temp_dir().join(format!(
        "estrogen-debugger-{}-{suffix}.mjs",
        std::process::id()
    ));
    let module_path = std::env::temp_dir().join(format!(
        "estrogen-debugger-module-{}-{suffix}.mjs",
        std::process::id()
    ));
    std::fs::write(&module_path, source).expect("write source module");
    let source_literal = serde_json::to_string(&format!("file://{}", module_path.display()))
        .expect("JSON-encode file module path");
    let inspector_setup = if inspector {
        "const inspector = await import('node:inspector');\n\
         const session = new inspector.default.Session();\n\
         session.connect();\n\
         session.on('Debugger.paused', (message) => { pauses.push(message.params.reason); session.post('Debugger.resume'); });\n\
         await new Promise((resolve, reject) => session.post('Debugger.enable', error => error ? reject(error) : resolve()));\n"
    } else {
        ""
    };
    let inspector_teardown = if inspector {
        "await new Promise(resolve => session.post('Debugger.disable', resolve));\n\
         session.disconnect();\n"
    } else {
        ""
    };
    let runner = format!(
        "const pauses = [];\n\
         {inspector_setup}\n\
         await import({source_literal});\n\
         {inspector_teardown}\n\
         console.log(JSON.stringify({{pauses, trace: globalThis.__debuggerTrace}}));\n"
    );
    std::fs::File::create(&script_path)
        .expect("create Node parity fixture")
        .write_all(runner.as_bytes())
        .expect("write Node parity fixture");
    let output = Command::new("node")
        .arg(&script_path)
        .output()
        .expect("run Node debugger test");
    std::fs::remove_file(script_path).ok();
    std::fs::remove_file(module_path).ok();
    assert!(
        output.status.success(),
        "Node {suffix} failed: {}",
        String::from_utf8_lossy(&output.stderr)
            .chars()
            .take(2000)
            .collect::<String>()
    );
    serde_json::from_slice(&output.stdout).expect("parse Node inspector output")
}

#[test]
fn debugger_opcode_matches_native_inspector_pauses_and_execution() {
    let examples = [
        (
            "globalThis.__debuggerTrace = ['before']; debugger; globalThis.__debuggerTrace.push('after');",
            1,
        ),
        (
            "function sum(n) { let total = 0; for (let i = 0; i < n; i++) { if (i === 1) debugger; total += i; } return total; } globalThis.__debuggerTrace = [sum(4)];",
            1,
        ),
        (
            "globalThis.__debuggerTrace = []; if (false) debugger; globalThis.__debuggerTrace.push('reachable');",
            0,
        ),
        (
            "globalThis.__debuggerTrace = []; try { debugger; throw Error('expected'); } catch (e) { globalThis.__debuggerTrace.push(e.message); } finally { debugger; }",
            2,
        ),
        (
            "const inner = () => { debugger; return 9; }; globalThis.__debuggerTrace = [inner(), inner()];",
            2,
        ),
        (
            "async function task() { debugger; await Promise.resolve(); debugger; return 8; } globalThis.__debuggerTrace = [await task()];",
            2,
        ),
    ];
    for (index, (source, expected_pauses)) in examples.into_iter().enumerate() {
        let transformed = vm(source, true);
        // The shipped handler must still contain a real JavaScript debugger
        // statement, not an empty handler or a callback that imitates a pause.
        assert!(
            transformed.contains("debugger"),
            "VM debugger handler was removed during runtime minification: case {index}"
        );
        let native = node(source, &format!("native-{index}"), true);
        let compiled = node(&transformed, &format!("vm-{index}"), true);
        assert_eq!(
            native["pauses"].as_array().unwrap().len(),
            expected_pauses,
            "native debugger pause count differs in case {index}"
        );
        assert_eq!(
            compiled, native,
            "VM debugger pause or control-flow parity differs in case {index}"
        );
        assert_eq!(
            node(&transformed, &format!("no-inspector-{index}"), false)["trace"],
            native["trace"],
            "unattached debugger should not affect execution in case {index}"
        );
    }
}

#[test]
fn compile_browser_cdp_debugger_fixture() {
    let source = "globalThis.__debuggerTrace = ['before']; debugger; globalThis.__debuggerTrace.push('after');";
    let output = vm(source, true);
    let target = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/consumer-integration/fracital-debugger-probe/cdp");
    std::fs::create_dir_all(&target).expect("create isolated CDP fixture");
    std::fs::write(target.join("native.js"), source).expect("write native CDP test file");
    std::fs::write(target.join("vm.js"), output).expect("write VM CDP test file");
}

#[test]
fn raw_fracital_monaco_debugger_chunks_compile_with_statements_intact() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/consumer-integration/fracital-debugger-probe/raw");
    if !root.exists() {
        eprintln!("SKIP: isolated Fracital raw Monaco fixture unavailable");
        return;
    }
    let files: [(&str, usize, bool); 8] = [
        ("vendor/editor/vs/assets/css.worker-URu8fCFR.js", 1, true),
        ("vendor/editor/vs/assets/editor.worker-lj3bdIIn.js", 1, true),
        (
            "vendor/editor/vs/assets/editorWebWorkerMain-CA_vMoUU.js",
            1,
            false,
        ),
        ("vendor/editor/vs/assets/html.worker-D1SL3iM8.js", 1, true),
        ("vendor/editor/vs/assets/json.worker-CoJx_OPf.js", 1, true),
        ("vendor/editor/vs/assets/ts.worker-BWKtMYOk.js", 2, true),
        ("vendor/editor/vs/editorWorkerHost-fVE1cjcC.js", 1, false),
        (
            "vendor/editor/vs/language/typescript/ts.worker.js",
            1,
            false,
        ),
    ];
    let mut successful = 0;
    for (filename, expected_debuggers, is_module) in files {
        let raw = std::fs::read_to_string(root.join(filename))
            .unwrap_or_else(|e| panic!("missing raw Monaco fixture {filename}: {e}"));
        // The legacy-stage input has the previous pass's file marker. Do not
        // rewrite or remove any debugger statements from its real JS body.
        let source = raw.strip_prefix("/*__FRX_OBF__*/").unwrap_or(&raw);
        assert!(
            source.contains("debugger"),
            "original Monaco debugger statement missing from {filename}"
        );
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
        assert!(
            parsed.diagnostics.is_empty(),
            "original Monaco script failed parsing: {filename}"
        );
        let mut visitor = DebuggerStatements::default();
        visitor.visit_program(&parsed.program);
        assert_eq!(
            visitor.0, expected_debuggers,
            "raw Monaco debugger count changed: {filename}"
        );
        let transformed = vm(source, is_module);
        assert!(
            transformed.contains("debugger"),
            "no debugger handler shipped for Monaco {filename}"
        );
        let output = root.parent().expect("probe root").join("vm").join(filename);
        std::fs::create_dir_all(output.parent().expect("VM output parent"))
            .expect("create isolated VM output directory");
        std::fs::write(output, transformed).expect("write isolated Monaco VM output");
        successful += 1;
        eprintln!("VM Monaco PASS: {filename} ({} source bytes)", source.len());
    }
    assert_eq!(successful, 8, "all eight raw Monaco chunks must VM compile");
}
