//! Global lexical bindings (`let`, `const`, `class` at a classic script's top
//! level) seen across scripts and modules, natively and through the VM.
//!
//! A classic script's top-level lexical declarations live in the global
//! declarative record, not on the global object, and every later script,
//! module and function finds them by name before any global object property of
//! the same name. Each scenario runs a sequence of classic scripts and modules
//! in one Node global, once with every source native and once with the marked
//! sources compiled to VM chunks, and compares each step's outcome and the
//! values the steps recorded.
//!
//! A VM module reads and writes a free name on the global object first, and
//! uses eval to reach the global environment only where that misses, so a
//! module that worked before makes no new eval call. Two cases stay as they
//! were and are asserted as documented differences: `typeof` of a name only a
//! global lexical binding holds reads `"undefined"`, and a lexical binding that
//! shadows a global object property reads the property.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk, try_compile_chunk_with_kind},
};
use std::{fs, process::Command};

/// One step of a scenario: a classic script or a module, and whether the VM
/// must compile it in the protected run. A step the VM must compile fails the
/// test when it declines, so a passing run proves the VM ran it.
#[derive(Clone, Copy)]
struct Step {
    module: bool,
    code: &'static str,
    vm: bool,
}

const fn script(code: &'static str) -> Step {
    Step {
        module: false,
        code,
        vm: false,
    }
}

const fn vm_script(code: &'static str) -> Step {
    Step {
        module: false,
        code,
        vm: true,
    }
}

const fn module(code: &'static str) -> Step {
    Step {
        module: true,
        code,
        vm: false,
    }
}

const fn vm_module(code: &'static str) -> Step {
    Step {
        module: true,
        code,
        vm: true,
    }
}

/// Records what a function returns or throws, so a step can observe an error
/// without ending.
const PRELUDE: &str = "globalThis.out = {}; globalThis.probe = (f) => { try { const v = f(); return typeof v === 'function' ? 'fn:' + v.name : v === undefined ? 'undefined' : v } catch (e) { return e.name + ': ' + e.message } };";

/// The Node harness. `realm` picks the global the sequence shares: `this` is
/// the process's own global, `context` a fresh `node:vm` context, `nocodegen`
/// a context that refuses code generation from strings (what a CSP without
/// `unsafe-eval` does to `eval`), and `evalgone` the process's global with
/// `eval` replaced by a function that throws an EvalError, as a page that
/// blocks eval itself does. `counteval` is the process's global with `eval`
/// replaced by a function that counts its calls, read with `evalCalls()`.
fn harness(steps: &[(bool, String)], realm: &str) -> String {
    format!(
        r#"import vm from 'node:vm';
const steps = {steps};
const realm = {realm};
if (realm === 'evalgone') globalThis.eval = () => {{ throw new EvalError('Refused to evaluate a string') }};
if (realm === 'counteval') {{
	const realEval = globalThis.eval;
	let calls = 0;
	globalThis.eval = (code) => (calls++, realEval(code));
	globalThis.evalCalls = () => calls;
}}
const ctx = realm === 'this' || realm === 'evalgone' || realm === 'counteval' ? undefined : vm.createContext({{ atob, TextDecoder }}, realm === 'nocodegen' ? {{ codeGeneration: {{ strings: false }} }} : {{}});
const runScript = (code) => ctx ? vm.runInContext(code, ctx) : vm.runInThisContext(code);
const runModule = async (code) => {{
	const m = new vm.SourceTextModule(code, ctx ? {{ context: ctx }} : {{}});
	await m.link((spec) => new vm.SourceTextModule(decodeURIComponent(spec.slice(spec.indexOf(',') + 1)), ctx ? {{ context: ctx }} : {{}}));
	await m.evaluate();
}};
const thrown = [];
for (const [isModule, code] of steps) {{
	try {{ isModule ? await runModule(code) : runScript(code); thrown.push('ok'); }}
	catch (e) {{ thrown.push(e && e.name + ': ' + e.message); }}
}}
console.log(JSON.stringify({{ thrown, out: JSON.parse(runScript('JSON.stringify(out)')) }}));
"#,
        steps = serde_json::to_string(steps).unwrap(),
        realm = serde_json::to_string(realm).unwrap(),
    )
}

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let file = std::env::temp_dir().join(format!(
        "estrogen-global-lexical-{}-{tag}.mjs",
        std::process::id()
    ));
    fs::write(&file, source).expect("write harness");
    let output = Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-vm-modules")
        .arg(&file)
        .output()
        .expect("run Node");
    fs::remove_file(file).ok();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().into(),
        String::from_utf8_lossy(&output.stderr).trim().into(),
    )
}

fn node_available() -> bool {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return false;
    }
    true
}

