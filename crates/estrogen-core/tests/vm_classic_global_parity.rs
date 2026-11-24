//! Global declarations observed across sequential native classic scripts.
use estrogen_core::{options::Options, vm::try_compile_chunk};
use std::{fs, process::Command};

fn node(source: &str, name: &str, suffix: &str) -> (bool, String, String) {
    let file = std::env::temp_dir().join(format!(
        "estrogen-script-{}-{name}.{suffix}",
        std::process::id()
    ));
    fs::write(&file, source).expect("write script");
    let output = Command::new("node").arg(&file).output().expect("run Node");
    fs::remove_file(file).ok();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().into(),
        String::from_utf8_lossy(&output.stderr).trim().into(),
    )
}
#[test]
fn native_classic_script_bindings_and_fallback() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let scenarios: [(&str, &[&str], &str); 4] = [
        ("hoist", &["globalThis.before=typeof Tile;var VERSION=2;function Tile(n){this.n=n;}", "globalThis.after=[before,new Tile(5).n,VERSION,Tile.name];VERSION=9;", "globalThis.deleted=delete VERSION;globalThis.final=VERSION;globalThis.descriptor=Object.getOwnPropertyDescriptor(globalThis,'VERSION').configurable;"], r#"{"before":"function","after":["function",5,2,"Tile"],"deleted":false,"final":9,"descriptor":false,"errors":[]}"#),
        ("lexical", &["let shared=7;const TOKEN=3;", "globalThis.lexical=[shared,TOKEN,Object.hasOwn(globalThis,'shared'),Object.hasOwn(globalThis,'TOKEN')];"], r#"{"lexical":[7,3,false,false],"errors":[]}"#),
        ("tdz", &["globalThis.during=typeof later;let later=10;", "globalThis.after=typeof later;"], r#"{"errors":["ReferenceError","ReferenceError"]}"#),
        ("collision", &["let collision=3;", "globalThis.wrong='ran';var collision=8;", "globalThis.after=collision;"], r#"{"after":3,"errors":["SyntaxError"]}"#),
    ];
    let opts = Options {
        seed: Some(b"classic-global-node-proof".to_vec()),
        ..Options::default()
    };
    for (label, scripts, expected) in scenarios {
        let protected = scripts
            .iter()
            .map(|script| {
                if script.contains("var ")
                    || script.contains("function ")
                    || script.contains("let ")
                    || script.contains("const ")
                {
                    try_compile_chunk(script, &opts)
                        .expect("compile")
                        .unwrap_or_else(|| (*script).to_string())
                } else {
                    (*script).to_string()
                }
            })
            .collect::<Vec<_>>();
        for (variant, code) in [
            (
                "native",
                scripts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(),
            ),
            ("candidate", protected),
        ] {
            let source = format!(
                "const vm=require('node:vm');const c=vm.createContext({{atob,TextDecoder}});const errors=[];for(const s of {})try{{vm.runInContext(s,c)}}catch(e){{errors.push(e.name)}}console.log(JSON.stringify({{before:c.before,after:c.after,deleted:c.deleted,final:c.final,descriptor:c.descriptor,lexical:c.lexical,during:c.during,wrong:c.wrong,errors}}));",
                serde_json::to_string(&code).unwrap()
            );
            let (ok, actual, err) = node(&source, &format!("{label}-{variant}"), "cjs");
            assert!(ok, "{label} {variant}: {err}");
            assert_eq!(actual, expected, "native semantics {label}: {variant}");
        }
    }
}
#[test]
fn import_meta_proves_module_scope_for_var_and_functions() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let opts = Options {
        seed: Some(b"module-scope-import-meta".to_vec()),
        ..Options::default()
    };
    let source="var result=calc(4);function calc(n){return n+3;}globalThis.__seen=[result,typeof calc,import.meta.url.startsWith('file:')];";
    let compiled = try_compile_chunk(source, &opts)
        .expect("compile")
        .expect("import.meta proves module");
    let tail = "\nconsole.log(JSON.stringify(globalThis.__seen));\n";
    let (ok, native, err) = node(&format!("{source}{tail}"), "native-module", "mjs");
    assert!(ok, "native {err}");
    let (ok, vm, err) = node(&format!("{compiled}{tail}"), "vm-module", "mjs");
    assert!(ok, "vm {err}");
    assert_eq!(vm, native);
}

/// One classic script in a sequence, and whether the VM must compile it. A
/// script that must compile fails the test if the VM declines it, so a passing
/// run proves the VM ran it rather than the literal fallback.
struct Script {
    code: &'static str,
    must_compile: bool,
}

const fn vm(code: &'static str) -> Script {
    Script {
        code,
        must_compile: true,
    }
}

const fn native(code: &'static str) -> Script {
    Script {
        code,
        must_compile: false,
    }
}

/// Run every scenario's scripts in order in one fresh `node:vm` context, once
/// with the native sources and once per protected variant (all VM, and two
/// interleavings of VM and native scripts), and compare what each script threw
/// and what the observer reads afterwards: values, `typeof`, descriptors,
/// `delete`, TDZ errors, and the global object's own property names.
///
/// The context provides `runScript(i)`, which runs script `i` of the same
/// variant synchronously from inside another script (so a later script can run
/// while an earlier one has not yet initialized its `let`), and an
/// `importScripts` over the same table, as a worker has.
fn run_sequences(label: &str, scenarios: &[(&str, &[Script], &str)]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let opts = Options {
        seed: Some(format!("classic-sequence-{label}").into_bytes()),
        ..Options::default()
    };
    for (name, scripts, observe) in scenarios {
        let sources: Vec<String> = scripts.iter().map(|s| s.code.to_string()).collect();
        let compiled: Vec<String> = scripts
            .iter()
            .enumerate()
            .map(
                |(i, s)| match try_compile_chunk(s.code, &opts).expect("compile") {
                    Some(out) => {
                        assert!(out.contains("JSON.parse("), "{name}[{i}] is not bytecode");
                        out
                    }
                    None => {
                        assert!(
                            !s.must_compile,
                            "{name}[{i}]: the VM declined a script it must compile: {}",
                            s.code
                        );
                        s.code.to_string()
                    }
                },
            )
            .collect();
        let mixed = |keep_vm_on: usize| -> Vec<String> {
            (0..scripts.len())
                .map(|i| {
                    if i % 2 == keep_vm_on {
                        compiled[i].clone()
                    } else {
                        sources[i].clone()
                    }
                })
                .collect()
        };
        let variants = [
            ("native", sources.clone()),
            ("vm", compiled.clone()),
            ("vm-even", mixed(0)),
            ("vm-odd", mixed(1)),
        ];
        // A source marked `/*lib*/` runs only when another script asks for it,
        // through `runScript` or `importScripts`, never in the main sequence.
        let libs: Vec<usize> = sources
            .iter()
            .enumerate()
            .filter(|(_, s)| s.starts_with("/*lib*/"))
            .map(|(i, _)| i)
            .collect();
        for realm in ["context", "this"] {
            let mut expected: Option<String> = None;
            for (variant, code) in variants.clone() {
                let harness = format!(
                    r#"const vm = require('node:vm');
const scripts = {scripts};
const base = new Set();
// `context` runs in a fresh node:vm context; `this` runs in the process's own
// global, a plain V8 global object with no context interceptors.
const realm = {realm};
const c = realm === 'this' ? globalThis : vm.createContext({{ atob, TextDecoder }});
const run = (code) => realm === 'this' ? vm.runInThisContext(code) : vm.runInContext(code, c);
c.runScript = (i) => run(scripts[i]);
run('globalThis.window = globalThis; globalThis.self = globalThis;');
const lib = {{}};
c.importScripts = (...names) => {{ for (const n of names) run(scripts[lib[n]]); }};
c.registerLib = (n, i) => {{ lib[n] = i; }};
for (const k of Object.getOwnPropertyNames(c)) base.add(k);
const libs = {libs};
const thrown = [];
for (let i = 0; i < scripts.length; i++) {{
	if (libs.includes(i)) {{ thrown.push('lib'); continue; }}
	try {{ run(scripts[i]); thrown.push('ok'); }}
	catch (e) {{ thrown.push(e && e.name + ': ' + e.message); }}
}}
let observed;
try {{ observed = run({observe}); }}
catch (e) {{ observed = 'observer threw ' + e.name + ': ' + e.message; }}
const own = Object.getOwnPropertyNames(c).filter((k) => !base.has(k));
console.log(JSON.stringify({{ thrown, observed, own }}));
"#,
                    scripts = serde_json::to_string(&code).unwrap(),
                    libs = serde_json::to_string(&libs).unwrap(),
                    realm = serde_json::to_string(realm).unwrap(),
                    observe = serde_json::to_string(observe).unwrap(),
                );
                let tag = format!("{label}-{realm}-{variant}-{}", name.replace(' ', "_"));
                let (ok, out, err) = node(&harness, &tag, "cjs");
                assert!(ok, "{name} {realm} {variant}: {err}");
                match &expected {
                    None => expected = Some(out),
                    Some(native_out) => assert_eq!(
                        &out, native_out,
                        "{name}: the {variant} run in realm {realm} differs from native"
                    ),
                }
            }
        }
    }
}

/// Wrap an observer expression so it reports a thrown error by name instead of
/// aborting the observation.
const PROBE: &str = "globalThis.probe = (f) => { try { const v = f(); return typeof v === 'function' ? 'fn:' + v.name : v } catch (e) { return e.name + ': ' + e.message } };";

#[test]
fn classic_var_and_function_globals_match_native_across_scripts() {
    run_sequences(
        "var-function",
        &[
            (
                "hoisting and descriptors",
                &[
                    native(PROBE),
                    vm("globalThis.early = [typeof Tile, typeof VERSION, VERSION, hoisted()];var VERSION = 2;function Tile(n) { this.n = n }function hoisted() { return 'up' }"),
                    vm("globalThis.after = [new Tile(5).n, VERSION, Tile.name, Tile.length, typeof Tile.prototype];VERSION = 9;"),
                ],
                "JSON.stringify([early, after, Object.getOwnPropertyDescriptor(globalThis, 'VERSION'), (({value, ...d}) => d)(Object.getOwnPropertyDescriptor(globalThis, 'Tile')), delete globalThis.VERSION, delete globalThis.Tile, VERSION])",
            ),
            (
                "var keeps an existing global and its configurability",
                &[
                    native("globalThis.kept = 5; globalThis.over = 1;"),
                    vm("globalThis.seen = kept;var kept;var fresh;function over() { return 2 }"),
                    vm("var kept = kept + 1;globalThis.seen2 = [kept, over(), typeof fresh];"),
                ],
                "JSON.stringify([seen, seen2, Object.getOwnPropertyDescriptor(globalThis, 'kept'), (({value, ...d}) => d)(Object.getOwnPropertyDescriptor(globalThis, 'over')), delete globalThis.kept, typeof kept])",
            ),
            (
                "nested vars, loops and catch-block var",
                &[
                    vm("if (true) { var inIf = 1 } for (var i = 0; i < 3; i++) { var last = i } for (var key in { a: 1, b: 2 }) {} try { throw 7 } catch (err) { var caught = err } globalThis.fns = []; for (var j = 0; j < 2; j++) fns.push(() => j);"),
                    vm("globalThis.loops = [inIf, i, last, key, caught, fns.map(f => f())];"),
                ],
                "JSON.stringify([loops, Object.getOwnPropertyNames(globalThis).filter(k => ['inIf','i','last','key','caught','j'].includes(k))])",
            ),
            (
                "redeclared functions and var over function",
                &[
                    vm("function dup() { return 1 } var dv = 1;"),
                    vm("function dup() { return 2 } function dv() { return 'f' } globalThis.r = [dup(), typeof dv];"),
                    vm("var dup; globalThis.r2 = typeof dup;"),
                ],
                "JSON.stringify([r, r2, (({value, ...d}) => d)(Object.getOwnPropertyDescriptor(globalThis, 'dv'))])",
            ),
            (
                "function conflicts with a locked global",
                &[
                    native("Object.defineProperty(globalThis, 'locked', { value: 1, writable: false, configurable: false });"),
                    vm("globalThis.ran = 'function'; function locked() {}"),
                    vm("globalThis.ran2 = 'var'; var locked;"),
                ],
                "JSON.stringify([typeof ran, ran2, locked])",
            ),
            (
                "sloppy implicit globals and this",
                &[
                    vm("implicitG = 4;globalThis.thisIsGlobal = this === globalThis;(function () { globalThis.sloppyThis = this === globalThis })();var arrowThis = (() => this === globalThis)();"),
                    vm("globalThis.ig = [implicitG, Object.getOwnPropertyDescriptor(globalThis, 'implicitG').configurable, typeof neverDeclared, arrowThis];"),
                    vm("globalThis.missing = 0; missingName;"),
                ],
                "JSON.stringify([thisIsGlobal, sloppyThis, ig])",
            ),
            (
                "callable names seen from another script",
                &[
                    vm("var Stats = function () {};var Arrow = () => 1;implicitFn = function () {};window.member = function () {};let LexFn = function () {};const Klass = class {};"),
                    native("globalThis.names = [Stats.name, Arrow.name, implicitFn.name, member.name, LexFn.name, Klass.name];"),
                ],
                "JSON.stringify(names)",
            ),
            (
                "a script with no lexical binding runs twice",
                &[
                    vm("var count = (typeof count === 'number' ? count : 0) + 1;function again() { return count }"),
                    vm("var count = (typeof count === 'number' ? count : 0) + 1;function again() { return count }"),
                    vm("var { va, vb: [vc] } = { va: 1, vb: [2] };globalThis.rr = [again(), va, vc];"),
                ],
                "JSON.stringify([rr, count])",
            ),
            (
                "strict script and strict code in a sloppy script",
                &[
                    native(PROBE),
                    vm("'use strict';var s1 = 1;function sf() { return this }globalThis.st = [sf(), probe(() => { undeclaredStrict = 1; return 'created' }), this === globalThis];s1 = 2;"),
                    vm("function inner() { 'use strict'; notDeclared2 = 1; return 'created' }class K { static m() { notDeclared3 = 1; return 'created' } }globalThis.sw = [probe(inner), probe(() => K.m()), typeof notDeclared2, typeof notDeclared3];sloppyMade = 1;"),
                ],
                "JSON.stringify([st, sw, s1, sloppyMade])",
            ),
        ],
    );
}

#[test]
fn classic_lexical_globals_match_native_across_scripts() {
    run_sequences(
        "lexical",
        &[
            (
                "let, const and class are shared but not properties",
                &[
                    native(PROBE),
                    vm("let shared = 7;const TOKEN = 3;class Grid { static make() { return new Grid() } }"),
                    vm("globalThis.lex = [shared, TOKEN, typeof Grid, Grid.make() instanceof Grid, Object.hasOwn(globalThis, 'shared'), 'Grid' in globalThis, Grid.name];shared++;"),
                    vm("TOKEN = 4;"),
                    vm("globalThis.after = [shared, TOKEN, probe(() => { Grid = 1; return Grid })];"),
                ],
                "JSON.stringify([lex, after, shared])",
            ),
            (
                "TDZ inside and across scripts",
                &[
                    native(PROBE),
                    vm("globalThis.during = probe(() => later);globalThis.duringTypeof = probe(() => typeof later);let later = 10;"),
                    vm("globalThis.after = [later, typeof later];"),
                    vm("globalThis.peek = () => probe(() => tdzLet);runScript(4);let tdzLet = 'set';globalThis.afterPeek = tdzLet;"),
                    vm("/*lib*/globalThis.peeked = [peek(), probe(() => typeof tdzLet), probe(() => { tdzLet = 1 })];"),
                ],
                "JSON.stringify([during, duringTypeof, after, peeked, afterPeek])",
            ),
            (
                "a throw leaves later bindings in TDZ for good",
                &[
                    native(PROBE),
                    vm("let a = 1;function useB() { return b }throw new Error('boom');let b = 2;"),
                    vm("globalThis.r = [a, probe(() => b), probe(useB), probe(() => typeof b)];"),
                    vm("let b = 3;"),
                    vm("b = 4;"),
                ],
                "JSON.stringify([r, probe(() => b)])",
            ),
            (
                "destructuring initializes per binding",
                &[
                    native(PROBE),
                    vm("let { da, db = da + 1, ...drest } = { da: 1, z: 3 };const [e1, , e3 = 9, ...erest] = [1, 2, undefined, 4, 5];"),
                    vm("let { ok1, bad1 } = { ok1: 1, get bad1() { throw new Error('getter') } };"),
                    vm("globalThis.d = [da, db, drest, e1, e3, erest, ok1, probe(() => bad1)];"),
                ],
                "JSON.stringify(d)",
            ),
            (
                "class inner binding and named evaluation",
                &[
                    vm("class Inner { static self() { return Inner } }const keepInner = Inner;Inner = 1;const anon = class {};let arrow = () => 1;globalThis.ib = [keepInner.self() === keepInner, Inner, anon.name, arrow.name, keepInner.name];"),
                    vm("class Derived extends keepInner { static who() { return super.self() === keepInner } }globalThis.ib2 = [Derived.who(), Derived.name];"),
                ],
                "JSON.stringify([ib, ib2])",
            ),
            (
                "class and let TDZ through hoisted functions",
                &[
                    native(PROBE),
                    vm("function make() { return new Later() }globalThis.early = probe(make);class Later { constructor() { this.ok = true } }globalThis.late = make().ok;let counter = 0;function bump() { return ++counter }"),
                    vm("globalThis.bumped = [bump(), bump(), counter];"),
                ],
                "JSON.stringify([early, late, bumped])",
            ),
            (
                "let shadows a configurable global property",
                &[
                    native("globalThis.shadowed = 'prop';"),
                    vm("let shadowed = 'lex';"),
                    vm("globalThis.sh = [shadowed, globalThis.shadowed, typeof shadowed];shadowed = 'lex2';"),
                ],
                "JSON.stringify([sh, shadowed, globalThis.shadowed])",
            ),
        ],
    );
}

#[test]
fn classic_redeclaration_errors_happen_before_the_script_runs() {
    run_sequences(
        "collisions",
        &[(
            "redeclaration SyntaxErrors and TypeErrors",
            &[
                vm("var v1 = 1;let l1 = 1;const c1 = 1;class K1 {}function f1() {}"),
                vm("globalThis.ran1 = 1;let v1 = 2;"),
                vm("globalThis.ran2 = 1;var l1;"),
                vm("globalThis.ran3 = 1;function c1() {}"),
                vm("globalThis.ran4 = 1;let K1 = 2;"),
                vm("globalThis.ran5 = 1;const f1 = 2;"),
                vm("globalThis.ran6 = 1;let shared2 = 1;let l1 = 3;"),
                vm("globalThis.ran7 = 1;var v1 = 7;function f1() { return 'again' }"),
                vm("globalThis.ran8 = 1;let fresh8 = 8;var fresh8b;"),
            ],
            "JSON.stringify([typeof ran1, typeof ran2, typeof ran3, typeof ran4, typeof ran5, typeof ran6, typeof shared2, ran7, ran8, fresh8, v1, l1, c1, typeof K1, f1()])",
        )],
    );
}

#[test]
fn classic_multi_file_apps_match_native() {
    run_sequences(
        "apps",
        &[
            (
                "2048-style constructor chain",
                &[
                    vm("function Tile(position, value) { this.x = position.x; this.y = position.y; this.value = value || 2; this.previousPosition = null; }Tile.prototype.savePosition = function () { this.previousPosition = { x: this.x, y: this.y }; };Tile.prototype.serialize = function () { return { position: { x: this.x, y: this.y }, value: this.value }; };"),
                    vm("function Grid(size, previousState) { this.size = size; this.cells = previousState ? this.fromState(previousState) : this.empty(); }Grid.prototype.empty = function () { var cells = []; for (var x = 0; x < this.size; x++) { var row = cells[x] = []; for (var y = 0; y < this.size; y++) { row.push(null); } } return cells; };Grid.prototype.fromState = function (state) { var cells = []; for (var x = 0; x < this.size; x++) { var row = cells[x] = []; for (var y = 0; y < this.size; y++) { var tile = state[x][y]; row.push(tile ? new Tile(tile.position, tile.value) : null); } } return cells; };Grid.prototype.insertTile = function (tile) { this.cells[tile.x][tile.y] = tile; };Grid.prototype.serialize = function () { var cellState = []; for (var x = 0; x < this.size; x++) { var row = cellState[x] = []; for (var y = 0; y < this.size; y++) { row.push(this.cells[x][y] ? this.cells[x][y].serialize() : null); } } return { size: this.size, cells: cellState }; };"),
                    vm("function LocalStorageManager() { this.store = {}; }LocalStorageManager.prototype.getBestScore = function () { return this.store.best || 0; };LocalStorageManager.prototype.setBestScore = function (s) { this.store.best = s; };"),
                    vm("function GameManager(size, InputManager, StorageManager) { this.size = size; this.storageManager = new StorageManager(); this.grid = new Grid(this.size); this.grid.insertTile(new Tile({ x: 1, y: 2 }, 4)); this.storageManager.setBestScore(16); }GameManager.prototype.state = function () { return { grid: this.grid.serialize(), best: this.storageManager.getBestScore() }; };"),
                    vm("window.requestAnimationFrame = function (f) { f() };window.requestAnimationFrame(function () { window.game = new GameManager(4, null, LocalStorageManager); });"),
                ],
                "JSON.stringify([game.state(), game instanceof GameManager, Object.keys(game), typeof Grid.prototype.fromState])",
            ),
            (
                "worker self and importScripts",
                &[
                    native("/*lib*/function libFn(x) { return x * 2 } var LIB_VERSION = 1; let libLexical = 'l';"),
                    native("registerLib('lib.js', 0);"),
                    vm("importScripts('lib.js');var workerReady = libFn(LIB_VERSION + 1);self.onmessage = function (e) { return libFn(e.data) + libLexical };"),
                ],
                "JSON.stringify([workerReady, self.onmessage({ data: 4 }), typeof libFn, LIB_VERSION])",
            ),
            (
                "AMD define and UMD wrappers",
                &[
                    vm("var modules = {};function define(name, deps, factory) { modules[name] = factory.apply(null, deps.map(function (d) { return modules[d] })) }define.amd = { jQuery: true };"),
                    vm("(function (root, factory) { if (typeof define === 'function' && define.amd) { define('umd', [], factory) } else { root.umd = factory() } })(this, function () { return { v: 1 } });define('b', ['umd'], function (a) { return a.v + 1 });"),
                ],
                "JSON.stringify([modules.umd, modules.b, typeof umd])",
            ),
        ],
    );
}

/// These used to decline. tests/vm_statement_parity.rs checks each form
/// against native Node; this keeps them compiling through the public API.
#[test]
fn classic_wrapper_names_and_annex_b_blocks_compile() {
    let opts = Options {
        seed: Some(b"classic-declines".to_vec()),
        ..Options::default()
    };
    for source in [
        // A declaration of a name the wrapper's helpers read: the wrapper
        // passes the helpers the builtin.
        "var JSON = { parse: function () { return 1 } };",
        "function atob() {}",
        "let Object = 1;",
        // A sloppy block-level function also binds a global var (Annex B).
        "if (true) { function blockFn() {} }",
        "{ function blockFn2() {} } var x = 1;",
        // In a strict script a block function is block scoped only.
        "'use strict'; { function blockFn() {} } var y = 1;",
    ] {
        assert!(
            try_compile_chunk(source, &opts)
                .expect("classic probe")
                .is_some(),
            "expected the VM to compile: {source}"
        );
    }
}
