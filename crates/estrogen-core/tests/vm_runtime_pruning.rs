//! Native parity for the pruned runtime each VM chunk inlines.
//!
//! A chunk keeps only the runtime parts its program reaches: the handlers for
//! the opcodes it dispatches, and the parts it reaches through what it holds,
//! such as the driver for a function kind or the label walk for a derived
//! error label (see `prune_handlers` in vm/mod.rs). Each case here uses one
//! of those parts, checks that the program names it, and runs the real chunk
//! in Node against the same source run natively. A part pruned from a chunk
//! that still reaches it fails here as a mismatch or a thrown error.
use estrogen_core::{
    options::Options,
    vm::{program_features, try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command};

fn node(source: &str, tag: &str, module: bool) -> (bool, String, String) {
    let ext = if module { "mjs" } else { "js" };
    let path =
        std::env::temp_dir().join(format!("estrogen-prune-{}-{tag}.{ext}", std::process::id()));
    fs::write(&path, source).expect("write fixture");
    // A VM bug that loops forever must fail the case, not hang the suite.
    // Poll in Rust rather than shelling out to GNU timeout so macOS and Windows run too.
    let mut child = Command::new("node")
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run Node");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let out = loop {
        if child.try_wait().expect("poll Node").is_some() {
            break child.wait_with_output().expect("collect Node output");
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            fs::remove_file(&path).ok();
            panic!("Node timed out after 30s for {tag}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    fs::remove_file(path).ok();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().into(),
        String::from_utf8_lossy(&out.stderr).trim().into(),
    )
}

/// Every case stores what it sees in `out`, and native code after the chunk
/// prints it once the microtasks and a timer turn have run, so a settlement
/// order difference shows. The print stays out of the compiled program, so a
/// case that makes no call has no call site.
const PRELUDE: &str = "const out = (globalThis.out = []);\nconst show = (e) => e.constructor.name + ': ' + e.message;\n";
const EPILOGUE: &str = "\nsetTimeout(() => console.log(JSON.stringify(globalThis.out)));\n";

/// `(name, needs, lacks, body)`: the case reaches every name in `needs`
/// and none in `lacks`.
type Case = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
);

const DRIVERS: &[&str] = &["GENERATOR", "ASYNC_FUNCTION", "ASYNC_GENERATOR"];

const CASES: &[Case] = &[
    (
        "no-call-at-all",
        &[],
        &[
            "GENERATOR",
            "ASYNC_FUNCTION",
            "ASYNC_GENERATOR",
            "SITES",
            "DERIVE",
            "YIELD_STAR",
            "GET_ITERATOR",
            "ARR_SPREAD",
        ],
        "const add = (a, b) => a + b;\nout[0] = 2 + 3;\nout[1] = typeof add;",
    ),
    (
        "generator",
        &["GENERATOR"],
        &["ASYNC_FUNCTION", "ASYNC_GENERATOR", "YIELD_STAR", "GET_ITERATOR"],
        "function* g(a) {\n\tconst b = yield a;\n\tyield b * 2;\n\treturn 'r';\n}\n\
         const it = g(1);\n\
         out.push(it.next().value, it.next(5).value, JSON.stringify(it.next()), JSON.stringify(it.next()));\n\
         out.push(Object.prototype.toString.call(g), Object.getPrototypeOf(it) === g.prototype);\n\
         const t = g(0);\nt.next();\ntry {\n\tt.throw(new Error('boom'));\n} catch (e) {\n\tout.push(show(e));\n}\n\
         out.push(JSON.stringify(g(3).return(9)));",
    ),
    (
        "async-function-without-await",
        &["ASYNC_FUNCTION"],
        &["GENERATOR", "ASYNC_GENERATOR", "AWAIT"],
        "async function f(x) {\n\treturn x * 3;\n}\nconst a = async () => 'arrow';\n\
         f(2).then((v) => out.push('f:' + v));\na().then((v) => out.push(v));\n\
         Promise.resolve().then(() => out.push('t1')).then(() => out.push('t2')).then(() => out.push('t3'));\n\
         out.push(Object.prototype.toString.call(f), f(1) instanceof Promise);",
    ),
    (
        "async-generator",
        &["ASYNC_GENERATOR"],
        &["GENERATOR", "YIELD_STAR", "GET_ASYNC_ITERATOR"],
        "async function* g() {\n\tyield 1;\n\tyield Promise.resolve(2);\n}\nconst it = g();\n\
         it.next().then((r) => out.push(JSON.stringify(r)));\n\
         it.next().then((r) => out.push(JSON.stringify(r)));\n\
         it.next().then((r) => out.push(JSON.stringify(r)));\n\
         it.return(7).then((r) => out.push(JSON.stringify(r)));\n\
         Promise.resolve().then(() => out.push('t1')).then(() => out.push('t2')).then(() => out.push('t3'));\n\
         out.push(Object.prototype.toString.call(g), Object.prototype.toString.call(it));",
    ),
    (
        "for-await",
        &["GET_ASYNC_ITERATOR"],
        &["GENERATOR", "ASYNC_GENERATOR", "YIELD_STAR"],
        "const src = {\n\t[Symbol.iterator]() {\n\t\tlet i = 0;\n\t\treturn {\n\t\t\tnext: () => ({ value: Promise.resolve(i), done: i++ > 2 }),\n\t\t\treturn: () => (out.push('closed'), { done: true }),\n\t\t};\n\t},\n};\n\
         for await (const x of src) {\n\tout.push(x);\n\tif (x === 1) break;\n}\n\
         try {\n\tfor await (const y of 5) out.push(y);\n} catch (e) {\n\tout.push(show(e));\n}",
    ),
    (
        "yield-star",
        &["GENERATOR", "YIELD_STAR"],
        &["ASYNC_FUNCTION", "ASYNC_GENERATOR"],
        "function* inner() {\n\tconst r = yield 1;\n\treturn 'inner:' + r;\n}\n\
         function* g() {\n\tout.push(yield* inner());\n\tyield* 'ab';\n}\nconst it = g();\n\
         out.push(it.next().value, it.next('x').value, it.next().value, it.next().done);\n\
         function* bad() {\n\tyield* 5;\n}\ntry {\n\tbad().next();\n} catch (e) {\n\tout.push(show(e));\n}",
    ),
    (
        "spread",
        &["ARR_SPREAD"],
        DRIVERS,
        "const a = [1, 2, 3];\nout.push(Math.max(...a), [...'xy', ...a].join(','));\n\
         try {\n\tout.push([...7]);\n} catch (e) {\n\tout.push(show(e));\n}",
    ),
    (
        "destructuring",
        &["GET_ITERATOR", "OBJ_REST"],
        DRIVERS,
        "const [x, , ...rest] = [1, 2, 3, 4];\nconst { p, ...o } = { p: 1, q: 2, r: 3 };\n\
         out.push(x, rest.join(','), p, JSON.stringify(o));\n\
         try {\n\tconst [z] = null;\n\tout.push(z);\n} catch (e) {\n\tout.push(show(e));\n}",
    ),
    (
        "throwing-call-with-a-derived-label",
        &["DERIVE"],
        DRIVERS,
        "const o = { n: { deep: 1 } };\nlet fn;\n\
         try {\n\to.n.missing();\n} catch (e) {\n\tout.push(show(e));\n}\n\
         try {\n\tfn(1);\n} catch (e) {\n\tout.push(show(e));\n}\n\
         try {\n\tnew o.n.deep();\n} catch (e) {\n\tout.push(show(e));\n}",
    ),
    (
        "throwing-call-with-a-stored-label",
        &["SITES"],
        &["DERIVE", "GENERATOR", "ASYNC_FUNCTION", "ASYNC_GENERATOR"],
        "try {\n\t(1, out.missing)();\n} catch (e) {\n\tout[0] = e.constructor.name + ': ' + e.message;\n}\n\
         try {\n\t(1, 2)();\n} catch (e) {\n\tout[1] = e.constructor.name + ': ' + e.message;\n}",
    ),
    (
        "class",
        &["BUILD_CLASS"],
        DRIVERS,
        "class A {\n\tconstructor(v) {\n\t\tthis.v = v;\n\t}\n\tget twice() {\n\t\treturn this.v * 2;\n\t}\n}\n\
         class B extends A {\n\tm() {\n\t\treturn super.twice + 1;\n\t}\n}\n\
         out.push(new B(4).m(), B.name, Object.getPrototypeOf(B) === A);\n\
         try {\n\tA();\n} catch (e) {\n\tout.push(show(e));\n}",
    ),
    (
        "tagged-constants",
        &["CONST_TPL", "CONST_RE", "CONST_BI", "CONST_N"],
        DRIVERS,
        "const tag = (s, ...v) => s.raw.join('|') + v.join(',');\n\
         out.push(tag`a${1}b\\u{41}${2}`, String(/a+/gi), String(12n ** 3n), String(1e999), String(-1e999));",
    ),
    (
        "several-features-together",
        &[
            "GENERATOR",
            "ASYNC_FUNCTION",
            "ASYNC_GENERATOR",
            "YIELD_STAR",
            "GET_ASYNC_ITERATOR",
            "GET_ITERATOR",
            "ARR_SPREAD",
            "BUILD_CLASS",
            "DERIVE",
        ],
        &[],
        "function* nums(n) {\n\tfor (let i = 0; i < n; i++) yield i;\n}\n\
         async function* pairs() {\n\tyield* nums(2);\n\tyield* [Promise.resolve('p')];\n}\n\
         class Box {\n\tconstructor(...items) {\n\t\tthis.items = items;\n\t}\n\tasync sum() {\n\t\treturn this.items.reduce((a, b) => a + b, 0);\n\t}\n}\n\
         const run = async () => {\n\
         \tfor await (const v of pairs()) out.push(v);\n\
         \tconst [first, ...others] = nums(4);\n\
         \tconst box = new Box(first, ...others);\n\
         \tout.push(await box.sum());\n\
         \ttry {\n\t\tbox.items.missing();\n\t} catch (e) {\n\t\tout.push(show(e));\n\t}\n\
         };\nrun().then(() => out.push('done'));",
    ),
];

#[test]
fn each_pruned_runtime_part_runs_like_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"runtime-pruning-parity".to_vec()),
        ..Options::default()
    };
    let mut failures = Vec::new();
    for &(name, needs, lacks, body) in CASES {
        let source = format!("{PRELUDE}{body}");
        let features = program_features(&source, "runtime-pruning-parity")
            .unwrap_or_else(|| panic!("{name}: the case does not compile"));
        for need in needs {
            if !features.contains(need) {
                failures.push(format!("{name}: reaches no {need}, has {features:?}"));
            }
        }
        for lack in lacks {
            if features.contains(lack) {
                failures.push(format!("{name}: also reaches {lack}"));
            }
        }
        let (ok, expected, error) = node(
            &format!("{source}{EPILOGUE}"),
            &format!("native-{name}"),
            true,
        );
        assert!(ok, "native {name} failed: {error}");
        let code = match try_compile_chunk_reporting(&source, &options, None, true)
            .expect("compile error")
        {
            VmOutcome::Compiled { code, .. } => code,
            VmOutcome::Declined(reason) => {
                failures.push(format!("{name}: declined ({reason})"));
                continue;
            }
        };
        let (ok, actual, error) = node(&format!("{code}{EPILOGUE}"), &format!("vm-{name}"), true);
        if !ok || actual != expected {
            failures.push(format!(
                "{name}: mismatch\n  native {expected}\n  vm     {actual} {error}"
            ));
            continue;
        }
        eprintln!("RESULT {name}: match {actual}");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The wrapper's own parts: a classic script's accessor table, and a
/// module's imported bindings. Each chunk runs with only the parts its
/// wrapper passes.
#[test]
fn wrapper_parts_run_like_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"runtime-pruning-wrapper".to_vec()),
        ..Options::default()
    };
    let cases: &[(&str, bool, &str)] = &[
        (
            "classic",
            false,
            "var counter = 1;\nfunction bump() {\n\tcounter += 1;\n\treturn counter;\n}\n\
             console.log(JSON.stringify([bump(), bump(), typeof globalThis.bump, globalThis.counter, typeof missing]));\n",
        ),
        (
            "module-with-imports",
            true,
            "import { sep, join } from 'node:path';\nconst parts = ['a', 'b'];\n\
             console.log(JSON.stringify([sep, join(...parts)]));\n",
        ),
    ];
    let mut failures = Vec::new();
    for &(name, module, source) in cases {
        let (ok, expected, error) = node(source, &format!("native-{name}"), module);
        assert!(ok, "native {name} failed: {error}");
        let code = match try_compile_chunk_reporting(source, &options, None, false)
            .expect("compile error")
        {
            VmOutcome::Compiled { code, .. } => code,
            VmOutcome::Declined(reason) => {
                failures.push(format!("{name}: declined ({reason})"));
                continue;
            }
        };
        let (ok, actual, error) = node(&code, &format!("vm-{name}"), module);
        if !ok || actual != expected {
            failures.push(format!(
                "{name}: mismatch\n  native {expected}\n  vm     {actual} {error}"
            ));
            continue;
        }
        eprintln!("RESULT {name}: match {actual}");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