/// The steps of a run: the prelude, then each step native or, when `protect`
/// is set and the step is marked, its VM chunk.
fn sequence(label: &str, steps: &[Step], protect: bool) -> Vec<(bool, String)> {
    let opts = Options {
        seed: Some(format!("global-lexical-{label}").into_bytes()),
        ..Options::default()
    };
    let mut out = vec![(false, PRELUDE.to_string())];
    for (i, step) in steps.iter().enumerate() {
        let code = if protect && step.vm {
            let compiled = if step.module {
                try_compile_chunk_with_kind(step.code, &opts, None, true)
            } else {
                try_compile_chunk(step.code, &opts)
            }
            .expect("compile");
            let compiled = compiled.unwrap_or_else(|| {
                panic!(
                    "{label}[{i}]: the VM declined a step it must compile: {}",
                    step.code
                )
            });
            assert!(
                compiled.contains("JSON.parse("),
                "{label}[{i}] is not bytecode"
            );
            compiled
        } else {
            step.code.to_string()
        };
        out.push((step.module, code));
    }
    out
}

fn run(label: &str, steps: &[Step], protect: bool, realm: &str) -> String {
    let variant = if protect { "vm" } else { "native" };
    let (ok, out, err) = node(
        &harness(&sequence(label, steps, protect), realm),
        &format!("{label}-{realm}-{variant}"),
    );
    assert!(ok, "{label} {realm} {variant}: {err}");
    out
}

/// Each scenario: a name, its steps, and, for a documented difference, the
/// output the VM must give instead of native's. Every other scenario's
/// recorded values and step outcomes must match native in each realm where
/// code generation works.
type Scenario = (&'static str, &'static [Step], Option<&'static str>);

const SCENARIOS: &[Scenario] = &[
    (
        "module reads let const and class",
        &[
            script("let lx = 1; const cx = 2; class K { static v = 3 } globalThis.gp = 'prop';"),
            vm_module("out.read = [lx, cx, K.v, new K() instanceof K, K.name, gp, Math.max(lx, cx)];"),
            vm_module("const f = () => [lx, cx, K.v]; out.nested = f();"),
        ],
        None,
    ),
    (
        "module writes a global let",
        &[
            script("let lx = 1; var vv = 1;"),
            vm_module("lx = 10; lx++; lx += 5; ++lx; out.w = lx; [lx] = [lx * 2]; out.d = lx; ({ a: lx } = { a: lx + 1 }); out.o = lx; for (lx of [40, 41]); out.of = lx; vv = 'var'; out.vv = [vv, globalThis.vv];"),
            script("out.seen = lx;"),
        ],
        None,
    ),
    (
        "const assignment throws",
        &[
            script("const cx = 2; class K {}"),
            vm_module("out.c = [probe(() => { cx = 5 }), probe(() => { cx += 1 }), probe(() => { cx++ }), probe(() => { [cx] = [1] }), cx];"),
            vm_module("out.k = K.name; K = 1;"),
            script("out.after = [cx, typeof K];"),
        ],
        None,
    ),
    (
        "TDZ before initialization",
        &[
            vm_module("globalThis.readLate = () => late; globalThis.writeLate = (v) => { late = v };"),
            script("let late = (out.tdz = [probe(readLate), probe(() => writeLate(1))], 5); out.after = [readLate(), (writeLate(6), late)];"),
            script("let dead = (() => { throw new Error('init failed') })();"),
            vm_module("out.dead = [probe(() => dead), probe(() => { dead = 1 })];"),
            vm_module("dead;"),
        ],
        None,
    ),
    (
        "typeof",
        &[
            script("let lx = 1; class K {} const cf = () => 0; globalThis.gp = null;"),
            vm_script("class VK {}"),
            script("let dead = (() => { throw new Error('init failed') })();"),
            vm_module("out.t = [typeof lx, typeof K, typeof cf, typeof VK, typeof nothingHere, typeof gp, typeof Math, typeof undefined, probe(() => typeof dead)];"),
            vm_module("out.read = [lx, typeof lx, cf(), typeof cf];"),
        ],
        Some(TYPEOF_VM),
    ),
    (
        "calls",
        &[
            script("const twice = (a) => a * 2; let obj = { m() { return this === obj } }; function vf() { return this === undefined ? 'strict' : typeof this } const self = function () { return this }; class Pt { constructor(x) { this.x = x } }"),
            vm_module("out.call = [twice(4), obj.m(), vf(), self() === undefined, new Pt(3).x, twice.call(null, 5), probe(() => Pt())];"),
            vm_module("out.miss = probe(() => notAFunction());"),
        ],
        None,
    ),
    (
        "lexical shadows a global object property",
        &[
            script("globalThis.shadow = 'prop'; globalThis.later = 'prop';"),
            vm_module("globalThis.readLater = () => later; globalThis.typeLater = () => typeof later; globalThis.writeLater = (v) => { later = v }; out.before = [readLater(), typeLater()];"),
            script("let shadow = 'lex'; let later = 1;"),
            vm_module("out.s = [shadow, globalThis.shadow, typeof shadow]; shadow = 'lex2'; out.s2 = [shadow, globalThis.shadow];"),
            script("out.cached = [readLater(), typeLater(), (writeLater(2), later), globalThis.later];"),
        ],
        Some(SHADOW_VM),
    ),
    (
        "VM classic lexicals read by native and VM code",
        &[
            vm_script("let vl = 1; const vc = 2; class VK { static k = 'VK' } globalThis.bumpVl = () => ++vl;"),
            script("out.n = [vl, vc, VK.k, typeof VK, Object.hasOwn(globalThis, 'vl')];"),
            vm_script("out.v2 = [vl, vc, VK.k]; vl = 7; out.v2b = probe(() => { vc = 1 });"),
            module("out.nm = [vl, bumpVl(), vl, VK.k];"),
            vm_module("out.vm = [vl, bumpVl(), vl, new VK().constructor.k, probe(() => { vc = 3 })];"),
            script("bumpVl(); out.live = vl;"),
        ],
        None,
    ),
    (
        "VM classic lexical in its TDZ",
        &[
            vm_module("globalThis.peek = () => probe(() => vt);"),
            vm_script("let vt = peek() + '!'; out.own = [vt, peek()];"),
            script("out.native = [vt, peek()];"),
            vm_script("out.early = probe(() => vq); let vq = (() => { throw new Error('stop') })();"),
            vm_module("out.vq = [probe(() => vq), probe(() => { vq = 1 })];"),
        ],
        None,
    ),
    (
        "two VM classic chunks share lexicals",
        &[
            vm_script("let shared = 1; const fixed = 'f'; class Box { constructor(v) { this.v = v } }"),
            vm_script("shared += 1; out.second = [shared, fixed, new Box(shared).v, probe(() => { fixed = 0 })];"),
            vm_script("out.third = [typeof shared, typeof Box, shared];"),
        ],
        None,
    ),
    (
        "undeclared names in a module",
        &[
            vm_module("out.u = [probe(() => missingName), typeof missingName, probe(() => { missingName = 1 }), Object.hasOwn(globalThis, 'missingName')];"),
            vm_module("missingName = 1;"),
        ],
        None,
    ),
    (
        "names that are the accessor parameter",
        &[
            script("let $ = 'dollar'; let _ = 'under'; const v = 'vee';"),
            vm_module("$ = $ + '!'; _ = _ + '?'; out.d = [$, _, v, probe(() => { v = 1 })];"),
            script("out.after = [$, _];"),
        ],
        None,
    ),
    (
        "an import shadows a global lexical",
        &[
            script("let shared = 'global'; let other = 'global';"),
            vm_module("import { shared } from 'data:text/javascript,export const shared = \\'imported\\'';out.i = [shared, other, typeof shared, probe(() => { shared = 1 })];"),
        ],
        None,
    ),
];

/// `typeof` of a name the global object does not hold is `"undefined"`
/// without an eval, so a global `let`, `const` or `class`, even one in its
/// TDZ and even after a read found it, reads `"undefined"`.
const TYPEOF_VM: &str = r#"{"thrown":["ok","ok","ok","Error: init failed","ok","ok"],"out":{"t":["undefined","undefined","undefined","undefined","undefined","object","object","undefined","undefined"],"read":[1,"undefined",0,"undefined"]}}"#;

/// A lexical binding that shadows a global object property: the module reads
/// and writes the property, as before.
const SHADOW_VM: &str = r#"{"thrown":["ok","ok","ok","ok","ok","ok"],"out":{"before":["prop","string"],"s":["prop","prop","string"],"s2":["lex2","lex2"],"cached":["prop","string",1,2]}}"#;

#[test]
fn global_lexical_bindings_match_native() {
    if !node_available() {
        return;
    }
    let mut failures = Vec::new();
    let mut cases = 0;
    for (label, steps, documented) in SCENARIOS {
        for realm in ["this", "context"] {
            let native = run(label, steps, false, realm);
            let vm = run(label, steps, true, realm);
            cases += 1;
            match documented {
                None if vm != native => failures.push(format!(
                    "{label} in realm {realm}:\n  native {native}\n  vm     {vm}"
                )),
                Some(expected) if vm != *expected || vm == native => {
                    failures.push(format!(
                        "{label} in realm {realm} is a documented difference:\n  native   {native}\n  vm       {vm}\n  expected {expected}"
                    ))
                }
                _ => {}
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {cases} runs differ from native:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// With code generation from strings refused, the VM resolves a free name
/// through the global object alone, as it did before it could see global
/// lexical bindings: a global object property works, a name only a global
/// `let` binds reads as undeclared, and no EvalError escapes.
#[test]
fn blocked_eval_falls_back_to_the_global_object() {
    if !node_available() {
        return;
    }
    let steps: &[Step] = &[
        script("let lx = 1; const cx = 2; class K {} globalThis.gp = 'prop'; globalThis.shadow = 'prop'; let shadow = 'lex';"),
        vm_module("out.read = [gp, typeof gp, probe(() => lx), typeof lx, typeof K, probe(() => { cx = 1 }), shadow, Math.max(1, 2)];"),
        vm_module("gp = 'written'; out.write = [gp, probe(() => { lx = 3 }), probe(() => { nope = 1 }), probe(() => nope)];"),
        vm_module("out.call = [typeof JSON.parse, probe(() => K)];"),
        script("out.after = [lx, gp, typeof nope];"),
    ];
    let expected = r#"{"thrown":["ok","ok","ok","ok","ok","ok"],"out":{"read":["prop","string","ReferenceError: lx is not defined","undefined","undefined","ReferenceError: cx is not defined","prop",2],"write":["written","ReferenceError: lx is not defined","ReferenceError: nope is not defined","ReferenceError: nope is not defined"],"call":["function","ReferenceError: K is not defined"],"after":[1,"written","undefined"]}}"#;
    for realm in ["nocodegen", "evalgone"] {
        let vm = run("blocked-eval", steps, true, realm);
        assert_eq!(vm, expected, "VM with eval blocked in realm {realm}");
        assert!(!vm.contains("EvalError"), "an EvalError escaped: {vm}");
    }
    // The scenarios that touch no global lexical binding still match native
    // with eval blocked.
    let plain: &[Step] = &[
        script("globalThis.gp = 1; var gv = 2; function gf() { return 3 }"),
        vm_module("gp = gp + gv + gf(); out.p = [gp, typeof gv, typeof absent, probe(() => absent), probe(() => { absent = 1 })];"),
    ];
    for realm in ["nocodegen", "evalgone"] {
        let native = run("blocked-plain", plain, false, realm);
        let vm = run("blocked-plain", plain, true, realm);
        assert_eq!(
            vm, native,
            "plain globals with eval blocked in realm {realm}"
        );
    }
}

/// A module whose free names all hit the global object, plus `typeof` of
/// names that miss, never calls eval. A read and a write of a name only a
/// global `let` holds each call it once, and the accessors are reused.
#[test]
fn eval_runs_only_where_the_global_object_misses() {
    if !node_available() {
        return;
    }
    let steps: &[Step] = &[
        script("let lx = 1; globalThis.gp = 2;"),
        vm_module("out.hits = [gp, Math.max(gp, 1), typeof process2, typeof lx, typeof nothingHere, (gp = 3), globalThis.gp, String(JSON.parse('4'))]; out.c0 = evalCalls();"),
        vm_module("out.r = [lx, lx]; out.c1 = evalCalls(); lx = 5; lx += 1; out.c2 = [lx, evalCalls()];"),
        vm_module("out.u = [probe(() => nothingHere), probe(() => nothingHere), probe(() => { nothingHere = 1 })]; out.c3 = evalCalls();"),
    ];
    let expected = r#"{"thrown":["ok","ok","ok","ok","ok"],"out":{"hits":[2,2,"undefined","undefined","undefined",3,3,"4"],"c0":0,"r":[1,1],"c1":1,"c2":[6,2],"u":["ReferenceError: nothingHere is not defined","ReferenceError: nothingHere is not defined","ReferenceError: nothingHere is not defined"],"c3":4}}"#;
    let vm = run("eval-count", steps, true, "counteval");
    assert_eq!(vm, expected, "eval calls of a VM module");
}

/// A module's write to a read-only global property takes the global object
/// path, which throws V8's TypeError. In the process's global the message
/// matches native. In a `node:vm` context V8 names the context's global
/// `[object Object]` for the native write and `[object global]` for the
/// runtime's property write, as it did before.
#[test]
fn read_only_global_write() {
    if !node_available() {
        return;
    }
    let steps: &[Step] = &[vm_module(
        "out.ro = [probe(() => { NaN = 1 }), probe(() => { undefined = 1 }), probe(() => { Infinity = 1 })];",
    )];
    let native = run("read-only", steps, false, "this");
    let vm = run("read-only", steps, true, "this");
    assert_eq!(vm, native, "read-only global write in the process global");
    let native = run("read-only", steps, false, "context");
    let vm = run("read-only", steps, true, "context");
    assert!(native.contains("[object Object]"), "native: {native}");
    assert_eq!(
        vm,
        native.replace("[object Object]", "[object global]"),
        "read-only global write in a node:vm context"
    );
}
