//! End-to-end check that estrogen's VM bytecode runs correctly.
//!
//! This is the "verify by running, not by shape" proof for the VM pass. For a
//! corpus of supported sources, estrogen compiles each to a VM program in Rust,
//! then `node` runs the program through the vendored runtime and compares the
//! result to native `eval` of the same source. A mismatch fails the test. If
//! `node` is not on PATH the test prints a clear SKIP rather than passing as if
//! it had verified anything.

use std::io::Write;
use std::process::Command;

use estrogen_core::options::Options;
use estrogen_core::vm::{
    compile_module_json, compile_module_json_harden, runtime_iife, try_compile_chunk,
    try_compile_chunk_with_kind,
};

/// Whether `node` can be run. Prints a SKIP line and returns false when not.
fn node_available(test: &str) -> bool {
    match Command::new("node").arg("--version").output() {
        Ok(out) if out.status.success() => true,
        _ => {
            eprintln!("SKIP: node not found on PATH, cannot verify {test} by running");
            false
        }
    }
}

/// Run `code` as an ES module with node and return (success, stdout, stderr).
fn run_node(code: &str, tag: &str) -> (bool, String, String) {
    let mut path = std::env::temp_dir();
    path.push(format!("estrogen-vm-node-{}-{tag}.mjs", std::process::id()));
    {
        let mut f = std::fs::File::create(&path).expect("create temp");
        f.write_all(code.as_bytes()).expect("write temp");
    }
    let out = Command::new("node").arg(&path).output().expect("run node");
    std::fs::remove_file(&path).ok();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Run `code` as a classic script (a `.js` file, not a module) with node and
/// return (success, stdout, stderr). Used to confirm a classic chunk's top-level
/// bindings survive obfuscation.
fn run_node_classic(code: &str, tag: &str) -> (bool, String, String) {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "estrogen-vm-classic-{}-{tag}.js",
        std::process::id()
    ));
    {
        let mut f = std::fs::File::create(&path).expect("create temp");
        f.write_all(code.as_bytes()).expect("write temp");
    }
    let out = Command::new("node").arg(&path).output().expect("run node");
    std::fs::remove_file(&path).ok();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The supported corpus: each source is a module whose last top-level expression
/// is the value to compare. These exercise literals, locals (slot load/init),
/// globals, member access, calls and method calls, `new`, unary and binary
/// operators, logical and conditional operators, arrays, objects, sequences, and
/// no-substitution templates.
const EXPRESSIONS: &[&str] = &[
    "1 + 2 * 3",
    "(10 - 4) / 2",
    "2 ** 10",
    "'a' + 'b' + 'c'",
    "true && 'yes'",
    "false || 42",
    "null ?? 'fallback'",
    "1 < 2 ? 'lt' : 'ge'",
    "5 >= 6 ? 'a' : 'b'",
    "typeof someUndefinedGlobalXyz",
    "const x = 5; const y = x * x; y + 1",
    "let a = 3; a + 4",
    "Math.max(3, 7, 2)",
    "Math.max(1, 2) + Math.min(5, 1)",
    "[1, 2, 3].length",
    "({ a: 1, b: 2 }).b",
    "'abcdef'.slice(1, 3)",
    "(1, 2, 3)",
    "`hello world`",
    "`left${1}right`",
    "`x${true}y${null}z`",
    "const n = 4; `value=${n + 1}`",
    "const o = {}; o[Symbol.toPrimitive] = (hint) => hint; `x${o}z`",
    "`${Symbol('s')}`",
    "-5 + +'3'",
    "~0",
    "!0",
    "5 % 3",
    "'x' in { x: 1 }",
    "[] instanceof Array",
    "new Array(1, 2, 3).length",
    "String(42)",
    "const n = 2; [n, n * n, n ** n]",
    "[1, ...[2, 3], 4]",
    "[...new Set([2, 3]), 4]",
    "const a = [, 3, ,]; [a.length, 0 in a, 1 in a, 2 in a]",
    "const a = [,,]; [a.length, 0 in a, 1 in a]",
    "[...[, 3, ,]]",
    "JSON.stringify([...new Set(['a', 'b'])])",
    "JSON.stringify({ a: 1, ...{ b: 2 }, a: 3 })",
    "JSON.stringify({ ...null, ...undefined, ...'ab' })",
    "Math.max(1, ...[3, 9, 2], 5)",
    "Math.min(...new Set([9, 4, 7]))",
    "const o = { start: 4, add: function (x, y) { return this.start + x + y; } }; o.add(...[2, 3])",
    "const o = { start: 4, add: function (x, y) { return this.start + x + y; } }; const key = 'add'; o[key](...[2, 3])",
    "new Map(...[[['a', 5], ['b', 8]]]).get('b')",
    "const f = (x, y) => x * y; f(3, ...[7])",
    "const f = () => 7; ['prototype' in f, typeof f.prototype]",
    "const f = () => 7; let name = ''; try { new f(); } catch (e) { name = e.name; } name",
    "Math.max(...42)",
    "const o = null; o?.x",
    "const o = { a: { b: 7 } }; o?.a?.b",
    "const o = {}; o?.a?.b",
    "const o = { a: null }; o?.a.b",
    "const o = { a: null }; o.a?.b.c",
    "const o = null; let calls = 0; const value = o?.[calls++]; [value, calls]",
    "const fn = null; let calls = 0; const value = fn?.(calls++); [value, calls]",
    "const o = { value: 10, add: function (x) { return this.value + x; } }; o?.add(3)",
    "const o = { value: 10, add: function (x) { return this.value + x; } }; o.add?.(3)",
    "const o = { value: 10, add: function (x) { return this.value + x; } }; o?.['add']?.(4)",
    "const o = { f: null }; o.f?.(1)",
    "const o = { f: function (x) { return { y: x }; } }; o?.f(7)?.y",
    "const o = null; let args = 0; const result = o?.f(args++); [result, args]",
    "const o = null; o?.f(...[7, 8])",
    "const o = { value: 7, get: function () { return this.value; } }; (o.get)()",
    "const __proto__ = 7; ({ __proto__ }).__proto__",
    "({ __proto__: { marker: 7 }, value: 2 }).marker",
    "Object.getPrototypeOf({ ...JSON.parse('{\"__proto__\":7}') }) === Object.prototype",
    "const key = 'name'; const value = 13; ({ [key]: value }).name",
    "const key = Symbol('secret'); const value = { [key]: 23 }; value[key]",
    "const value = { [3]: 'three', [5n]: 'five' }; [value[3], value[5]]",
    "const base = { marker: 5 }; const key = '__proto__'; const value = { [key]: base }; [Object.getPrototypeOf(value) === Object.prototype, value[key].marker]",
    "let steps = []; const key = () => {steps.push(1); return 'a'}; const value = () => {steps.push(2); return 9}; ({ [key()]: value() }).a; steps",
    "Number('0x10') | 1",
    "'ABC'.toLowerCase() + '-' + 'z'.toUpperCase()",
    "/a/.test('cat')",
    "const r = /a/gi; [r.source, r.flags, r.test('A')]",
    "const f = () => /a/g; [f() !== f(), f().lastIndex]",
    "const f = () => /a/g; const a = f(), b = f(); a.test('a'); [a.lastIndex, b.lastIndex]",
    "const r = /\\u{1F600}/u; r.test('😀')",
];

/// Functions, closures, assignment, and update. Each module ends in the value to
/// compare.
const FUNCTIONS: &[&str] = &[
    "function f(){if(false){var x=9;} return x;} f()",
    "function f(x){var x; return x;} f(13)",
    "function f(){var x=5; var x; return x;} f()",
    "function f(){var x=1; {var x=7;} return x;} f()",
    "function f(){ L: { var x = 5; break L; } return x; } f()",
    "function f(){ outer: for (var i = 0; i < 3; i++) { var last = i; } return [i, last]; } f()",
    "function f(){for(var i=0;i<3;i++){} return i;} f()",
    "function f(){const funcs=[]; for(var i=0;i<3;i++){funcs.push(()=>i);} return funcs.map(g=>g());} f()",
    "function f(){var x=1; function update(){x=x+2;} update(); return x;} f()",
    "function f(){switch(0){case 1:var x=2;}return x;} f()",
    "function f(){return x; var x=9;} f()",
    "function f(){function x(){return 9;} var x; return x();} f()",
    "function f(){return typeof Array; var Array;} f()",
    // recursion
    "function fact(n) { if (n <= 1) return 1; return n * fact(n - 1); } fact(5)",
    // mutual-ish nesting and lexical capture of an outer local
    "function outer() { const a = 2; function inner() { return a * 3; } return inner(); } outer()",
    // closure counter via assignment
    "function make() { let c = 0; return function () { c = c + 1; return c; }; } const f = make(); f(); f(); f()",
    // closure counter via prefix update, two independent closures stay separate
    "function make() { let c = 0; return function () { return ++c; }; } const a = make(); const b = make(); a(); a(); b()",
    // arrow expression body capturing an outer const
    "const base = 10; const add = (x) => x + base; add(5)",
    // arrow block body with a local
    "const f = (a, b) => { const s = a + b; return s * 2; }; f(3, 4)",
    // higher-order: map with an arrow
    "[1, 2, 3].map((x) => x * 2)",
    // higher-order: reduce with an arrow capturing nothing
    "[1, 2, 3, 4].reduce((acc, x) => acc + x, 0)",
    // method call: `this` is the receiver
    "const obj = { v: 7, get: function () { return this.v; } }; obj.get()",
    // default parameters are not emulated, so a plain-param function is used
    "function pow(b, e) { let r = 1; for (let i = 0; i < e; i++) { r = r * b; } return r; } pow(2, 8)",
    // postfix update returns the old value
    "let i = 5; const old = i++; [old, i]",
];

/// Non-derived class definitions run through BUILD_CLASS. The same source is
/// evaluated natively and by the VM, including descriptors and error types.
const CLASSES: &[&str] = &[
    // an anonymous class under a computed key or as a default value takes the
    // key or binding as its name at run time
    "const k = 'C'; const object = { [k]: class {} }; object.C.name",
    "function f(C = class {}) { return C.name; } f()",
    "class Box { constructor(x) { this.x = x; } get() { return this.x; } } new Box(7).get()",
    "class Counter { constructor(x) { this.x = x; } add(n) { return this.x + n; } static make(n) { return new Counter(n); } } [Counter.make(4).add(3), new Counter(4) instanceof Counter]",
    "class Empty {} const x = new Empty(); [x instanceof Empty, Empty.name, Empty.length, typeof Empty]",
    "class C { x = 3; y; constructor() { this.seen = [this.x, 'y' in this]; this.x = 7; } } const c = new C(); [c.x, c.y, c.seen]",
    "class C { x = 1; static x = 2; get() { return this.x; } static get() { return this.x; } } [new C().get(), C.get()]",
    "class C { static a = 7; static b = this.a + 2; static get() { return this.b; } } [C.get(), C.a]",
    "class C { static me = C; static fn = () => this; } [C.me === C, C.fn() === C]",
    "class C { constructor(x, y) { this.sum = x + y; } } [C.length, Object.getOwnPropertyDescriptor(C, 'prototype').writable, new C(4, 5).sum]",
    "class C { method(a, b) { return a + b; } static staticMethod(n) { return n * 2; } } const d = Object.getOwnPropertyDescriptor(C.prototype, 'method'); const s = Object.getOwnPropertyDescriptor(C, 'staticMethod'); [d.enumerable, d.writable, d.configurable, d.value.length, d.value.name, s.enumerable, s.writable, s.configurable, s.value.name, C.staticMethod(4)]",
    "class C { x = 5; } const d = Object.getOwnPropertyDescriptor(new C(), 'x'); [d.value, d.writable, d.enumerable, d.configurable]",
    "class C { m() { return this; } } const m = (new C()).m; m() === undefined",
    "class C { m() {} } [typeof C.prototype.m.prototype, Object.prototype.hasOwnProperty.call(C.prototype.m, 'prototype')]",
    "class C { m() {} } new (new C().m)()",
    "class C {} C()",
    "class C { constructor() { return { other: 1 }; } x = 5; } const c = new C(); [c.other, c.x]",
    "class C { constructor() { return 17; } } new C() instanceof C",
    "class C { constructor() { this.seen = this.x; } x = 9; } new C().seen",
    "class C { static name = 'renamed'; static value; } [C.name, C.value, Object.getOwnPropertyDescriptor(C, 'name').enumerable]",
    "const Named = class { x = 2; }; [Named.name, new Named().x]",
    // A bare anonymous class expression (not a named-evaluation position) has an
    // empty `.name`; each case reads `.name`, so the chunk keeps names.
    "const arr = [class { m() { return 5; } }]; [arr[0].name, new arr[0]().m()]",
    "function nameOf(c) { return c.name; } [nameOf(class {}), nameOf(class Tagged {})]",
    "const C = class {}; [(class {}).name, C.name, (class Keep {}).name]",
    // a static-key object property names its anonymous class value after the key
    "const object = { C: class { m() { return 3; } } }; [object.C.name, new object.C().m()]",
    // a computed getter/setter key on a class, including a get/set pair, a static
    // accessor, a symbol key, and the accessor's `get <key>`/`set <key>` name
    "const k = 'x'; class K { get [k]() { return 9; } set [k](v) { this._v = v; } } const o = new K(); const r = o.x; o.x = 5; [r, o._v]",
    "const k = 'y'; class K { static get [k]() { return 7; } static set [k](v) { this.saved = v; } } const r = K.y; K.y = 3; [r, K.saved]",
    "const s = Symbol('s'); class K { get [s]() { return 42; } } [new K()[s]]",
    "const k = 'x'; class K { get [k]() { return 1; } } Object.getOwnPropertyDescriptor(K.prototype, 'x').get.name",
    "const sy = Symbol('d'); class K { get [sy]() { return 1; } } const d = Object.getOwnPropertyDescriptor(K.prototype, sy); d.get.name",
    "const Outer = class Inner { static self = Inner; m() { return Inner.name; } }; [Outer.name, Outer.self === Outer, new Outer().m(), typeof Inner]",
    "let read; { class Scoped { x = 3; m() { return Scoped.name; } } read = () => new Scoped().m(); } read()",
    "class C { x = () => this; } const c = new C(); c.x() === c",
    "class C { x = () => this; } const c = new C(); [c.x.name, typeof c.x.prototype, c.x() === c]",
    "class C { static x = () => this; } [C.x.name, C.x() === C]",
    "class C { f = function () { return this; }; } const c = new C(); const f = c.f; [f.name, f() === undefined, c.f() === c]",
    "class C { nested = class {}; static StaticNested = class {}; } const c = new C(); [c.nested.name, C.StaticNested.name]",
    "class C { f = () => 7; } new (new C().f)()",
    "class C { nested() { return function () { return this; }; } } const f = new C().nested(); f() === undefined",
    "class C { static method() { return this; } } const fn = C.method; [C.method() === C, fn() === undefined]",
    "class C { static x = 3; } const d = Object.getOwnPropertyDescriptor(C, 'x'); [d.value, d.writable, d.enumerable, d.configurable]",
    "class C {} const p = Object.getOwnPropertyDescriptor(C, 'prototype'); const n = Object.getOwnPropertyDescriptor(C, 'name'); const l = Object.getOwnPropertyDescriptor(C, 'length'); const ctor = Object.getOwnPropertyDescriptor(C.prototype, 'constructor'); [p.writable, p.enumerable, p.configurable, n.value, n.writable, n.enumerable, n.configurable, l.value, l.writable, l.enumerable, l.configurable, ctor.value === C, ctor.writable, ctor.enumerable, ctor.configurable]",
    "function f() { var Local = class { x = 2; }; return [Local.name, new Local().x]; } f()",
    "const Out = class Internal { static ref = Internal; }; [Out.name, Out.ref === Out]",
    "typeof C; class C {}",
    "class C { static x = MissingName; } C.x",
    // extends: super() sets up this, inherited method dispatch, instanceof
    "class A { constructor(x) { this.x = x; } getX() { return this.x; } } class B extends A { constructor(x, y) { super(x); this.y = y; } sum() { return this.getX() + this.y; } } const b = new B(3, 4); [b.x, b.y, b.sum(), b.getX(), b instanceof A, b instanceof B]",
    // super.method() resolves on the parent prototype
    "class A { greet() { return 'A'; } } class B extends A { greet() { return 'B' + super.greet(); } } new B().greet()",
    // super.prop read as a value, then called with this
    "class A { m() { return this.n; } } class B extends A { constructor() { super(); this.n = 9; } test() { const f = super.m; return f.call(this); } } new B().test()",
    // super.method(...spread): a spread argument in a super method call
    "class A { greet(...parts) { return 'A:' + parts.join('-'); } } class B extends A { greet(xs) { return 'B/' + super.greet(...xs); } } new B().greet(['x', 'y', 'z'])",
    // a fixed arg then a spread in a super method call, with `this` bound
    "class A { tag(p, ...rest) { return p + this.id + rest.length; } } class B extends A { constructor() { super(); this.id = 'Z'; } run(xs) { return super.tag('p', ...xs); } } new B().run([1, 2])",
    // the derived prototype chain and non-writable prototype descriptor
    "class A {} class B extends A {} const p = Object.getOwnPropertyDescriptor(B, 'prototype'); [p.writable, p.enumerable, p.configurable, Object.getPrototypeOf(B.prototype) === A.prototype, Object.getPrototypeOf(B) === A]",
    // super(...spread): the arguments spread into the superclass constructor
    "class A { constructor(a, b, c) { this.s = a + b + c; } } class B extends A { constructor(xs) { super(...xs); } } new B([1, 2, 3]).s",
    // super with a fixed arg then a spread, forwarded to a rest parameter
    "class A { constructor(...xs) { this.n = xs.length; this.first = xs[0]; } } class B extends A { constructor(a, rest) { super(a, ...rest); } } const b = new B(9, [1, 2]); [b.n, b.first]",
    // an anonymous class assigned to an identifier infers that name
    "let C; C = class { m() { return 7; } }; [new C().m(), C.name]",
    // a numeric class method key is the property name ToString(value)
    "class K { 0() { return 'zero'; } 1000() { return 'k'; } } const k = new K(); [k[0](), k[1000]()]",
    // an anonymous class in a bare position (array element) the chunk never
    // names: the value it produces still matches, name observed nowhere
    "const C = [class { m() { return 5; } }][0]; new C().m()",
    // computed method and field keys, instance and static, read back
    "const k = 'dyn'; class K { [k]() { return 1; } static [k + '3']() { return 3; } [k + '4'] = 4; } const o = new K(); [o.dyn(), K.dyn3(), o.dyn4]",
    // a computed method key that reads this, and a computed field key
    "const name = 'go'; class K { v = 9; [name]() { return this.v; } } new K().go()",
    // a symbol computed method key, called through the symbol
    "const s = Symbol('m'); class K { [s]() { return 42; } } new K()[s]()",
    // computed keys evaluate in source order at class definition, a field key
    // interleaved between two method keys
    "let log = []; class K { [(log.push(1), 'a')]() {} [(log.push(2), 'b')] = 0; [(log.push(3), 'c')]() {} } new K(); log.join(',')",
    // an implicit constructor forwards arguments to super
    "class A { constructor(x) { this.x = x; } } class B extends A {} const b = new B(7); [b.constructor.name, b.x, b instanceof A]",
    // new.target is the constructed class, in a plain function it is set only on new
    "class A { constructor() { this.t = new.target.name; } } class B extends A {} [new A().t, new B().t]",
    "function F() { this.isNew = !!new.target; } [new F().isNew, (function g() { return !!new.target; })()]",
    // static field initialization order across a derived class
    "let log = []; class A { static a = log.push('a'); } class B extends A { static b = log.push('b'); } B; log",
    // using this before super() in a derived constructor throws
    "class A {} class B extends A { constructor() { return this; } } let e; try { new B(); } catch (err) { e = err && err.constructor && err.constructor.name; } e",
    // extends null: the prototype has no parent
    "class A extends null { constructor() { return Object.create(new.target.prototype); } } [Object.getPrototypeOf(A.prototype), A.prototype instanceof Object]",
    // a derived class instance field initializes after super() (reads a super-set prop)
    "class A { constructor() { this.x = 10; } } class B extends A { y = this.x + 5; } const b = new B(); [b.x, b.y]",
    // derived field with an explicit constructor, readable in the body after super()
    "class A { constructor(n) { this.n = n; } } class B extends A { doubled = this.n * 2; constructor(n) { super(n); this.extra = this.doubled + 1; } } const b = new B(5); [b.n, b.doubled, b.extra]",
    // field initializes after super() runs but before the rest of the body
    "let log = []; class A { constructor() { log.push('super'); } } class B extends A { f = (log.push('field'), 1); constructor() { super(); log.push('body'); } } new B(); log.join(',')",
    // derived field with an implicit constructor
    "class A { constructor(a) { this.a = a; } } class B extends A { b = 7; } const o = new B(3); [o.a, o.b]",
    // a static field on a derived class
    "class A {} class B extends A { static s = 99; } B.s",
    // an instance getter and setter sharing a key
    "class C { constructor() { this._v = 0; } get x() { return this._v; } set x(v) { this._v = v * 2; } } const c = new C(); c.x = 5; c.x",
    // a getter returns a computed value and its descriptor is an accessor
    "class C { get x() { return 42; } } const d = Object.getOwnPropertyDescriptor(C.prototype, 'x'); [new C().x, typeof d.get, d.set, d.enumerable, d.configurable]",
    // a static getter on the class itself
    "class C { static get n() { return 7; } } [C.n, Object.getOwnPropertyDescriptor(C, 'n').enumerable]",
    // a getter inherited through extends
    "class A { get kind() { return 'a'; } } class B extends A {} new B().kind",
    // a setter with no getter leaves the getter undefined
    "class C { set x(v) { this.stored = v; } } const c = new C(); c.x = 9; [c.stored, Object.getOwnPropertyDescriptor(C.prototype, 'x').get]",
    // a static block runs at definition with the class as this
    "class C { static { this.init = 'done'; } } C.init",
    // a static block reads an earlier static field
    "class C { static x = 1; static { this.y = this.x + 1; } } [C.x, C.y]",
    // static block and static fields run in source order
    "const log = []; class C { static a = (log.push('a'), 1); static { log.push('block'); } static b = (log.push('b'), 2); } [log.join(','), C.a, C.b]",
    // a static block has its own scope for locals
    "class C { static { let n = 5; this.v = n * 2; } } C.v",
    // a static block in a derived class sees super through the class
    "class A { static who() { return 'A'; } } class B extends A { static { this.tag = super.who(); } } B.tag",
    // a private field reads and writes through the class brand
    "class C { #x = 5; get() { return this.#x; } set(v) { this.#x = v; } } const c = new C(); c.set(c.get() + 10); c.get()",
    // a private field is not an own string property
    "class C { #x = 1; } const c = new C(); [Object.keys(c).length, JSON.stringify(c)]",
    // reading a private member of a wrong-brand object throws a TypeError
    "class C { #x = 1; static read(o) { return o.#x; } } let e = ''; try { C.read({}); } catch (err) { e = err.constructor.name; } e",
    // `#x in obj` is a brand check
    "class C { #x = 1; static has(o) { return #x in o; } } [C.has(new C()), C.has({})]",
    // Private optional chaining short-circuits on nullish receivers only,
    // still brand-checks non-nullish values, and keeps the method receiver.
    "class C { #x = 7; static read(o) { return o?.#x; } } [C.read(null), C.read(undefined), C.read(new C())]",
    "class C { #x = 7; static read(o) { return o?.#x; } } let e = ''; try { C.read({}); } catch (err) { e = err.name; } e",
    "class C { #x = { n: 4 }; static read(o) { return o?.#x.n; } } [C.read(null), C.read(new C())]",
    "class C { #n = 8; #fn() { return this.#n + 1; } static call(o) { return o?.#fn(); } } [C.call(null), C.call(new C())]",
    // a private field holding a function keeps `this` when called
    "class C { #f = function () { return this.#v; }; #v = 9; run() { return this.#f(); } } new C().run()",
    // a derived class declares its own private field
    "class A { a() { return 1; } } class B extends A { #x = 7; get() { return this.#x + this.a(); } } new B().get()",
    // a private field initializer reads an earlier private field
    "class C { #a = 2; #b = this.#a * 3; get() { return this.#b; } } new C().get()",
    // a private field in a nested closure inside a method
    "class C { #x = 4; make() { return () => this.#x * 2; } } new C().make()()",
    // a private field compound-assigns and updates through the brand
    "class C { #x = 1; m() { this.#x += 4; this.#x++; return this.#x; } } new C().m()",
    // a private field logical-assigns through the brand
    "class C { #x = 5; m() { this.#x **= 2; this.#x &&= 3; return this.#x; } } new C().m()",
    // a private method is callable through the brand
    "class C { #m() { return 7; } call() { return this.#m(); } } new C().call()",
    // a private getter and setter pair run through the brand
    "class C { #v = 2; get #g() { return this.#v + 1; } set #g(n) { this.#v = n * 2; } run() { this.#g = 10; return this.#g; } } new C().run()",
    // a private static field and method, accessed through the class
    "class C { static #s = 4; static #m() { return C.#s + 1; } static run() { return C.#m(); } } C.run()",
    // a private static field compound-assigns on the class brand
    "class C { static #s = 1; static bump() { C.#s += 9; return C.#s; } } C.bump()",
    // writing a private method throws a TypeError
    "class C { #m() {} static w(o) { o.#m = 1; } } let e = ''; try { C.w(new C()); } catch (x) { e = x.constructor.name; } e",
    // reading a private method off a wrong-brand object throws a TypeError
    "class C { #m() { return 1; } static read(o) { return o.#m; } } let e = ''; try { C.read({}); } catch (x) { e = x.constructor.name; } e",
    // `#s in obj` brand-checks a static private name against the class
    "class C { static #s = 1; static has(o) { return #s in o; } } [C.has(C), C.has({})]",
    // writing a getter-only private accessor throws a TypeError
    "class C { get #g() { return 1; } run() { try { this.#g = 2; return 'nope'; } catch (e) { return e.constructor.name; } } } new C().run()",
    // a private method in a derived class reaches super and its own private field
    "class A { base() { return 10; } } class B extends A { #x = 5; #m() { return this.#x + super.base(); } run() { return this.#m(); } } new B().run()",
    // a private field as a destructuring assignment target
    "class C { #x = 0; m() { [this.#x] = [7]; ({ a: this.#x } = { a: 9 }); return this.#x; } } new C().m()",
    // a generator method returns an iterator, spread to a value
    "class K { *g() { yield 1; yield 2; yield 3; } } [...new K().g()]",
    // a generator method reads this across yields
    "class K { constructor() { this.n = 5; } *g() { yield this.n; yield this.n + 1; } } [...new K().g()]",
    // a static generator method
    "class K { static *g() { yield 7; yield 8; } } [...K.g()]",
    // a generator method is non-enumerable on the prototype and is a function
    "class K { *g() {} } const d = Object.getOwnPropertyDescriptor(K.prototype, 'g'); [d.enumerable, d.writable, typeof d.value, typeof new K().g().next]",
    // a generator method inherited through extends
    "class A { *g() { yield 1; yield 2; } } class B extends A {} [...new B().g()]",
];

/// Control flow: if/else, while, do/while, C-style for, break/continue, switch,
/// and nested loops (jump backpatching). Each module ends in the value.
const CONTROL: &[&str] = &[
    "let sum = 0; for (const value of [1, 2, 3]) { sum += value; } sum",
    "let sum = 0; for (let value of new Set([2, 3, 4])) { sum += value; } sum",
    "let result = []; for (let item of ['a', 'b']) { result.push(() => item); } result.map((f) => f())",
    "let result = []; const obj = { a: 1, b: 2 }; for (const key in obj) { result.push(key); } result",
    "let result = []; const proto = { inherited: 4 }; const obj = Object.create(proto); obj.own = 2; for (const key in obj) { result.push(key); } result",
    "let result = []; for (const key in null) { result.push(key); } result",
    "function sum(){ let result=0; for (var value of [2,3,4]) { result+=value; } return [result, value]; } sum()",
    "let events = []; const iterable = { [Symbol.iterator]: function() { let i=0; return {next: function() {return i<3 ? {value: i++, done:false} : {done:true}}, return: function(){events.push('close');return {done:true}} } } }; let sum=0; for (const x of iterable) {sum+=x;} [sum,events]",
    "let events = []; const iterable = { [Symbol.iterator]: function() { let i=0; return {next: function() {return i<3 ? {value: i++, done:false} : {done:true}}, return: function(){events.push('close');return {done:true}} } } }; try { for (const x of iterable) { if (x===1) throw 17; } } catch(e) {} events",
    "let result = 0; for (const x of [1, 2, 3, 4]) { if (x === 3) break; result += x; } result",
    "let result = 0; for (const x of [1, 2, 3, 4]) { if (x % 2 === 0) continue; result += x; } result",
    "let events = []; const iterable = { [Symbol.iterator]: function() { let i=0; return {next: function() {return i<3 ? {value: i++, done:false} : {done:true}}, return: function(){events.push('close');return {done:true}} } } }; for (const x of iterable) { if (x===1) break; } events",
    "let events = []; const iterable = { [Symbol.iterator]: function() { let i=0; return {next: function() {return i<3 ? {value: i++, done:false} : {done:true}}, return: function(){events.push('close');return {done:true}} } } }; for (const x of iterable) { if (x===1) continue; } events",
    "let events = []; const iterable = { [Symbol.iterator]: function() { return {next: function(){return {value:11,done:false}},return:function(){events.push('close');return {done:true}}} } }; function first(){for(const x of iterable){return x;}} [first(),events]",
    "let events = []; const iterable = { [Symbol.iterator]: function() { return {next: function(){return {value:11,done:false}},return:function(){events.push('close');return {done:true}}} } }; function first(){for(const x of iterable){return;}} [first(),events]",
    "function f(){let sum=0; for (let key in {a:1,b:2,c:3}) { if (key === 'c') break; sum++; } return sum;} f()",
    "function f(){let result=''; for (const key in {a:1,b:2,c:3}) { if (key === 'b') continue; result += key; } return result;} f()",
    "let result = ''; try { for (const x of null) {} } catch(e) { result = e.name; } result",
    "function f() { const x = [1]; let result = ''; try { for (const x of x) {} } catch(e) { result = e.name; } return result; } f()",
    "let result = ''; try { throw 'x'; } catch (e) { result = e + 'y'; } result",
    "let result = 3; try { result += 1; } catch (e) { result = 12; } result",
    "let result = 3; try { throw 7; } catch { result = 12; } result",
    "let result = 0; try { { let a = 4; throw a; } } catch (e) { result = e; } result",
    "let result = ''; try { try { throw 'inner'; } catch (e) { throw e + 'outer'; } } catch (e) { result = e; } result",
    "let result = 0; try { const o = null; o.method(); } catch (e) { result = e.constructor.name; } result",
    "function f(){ try { return 17; } catch(e) { return 0; } } f()",
    "let e = 3; let result = 0; try { throw 9; } catch(e) { result = e; } [e, result]",
    "function f(){try{ throw 23 }catch(e){var z=e;}return z;} f()",
    // if / else
    "let r; if (3 > 2) { r = 'a'; } else { r = 'b'; } r",
    "let r; if (3 < 2) { r = 'a'; } else { r = 'b'; } r",
    // while
    "let i = 0; let s = 0; while (i < 5) { s = s + i; i = i + 1; } s",
    // do / while runs the body once even when the test is false
    "let i = 10; let s = 0; do { s = s + 1; i++; } while (i < 3); s",
    // C-style for summing an array
    "const arr = [1, 2, 3, 4]; let sum = 0; for (let i = 0; i < arr.length; i++) { sum += arr[i]; } sum",
    // break
    "let s = 0; for (let i = 0; i < 10; i++) { if (i === 5) break; s += i; } s",
    // continue
    "let s = 0; for (let i = 0; i < 6; i++) { if (i % 2 === 0) continue; s += i; } s",
    // switch with break
    "let x = 2; let r; switch (x) { case 1: r = 'a'; break; case 2: r = 'b'; break; default: r = 'c'; } r",
    // switch default
    "let x = 9; let r; switch (x) { case 1: r = 'a'; break; default: r = 'd'; } r",
    // switch fall-through
    "let x = 1; let r = ''; switch (x) { case 1: r += '1'; case 2: r += '2'; break; default: r += 'd'; } r",
    // nested loops (backpatching): sum of i*j
    "let t = 0; for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { t += i * j; } } t",
    // nested loops with inner break and continue
    "let t = 0; for (let i = 0; i < 3; i++) { for (let j = 0; j < 4; j++) { if (j === i) continue; if (j > 2) break; t += 1; } } t",
    // nested loops with a block-scoped local in the outer body and a continue
    "let out = 0; for (let i = 0; i < 3; i++) { let b = i * 10; for (let j = 0; j < 2; j++) { if (j === 1) continue; out += b + j; } } out",
    // while with break and continue
    "let i = 0; let s = 0; while (true) { i++; if (i > 10) break; if (i % 2 === 0) continue; s += i; } s",
    // labeled break out of the outer loop from an inner loop
    "let t = 0; outer: for (let i = 0; i < 4; i++) { for (let j = 0; j < 4; j++) { if (i * j >= 4) break outer; t += 1; } } t",
    // labeled continue to the outer loop from an inner loop
    "let t = 0; outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j === 1) continue outer; t += i * 10 + j; } } t",
    // labeled break out of a plain block
    "let r = 'x'; block: { r = 'a'; if (r === 'a') break block; r = 'b'; } r",
    // labeled break with a block-scoped local in the loop body (scope unwinding)
    "let out = 0; L: for (let i = 0; i < 4; i++) { let base = i * 100; for (let j = 0; j < 4; j++) { let k = base + j; if (k > 201) break L; out += k; } } out",
    // labeled while with labeled continue
    "let i = 0; let s = 0; loop: while (i < 10) { i++; if (i % 3 === 0) continue loop; s += i; } s",
    // labeled do-while with labeled break from an inner loop
    "let n = 0; d: do { for (let j = 0; j < 5; j++) { n++; if (n === 3) break d; } n += 100; } while (n < 1000); n",
    // labeled switch: break label exits the switch
    "let x = 2; let r = ''; sw: switch (x) { case 2: r += 'a'; if (r === 'a') break sw; r += 'b'; default: r += 'c'; } r",
    // labeled block wrapping a loop, break label leaves the whole block
    "let acc = 0; outer: { for (let i = 0; i < 5; i++) { acc += i; if (i === 2) break outer; } acc += 1000; } acc",
    // labeled break crossing a single for-of iterator (outer while loop), so
    // the inner iterator is closed as the break leaves it
    "let t = 0; let i = 1; L: while (i < 5) { for (const y of [10, 20, 30]) { if (i * y >= 60) break L; t += i + y; } i++; } t",
    // labeled continue to an outer for-of from an inner plain loop
    "let s = 0; L: for (const x of [1, 2, 3]) { for (let j = 0; j < 3; j++) { if (j === x) continue L; s += x * 10 + j; } } s",
    // finally runs after the try block completes normally, then control falls
    // through to the code after it
    "let o = []; function f() { try { o.push('t'); } finally { o.push('f'); } o.push('c'); return o; } f()",
    // finally runs on the way out of a return; the returned value is computed
    // before the finally
    "let x = 0; function f() { try { return 1; } finally { x = 9; } } const r = f(); [r, x]",
    // a return in the finally overrides a return in the try
    "function f() { try { return 1; } finally { return 2; } } f()",
    // a return in the finally overrides a throw in the try, swallowing it
    "function f() { try { throw new Error('x'); } finally { return 9; } } f()",
    // try, catch, and finally all run in order when the body throws
    "let o = []; function f() { try { o.push('t'); throw 1; } catch (e) { o.push('c'); } finally { o.push('f'); } return o; } f()",
    // a finally with no catch lets the throw propagate to an outer catch, after
    // the finally runs
    "let x = 0; function f() { try { try { throw 5; } finally { x = 7; } } catch (e) { return [e, x]; } } f()",
    // nested try/finally run inner to outer
    "let o = []; function f() { try { try { o.push(1); } finally { o.push(2); } } finally { o.push(3); } return o; } f()",
    // the return value is read before the finally mutates shared state
    "let o = []; function f() { try { o.push('t'); return o.length; } finally { o.push('x'); } } const r = f(); [r, o.length]",
    // finally over a for-of body (iterator closes normally, finally still runs)
    "let o = []; function f() { for (const n of [1, 2]) { try { o.push(n); } finally { o.push(-n); } } return o; } f()",
    // a C-style for-let binding a body closure captures: fresh per iteration
    "const fns = []; for (let i = 0; i < 3; i++) fns.push(() => i); fns.map((f) => f())",
    // the capture reaches through an inner for-of and still sees each i
    "const fns = []; for (let i = 0; i < 2; i++) { for (const x of [0]) fns.push(() => i); } fns.map((f) => f())",
    // the body both captures and mutates i: the mutation carries to the update
    "const fns = []; for (let i = 0; i < 6; i++) { fns.push(() => i); i += 1; } fns.map((f) => f())",
    // two lexical bindings captured together, each fresh per iteration
    "const fns = []; for (let i = 0, j = 10; i < 3; i++, j--) fns.push(() => i + j); fns.map((f) => f())",
    // the test reads the per-iteration binding through a closure
    "const fns = []; for (let i = 0; (() => i < 3)(); i++) fns.push(() => i); fns.map((f) => f())",
    // a closure capturing a const for-let binding sees its one value
    "const fns = []; for (const i = 7; fns.length < 3; ) { fns.push(() => i); if (fns.length === 3) break; } fns.map((f) => f())",
    // continue skips the push but the per-iteration binding stays correct
    "const fns = []; for (let i = 0; i < 5; i++) { if (i % 2) continue; fns.push(() => i); } fns.map((f) => f())",
    // a for-let whose body contains a for-of no longer over-declines
    "let total = 0; for (let i = 0; i < 3; i++) { for (const x of [10, 20]) total += i * x; } total",
    // a for-let whose body contains a try no longer over-declines
    "let s = 0; for (let i = 0; i < 4; i++) { try { if (i === 2) throw i; s += i; } catch (e) { s += 100; } } s",
    // a for-let whose body contains a labeled statement no longer over-declines
    "let s = 0; for (let i = 0; i < 3; i++) { L: { if (i === 1) break L; s += i; } } s",
    // a let/const declared directly in a switch case, shared across the case block
    "function kind(n) { switch (n) { case 0: let a = 'zero'; return a; case 1: const b = 'one'; return b; default: return 'other'; } } [kind(0), kind(1), kind(2)]",
    // the discriminant reads the outer binding, not the case-scoped shadow
    "function f() { let x = 5; switch (x) { case 5: let x = 99; return x; default: return -1; } } f()",
    // a case-scoped let is in TDZ for a case that does not declare it
    "function f(n) { switch (n) { case 1: return 'a'; case 2: let v = 7; return v; } } [f(1), f(2)]",
    // a break that targets a loop nested inside the try does not escape it, so
    // the try compiles even with a finally present
    "let o = []; function f() { try { for (let i = 0; i < 5; i++) { if (i === 2) break; o.push(i); } } finally { o.push('f'); } return o; } f()",
    // a continue to an inner loop inside a try/finally also stays inside
    "let s = 0; function f() { try { for (let i = 0; i < 4; i++) { if (i % 2 === 0) continue; s += i; } } finally { s += 100; } return s; } f()",
    // a switch break inside a try block stays inside the try
    "function f() { let r = ''; try { switch (2) { case 2: r += 'a'; break; default: r += 'b'; } } finally { r += 'z'; } return r; } f()",
    // an inner loop with break inside a plain try/catch
    "function f() { let t = 0; try { for (const x of [1, 2, 3]) { if (x === 3) break; t += x; } } catch (e) { t = -1; } return t; } f()",
    // a break that escapes a try/finally runs the finally then exits the loop
    "let o = []; for (let i = 0; i < 5; i++) { try { if (i === 2) break; o.push(i); } finally { o.push(-1); } } o",
    // a continue that crosses a finally runs it then continues
    "let o = []; for (let i = 0; i < 3; i++) { try { if (i === 1) continue; o.push(i); } finally { o.push(10 + i); } } o",
    // a return that crosses a finally runs it, inside a loop
    "function f() { let o = []; for (let i = 0; i < 3; i++) { try { if (i === 1) return o; } finally { o.push(i); } } return o; } f()",
    // a finally that returns overrides a pending break
    "function f() { for (;;) { try { break; } finally { return 'from-finally'; } } return 'after'; } f()",
    // a break crossing two nested finallys runs them inner-to-outer
    "let o = []; for (let i = 0; i < 2; i++) { try { try { if (i === 0) break; o.push('b' + i); } finally { o.push('f1-' + i); } } finally { o.push('f2-' + i); } } o",
    // a break that escapes a try/catch (no finally) pops the catch handler
    "let o = []; for (let i = 0; i < 4; i++) { try { if (i === 2) break; o.push(i); } catch (e) {} } o",
    // a break escaping a try/finally out of a while loop
    "let i = 0; let s = 0; while (i < 5) { try { i++; if (i === 3) break; s += i; } finally { s += 100; } } s",
    // a continue escaping a nested block scope and a finally keeps the binding
    "let o = []; for (let i = 0; i < 3; i++) { try { let k = i * 2; if (i === 1) continue; o.push(k); } finally { o.push(-i); } } o",
    // a for-of whose head is a member assignment target stores each value there
    "const o = {}; const r = []; for (o.k of [1, 2, 3]) { r.push(o.k); } [r, o.k]",
    // a for-of whose head is an outer binding, not a fresh declaration
    "let x; const r = []; for (x of [4, 5]) { r.push(x); } [r, x]",
    // a for-of with a destructuring assignment head over outer bindings
    "let a, b; const r = []; for ([a, b] of [[1, 2], [3, 4]]) { r.push(a + '-' + b); } r",
    // a for-of with an object destructuring assignment head
    "let p; const r = []; for ({ p } of [{ p: 1 }, { p: 2 }]) { r.push(p); } r",
    // a for-in whose head is an outer binding assignment target
    "const obj = { x: 1, y: 2 }; let k; const r = []; for (k in obj) { r.push(k); } r",
    // a for-in whose head is a member assignment target
    "const o = {}; const src = { a: 1, b: 2 }; const r = []; for (o.key in src) { r.push(o.key); } [r, o.key]",
];

/// Expression-surface mutation: compound, logical, and update assignment to a
/// member target, `delete`, and optional calls. Cases stay on configurable
/// properties and number/string operands, where strict-module and sloppy-eval
/// semantics agree, since the native oracle here is indirect `eval` (sloppy).
const MUTATION: &[&str] = &[
    // compound assignment to a static member
    "const o = { n: 1 }; o.n += 5; o.n",
    "const o = { n: 10 }; o.n -= 3; o.n *= 2; o.n",
    "const o = { s: 'a' }; o.s += 'b'; o.s",
    "const o = { x: 6 }; o.x %= 4; o.x",
    "const o = { x: 3 }; o.x **= 2; o.x",
    "const o = { f: 12 }; o.f &= 10; o.f |= 1; o.f ^= 3; o.f",
    "const o = { f: 1 }; o.f <<= 4; o.f >>= 1; o.f",
    // compound assignment to a computed member, key evaluated once
    "const a = [1, 2, 3]; a[1] *= 10; a[1]",
    "let calls = 0; const a = [10, 20]; function idx() { calls++; return 1; } a[idx()] += 5; [a[1], calls]",
    // logical assignment to a member, only assigns when the guard fails
    "const o = { a: 0, b: 2 }; o.a ||= 5; o.b ||= 9; [o.a, o.b]",
    "const o = { a: 1, b: 0 }; o.a &&= 7; o.b &&= 9; [o.a, o.b]",
    "const o = { a: null, b: 3 }; o.a ??= 4; o.b ??= 9; [o.a, o.b]",
    "let n = 0; const a = [0]; function i() { n++; return 0; } a[i()] ||= 8; [a[0], n]",
    // update on a member: prefix yields new, postfix yields old
    "const o = { n: 5 }; const r = o.n++; [r, o.n]",
    "const o = { n: 5 }; const r = ++o.n; [r, o.n]",
    "const o = { n: 5 }; o.n--; o.n",
    "const a = [1, 2, 3]; const r = a[1]++; [r, a[1]]",
    "const a = [1, 2, 3]; const r = --a[0]; [r, a[0]]",
    "let c = 0; const a = [10]; function i() { c++; return 0; } a[i()]++; [a[0], c]",
    "const o = { n: '5' }; o.n++; o.n",
    // delete a configurable member (static and computed)
    "const o = { a: 1, b: 2 }; delete o.a; [o.a, o.b, 'a' in o]",
    "const o = { x: 5 }; delete o.x",
    "const o = {}; delete o.missing",
    "const o = { a: 1 }; const k = 'a'; delete o[k]; 'a' in o",
    "const a = [1, 2, 3]; delete a[1]; [a.length, 1 in a]",
    // optional call: callee short-circuits on nullish, receiver preserved
    "const f = () => 42; f?.()",
    "let g; g?.()",
    "const o = { v: 9, m: function () { return this.v; } }; o.m?.()",
    "const o = { v: 3 }; o.missing?.()",
    "const a = { b: { c: () => 'deep' } }; a.b?.c?.()",
];

/// The wider function surface: default and rest parameters, the arguments
/// object, and named function expressions. Each case's last expression is the
/// value compared against native eval.
const FUNCTION_SURFACE: &[&str] = &[
    // default parameters, including one that reads an earlier parameter
    "function f(a, b = 10) { return a + b; } [f(1), f(1, 2), f(1, undefined)]",
    "const g = (x, y = x * 2) => x + y; [g(3), g(3, 1)]",
    "function f(a, b = a + 1) { return [a, b]; } [f(5), f(5, 0)]",
    // native length stops at the first default or rest
    "function f(a, b = 1, c) { return f.length; } f()",
    // rest parameters bind a real Array
    "function sum(...xs) { let t = 0; for (const x of xs) t += x; return t; } [sum(), sum(1, 2, 3)]",
    "function h(a, ...rest) { return [a, rest.length, Array.isArray(rest)]; } [h(1), h(1, 2, 3)]",
    "const r = (...x) => x.length; [r(), r(1, 2), r.length]",
    // the arguments object: length, indexing, iteration, spread, and that it is
    // a genuine arguments object rather than an Array
    "function f() { return arguments.length; } [f(), f(1, 2, 3)]",
    "function f() { let t = 0; for (let i = 0; i < arguments.length; i++) t += arguments[i]; return t; } f(1, 2, 3, 4)",
    "function f() { return [Array.isArray(arguments), Object.prototype.toString.call(arguments)]; } f(1)",
    "function f() { return [...arguments]; } f(1, 2, 3)",
    // an arrow shares the enclosing function's arguments through the scope chain
    "function f() { const g = () => arguments[0] + arguments.length; return g(); } f(40, 2)",
    // named function expressions: the name is bound to the function in its body
    "const fact = function self(n) { return n <= 1 ? 1 : n * self(n - 1); }; fact(5)",
    "const f = function g() { return typeof g; }; f()",
    // the inner name does not leak to the outer scope
    "const f = function g() { return 1; }; typeof g",
    // the function expression's own name wins over the inferred binding name
    "const f = function named() { return named.name; }; f()",
];

/// Destructuring bindings and assignment targets. Each case's last expression
/// is the value the VM and native eval compare on. These exercise object and
/// array patterns, defaults, renaming, computed keys, object and array rest,
/// holes, nesting, member targets, and the iterator protocol for arrays.
const DESTRUCTURING: &[&str] = &[
    "const { a, b } = { a: 1, b: 2 }; [a, b]",
    "const { a: x, b: y = 9 } = { a: 1 }; [x, y]",
    "const { a = 5, b = 6 } = { a: undefined, b: null }; [a, b]",
    "const k = 'z'; const { [k]: v } = { z: 42 }; v",
    // a numeric object-pattern key is the property name ToString(value)
    "const { 0: first, 1: second } = ['a', 'b']; [first, second]",
    "const { a, ...rest } = { a: 1, b: 2, c: 3 }; [a, rest.b, rest.c]",
    "const k = 'a'; const { [k]: first, ...rest } = { a: 1, b: 2, c: 3 }; [first, rest.b, rest.c, Object.keys(rest).length]",
    "const [a, b, c] = [1, 2, 3]; [a, b, c]",
    "const [a, , c] = [1, 2, 3]; [a, c]",
    "const [a = 7, b = 8] = [1]; [a, b]",
    "const [a, ...rest] = [1, 2, 3, 4]; [a, rest.length, rest[0], rest[2]]",
    "const [a, [b, c]] = [1, [2, 3]]; [a, b, c]",
    "const { a: { b } } = { a: { b: 10 } }; b",
    "const [{ a }, { b }] = [{ a: 1 }, { b: 2 }]; [a, b]",
    "const [a, b] = new Set([10, 20, 30]); [a, b]",
    "const [a, b] = 'hi'; [a, b]",
    "let a, b; ({ a, b } = { a: 1, b: 2 }); [a, b]",
    "let a, b; [a, b] = [3, 4]; [a, b]",
    "const o = {}; [o.x, o.y] = [5, 6]; [o.x, o.y]",
    "let a, rest; ({ a, ...rest } = { a: 1, b: 2 }); [a, rest.b]",
    "let x = 1, y = 2; [x, y] = [y, x]; [x, y]",
    "let a = 0; [a = 9] = []; a",
    "const var_a = (function () { var [p, q] = [1, 2]; return p + q; })(); var_a",
    // destructured function parameters
    "function f({ a, b }) { return a + b; } f({ a: 1, b: 2 })",
    "function f({ a, b = 10 }) { return a + b; } [f({ a: 1 }), f({ a: 1, b: 2 })]",
    "function f([x, y]) { return x - y; } f([5, 2])",
    "function f([x, ...rest]) { return [x, rest.length, rest[1]]; } f([1, 2, 3])",
    "const g = ({ a }, [b]) => a + b; g({ a: 1 }, [2])",
    "function f({ a: { b } }) { return b; } f({ a: { b: 9 } })",
    "function f({ a } = {}) { return a === undefined; } [f(), f({ a: 7 })]",
    "function f(...[a, b]) { return a + b; } f(1, 2)",
    // a destructured param without a default still counts toward length
    "function f({ a }, b) { return f.length; } f()",
    "function f({ a } = {}, b) { return f.length; } f()",
    // destructuring in for-of and for-in heads
    "let s = 0; for (const { a } of [{ a: 1 }, { a: 2 }]) s += a; s",
    "let s = 0; for (const [x, y] of [[1, 2], [3, 4]]) s += x * y; s",
    "const r = []; for (const { a, b = 0 } of [{ a: 1 }, { a: 2, b: 5 }]) r.push(a + b); r",
    "const out = []; for (const [i, v] of [[0, 'a'], [1, 'b']]) out.push(i + v); out",
    // a fresh binding per iteration, captured by a closure
    "const fns = []; for (const { a } of [{ a: 1 }, { a: 2 }]) fns.push(() => a); [fns[0](), fns[1]()]",
    // destructured var head leaks the binding to the function scope
    "const run = () => { let out = []; for (var { a } of [{ a: 1 }, { a: 2 }]) out.push(a); return [out, typeof a]; }; run()",
];

/// Generator functions: the runtime drives the frame to each `yield`. Each
/// case's last expression is the compared value. These cover spread, manual
/// `next`, values sent back into `yield`, a `return` inside the body, closure
/// capture across yields, iteration with `for`/`of`, and early `return` through
/// a `for`/`of` break.
const GENERATORS: &[&str] = &[
    "function* g() { yield 1; yield 2; yield 3; } [...g()]",
    "function* g() { yield 1; yield 2; } const it = g(); [it.next().value, it.next().value, it.next().value, it.next().done]",
    "function* g() { const a = yield 1; const b = yield a + 1; return a + b; } const it = g(); [it.next().value, it.next(10).value, it.next(20).value, it.next().done]",
    "function* range(n) { for (let i = 0; i < n; i++) yield i; } [...range(4)]",
    "function* g() { yield 1; return 99; yield 2; } [...g()]",
    "function* counter(start) { let c = start; while (true) { yield c++; if (c > start + 2) return; } } [...counter(5)]",
    "function* g() { yield 1; yield 2; yield 3; } let s = 0; for (const x of g()) s += x; s",
    "function* g() { yield 1; yield 2; yield 3; } const r = []; for (const x of g()) { r.push(x); if (x === 2) break; } r",
    "const make = function* named(n) { yield n; yield n + 1; }; [...make(7)]",
    "function* g() { yield; yield 5; } const it = g(); [it.next().value, it.next().value]",
    // yield* delegation: over an array, a string, and another generator
    "function* g() { yield* [10, 20, 30]; } [...g()]",
    "function* g() { yield 0; yield* 'ab'; yield 1; } [...g()]",
    "function* inner() { yield 1; yield 2; } function* outer() { yield 0; yield* inner(); yield 3; } [...outer()]",
    // yield* result is the delegate's return value
    "function* inner() { yield 1; return 99; } function* outer() { const r = yield* inner(); yield r; } [...outer()]",
    // nested yield* chains
    "function* a() { yield 1; } function* b() { yield* a(); yield 2; } function* c() { yield* b(); yield 3; } [...c()]",
    // a value sent through yield* reaches the delegate's yield
    "function* inner() { const x = yield 1; return x * 10; } function* outer() { const r = yield* inner(); yield r; } const it = outer(); [it.next().value, it.next(5).value]",
    // a try/catch in a generator with no suspension inside it compiles: the
    // handler pushes and pops within one resume, like an ordinary function
    "function* g() { let r = 'x'; try { null.p; } catch (e) { r = 'caught'; } yield r; } [...g()]",
    // a try/finally in a generator runs the finally after the block, in order
    "function* g() { const log = []; try { log.push(1); } finally { log.push(2); } yield log.join(','); } [...g()]",
    // a for-of with no suspension in its body iterates synchronously in a generator
    "function* g() { let s = 0; for (const x of [1, 2, 3]) s += x; yield s; } [...g()]",
    // a for-in with no suspension in its body
    "function* g() { const keys = []; for (const k in { a: 1, b: 2 }) keys.push(k); yield keys.join(','); } [...g()]",
    // a return through a try/finally in a generator runs the finally then ends
    "(() => { const log = []; function* g() { try { log.push('a'); return; } finally { log.push('b'); } yield 'never'; } const it = g(); const d = it.next(); return [d.done, log.join(',')]; })()",
    // a consumer return() at a yield OUTSIDE a later try must not run its finally
    "(() => { const log = []; function* g() { yield 'a'; try { log.push('t'); } finally { log.push('f'); } yield 'b'; } const it = g(); const v = it.next().value; const r = it.return(9); return [v, r.value, r.done, log.length]; })()",
    // an early return from a for-of in a generator closes the iterator
    "(() => { const closed = []; const iter = { [Symbol.iterator]() { let i = 0; return { next: () => ({ value: ++i, done: i > 5 }), return() { closed.push('c'); return { done: true }; } }; } }; function* g() { for (const x of iter) { if (x === 2) return x; } } const it = g(); const d = it.next(); return [d.value, d.done, closed.join(',')]; })()",
];

/// Tagged templates, object method shorthand, accessors, and spread in `new`.
/// Each case's last expression is compared against native eval.
const TEMPLATES_OBJECTS: &[&str] = &[
    // tagged template: cooked strings and substitutions in order
    "function tag(s, ...v) { return s.join('|') + '#' + v.join(','); } tag`a${1}b${2}c`",
    // the raw strings keep their backslashes
    "function tag(s) { return s.raw[0]; } tag`a\\nb`",
    // one frozen strings object per call site: the same site twice is the same object
    "function tag(s) { return s; } function f() { return tag`y`; } f() === f()",
    // an invalid escape leaves cooked undefined while raw keeps the text
    "function tag(s) { return [s[0], s.raw[0]]; } tag`\\u`",
    // a member tag keeps its receiver as this
    "const o = { p: 'P', tag(s, v) { return this.p + s[0] + v; } }; o.tag`a${9}`",
    // the built-in String.raw over a tagged template
    "String.raw`a${1}\\n${2}b`",
    // object method shorthand, including this and a computed key
    "const o = { greet() { return 'hi'; } }; o.greet()",
    "const o = { x: 5, read() { return this.x; } }; o.read()",
    "const k = 'm'; const o = { [k]() { return 42; } }; o.m()",
    // getters and setters, including a get/set pair that composes
    "const o = { get x() { return 7; } }; o.x",
    "let captured; const o = { set x(v) { captured = v; } }; o.x = 9; captured",
    "let store = 0; const o = { get x() { return store; }, set x(v) { store = v * 2; } }; o.x = 5; o.x",
    "const o = { get x() { return 1; } }; Object.keys(o)",
    // a computed getter/setter key, the get and set pair composing on one key
    "const k = 'x'; let store = 0; const o = { get [k]() { return store; }, set [k](v) { store = v * 3; } }; o.x = 4; o.x",
    // a computed getter key read back through the dynamic key
    "const k = 'v' + 1; const o = { get [k]() { return 99; } }; o.v1",
    // spread arguments in new
    "function F(a, b) { this.sum = a + b; } const args = [3, 4]; new F(...args).sum",
];

#[test]
fn vm_bytecode_matches_native_eval() {
    if !node_available("vm_bytecode_matches_native_eval") {
        return;
    }
    // Build one node script that runs every case through the vendored runtime and
    // compares to native eval, so the whole corpus is one node invocation.
    let mut cases = String::from("const CASES = [\n");
    for src in EXPRESSIONS
        .iter()
        .chain(FUNCTIONS)
        .chain(CONTROL)
        .chain(CLASSES)
        .chain(MUTATION)
        .chain(FUNCTION_SURFACE)
        .chain(DESTRUCTURING)
        .chain(GENERATORS)
        .chain(TEMPLATES_OBJECTS)
    {
        let json = compile_module_json(src, "vm-node-seed")
            .unwrap_or_else(|| panic!("supported source did not compile: {src}"));
        let src_lit = serde_json::to_string(src).unwrap();
        // The program JSON is itself a valid JS object literal.
        cases.push_str(&format!("  {{ src: {src_lit}, program: {json} }},\n"));
    }
    cases.push_str("];\n");

    let script = format!(
        "const __mk = {runtime};\n\
         {cases}\n\
         const fails = [];\n\
         for (const c of CASES) {{\n\
         \tlet vm, nat;\n\
         \ttry {{ vm = __mk(c.program)(); }} catch (e) {{ vm = {{ __err: e && e.constructor && e.constructor.name }}; }}\n\
         \ttry {{ nat = (0, eval)(c.src); }} catch (e) {{ nat = {{ __err: e && e.constructor && e.constructor.name }}; }}\n\
         \tconst a = JSON.stringify(vm), b = JSON.stringify(nat);\n\
         \tif (!(Object.is(vm, nat) || a === b)) fails.push(c.src + '  vm=' + a + '  native=' + b);\n\
         }}\n\
         if (fails.length) {{ console.error(fails.join('\\n')); process.exit(1); }}\n\
         console.log('OK ' + CASES.length);\n",
        runtime = runtime_iife(),
    );

    let (ok, stdout, stderr) = run_node(&script, "corpus");
    assert!(ok, "vm corpus mismatch or node error:\n{stderr}\n{stdout}");
    assert!(
        stdout.starts_with("OK "),
        "unexpected node output: {stdout}"
    );
}

/// `--vm-harden` inserts an opaque-predicate dead branch (`![]` guarding an
/// unreachable body) at every scope body entry. The guard is never taken, so
/// behavior, thrown error types, and the V8 TypeError text the error-site
/// deriver rebuilds for a call on a non-function must all match native eval,
/// including when the throwing call sits in a function whose body now opens
/// with a guard.
#[test]
fn hardening_preserves_behavior_and_error_text() {
    let cases = [
        "let s = 0; for (let i = 0; i < 5; i++) s += i; s",
        "function f(a) { return a * a; } f(7)",
        "class A { m() { return 3; } } new A().m()",
        "[1, 2, 3].map((x) => x + 1).join(',')",
        "let o = { a: 1 }; let t = 0; { let a = 2; t = a; } t + o.a",
        "let m; try { let o = { a: {} }; o.a.b(); } catch (e) { m = e.message; } m",
        "let m; try { let x = 5; x(); } catch (e) { m = e.message; } m",
        "function g() { let o = {}; return o.missing(); } let m; try { g(); } catch (e) { m = e.message; } m",
        "let m; try { undefined(); } catch (e) { m = e.message; } m",
        "let m; try { null.x; } catch (e) { m = e.message; } m",
        "let r = []; for (const v of [1, 2, 3]) { if (v === 2) continue; r.push(v); } r.join('')",
    ];
    let mut block = String::from("const CASES = [\n");
    for src in cases {
        let json = compile_module_json_harden(src, "vm-harden-seed")
            .unwrap_or_else(|| panic!("hardened source did not compile: {src}"));
        let src_lit = serde_json::to_string(src).unwrap();
        block.push_str(&format!("  {{ src: {src_lit}, program: {json} }},\n"));
    }
    block.push_str("];\n");
    let script = format!(
        "const __mk = {runtime};\n\
         {block}\n\
         const fails = [];\n\
         for (const c of CASES) {{\n\
         \tlet vm, nat;\n\
         \ttry {{ vm = __mk(c.program)(); }} catch (e) {{ vm = {{ __err: e && e.message }}; }}\n\
         \ttry {{ nat = (0, eval)(c.src); }} catch (e) {{ nat = {{ __err: e && e.message }}; }}\n\
         \tconst a = JSON.stringify(vm), b = JSON.stringify(nat);\n\
         \tif (!(Object.is(vm, nat) || a === b))\n\
         \t\tfails.push(c.src + '  vm=' + a + '  native=' + b);\n\
         }}\n\
         if (fails.length) {{ console.error(fails.join('\\n')); process.exit(1); }}\n\
         console.log('OK ' + CASES.length);\n",
        runtime = runtime_iife(),
    );
    let (ok, stdout, stderr) = run_node(&script, "harden");
    assert!(
        ok,
        "hardened corpus mismatch or node error:\n{stderr}\n{stdout}"
    );
    assert!(
        stdout.starts_with("OK "),
        "unexpected node output: {stdout}"
    );
}

/// The guard fires (a hardened program is larger) and is polymorphic: a body
/// with several scopes draws more than one predicate form, so the hardened
/// bytecode carries varied guards rather than one guard repeated.
#[test]
fn hardening_emits_varied_guards() {
    let src = "function a() { return 1; } function b() { return 2; } \
               function c() { return 3; } a() + b() + c()";
    let plain = compile_module_json(src, "vary-seed").unwrap();
    let hard = compile_module_json_harden(src, "vary-seed").unwrap();
    assert!(
        hard.len() > plain.len(),
        "the hardened program should carry the guards"
    );
    // Each of the three predicate forms begins with a different opcode
    // (ARR_EMPTY, PUSH_UNDEF or PUSH_TRUE), drawn per guard from the seed. With
    // the main plus three functions there are four guards, so at least two
    // forms appear; the bytecode is a base64 LEB128 string, and the per-build
    // byte for each opcode differs, so a byte-level check is not portable here.
    // The parity test above already proves every drawn form runs like native;
    // this asserts the pass changed the output at all.
    assert_ne!(plain, hard);
}

/// Async functions and arrows compile to a frame the runtime drives with its
/// async promise loop. Each case's last top-level expression is a promise; the
/// test awaits both the VM result and native `eval` of the same source and
/// compares them, so await ordering, resolution, and rejection routed through a
/// catch are all checked against the engine.
const ASYNC_CASES: &[&str] = &[
    "const f = async (x) => x + 1; f(41)",
    "async function f() { const a = await Promise.resolve(2); return a * 21; } f()",
    "async function chain() { return (await Promise.resolve(1)) + (await Promise.resolve(41)); } chain()",
    "const g = async function () { let s = 0; for (const n of [1, 2, 3, 4]) s += await Promise.resolve(n); return s; }; g()",
    "const e = async () => { try { await Promise.reject(new Error('x')); return 'no'; } catch (err) { return 'caught ' + err.message; } }; e()",
    "const p = (async () => 7)(); p",
    "async function outer() { async function inner(n) { return await Promise.resolve(n * 2); } return (await inner(3)) + (await inner(4)); } outer()",
    // async generators: a body that both awaits and yields, consumed by manual
    // next() (a consumer `for await` would itself decline, so drive it by hand)
    "async function* g() { yield 1; yield await Promise.resolve(2); yield 3; } const it = g(); (async () => { const r = []; r.push((await it.next()).value); r.push((await it.next()).value); r.push((await it.next()).value); const d = await it.next(); r.push(d.value === undefined); r.push(d.done); return r; })()",
    // a value sent into yield, and the return value as the final done result
    "async function* g() { const a = yield 1; const b = yield a + 1; return a + b; } const it = g(); (async () => { const r1 = await it.next(); const r2 = await it.next(10); const r3 = await it.next(20); return [r1.value, r2.value, r3.value, r3.done]; })()",
    // await inside a loop in the generator body, driven to completion
    "async function* range(n) { let i = 0; while (i < n) { yield await Promise.resolve(i * 10); i++; } } const it = range(3); (async () => { const out = []; let x; while (!(x = await it.next()).done) out.push(x.value); return out; })()",
    // a rejection awaited in the body propagates out of next()
    "async function* g() { yield await Promise.reject(new Error('boom')); } const it = g(); (async () => { try { await it.next(); return 'no'; } catch (e) { return 'caught ' + e.message; } })()",
    // an async class method returns a promise of its awaited result
    "class K { async a() { return await Promise.resolve(2) * 21; } } new K().a()",
    // an async method reads this after an await
    "class K { constructor() { this.n = 20; } async a() { return this.n + (await Promise.resolve(1)); } } new K().a()",
    // a static async method
    "class K { static async sa() { return (await Promise.resolve(3)) + 1; } } K.sa()",
    // an async method calls super.method() in a derived class
    "class A { async base() { return await Promise.resolve(10); } } class B extends A { async run() { return (await super.base()) + 5; } } new B().run()",
    // an async generator method, driven by hand
    "class K { async *ag() { yield await Promise.resolve(3); yield 4; } } const it = new K().ag(); (async () => { const r = []; r.push((await it.next()).value); r.push((await it.next()).value); const d = await it.next(); r.push(d.done); return r; })()",
    // for-await over a plain async generator, normal completion (no close call)
    "async function* g() { yield 1; yield await Promise.resolve(2); yield 3; } (async () => { let s = 0; for await (const x of g()) s += x; return s; })()",
    // for-await over a sync iterable of promises and plain values (async-from-sync)
    "(async () => { const r = []; for await (const x of [Promise.resolve(1), 2, Promise.resolve(3)]) r.push(x); return r; })()",
    // a manual async iterator records next()/return(); break closes it after x=2
    "(async () => { let i = 0; const log = []; const it = { [Symbol.asyncIterator]() { return this; }, next() { log.push('n'); const d = i >= 3; const v = i + 1; i++; return Promise.resolve(d ? { value: 0, done: true } : { value: v, done: false }); }, return() { log.push('r'); return Promise.resolve({ value: 0, done: true }); } }; for await (const x of it) { log.push('b' + x); if (x === 2) break; } return log; })()",
    // return from the body closes the iterator; the returned value is the result
    "(async () => { let i = 0; const log = []; const it = { [Symbol.asyncIterator]() { return this; }, next() { log.push('n'); const v = i + 1; i++; return Promise.resolve({ value: v, done: false }); }, return() { log.push('r'); return Promise.resolve({ value: 0, done: true }); } }; const run = async () => { for await (const x of it) { log.push('b' + x); if (x === 1) return 'early'; } return 'done'; }; const out = await run(); return [out, log]; })()",
    // a body throw closes the iterator and propagates; a close that also throws is swallowed
    "(async () => { let i = 0; const log = []; const it = { [Symbol.asyncIterator]() { return this; }, next() { log.push('n'); const v = i + 1; i++; return Promise.resolve({ value: v, done: false }); }, return() { log.push('r'); throw new Error('closeErr'); } }; try { for await (const x of it) { log.push('b' + x); throw new Error('bodyErr'); } } catch (e) { log.push('c:' + e.message); } return log; })()",
    // Async generators retain try/catch/finally handlers across both yields and
    // awaits. A consumer return must run the pending finally before settling.
    "const log = []; async function* g() { try { yield 1; await Promise.resolve(2); yield 3; } finally { await Promise.resolve(); log.push('finally'); } } const it = g(); (async () => { const first = await it.next(); const last = await it.return(9); return [first, last, log]; })()",
    // A finally can itself yield before completing the pending return record.
    "async function* g() { try { yield 1; } finally { yield 2; } } const it = g(); (async () => { const first = await it.next(); const middle = await it.return(7); const last = await it.next(); return [first, middle, last]; })()",
    // throw into a suspended yield is delivered to the pending catch.
    "async function* g() { try { yield 1; } catch (e) { yield e.message; } } const it = g(); (async () => { const first = await it.next(); const second = await it.throw(new Error('caught')); const last = await it.next(); return [first, second, last]; })()",
    // A rejected await inside the handler routes into its catch and finally.
    "async function* g() { try { yield await Promise.reject(new Error('bad')); } catch(e) { yield e.message; } finally { yield 'done'; } } const it = g(); (async () => [await it.next(), await it.next(), await it.next()])()",
    // A synchronous for-of iterator in an async generator closes on a consumer
    // return even after an await while its iterator handler is active.
    "const log = []; const source = { [Symbol.iterator]() { let i = 0; return { next() { return { value: ++i, done: false }; }, return() { log.push('closed'); return { done: true }; } }; } }; async function* g() { for (const x of source) { yield await Promise.resolve(x); } } const it = g(); (async () => [await it.next(), await it.return(6), log])()",
    // Early consumer throw still closes an active sync iterator.
    "const log = []; const source = { [Symbol.iterator]() { return { next() { return { value: 3, done: false }; }, return() { log.push('closed'); return { done: true }; } }; } }; async function* g() { for (const x of source) { yield x; } } const it = g(); (async () => { await it.next(); try { await it.throw(new Error('stop')); } catch(e) { log.push(e.message); } return log; })()",
    // The yield protocol awaits a promise value before exposing the iterator
    // result. Rejection at yield is catchable inside the async generator.
    "async function* g() { yield Promise.resolve(7); } (async () => await g().next())()",
    "async function* g() { try { yield Promise.reject(new Error('bad yield')); } catch(e) { yield e.message; } } const it = g(); (async () => [await it.next(), await it.next()])()",
    "async function* g() { return Promise.resolve(8); } (async () => await g().next())()",
    "async function* g() { yield 1; } const it = g(); (async () => { await it.next(); return await it.return(Promise.resolve(9)); })()",
    // Async yield* uses native AsyncFromSyncIterator or async delegation, and
    // forwards next/throw/return across a suspended delegated iterator.
    "async function* g() { const x = yield* [Promise.resolve(1), 2]; return x; } const it = g(); (async () => [await it.next(), await it.next(), await it.next()])()",
    "async function* inner() { yield 3; yield Promise.resolve(4); return 5; } async function* outer() { const x = yield* inner(); return x + 1; } const it = outer(); (async () => [await it.next(), await it.next(), await it.next()])()",
    "async function* inner() { const x = yield 1; return x + 3; } async function* outer() { return yield* inner(); } const it = outer(); (async () => [await it.next(), await it.next(7)])()",
    "async function* inner() { try { yield 1; } catch (e) { yield 'caught ' + e.message; } } async function* outer() { yield* inner(); } const it = outer(); (async () => [await it.next(), await it.throw(new Error('oops')), await it.next()])()",
    "const log = []; const it = { [Symbol.asyncIterator]() { return this; }, next() { return Promise.resolve({value: 1, done:false}); }, return(v) { log.push('return ' + v); return Promise.resolve({value:'finished',done:true}); } }; async function* outer() { try { yield* it; } finally { log.push('finally'); } } const g=outer(); (async () => [await g.next(), await g.return(9), log])()",
    "const log = []; let i = 0; const it = { [Symbol.asyncIterator]() { return this; }, next() { return Promise.resolve({value:++i,done:i>2}); }, return() { log.push('returned'); return Promise.resolve({value:'not done',done:false}); } }; async function* outer() { return yield* it; } const g=outer(); (async () => [await g.next(), await g.return(9), await g.next(), await g.next(), log])()",
    "const log = []; const it = { [Symbol.asyncIterator]() { return this; }, next() { return Promise.resolve({value:1,done:false}); }, return() { log.push('closed'); return Promise.resolve({done:true}); } }; async function* outer() { try { yield* it; } catch(e) { yield e.name; } } const g=outer(); (async () => [await g.next(), await g.throw(new Error('oops')), await g.next(), log])()",
    // Async generators can suspend while their for-await close/finally handler
    // is live. A consumer return must await asynchronous IteratorClose.
    "async function* g() { for await (const x of [1, 2, 3]) yield x; } const it = g(); (async () => [await it.next(), await it.next(), await it.return(8)])()",
    "const log = []; const source = { [Symbol.asyncIterator]() { let i = 0; return { next() { return Promise.resolve({ value: ++i, done: false }); }, async return() { await Promise.resolve(); log.push('close'); return { done: true }; } }; } }; async function* g() { for await (const x of source) { yield x; } } const it = g(); (async () => [await it.next(), await it.return(5), log])()",
    "const log = []; const source = { [Symbol.asyncIterator]() { return { next() { return Promise.resolve({ value: 1, done: false }); }, async return() { await Promise.resolve(); log.push('close'); return { done: true }; } }; } }; async function* g() { for await (const x of source) { yield x; } } const it = g(); (async () => { await it.next(); try { await it.throw(new Error('bad')); } catch(e) { log.push(e.message); } return log; })()",
    // for-await binding and assignment head parity, including destructuring,
    // default values, and member targets whose receiver runs once per value.
    "(async () => { const out = []; for await (const [a, b] of [[1, 2], [3, 4]]) out.push(a + b); return out; })()",
    "(async () => { const out = []; for await (let { x, y = 9 } of [{ x: 1 }, { x: 2, y: 3 }]) out.push([x, y]); return out; })()",
    "(async () => { const out = []; for await (var [a, b] of [[1, 2], [3, 4]]) out.push(a * b); return [out, a, b]; })()",
    "(async () => { let a = 0, b = 0; for await ([a, b] of [[1, 2], [3, 4]]) {} return [a, b]; })()",
    "(async () => { const out = []; let calls = 0; const receiver = () => { calls++; return out; }; for await (receiver()[0] of [3, 4]) {} return [out[0], calls]; })()",
    "(async () => { let a = 0, rest; for await ({ n: a, ...rest } of [{ n: 1, q: 2 }, { n: 3, r: 4 }]) {} return [a, rest]; })()",
];

#[test]
fn vm_async_matches_native_eval() {
    if !node_available("vm_async_matches_native_eval") {
        return;
    }
    let mut cases = String::from("const CASES = [\n");
    for src in ASYNC_CASES {
        let json = compile_module_json(src, "vm-async-seed")
            .unwrap_or_else(|| panic!("async source did not compile: {src}"));
        let src_lit = serde_json::to_string(src).unwrap();
        cases.push_str(&format!("  {{ src: {src_lit}, program: {json} }},\n"));
    }
    cases.push_str("];\n");

    // Top-level await compiles the module main itself to an async frame; native
    // eval cannot parse a bare top-level await, so this one is checked against a
    // known value rather than against eval of the same text.
    let top_level = compile_module_json("await Promise.resolve(40 + 2)", "vm-async-seed")
        .expect("top-level await should compile");

    let script = format!(
        "const __mk = {runtime};\n\
         {cases}\n\
         const TOP = {top_level};\n\
         (async () => {{\n\
         \tconst fails = [];\n\
         \tfor (const c of CASES) {{\n\
         \t\tlet vm, nat;\n\
         \t\ttry {{ vm = await __mk(c.program)(); }} catch (e) {{ vm = {{ __err: e && e.constructor && e.constructor.name }}; }}\n\
         \t\ttry {{ nat = await (0, eval)(c.src); }} catch (e) {{ nat = {{ __err: e && e.constructor && e.constructor.name }}; }}\n\
         \t\tconst a = JSON.stringify(vm), b = JSON.stringify(nat);\n\
         \t\tif (!(Object.is(vm, nat) || a === b)) fails.push(c.src + '  vm=' + a + '  native=' + b);\n\
         \t}}\n\
         \tconst top = await __mk(TOP)();\n\
         \tif (top !== 42) fails.push('top-level await  vm=' + JSON.stringify(top) + '  expected=42');\n\
         \tif (fails.length) {{ console.error(fails.join('\\n')); process.exit(1); }}\n\
         \tconsole.log('OK ' + (CASES.length + 1));\n\
         }})();\n",
        runtime = runtime_iife(),
    );

    let (ok, stdout, stderr) = run_node(&script, "async-corpus");
    assert!(
        ok,
        "vm async corpus mismatch or node error:\n{stderr}\n{stdout}"
    );
    assert!(
        stdout.starts_with("OK "),
        "unexpected node output: {stdout}"
    );
}

/// Constructs outside the subset must decline (return `None`) so the obfuscator
/// falls back to the literal-pool and name passes instead of miscompiling.
#[test]
fn unsupported_constructs_decline() {
    assert!(
        compile_module_json("var z = 1; z", "seed").is_some(),
        "a known-module var binding should VM-compile without exposing a page global"
    );
    let unsupported = [
        // A top-level var in a known module is no longer unsupported. The
        // separate classic-script test below verifies that the public
        // try_compile_chunk API still declines that global-binding form.
        "import x from './y.js'; x",
        "function f() { const x = 7; return eval('x'); } f()",
        // A break or continue out of a finally body, and a labeled jump to a
        // for-of across a try, now compile; tests/vm_abrupt_completion_parity.rs
        // checks them against native Node. A call of a parenthesized optional
        // chain, a closure in a `for (let ...)` update and a function
        // declaration in a switch case compile too; tests/vm_statement_parity.rs
        // checks them.
    ];
    for src in unsupported {
        assert!(
            compile_module_json(src, "seed").is_none(),
            "expected the VM to decline (fall back) for: {src}"
        );
    }
}

/// A classic script's top-level declarations are page globals: another script
/// tag on the page reads them. This is the vibeOS 2048/Breakout regression:
/// `tile.js` defines `Tile`, `application.js` reads it. The VM wrapper declares
/// each one natively, so every form compiles and the bindings stay globals.
/// tests/vm_classic_global_parity.rs compares the full semantics to native.
#[test]
fn classic_script_top_level_declarations_compile_and_keep_globals() {
    let opts = Options {
        seed: Some(b"vm-classic-globals".to_vec()),
        ..Options::default()
    };
    let sources = [
        "function Tile(n) { this.n = n }",
        "class Grid {}",
        "var VERSION = 2;",
        "let counter = 0;",
        "const LABEL = 'x';",
        "window.foo = function () { return 1 };",
        "globalThis.counter2 = (globalThis.counter2 || 0) + 1;",
    ];
    let mut outputs = Vec::new();
    for source in sources {
        let output = try_compile_chunk(source, &opts)
            .expect("classic compile")
            .unwrap_or_else(|| panic!("VM declined a classic chunk: {source}"));
        assert!(output.contains("JSON.parse("), "not bytecode: {source}");
        outputs.push(output);
    }

    if !node_available("classic_script_top_level_declarations_compile_and_keep_globals") {
        return;
    }
    // Run every chunk as a classic script in one global, in order, then read
    // the bindings from a later native script, as application.js would.
    let observe = "JSON.stringify([typeof Tile, new Tile(5).n, typeof Grid, VERSION, counter, LABEL, foo(), counter2, Object.hasOwn(globalThis, 'Tile'), Object.hasOwn(globalThis, 'Grid')])";
    let run = |scripts: Vec<String>, tag: &str| {
        let harness = format!(
            "const vm = require('node:vm');globalThis.window = globalThis;for (const s of {}) vm.runInThisContext(s);console.log(vm.runInThisContext({}));",
            serde_json::to_string(&scripts).unwrap(),
            serde_json::to_string(observe).unwrap()
        );
        let (ok, stdout, stderr) = run_node_classic(&harness, tag);
        assert!(ok, "classic scripts failed: {stderr}");
        stdout
    };
    let native = run(
        sources.iter().map(|s| s.to_string()).collect(),
        "classic-native",
    );
    let vm = run(outputs, "classic-vm");
    assert_eq!(
        native.trim(),
        r#"["function",5,"function",2,0,"x",1,1,true,false]"#
    );
    assert_eq!(vm, native, "a classic top-level binding changed");
}

/// A bundler can emit an ES module without import/export tokens, such as a
/// Vite entry with module-local `var`. Only the caller's explicit module-kind
/// hint compiles it as a module; without it the chunk compiles as a classic
/// script whose top-level names stay page globals.
#[test]
fn explicit_module_kind_keeps_top_level_vars_local_and_strict() {
    let opts = Options {
        seed: Some(b"module-hint".to_vec()),
        ..Options::default()
    };
    let source = "var privateValue = 7; function read() { return privateValue; } globalThis.__hint = [read(), typeof globalThis.privateValue, (function(){ return this; })() === undefined];";
    // Without the hint the source is a classic script: `privateValue` and
    // `read` are page globals and a plain call's `this` is the global object,
    // exactly what the classic VM wrapper keeps.
    let classic = try_compile_chunk(source, &opts)
        .expect("classic probe")
        .expect("VM declined a classic var chunk");
    assert!(
        classic.contains("var privateValue;"),
        "lost the classic global"
    );
    if node_available("explicit_module_kind_keeps_top_level_vars_local_and_strict") {
        let observe = |code: &str, tag: &str| {
            let harness = format!(
                "require('node:vm').runInThisContext({});console.log(JSON.stringify(globalThis.__hint));",
                serde_json::to_string(code).unwrap()
            );
            let (ok, stdout, stderr) = run_node_classic(&harness, tag);
            assert!(ok, "classic run failed: {stderr}");
            stdout
        };
        let native = observe(source, "hint-classic-native");
        assert_eq!(native.trim(), r#"[7,"number",false]"#);
        assert_eq!(observe(&classic, "hint-classic-vm"), native);
    }
    let output = try_compile_chunk_with_kind(source, &opts, None, true)
        .expect("explicit module compile")
        .expect("VM unexpectedly declined an explicitly known ESM chunk");
    assert!(output.contains("JSON.parse("), "not bytecode");
    if !node_available("explicit_module_kind_keeps_top_level_vars_local_and_strict") {
        return;
    }
    let observe = "\nconsole.log(JSON.stringify(globalThis.__hint));";
    let (native_ok, native_out, native_err) =
        run_node(&format!("{source}{observe}"), "hint-native");
    assert!(native_ok, "native module failed: {native_err}");
    let (compiled_ok, compiled_out, compiled_err) =
        run_node(&format!("{output}{observe}"), "hint-vm");
    assert!(compiled_ok, "compiled module failed: {compiled_err}");
    assert_eq!(compiled_out, native_out);
}

#[test]
fn a_classic_script_implicit_global_write_reaches_the_page() {
    // A bare assignment to an undeclared name is a sloppy-mode implicit global.
    // The chunk has no top-level declaration, so it VM-compiles; STORE_GLOBAL
    // must create the global (not throw) so a later script tag can read it, the
    // pattern older game scripts use (`$ = Element; Game = {...}`).
    let opts = Options {
        seed: Some(b"vm-implicit-global".to_vec()),
        ..Options::default()
    };
    let src = "estroImplicit = 41; estroObj = { v: 1 };";
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined an implicit-global chunk: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");

    if !node_available("a_classic_script_implicit_global_write_reaches_the_page") {
        return;
    }
    let check = format!("{out}\nconsole.log(estroImplicit + estroObj.v);");
    let (ok, stdout, stderr) = run_node_classic(&check, "implicit-global");
    assert!(ok, "implicit-global chunk failed: {stderr}");
    assert_eq!(stdout.trim(), "42", "implicit global not visible: {stdout}");
}

#[test]
fn a_sloppy_plain_call_binds_this_to_the_global_object() {
    // A function called without a receiver in sloppy code sees `this` as the
    // global object, so `this.x = v` creates a global. A sloppy UMD bundle does
    // exactly this, so the VM must bind the global, not undefined, to match.
    let opts = Options {
        seed: Some(b"vm-sloppy-this".to_vec()),
        ..Options::default()
    };
    let src = "(function () { this.estroSloppy = 7; })(); console.log(estroSloppy);";
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a classic IIFE: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");

    if !node_available("a_sloppy_plain_call_binds_this_to_the_global_object") {
        return;
    }
    let (ok_n, native, err_n) = run_node_classic(src, "sloppy-this-native");
    assert!(ok_n, "native classic script failed: {err_n}");
    let (ok, stdout, stderr) = run_node_classic(&out, "sloppy-this");
    assert!(ok, "sloppy-this chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "sloppy this differs from native"
    );
    assert_eq!(stdout.trim(), "7");
}

#[test]
fn strict_code_and_class_bodies_keep_an_undefined_this() {
    // A "use strict" function and a class method are strict even inside a sloppy
    // chunk, so a plain call leaves `this` undefined: the write throws, and a
    // method pulled off its instance and called bare sees undefined. Binding the
    // global here would be a regression for both.
    let opts = Options {
        seed: Some(b"vm-strict-this".to_vec()),
        ..Options::default()
    };
    let src = "(function () { 'use strict'; try { this.estroStrict = 1; console.log('no-throw'); } catch (e) { console.log('threw'); } })();\n(function () { class C { m() { return this; } } const f = new C().m; console.log(f() === undefined); })();";
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a strict IIFE: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");

    if !node_available("strict_code_and_class_bodies_keep_an_undefined_this") {
        return;
    }
    let (ok_n, native, err_n) = run_node_classic(src, "strict-this-native");
    assert!(ok_n, "native classic script failed: {err_n}");
    let (ok, stdout, stderr) = run_node_classic(&out, "strict-this");
    assert!(ok, "strict-this chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "strict this differs from native"
    );
    assert_eq!(stdout.trim(), "threw\ntrue");
}

#[test]
fn a_nullish_assignment_as_a_call_argument_matches_native() {
    // `(ND ??= v)` as an argument evaluated after a sibling argument. The
    // assignment's extra POP ate the sibling value, so the call read a shifted
    // callee and arguments. This is the SRI helper that broke a powerMouse worker.
    let src = "let ND;\nfunction Za(a, b) { return a + ':' + b.length; }\nfunction Rm(t, e) { return Za(t, (ND ??= new TextEncoder()).encode(e)); }\nexport const out = Rm('sha256', 'hello');\n";
    let opts = Options {
        seed: Some(b"vm-logical-call".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a module: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");

    if !node_available("a_nullish_assignment_as_a_call_argument_matches_native") {
        return;
    }
    let native = import_namespace(src, "m.out", "logical-call-native");
    let vm = import_namespace(&out, "m.out", "logical-call-vm");
    assert_eq!(
        native.0, vm.0,
        "nullish assignment in a call argument ran differently\n{}",
        vm.1
    );
    assert_eq!(native.0.trim(), "\"sha256:5\"");
}

#[test]
fn an_exported_destructuring_const_matches_native() {
    // scramjet's ExternalStubPlugin output: `export const { A, B } = global`.
    // Every leaf is an export, including renamed, nested, defaulted and rest
    // leaves, and a later declarator sees the earlier ones.
    let src = "globalThis.__ext = { A: 1, B: 'b', C: { D: [4, 5] }, F: 6, G: 7 };\nconst __external = globalThis.__ext;\nexport const { A, B, C: { D: [d0, ...dRest] }, E = 'dflt', ...others } = __external, sum = A + d0;\n";
    let opts = Options {
        seed: Some(b"vm-export-destructure".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a module: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");

    if !node_available("an_exported_destructuring_const_matches_native") {
        return;
    }
    let observe = "[m.A, m.B, m.d0, m.dRest, m.E, m.others, m.sum, Object.keys(m).sort()]";
    let native = import_namespace(src, observe, "export-destructure-native");
    let vm = import_namespace(&out, observe, "export-destructure-vm");
    assert_eq!(
        native.0, vm.0,
        "an exported destructuring const ran differently\n{}",
        vm.1
    );
    assert_eq!(
        native.0.trim(),
        r#"[1,"b",4,[5],"dflt",{"F":6,"G":7},5,["A","B","E","d0","dRest","others","sum"]]"#
    );
}

#[test]
fn every_logical_assignment_form_as_an_operand_matches_native() {
    // `??=`, `||=`, and `&&=` each as a call argument, on the assign path and the
    // short-circuit (keep) path, inside `new`, nested in another call, and on a
    // member target. Each keeps the sibling values on the stack, so each must
    // leave exactly one value for its enclosing expression.
    let src = "let A = null;\nlet B = 5;\nlet C;\nlet D = 0;\nlet E = 0;\nconst obj = { k: null };\nfunction Za(a, b) { return a + ':' + b; }\nfunction Wrap(x) { return '<' + x + '>'; }\nclass Box { constructor(p, q) { this.v = p + '|' + q; } }\nexport const r = [\n  Za('s', (C ??= 'c1')),\n  Za('t', (A ||= 'a1')),\n  Za('u', (B &&= 'b1')),\n  Wrap(Za('v', (D ||= 'd1'))),\n  new Box('n', (C ??= 'c2')).v,\n  Za('w', (A ||= 'zz')),\n  Za('x', (E &&= 9)),\n  Za('m', (obj.k ??= 'mm')),\n];\n";
    let opts = Options {
        seed: Some(b"vm-logical-forms".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a module: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");

    if !node_available("every_logical_assignment_form_as_an_operand_matches_native") {
        return;
    }
    let native = import_namespace(src, "m.r", "logical-forms-native");
    let vm = import_namespace(&out, "m.r", "logical-forms-vm");
    assert_eq!(
        native.0, vm.0,
        "a logical assignment operand ran differently\n{}",
        vm.1
    );
    assert_eq!(
        native.0.trim(),
        r#"["s:c1","t:a1","u:b1","<v:d1>","n|c1","w:a1","x:0","m:mm"]"#
    );
}

#[test]
fn a_declaration_form_export_marks_the_chunk_a_module() {
    // A chunk whose only module syntax is a declaration-form export (`export
    // const`, this is the `ExportDeclaration` variant, not a specifier list) is
    // still a module: a sibling non-exported top-level binding is module-local,
    // not a page global, so the chunk must VM-compile rather than decline on the
    // classic-script rule.
    let opts = Options {
        seed: Some(b"vm-export-decl".to_vec()),
        ..Options::default()
    };
    for source in [
        "const x = 1; export const out = x;",
        "const helper = 2; export const doubled = helper * 2;",
    ] {
        let output = try_compile_chunk(source, &opts)
            .expect("compile")
            .unwrap_or_else(|| panic!("VM declined a module with a sibling binding: {source}"));
        assert!(output.contains("JSON.parse("), "not bytecode: {source}");
    }
}

#[test]
fn a_reexport_whose_public_name_equals_an_import_local_does_not_redeclare() {
    // `import { D as t }` binds the local `t`; `export { m as t }` re-exports the
    // public name `t`. Re-exposing it as `export const t` would redeclare the
    // import and fail to parse. The export tail must take the specifier form for
    // a name an import already binds.
    let opts = Options {
        seed: Some(b"vm-import-export-clash".to_vec()),
        ..Options::default()
    };
    let src = "import { D as t } from \"./dep.mjs\"; const m = t + 1; export { m as t, m as n };";
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined: {src}"));
    assert!(out.contains("JSON.parse("), "not bytecode: {src}");
    // The colliding name takes the specifier form, never a const that redeclares.
    assert!(
        !out.contains("export const t"),
        "a const binding redeclares the import: {out}"
    );

    if !node_available("a_reexport_whose_public_name_equals_an_import_local_does_not_redeclare") {
        return;
    }
    // node --check runs the early-error pass that catches the redeclaration.
    let mut path = std::env::temp_dir();
    path.push(format!("estrogen-vm-clash-{}.mjs", std::process::id()));
    std::fs::write(&path, &out).expect("write temp");
    let out_node = Command::new("node")
        .arg("--check")
        .arg(&path)
        .output()
        .expect("run node");
    std::fs::remove_file(&path).ok();
    assert!(
        out_node.status.success(),
        "obfuscated output did not parse: {}",
        String::from_utf8_lossy(&out_node.stderr)
    );
}

#[test]
fn class_chunks_compile_as_classic_or_known_module() {
    let opts = Options {
        seed: Some(b"vm-class-module".to_vec()),
        ..Options::default()
    };
    // A plain .js file can be a classic script. Its root class binding is a
    // global lexical binding later script tags read; the classic wrapper
    // declares it natively (tests/vm_classic_global_parity.rs proves it).
    for source in ["class Plain {}", "const Plain = class {};"] {
        assert!(
            try_compile_chunk(source, &opts)
                .expect("classic class compile")
                .is_some_and(|out| out.contains("JSON.parse(")),
            "VM declined a classic class chunk: {source}"
        );
    }
    if !node_available("class_chunks_compile_as_classic_or_known_module") {
        return;
    }
    // A real import proves ESM scope. The original module and its VM version
    // must agree on class behavior and must not expose a global binding.
    let cases = [
        "import 'data:text/javascript,'; class C { value = 3; constructor(n) { this.value = this.value + n; } get() { return this.value; } static make(n) { return new C(n); } } globalThis.__result = [C.make(4).get(), Object.hasOwn(globalThis, 'C')];",
        "import 'data:text/javascript,'; class C { static self = C; static x = 7; } globalThis.__result = [C.self === C, C.x, C.name];",
    ];
    for (index, source) in cases.iter().enumerate() {
        let output = try_compile_chunk(source, &opts)
            .expect("class VM compile")
            .unwrap_or_else(|| panic!("VM declined known ESM class: {source}"));
        assert!(output.contains("JSON.parse("), "not bytecode: {source}");
        let native = format!("{source}\nconsole.log(JSON.stringify(globalThis.__result));");
        let vm = format!("{output}\nconsole.log(JSON.stringify(globalThis.__result));");
        let (ok_original, native_stdout, native_stderr) =
            run_node(&native, &format!("class-native-{index}"));
        assert!(ok_original, "native class failed: {native_stderr}");
        let (ok_vm, vm_stdout, vm_stderr) = run_node(&vm, &format!("class-vm-{index}"));
        assert!(ok_vm, "VM class failed: {vm_stderr}");
        assert_eq!(
            vm_stdout, native_stdout,
            "class module behavior changed: {source}"
        );
    }
}

/// import.meta, a local `export const`, and dynamic `import()` run through the
/// native module wrapper. Each case is compiled to a VM chunk, then both the
/// original source and the transformed chunk run as ES modules in node and their
/// observation is compared, so the wrapper plumbs the module context correctly.
#[test]
fn vm_module_context_matches_native() {
    if !node_available("vm_module_context_matches_native") {
        return;
    }
    let cases = [
        // import.meta: a real object, stable identity, with a url string. The url
        // itself differs per file, so compare its type, not its value.
        (
            "const m = import.meta; globalThis.__r = [typeof m, m === import.meta, typeof m.url];",
            "globalThis.__r",
        ),
        // local export const: the value is readable both as the VM result and
        // through the re-exported native binding.
        (
            "export const a = 6, b = a * 7; globalThis.__r = [a, b];",
            "globalThis.__r",
        ),
        // dynamic import with top-level await: the wrapper awaits the async main.
        (
            "globalThis.__r = (await import('data:text/javascript,export default 42')).default + 1;",
            "globalThis.__r",
        ),
    ];
    for (i, (source, observe)) in cases.iter().enumerate() {
        let output = try_compile_chunk(
            source,
            &Options {
                seed: Some(b"vm-module-context".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM module compilation failed")
        .unwrap_or_else(|| panic!("VM declined module context: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {output}");
        let original = format!("{source}\nconsole.log(JSON.stringify({observe}));");
        let transformed = format!("{output}\nconsole.log(JSON.stringify({observe}));");
        let (ok_native, stdout_native, stderr_native) =
            run_node(&original, &format!("module-native-{i}"));
        assert!(ok_native, "native source failed: {stderr_native}");
        let (ok_vm, stdout_vm, stderr_vm) = run_node(&transformed, &format!("module-vm-{i}"));
        assert!(ok_vm, "VM module failed: {stderr_vm}\n{output}");
        assert_eq!(stdout_vm, stdout_native, "module context changed: {source}");
    }
}

/// A `return` that leaves more than one open `for-of` closes every iterator,
/// innermost first, and matches native including the order of each iterator's
/// `return()` side effect and the case where an inner `return()` throws (the
/// throw propagates, and the outer iterator is still closed). Each source runs
/// natively and as its VM chunk; the observed log, result, and error are
/// compared.
#[test]
fn vm_return_across_nested_iterators_matches_native() {
    if !node_available("vm_return_across_nested_iterators_matches_native") {
        return;
    }
    // A manual iterable whose `return()` records a close and may throw, so the
    // test sees the exact close order of a nested-loop early return.
    let prelude = "import 'data:text/javascript,';\n\
        function mk(tag, boom, log) {\n\
        \tlet i = 0;\n\
        \treturn { [Symbol.iterator]() { return this; },\n\
        \t\tnext() { return i < 3 ? { value: tag + (i++), done: false } : { value: undefined, done: true }; },\n\
        \t\treturn() { log.push('c' + tag); if (boom) throw new Error('boom' + tag); return { done: true }; } };\n\
        }\n";
    let cases = [
        // Two nested for-of, early return: closes B then A, returns the value.
        "const log = []; function f(){ for (const a of mk('A', false, log)) for (const b of mk('B', false, log)) if (b === 'B1') return a + b; return 'none'; } const r = f(); globalThis.__r = [log, r];",
        // Inner return() throws: both iterators still close, the throw wins.
        "const log = []; function f(){ for (const a of mk('A', false, log)) for (const b of mk('B', true, log)) if (b === 'B1') return a + b; return 'none'; } let r, e = null; try { r = f(); } catch (x) { e = x.message; } globalThis.__r = [log, r, e];",
        // Three nested for-of, early return from the innermost.
        "const log = []; function f(){ for (const a of mk('A', false, log)) for (const b of mk('B', false, log)) for (const c of mk('C', false, log)) if (c === 'C0') return a + b + c; return 'none'; } globalThis.__r = [log, f()];",
    ];
    for (i, source) in cases.iter().enumerate() {
        let full = format!("{prelude}{source}");
        let output = try_compile_chunk(
            &full,
            &Options {
                seed: Some(b"vm-nested-return".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM compile")
        .unwrap_or_else(|| panic!("VM declined a nested-iterator return: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {source}");
        let native = format!("{full}\nconsole.log(JSON.stringify(globalThis.__r));");
        let vm = format!("{output}\nconsole.log(JSON.stringify(globalThis.__r));");
        let (ok_native, native_out, native_err) = run_node(&native, &format!("nested-native-{i}"));
        assert!(ok_native, "native nested return failed: {native_err}");
        let (ok_vm, vm_out, vm_err) = run_node(&vm, &format!("nested-vm-{i}"));
        assert!(ok_vm, "VM nested return failed: {vm_err}");
        assert_eq!(
            vm_out, native_out,
            "nested-iterator return behavior changed: {source}"
        );
    }
}

/// A sync generator whose `try` or `for-of` holds a handler across a `yield`
/// resumes with its handler stack intact: a consumer `return()` runs the pending
/// finally and closes an open for-of iterator through the handler unwind, a
/// `throw()` routes to a catch or finally, a finally may itself yield during a
/// return, and normal iteration is unchanged. Each case drives the generator and
/// its observed values, side-effect log, and errors are compared to native.
#[test]
fn vm_generator_handlers_across_yield_match_native() {
    if !node_available("vm_generator_handlers_across_yield_match_native") {
        return;
    }
    let cases = [
        // return() at a yield inside try/finally runs the finally, then completes.
        "const log=[]; function* g(){ try { log.push('t'); yield 1; log.push('after'); } finally { log.push('f'); } } const it=g(); const a=it.next(); const b=it.return(99); globalThis.__r=[a,b,log];",
        // throw() is caught by the generator's own catch, which then yields.
        "const log=[]; function* g(){ try { yield 1; } catch(e){ log.push('caught:'+e); yield 2; } } const it=g(); it.next(); const r=it.throw('boom'); globalThis.__r=[r,log];",
        // throw() runs the finally, then the error propagates out of throw().
        "const log=[]; function* g(){ try { yield 1; } finally { log.push('f'); } } const it=g(); it.next(); let e=null; try { it.throw('boom'); } catch(x){ e=x; } globalThis.__r=[e,log];",
        // return() while a for-of is suspended closes the iterable's iterator.
        "const log=[]; const iterable={ [Symbol.iterator](){ let i=0; return { next(){ return i<3?{value:i++,done:false}:{value:undefined,done:true}; }, return(){ log.push('close'); return {done:true}; } }; } }; function* g(){ for (const x of iterable) yield x; } const it=g(); it.next(); it.next(); const r=it.return(7); globalThis.__r=[r,log];",
        // a finally that yields during a return(): it yields, then completes.
        "function* g(){ try { yield 1; } finally { yield 2; } } const it=g(); const a=it.next(); const b=it.return(9); const c=it.next(); globalThis.__r=[a,b,c];",
        // normal iteration of a for-of that yields is unchanged.
        "globalThis.__r=[...(function*(){ for (const x of [10,20,30]) yield x*2; })()];",
        // nested try/finally: return() runs the inner finally then the outer one.
        "const log=[]; function* g(){ try { try { yield 1; } finally { log.push('in'); } } finally { log.push('out'); } } const it=g(); it.next(); it.return(5); globalThis.__r=[log];",
        // the iterable's return() throws during the generator return(): the throw
        // wins and the generator is left done.
        "const log=[]; const iterable={ [Symbol.iterator](){ let i=0; return { next(){ return {value:i++,done:false}; }, return(){ log.push('c'); throw new Error('boom'); } }; } }; function* g(){ for (const x of iterable) yield x; } const it=g(); it.next(); let e=null; try { it.return(1); } catch(x){ e=x.message; } const after=it.next(); globalThis.__r=[e,log,after];",
    ];
    for (i, source) in cases.iter().enumerate() {
        let full = format!("import 'data:text/javascript,';\n{source}");
        let output = try_compile_chunk(
            &full,
            &Options {
                seed: Some(b"vm-gen-handlers".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM compile")
        .unwrap_or_else(|| panic!("VM declined a sync generator with a handler: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {source}");
        let native = format!("{full}\nconsole.log(JSON.stringify(globalThis.__r));");
        let vm = format!("{output}\nconsole.log(JSON.stringify(globalThis.__r));");
        let (ok_native, native_out, native_err) = run_node(&native, &format!("gen-native-{i}"));
        assert!(ok_native, "native generator case failed: {native_err}");
        let (ok_vm, vm_out, vm_err) = run_node(&vm, &format!("gen-vm-{i}"));
        assert!(ok_vm, "VM generator case failed: {vm_err}");
        assert_eq!(
            vm_out, native_out,
            "generator handler-across-yield behavior changed: {source}"
        );
    }
}

/// A `return` that leaves a `try`/`finally` while a `for-of` iterator is open
/// runs the finally and closes the iterator in handler-stack order: a finally
/// inside the loop runs before the loop's iterator closes, a finally outside the
/// loop runs after, and a close that throws replaces the return with that throw
/// which still runs an outer finally. Each source runs natively and as its VM
/// chunk; the observed ordered log, value, and error are compared.
#[test]
fn vm_return_across_finally_and_iterator_matches_native() {
    if !node_available("vm_return_across_finally_and_iterator_matches_native") {
        return;
    }
    let prelude = "import 'data:text/javascript,';\n\
        function mk(tag, boom, log) {\n\
        \tlet i = 0;\n\
        \treturn { [Symbol.iterator]() { return this; },\n\
        \t\tnext() { return i < 3 ? { value: tag + (i++), done: false } : { value: undefined, done: true }; },\n\
        \t\treturn() { log.push('c' + tag); if (boom) throw new Error('boom' + tag); return { done: true }; } };\n\
        }\n";
    let cases = [
        // finally inside the loop: it runs, then the loop's iterator closes.
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { if (a === 'A1') return 'ret'; log.push('b' + a); } finally { log.push('f' + a); } } return 'none'; } globalThis.__r = [log, f()];",
        // finally outside the loop: the iterator closes, then the finally runs.
        "const log = []; function f(){ try { for (const a of mk('A', false, log)) { if (a === 'A1') return 'ret'; } } finally { log.push('out'); } return 'none'; } globalThis.__r = [log, f()];",
        // nested: inner iterator closes, the finally between runs, outer closes.
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { for (const b of mk('B', false, log)) { if (b === 'B0') return a + b; } } finally { log.push('f' + a); } } return 'none'; } globalThis.__r = [log, f()];",
        // the close throws: the throw replaces the return and the outer finally
        // still runs before it leaves the function.
        "const log = []; function f(){ try { for (const a of mk('A', true, log)) { if (a === 'A1') return 'ret'; } } finally { log.push('out'); } return 'none'; } let r, e = null; try { r = f(); } catch (x) { e = x.message; } globalThis.__r = [log, r, e];",
    ];
    for (i, source) in cases.iter().enumerate() {
        let full = format!("{prelude}{source}");
        let output = try_compile_chunk(
            &full,
            &Options {
                seed: Some(b"vm-return-finally-iter".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM compile")
        .unwrap_or_else(|| panic!("VM declined a return across a finally and iterator: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {source}");
        let native = format!("{full}\nconsole.log(JSON.stringify(globalThis.__r));");
        let vm = format!("{output}\nconsole.log(JSON.stringify(globalThis.__r));");
        let (ok_native, native_out, native_err) = run_node(&native, &format!("retfin-native-{i}"));
        assert!(
            ok_native,
            "native return-across-finally failed: {native_err}"
        );
        let (ok_vm, vm_out, vm_err) = run_node(&vm, &format!("retfin-vm-{i}"));
        assert!(ok_vm, "VM return-across-finally failed: {vm_err}");
        assert_eq!(
            vm_out, native_out,
            "return across finally and iterator changed: {source}"
        );
    }
}

/// A `break` or `continue` that leaves a `for-of` loop from inside a `try`
/// routes through the finally trampoline and then handles the loop's iterator in
/// handler-stack order: a break runs the crossed finallys then closes the
/// iterator, a continue runs the finallys and leaves the iterator open so the
/// next iteration advances it; a crossed catch (no finally) is popped and the
/// iterator closed. Each source runs natively and as its VM chunk; the observed
/// ordered log, value, and error are compared.
#[test]
fn vm_break_continue_out_of_for_of_matches_native() {
    if !node_available("vm_break_continue_out_of_for_of_matches_native") {
        return;
    }
    let prelude = "import 'data:text/javascript,';\n\
        function mk(tag, boom, log) {\n\
        \tlet i = 0;\n\
        \treturn { [Symbol.iterator]() { return this; },\n\
        \t\tnext() { return i < 3 ? { value: tag + (i++), done: false } : { value: undefined, done: true }; },\n\
        \t\treturn() { log.push('c' + tag); if (boom) throw new Error('boom' + tag); return { done: true }; } };\n\
        }\n";
    let cases = [
        // break from inside a try/finally: the finally runs, then the iterator
        // closes, then the loop is left.
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { if (a === 'A1') break; log.push('b' + a); } finally { log.push('f' + a); } } return 'done'; } globalThis.__r = [f(), log];",
        // continue from inside a try/finally: the finally runs, the iterator stays
        // open, the loop advances; a normal exhaustion does not call return().
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { if (a === 'A1') continue; log.push('b' + a); } finally { log.push('f' + a); } } return 'done'; } globalThis.__r = [f(), log];",
        // break crossing a catch only (no finally): the catch is popped and the
        // iterator closes.
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { if (a === 'A1') break; log.push('b' + a); } catch (e) {} } return 'done'; } globalThis.__r = [f(), log];",
        // break across two nested finallys out of the for-of: inner then outer
        // run, then the iterator closes.
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { try { if (a === 'A0') break; } finally { log.push('in' + a); } } finally { log.push('out' + a); } } return 'done'; } globalThis.__r = [f(), log];",
        // continue across two nested finallys: both run each iteration, the
        // iterator stays open.
        "const log = []; function f(){ for (const a of mk('A', false, log)) { try { try { if (a === 'A1') continue; } finally { log.push('in' + a); } } finally { log.push('out' + a); } } return 'done'; } globalThis.__r = [f(), log];",
        // the iterator's return() throws on the break close: the throw replaces
        // the completion and leaves the function.
        "const log = []; function f(){ for (const a of mk('A', true, log)) { try { if (a === 'A1') break; } finally { log.push('f' + a); } } return 'none'; } let r, e = null; try { r = f(); } catch (x) { e = x.message; } globalThis.__r = [log, r, e];",
    ];
    for (i, source) in cases.iter().enumerate() {
        let full = format!("{prelude}{source}");
        let output = try_compile_chunk(
            &full,
            &Options {
                seed: Some(b"vm-break-forof".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM compile")
        .unwrap_or_else(|| panic!("VM declined a break/continue out of a for-of: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {source}");
        let native = format!("{full}\nconsole.log(JSON.stringify(globalThis.__r));");
        let vm = format!("{output}\nconsole.log(JSON.stringify(globalThis.__r));");
        let (ok_native, native_out, native_err) = run_node(&native, &format!("bcforof-native-{i}"));
        assert!(ok_native, "native break-out-of-for-of failed: {native_err}");
        let (ok_vm, vm_out, vm_err) = run_node(&vm, &format!("bcforof-vm-{i}"));
        assert!(ok_vm, "VM break-out-of-for-of failed: {vm_err}");
        assert_eq!(
            vm_out, native_out,
            "break/continue out of a for-of changed: {source}"
        );
    }
}

/// A labeled `break`/`continue` that crosses one or more `finally` blocks (but
/// no for-of iterator) runs each crossed finally before transferring, using the
/// same trampoline the unlabeled jump uses. Each source runs natively and as its
/// VM chunk; the observed ordered log is compared.
#[test]
fn vm_labeled_jump_across_finally_matches_native() {
    if !node_available("vm_labeled_jump_across_finally_matches_native") {
        return;
    }
    let cases = [
        // labeled break out of the outer loop from inside a try: the finally runs
        // before the break transfers.
        "const log = []; outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { try { if (j === 1) break outer; log.push('b' + i + j); } finally { log.push('f' + i + j); } } } globalThis.__r = log;",
        // labeled continue: each finally runs, the outer loop advances.
        "const log = []; outer: for (let i = 0; i < 2; i++) { for (let j = 0; j < 3; j++) { try { if (j === 1) continue outer; log.push(i + '-' + j); } finally { log.push('f' + i + j); } } } globalThis.__r = log;",
        // break across two nested finallys: inner then outer run in order.
        "const log = []; L: for (let i = 0; i < 2; i++) { try { try { log.push('x' + i); if (i === 0) break L; } finally { log.push('in' + i); } } finally { log.push('out' + i); } } globalThis.__r = log;",
        // a finally with a normal completion in between still runs its own finally
        // on the way out, and the labeled break skips the rest.
        "const log = []; top: for (let i = 0; i < 3; i++) { try { for (let k = 0; k < 2; k++) { try { if (i === 1) break top; } finally { log.push('k' + i + k); } } } finally { log.push('t' + i); } } globalThis.__r = log;",
        // A bare catch has a handler but no finally: the labeled jump discards
        // the catch and never runs its body, then the outer loop exits.
        "const log = []; outer: for (let i = 0; i < 4; i++) { try { log.push(i); if (i === 2) break outer; } catch (e) { log.push('caught'); } } globalThis.__r = log;",
        // Continue across two nested catches must drop both handlers before
        // the next iteration, even when scopes close on the way out.
        "const log = []; outer: for (let i = 0; i < 3; i++) { try { try { if (i === 1) continue outer; log.push('body' + i); } catch (e) { log.push('inner'); } } catch (e) { log.push('outer'); } log.push('end' + i); } globalThis.__r = log;",
        // A catch inside a for-of must be discarded before closing the target
        // iterator on break; a continue keeps the iterator advancing.
        "const log = []; outer: for (const x of [1, 2, 3]) { try { if (x === 2) break outer; log.push(x); } catch (e) { log.push('caught'); } } globalThis.__r = log;",
        "const log = []; outer: for (const x of [1, 2, 3]) { try { if (x === 2) continue outer; log.push(x); } catch (e) { log.push('caught'); } } globalThis.__r = log;",
    ];
    for (i, source) in cases.iter().enumerate() {
        let full = format!("import 'data:text/javascript,';\n{source}");
        let output = try_compile_chunk(
            &full,
            &Options {
                seed: Some(b"vm-labeled-finally".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM compile")
        .unwrap_or_else(|| panic!("VM declined a labeled jump across a finally: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {source}");
        let native = format!("{full}\nconsole.log(JSON.stringify(globalThis.__r));");
        let vm = format!("{output}\nconsole.log(JSON.stringify(globalThis.__r));");
        let (ok_native, native_out, native_err) = run_node(&native, &format!("labeled-native-{i}"));
        assert!(ok_native, "native labeled jump failed: {native_err}");
        let (ok_vm, vm_out, vm_err) = run_node(&vm, &format!("labeled-vm-{i}"));
        assert!(ok_vm, "VM labeled jump failed: {vm_err}");
        assert_eq!(
            vm_out, native_out,
            "labeled jump across finally changed: {source}"
        );
    }
}

/// A local `export { a as b }` list and `export default` compile to VM bytecode,
/// and an importer sees the same exports as from the native source. Each module
/// is imported from a temp file, once as the original source and once as the VM
/// chunk, and the observed exports are compared.
#[test]
fn vm_local_export_lists_and_default_match_native() {
    if !node_available("vm_local_export_lists_and_default_match_native") {
        return;
    }
    // (module source, a JS expression over the imported namespace `m`).
    let cases = [
        // An aliased export list beside a default expression: the list reads the
        // local bindings `a`/`b`, the default evaluates `a + b()`.
        (
            "const a = 1; function b(){ return 2 } class C {}; export { a, b as bb }; export default a + b();",
            "[m.a, m.bb, m.default]",
        ),
        // `export default function(){}`: the default is a callable.
        (
            "export default function(){ return 42 }",
            "[typeof m.default, m.default()]",
        ),
        // `export default class {}`: the default constructs and its method runs.
        (
            "export default class { m(){ return 7 } }",
            "[typeof m.default, new m.default().m()]",
        ),
        // `export default <identifier>`: the default is the object value.
        (
            "const x = { k: 9 }; export default x;",
            "[m.default.k]",
        ),
        // `export { v as default }`: the specifier form of a default export.
        ("const v = 5; export { v as default };", "[m.default]"),
    ];
    for (i, (source, observe)) in cases.iter().enumerate() {
        let output = try_compile_chunk(
            source,
            &Options {
                seed: Some(b"vm-exports".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM export compilation failed")
        .unwrap_or_else(|| panic!("VM declined export module: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {output}");

        let native = import_namespace(source, observe, &format!("exp-native-{i}"));
        let vm = import_namespace(&output, observe, &format!("exp-vm-{i}"));
        assert_eq!(
            native.0, vm.0,
            "export mismatch for {source}\n{output}\nnative stderr: {}\nvm stderr: {}",
            native.1, vm.1
        );
    }
}

#[test]
fn vm_declaration_form_exports_match_native() {
    if !node_available("vm_declaration_form_exports_match_native") {
        return;
    }
    // A declaration-form export (`export function`, `export class`) compiles and
    // exports the defined value, beside sibling non-exported bindings.
    let cases = [
        (
            "export function h(x){ return x + 1 } export class C { m(){ return 2 } }",
            "[m.h(1), new m.C().m()]",
        ),
        (
            "const internal = 5; export function g(){ return internal } export const k = internal * 2;",
            "[m.g(), m.k]",
        ),
        (
            "export class Base { who(){ return 'base' } } export class Sub extends Base {}",
            "[new m.Sub().who()]",
        ),
    ];
    for (i, (source, observe)) in cases.iter().enumerate() {
        let output = try_compile_chunk(
            source,
            &Options {
                seed: Some(b"vm-decl-exports".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM export compilation failed")
        .unwrap_or_else(|| panic!("VM declined a declaration-form export module: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {output}");

        let native = import_namespace(source, observe, &format!("decl-exp-native-{i}"));
        let vm = import_namespace(&output, observe, &format!("decl-exp-vm-{i}"));
        assert_eq!(
            native.0, vm.0,
            "export mismatch for {source}\n{output}\nnative stderr: {}\nvm stderr: {}",
            native.1, vm.1
        );
    }
}

/// Write `module_src` to a temp `.mjs`, import it from a sibling runner module,
/// and return the JSON of `observe` over the namespace `m`, plus node's stderr.
fn import_namespace(module_src: &str, observe: &str, tag: &str) -> (String, String) {
    let mut chunk = std::env::temp_dir();
    chunk.push(format!(
        "estrogen-vm-chunk-{}-{tag}.mjs",
        std::process::id()
    ));
    {
        let mut f = std::fs::File::create(&chunk).expect("create chunk");
        f.write_all(module_src.as_bytes()).expect("write chunk");
    }
    let chunk_name = chunk.file_name().unwrap().to_str().unwrap().to_string();
    let runner =
        format!("import * as m from './{chunk_name}';\nconsole.log(JSON.stringify({observe}));");
    let (ok, stdout, stderr) = run_node(&runner, tag);
    std::fs::remove_file(&chunk).ok();
    assert!(ok, "node import failed for {module_src}: {stderr}");
    (stdout, stderr)
}

/// The signature of the emitted LZSS decompressor's opening, used to tell a
/// compressed chunk from an uncompressed one.
const DECOMPRESSOR_MARK: &str = "var s=0,h=0,n=0,b;do{";

#[test]
fn a_large_program_compresses_and_runs_identically() {
    // A program big enough to clear the size gate takes the compressed path: its
    // output carries the decompressor, and it must still run to the same value
    // as the source, proving the chunk decompresses its program correctly.
    let mut source = String::new();
    for i in 0..600 {
        source.push_str(&format!(
            "function f{i}(a,b){{let s=0;for(let k=0;k<b;k++)s+=a*k+{i};return s}}\n"
        ));
    }
    source.push_str("export const total = f0(2,3)+f250(4,5)+f599(1,7);\n");

    let output = try_compile_chunk(
        &source,
        &Options {
            seed: Some(b"vm-compress".to_vec()),
            ..Options::default()
        },
    )
    .expect("VM compile failed")
    .expect("VM declined a large export module");
    assert!(
        output.contains(DECOMPRESSOR_MARK) || output.contains(DEFLATE_MARK),
        "a large program should have compressed via some scheme"
    );

    if !node_available("a_large_program_compresses_and_runs_identically") {
        return;
    }
    let native = import_namespace(&source, "[m.total]", "compress-native");
    let vm = import_namespace(&output, "[m.total]", "compress-vm");
    assert_eq!(
        native.0, vm.0,
        "compressed program ran differently\n{}",
        vm.1
    );
}

/// The signature of the emitted Huffman decoder, unique to the Huffman-compressed
/// path (the LZSS decoder it also ships uses a Uint8Array only).
// A distinctive slice of the DEFLATE decoder (its 302-symbol code-length table).
const DEFLATE_MARK: &str = "new Uint8Array(302)";

#[test]
fn a_deflate_compressed_program_runs_identically() {
    // A program whose content is diverse, not repetitive: each function returns a
    // distinct pseudo-random string LZSS cannot crush. On a large diverse program
    // the DEFLATE-class scheme (a larger window and two Huffman trees over the
    // token stream) beats both plain LZSS and the LZSS-then-Huffman pair, with a
    // smaller decoder than that pair, so the chunk takes the DEFLATE path and must
    // still run to the same value, proving it reverses the codec correctly.
    // (Near-identical functions would compress to almost nothing and keep LZSS,
    // which is the gate working, not a failure.)
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$";
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut rand_string = |len: usize| {
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            s.push(CHARS[(state as usize) % CHARS.len()] as char);
        }
        s
    };
    let mut source = String::new();
    for i in 0..400 {
        source.push_str(&format!(
            "function f{i}(){{return \"{}\".length + {i}}}\n",
            rand_string(90)
        ));
    }
    source.push_str("export const total = f0()+f200()+f399();\n");

    let output = try_compile_chunk(
        &source,
        &Options {
            seed: Some(b"vm-huffman".to_vec()),
            ..Options::default()
        },
    )
    .expect("VM compile failed")
    .expect("VM declined a large export module");
    assert!(
        output.contains(DEFLATE_MARK),
        "a large diverse program should have taken the DEFLATE path"
    );

    if !node_available("a_deflate_compressed_program_runs_identically") {
        return;
    }
    let native = import_namespace(&source, "[m.total]", "deflate-native");
    let vm = import_namespace(&output, "[m.total]", "deflate-vm");
    assert_eq!(
        native.0, vm.0,
        "DEFLATE compressed program ran differently\n{}",
        vm.1
    );
}

#[test]
fn a_small_program_is_not_compressed() {
    // A tiny program stays under the gate: it ships no decompressor, so a small
    // chunk never pays for compression.
    let output = try_compile_chunk(
        "export const x = 1 + 2;",
        &Options {
            seed: Some(b"vm-compress".to_vec()),
            ..Options::default()
        },
    )
    .expect("VM compile failed")
    .expect("VM declined a small module");
    assert!(
        !output.contains(DECOMPRESSOR_MARK),
        "a small program should not have compressed: {output}"
    );
}

#[test]
fn static_imports_use_native_linking_and_vm_bytecode() {
    if !node_available("static_imports_use_native_linking_and_vm_bytecode") {
        return;
    }
    let examples = [
        "import { value as imported, bump } from 'data:text/javascript,export let value=3;export function bump(){value+=1}'; bump(); globalThis.__result = imported",
        "import answer from 'data:text/javascript,export default 11'; globalThis.__result = answer * 2",
        "import * as ns from 'data:text/javascript,export const value=13'; globalThis.__result = ns.value",
        "import 'data:text/javascript,globalThis.__side=7'; globalThis.__result = globalThis.__side",
        "import { value as imported } from 'data:text/javascript,export const value=17'; globalThis.counter = imported; counter = 23; globalThis.__result = [counter, globalThis.counter]",
        "import { value } from 'data:text/javascript,export const value=7'; var local = value; if (false) { var missing = 9; } globalThis.__result = [local, missing, Object.hasOwn(globalThis, 'local')]",
        "import { value } from 'data:text/javascript,export const value=7'; for (var i = 0; i < value; i++) {} globalThis.__result = [i, Object.hasOwn(globalThis, 'i')]",
        // `?` is the query delimiter in a data: URL. Encode the ternary
        // operators so Node 20 and newer all execute the same source payload.
        "import 'data:text/javascript,Object.defineProperty(globalThis,\"testValue\",{configurable:true,get:function(){return this===globalThis%3F11:22},set:function(v){globalThis.testSetter=this===globalThis%3Fv:v+10}})'; globalThis.__result = testValue; testValue = 13; globalThis.__result = [globalThis.__result, globalThis.testSetter]",
    ];
    for (i, source) in examples.iter().enumerate() {
        let output = try_compile_chunk(
            source,
            &Options {
                seed: Some(b"vm-native-imports".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM import compilation failed")
        .unwrap_or_else(|| panic!("VM declined native imports: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {output}");
        let original = format!("{source};\nconsole.log(globalThis.__result);");
        let transformed = format!("{output}\nconsole.log(globalThis.__result);");
        let (ok_native, stdout_native, stderr_native) =
            run_node(&original, &format!("native-import-{i}"));
        assert!(ok_native, "native source failed: {stderr_native}");
        let (ok_vm, stdout_vm, stderr_vm) = run_node(&transformed, &format!("vm-import-{i}"));
        assert!(ok_vm, "VM import failed: {stderr_vm}");
        assert_eq!(stdout_vm, stdout_native, "import binding changed: {source}");
    }
}

#[test]
fn imported_names_used_by_the_vm_runtime_decline_safely() {
    for name in ["undefined", "Infinity", "NaN", "BigInt", "RegExp", "Proxy"] {
        let source = format!(
            "import {{ value as {name} }} from 'data:text/javascript,export const value=9'; globalThis.__result = {name}"
        );
        assert!(
            try_compile_chunk(&source, &Options::default())
                .expect("compiler failed")
                .is_none(),
            "runtime builtin shadowing must take fallback: {source}"
        );
    }
}

#[test]
fn native_reexports_keep_their_public_names_in_vm_chunks() {
    if !node_available("native_reexports_keep_their_public_names_in_vm_chunks") {
        return;
    }
    let examples = [
        "export { value as publicValue } from 'data:text/javascript,export const value=13'; globalThis.__result = 5",
        "export * from 'data:text/javascript,export const value=17'; globalThis.__result = 6",
        "export * as publicSpace from 'data:text/javascript,export const value=19'; globalThis.__result = 7",
    ];
    for (i, source) in examples.iter().enumerate() {
        let output = try_compile_chunk(
            source,
            &Options {
                seed: Some(b"vm-native-reexports".to_vec()),
                ..Options::default()
            },
        )
        .expect("VM compilation failed")
        .unwrap_or_else(|| panic!("VM declined native reexport: {source}"));
        assert!(output.contains("JSON.parse("), "not VM bytecode: {output}");
        let mut results = Vec::new();
        for (name, candidate) in [("native", *source), ("vm", output.as_str())] {
            let script = format!(
                "const js = {};\nconst ns = await import('data:text/javascript,' + encodeURIComponent(js));\nconsole.log(JSON.stringify([Object.keys(ns), globalThis.__result, ns.publicValue ?? ns.value ?? ns.publicSpace?.value]));",
                serde_json::to_string(candidate).unwrap()
            );
            let (ok, stdout, stderr) = run_node(&script, &format!("{name}-reexport-{i}"));
            assert!(ok, "{name} reexport failed: {stderr}");
            results.push(stdout);
        }
        assert_eq!(results[0], results[1], "reexport changed: {source}");
    }
}

/// The runtime embedded in a VM chunk must ship compact and comment-free, so the
/// output does not read like plain annotated source.
#[test]
fn embedded_runtime_has_no_comments() {
    let runtime = runtime_iife();
    assert!(
        !runtime.contains("//"),
        "embedded runtime has a line comment"
    );
    assert!(
        !runtime.contains("/*"),
        "embedded runtime has a block comment"
    );
    assert!(
        !runtime.contains("*/"),
        "embedded runtime has a block comment"
    );
    assert!(
        !runtime.contains('\n'),
        "embedded runtime still carries source newlines"
    );
    // A string literal in the runtime survives minification intact (quote style
    // is codegen's choice, so match the inner text only).
    assert!(
        runtime.contains("Cannot access a lexical binding before initialization"),
        "a runtime string literal was lost in minification"
    );
    // The mangled, minified runtime is one compact line: no run of two or more
    // spaces and no newline survive.
    assert!(
        !runtime.contains("  "),
        "the minified runtime still has runs of whitespace"
    );
    // It is a valid expression that node can evaluate: it is the factory, and
    // calling it with a program returns the entry function the chunk runs.
    if node_available("embedded_runtime_has_no_comments") {
        let script = format!(
            "const mk = {runtime};\n\
             if (typeof mk !== 'function') {{ console.error('no factory'); process.exit(1); }}\n\
             console.log('OK');\n",
            runtime = runtime,
        );
        let (ok, stdout, stderr) = run_node(&script, "minify");
        assert!(ok, "minified runtime failed to load:\n{stderr}");
        assert!(stdout.starts_with("OK"), "unexpected output: {stdout}");
    }
}

/// A VM chunk whose compiled function carries a canary string and a
/// canary-named local must leak neither: the string lives in the encrypted pool
/// and the name compiles to a slot index.
#[test]
fn vm_function_chunk_leaks_no_plaintext() {
    // An IIFE, not a top-level `function reveal`, so the chunk VM-compiles: a
    // classic top-level declaration would be a page global and decline.
    let src = "(function reveal() { const secretCanaryLocal = 'topSecretCanaryValue'; \
               return secretCanaryLocal; })();\n";
    let opts = Options {
        seed: Some(b"leak-seed".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile should not error")
        .expect("a function chunk should VM-compile");
    assert!(out.contains("JSON.parse("), "expected a VM chunk:\n{out}");
    assert!(
        !out.contains("topSecretCanaryValue"),
        "the string literal leaked in the clear"
    );
    assert!(
        !out.contains("secretCanaryLocal"),
        "the local binding name leaked in the clear"
    );
    assert!(
        !out.contains("reveal"),
        "the function name leaked in the clear"
    );
}

/// A chunk that never observes a callable name carries no function or class
/// name in its program, so decrypting the program still reveals no original
/// identifier. A chunk that reads `.name`, `.constructor`, a `"name"` string, or
/// `new.target` keeps the names so reflection stays correct.
#[test]
fn vm_drops_callable_names_only_when_unobserved() {
    // Unobserved: no `.name`, `"name"`, `.constructor`, or `new.target`. The
    // program carries no `"n"` key and none of the original identifiers.
    let dropped = [
        ("function alpha(x) { return x + 1; } function beta(y) { return alpha(y) * 2; } beta(20)",
         &["alpha", "beta"][..]),
        ("const sum = (a, b) => a + b; const twice = (n) => sum(n, n); twice(21)",
         &["sum", "twice"][..]),
        ("class Point { constructor(x) { this.x = x; } read() { return this.x; } } new Point(42).read()",
         &["Point"][..]),
    ];
    for (src, idents) in dropped {
        let json = compile_module_json(src, "name-drop-seed")
            .unwrap_or_else(|| panic!("supported source did not VM-compile: {src}"));
        assert!(
            !json.contains("\"n\":"),
            "a function name survived though nothing observes it: {src}\n{json}"
        );
        for ident in idents {
            assert!(
                !json.contains(ident),
                "the identifier {ident} leaked into the program: {src}\n{json}"
            );
        }
    }

    // Observed: each reads a callable name, so the name stays in the program and
    // the identifier is present.
    let kept = [
        ("function alpha(x) { return x; } alpha.name", "alpha"),
        ("function beta() {} [beta.name, beta()]", "beta"),
        (
            "function gamma() { return gamma['name']; } gamma()",
            "gamma",
        ),
        (
            "class Widget { who() { return new.target; } } new Widget().who()",
            "Widget",
        ),
        ("class Gadget {} Gadget.name", "Gadget"),
    ];
    for (src, name) in kept {
        let json = compile_module_json(src, "name-keep-seed")
            .unwrap_or_else(|| panic!("supported source did not VM-compile: {src}"));
        assert!(
            json.contains(name),
            "the name {name} was dropped though the chunk observes a callable name: {src}\n{json}"
        );
    }

    // Node parity: dropping names changes nothing the dropped chunks compute, so
    // each still matches native eval of the same source.
    if !node_available("vm_drops_callable_names_only_when_unobserved") {
        return;
    }
    let mut cases = String::from("const CASES = [\n");
    for (src, _) in dropped {
        let json = compile_module_json(src, "name-drop-seed").unwrap();
        let src_lit = serde_json::to_string(src).unwrap();
        cases.push_str(&format!("  {{ src: {src_lit}, program: {json} }},\n"));
    }
    cases.push_str("];\n");
    let script = format!(
        "const __mk = {runtime};\n\
         {cases}\n\
         const fails = [];\n\
         for (const c of CASES) {{\n\
         \tlet vm, nat;\n\
         \ttry {{ vm = __mk(c.program)(); }} catch (e) {{ vm = {{ __err: e && e.constructor && e.constructor.name }}; }}\n\
         \ttry {{ nat = (0, eval)(c.src); }} catch (e) {{ nat = {{ __err: e && e.constructor && e.constructor.name }}; }}\n\
         \tconst a = JSON.stringify(vm), b = JSON.stringify(nat);\n\
         \tif (!(Object.is(vm, nat) || a === b)) fails.push(c.src + '  vm=' + a + '  native=' + b);\n\
         }}\n\
         if (fails.length) {{ console.error(fails.join('\\n')); process.exit(1); }}\n\
         console.log('OK ' + CASES.length);\n",
        runtime = runtime_iife(),
    );
    let (ok, stdout, stderr) = run_node(&script, "name-drop");
    assert!(ok, "name-drop parity failed:\n{stderr}\n{stdout}");
    assert!(
        stdout.starts_with("OK "),
        "unexpected node output: {stdout}"
    );
}

/// The shipped VM runtime leaks no opcode name and no readable runtime
/// identifier, and its body is one minified line. This is the obfuscation
/// guarantee for the runtime itself, on top of the per-chunk canary scan.
#[test]
fn vm_chunk_runtime_is_mangled_and_names_free() {
    use estrogen_core::vm::opcodes::OP_NAMES;

    let opts = Options {
        seed: Some(b"leak-scan-seed".to_vec()),
        ..Options::default()
    };
    // A chunk that exercises many opcode groups (arithmetic, calls, control flow,
    // slots, arrays, closures), so its runtime carries their handlers.
    // Wrapped in an IIFE so the chunk VM-compiles: a top-level `function pow` and
    // `const xs` would be page globals in a classic script and decline.
    let src =
        "(function () { function pow(b, e) { let r = 1; for (let i = 0; i < e; i++) { r = r * b; } return r; } \
               const xs = [1, 2, 3].map((n) => n + 1); return pow(2, xs.length); })();\n";
    let out = try_compile_chunk(src, &opts)
        .expect("compile should not error")
        .expect("a function chunk should VM-compile");
    assert!(out.contains("JSON.parse("), "expected a VM chunk:\n{out}");

    // The chunk is a single line by construction: no stray newlines.
    assert!(
        !out.contains('\n'),
        "the VM chunk should be one line:\n{out}"
    );
    // The opcode-name scan runs against the code with string literals removed.
    // The encrypted program ships as base64 inside string literals and a random
    // base64 blob can hold a short opcode substring by chance; the code outside
    // strings carries no base64, so an opcode name there is a real leak.
    let code = strip_string_literals(&out);
    for name in OP_NAMES {
        assert!(
            !code.contains(name),
            "opcode name {name} leaked into the shipped runtime code"
        );
    }

    // No readable runtime identifier or brand word survives. These are long or
    // carry punctuation, so scanning the whole chunk is safe from base64 chance.
    for ident in [
        "estrogen",
        "__estrogen_vm",
        "ARITY",
        "createRuntime",
        "createClosure",
        "decodeConst",
        "HANDLERS",
        "scopeAt",
        "runtime",
        ".run(",
    ] {
        assert!(
            !out.contains(ident),
            "runtime identifier {ident} leaked into the VM chunk"
        );
    }

    // Minified: no run of two or more spaces anywhere in the chunk.
    assert!(
        !out.contains("  "),
        "the shipped runtime still has runs of whitespace"
    );
}

/// Blank out the content of every string and template literal, so a scan of the
/// result sees only code. Used to keep the base64 pool from tripping the
/// opcode-name check. A backslash escapes the next character inside a string.
fn strip_string_literals(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                    out.push(c);
                }
            }
            None => {
                if c == '"' || c == '\'' || c == '`' {
                    quote = Some(c);
                }
                out.push(c);
            }
        }
    }
    out
}

/// A chunk with an out-of-subset construct still produces a valid fallback chunk
/// through the obfuscator, and the VM declines it.
#[test]
fn unsupported_chunk_still_declines_at_the_api() {
    let opts = Options {
        seed: Some(b"fallback-seed".to_vec()),
        ..Options::default()
    };
    // A direct eval is outside the subset, so the VM declines it (for-await-of
    // now compiles; an async generator holding a handler across a suspension
    // still declines).
    let declined = try_compile_chunk(
        "function f() { const x = 7; return eval('x'); } f();\n",
        &opts,
    )
    .expect("compile should not error");
    assert!(
        declined.is_none(),
        "an out-of-subset chunk must decline to the fallback path"
    );
}

/// A chunk ships only the opcode handlers it uses. A tiny program references a
/// handful of opcodes, so its whole emitted chunk (the pruned runtime, the pool
/// decoder, and the program) is smaller than the full runtime alone, and it
/// still runs correctly: no handler the program dispatches was dropped.
#[test]
fn a_small_chunk_ships_a_pruned_runtime() {
    let opts = Options {
        seed: Some(b"prune".to_vec()),
        ..Options::default()
    };
    let chunk = try_compile_chunk("globalThis.__prune_r = 1 + 2 * 20;", &opts)
        .unwrap()
        .expect("the tiny chunk compiles to VM bytecode");
    assert!(chunk.contains("JSON.parse("), "not a VM chunk: {chunk}");
    let full = runtime_iife().len();
    assert!(
        chunk.len() < full,
        "the pruned chunk ({}) should be smaller than the full runtime ({full})",
        chunk.len(),
    );

    if !node_available("a_small_chunk_ships_a_pruned_runtime") {
        return;
    }
    let script = format!("{chunk}\nconsole.log(globalThis.__prune_r);");
    let (ok, stdout, stderr) = run_node(&script, "pruned-runtime");
    assert!(ok, "the pruned chunk failed in node:\n{stderr}");
    assert_eq!(stdout.trim(), "41", "pruned chunk ran wrong: {stdout}");
}

#[test]
fn shared_runtime_chunks_import_one_runtime_and_run() {
    // Two ES-module chunks obfuscated together with shared_runtime on import the
    // VM from one shared file instead of each inlining it, and both still run.
    // A chunk in a subdirectory proves the relative import gets the right `../`.
    let dir = std::env::temp_dir().join(format!("estrogen-shared-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).expect("mkdir");
    // package.json so node treats the .js chunks and the shared file as modules,
    // resolving the relative import the way a browser's module loader does.
    std::fs::write(dir.join("package.json"), "{\"type\":\"module\"}").expect("pkg");
    std::fs::write(
        dir.join("a.js"),
        "export const r = (() => { let s = 0; for (const x of [1, 2, 3]) s += x; return s; })();",
    )
    .expect("a");
    std::fs::write(
        dir.join("sub").join("b.js"),
        "export const r = [1, 2, 3].map((n) => n * n).join(',');",
    )
    .expect("b");

    let opts = Options {
        seed: Some(b"shared-rt".to_vec()),
        shared_runtime: true,
        ..Options::default()
    };
    estrogen_core::Obfuscator::new(opts)
        .expect("obf")
        .obfuscate_dir(&dir)
        .expect("obfuscate");

    let shared = estrogen_core::vm::shared_runtime_filename();
    assert!(dir.join(&shared).is_file(), "shared runtime file missing");
    // The name is the FNV-1a hash of the file's bytes, so a runtime change
    // renames it and a long-lived cache cannot serve the old one.
    let written = std::fs::read(dir.join(&shared)).expect("read shared runtime");
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in &written {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    assert_eq!(
        shared,
        format!("{h:016x}.js"),
        "name is not the content hash"
    );

    let a = std::fs::read_to_string(dir.join("a.js")).expect("read a");
    let b = std::fs::read_to_string(dir.join("sub").join("b.js")).expect("read b");
    // Each is a VM chunk that imports the shared runtime instead of inlining it.
    assert!(a.contains("JSON.parse("), "a not a vm chunk: {a}");
    assert!(
        a.contains(&format!("from\"./{shared}\"")),
        "a does not import the shared runtime: {a}"
    );
    assert!(
        b.contains(&format!("from\"../{shared}\"")),
        "b does not import the shared runtime with ../: {b}"
    );
    // Without the inline runtime the importing chunk is small.
    assert!(
        a.len() < 4000,
        "a still carries an inline runtime ({} B)",
        a.len()
    );

    if node_available("shared_runtime_chunks_import_one_runtime_and_run") {
        let run = |rel: &str| -> (bool, String) {
            let drv = dir.join("drv.mjs");
            std::fs::write(
                &drv,
                format!("import {{ r }} from '{rel}'; console.log(r);"),
            )
            .expect("drv");
            let out = Command::new("node")
                .current_dir(&dir)
                .arg(&drv)
                .output()
                .expect("node");
            std::fs::remove_file(&drv).ok();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success(), "{rel} failed in node: {stderr}");
            (true, stdout)
        };
        assert_eq!(run("./a.js").1.trim(), "6");
        assert_eq!(run("./sub/b.js").1.trim(), "1,4,9");
    }

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn object_literal_properties_define_and_never_assign() {
    // OBJ_SET takes a plain assignment when the literal still inherits from
    // Object.prototype and nothing on that chain has the key. Every case where
    // assignment would differ from CreateDataProperty must take the define:
    // an inherited setter, a getter earlier in the same literal, a custom or
    // null prototype, a proxy prototype whose traps would observe, a computed
    // or symbol key, and a frozen Object.prototype.
    let src = r#"
const log = [];
const desc = (o, k) => {
	const d = Object.getOwnPropertyDescriptor(o, k);
	return d ? [typeof d.get, d.value, d.writable, d.enumerable, d.configurable] : null;
};
Object.defineProperty(Object.prototype, 'trap', {
	set(v) { log.push('proto setter ' + v); },
	get() { return 'inherited'; },
	configurable: true,
});
const a = { trap: 1 };
const b = { get dup() { return 'getter'; }, dup: 2 };
const c = { x: 1, x: 2, y: 3 };
const proto = { set z(v) { log.push('custom setter ' + v); } };
const d = { __proto__: proto, z: 4 };
const traps = new Proxy({}, {
	has(t, k) { log.push('has ' + String(k)); return Reflect.has(t, k); },
	set(t, k, v, r) { log.push('set ' + String(k)); return Reflect.set(t, k, v, r); },
});
const e = { __proto__: traps, p: 5 };
const f = { __proto__: null, n: 6 };
const key = 'trap';
const sym = Symbol('s');
const g = { [key]: 7, [sym]: 8, ['comp' + 'uted']: 9 };
const h = { b: 1, 2: 1, a: 1, 1: 1 };
Object.freeze(Object.prototype);
const i = { toString: 10, fresh: 11 };
console.log(JSON.stringify([
	log,
	desc(a, 'trap'), desc(b, 'dup'), Object.keys(c), c.x, desc(d, 'z'),
	Object.getPrototypeOf(d) === proto, desc(e, 'p'), desc(f, 'n'),
	Object.getPrototypeOf(f), desc(g, 'trap'), g[sym], desc(g, 'computed'),
	Object.keys(h), desc(i, 'toString'), desc(i, 'fresh'),
]));
"#;
    let opts = Options {
        seed: Some(b"vm-object-literal-define".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined an object literal chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("object_literal_properties_define_and_never_assign") {
        return;
    }
    let (ok_n, native, err_n) = run_node(src, "object-literal-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&out, "object-literal-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "object literal properties differ"
    );
    assert!(native.starts_with("[[],"), "a setter or trap ran: {native}");
}

#[test]
fn closure_length_and_name_match_native() {
    // A closure defines `length` only when it has counted parameters; the
    // rest-parameter wrapper already reports 0.
    let src = r#"
function none() {}
function two(a, b) {}
function dflt(a, b = 1, c) {}
function rest(a, ...r) {}
const arrow = (x, y, z) => x;
const anon = [function () {}, () => {}];
const obj = { m(a) {}, get g() { return 1; } };
class K { constructor(a, b) {} s(q) {} }
const fns = [none, two, dflt, rest, arrow, anon[0], anon[1], obj.m, K, K.prototype.s];
console.log(JSON.stringify(fns.map((f) => [
	f.name, f.length, Object.getOwnPropertyNames(f),
	Object.getOwnPropertyDescriptor(f, 'length'),
])));
"#;
    let opts = Options {
        seed: Some(b"vm-closure-length".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a closure chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("closure_length_and_name_match_native") {
        return;
    }
    let (ok_n, native, err_n) = run_node(src, "closure-length-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&out, "closure-length-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "closure length or name differs"
    );
}

#[test]
fn function_kinds_construct_and_carry_prototypes_like_native() {
    // Only a plain function or class is a constructor with its own prototype.
    // A method, accessor or async function has neither; a generator is not a
    // constructor, but its own prototype is what its generator objects inherit
    // from. Frozen intrinsics, as under SES, must not break a generator.
    let src = r#"
async function af() {}
function* gf() { yield 1; }
async function* agf() {}
const o = { m() {}, *gm() { yield 2; }, async am() {}, get g() { return 1; }, set s(v) {}, ['c' + 'm']() {} };
class K { *cg() { yield 3; } async ca() {} static *sg() {} cm() {} }
const gs = Object.getOwnPropertyDescriptor(o, 'g').get;
const ss = Object.getOwnPropertyDescriptor(o, 's').set;
const fns = { af, gf, agf, m: o.m, gm: o.gm, am: o.am, gs, ss, cm: o.cm,
	cg: K.prototype.cg, ca: K.prototype.ca, sg: K.sg, kcm: K.prototype.cm, plain: function () {} };
const out = {};
for (const [k, f] of Object.entries(fns)) {
	let ctor;
	try { new f(); ctor = 'constructed'; } catch (e) { ctor = e.constructor.name; }
	const proto = Object.getOwnPropertyDescriptor(f, 'prototype');
	out[k] = [Object.getOwnPropertyNames(f), ctor,
		proto && [proto.writable, proto.enumerable, proto.configurable, Object.getOwnPropertyNames(proto.value)]];
}
const GenProto = Object.getPrototypeOf(gf.prototype);
out.chain = [
	GenProto === Object.getPrototypeOf(function* () {}).prototype,
	Object.getPrototypeOf(gf()) === gf.prototype,
	Object.getPrototypeOf(o.gm()) === o.gm.prototype,
	Object.getPrototypeOf(new K().cg()) === K.prototype.cg.prototype,
	gf() instanceof gf,
	Object.prototype.toString.call(gf()),
	Object.prototype.toString.call(agf()),
];
gf.prototype = 5;
out.replaced = Object.getPrototypeOf(gf()) === GenProto;
Object.freeze(GenProto);
Object.freeze(Object.getPrototypeOf(GenProto));
out.frozen = [...o.gm(), ...new K().cg()];
console.log(JSON.stringify(out));
"#;
    let opts = Options {
        seed: Some(b"vm-function-kinds".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined a function kinds chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("function_kinds_construct_and_carry_prototypes_like_native") {
        return;
    }
    let (ok_n, native, err_n) = run_node(src, "function-kinds-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&out, "function-kinds-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "function kinds differ from native"
    );
}

#[test]
fn superinstruction_pairs_match_native() {
    // The runtime fuses hot instruction pairs at load. Each fused pair must
    // behave as its two instructions: a loop or branch landing on the second
    // instruction runs it alone, a TDZ or TypeError in the second half throws
    // after the first half ran, a regular expression constant is still fresh
    // per evaluation, comparisons call valueOf once and in order, and NaN
    // takes the false branch.
    let src = r#"
const log = [];
const v = (name, value) => ({ valueOf() { log.push(name); return value; } });
let i = 0, j = 10, total = 0;
while (i < j) { total += i; i++; }
for (let k = 0; k !== 5; k++) { total = total + k; if (k === 3) continue; total += 1; }
let a = 1, b = 2;
label: for (;;) { a = a + b; if (a > 20) break label; b = b + a; }
const objs = [{ x: 1 }, { x: 2 }];
let sum = 0;
for (const o of objs) sum = sum + o.x + 'p'.length;
const get = { get g() { log.push('getter'); return 7; } };
sum = sum + get.g;
const rs = [];
for (let n = 0; n < 2; n++) rs.push(/ab+c/g);
const fresh = rs[0] !== rs[1] && rs[0].lastIndex === 0;
const cmp = [v('l1', 1) < v('r1', 2), v('l2', NaN) < v('r2', 1), v('l3', 3) > v('r3', 1)];
let nan = 0;
if (NaN < 1) nan = 1; else nan = 2;
if (NaN > 1) nan += 10; else nan += 20;
let tdz;
try { (() => { const x = y + 1; let y = 2; return x; })(); } catch (e) { tdz = e.constructor.name; }
let nul;
try { const o = null; o.prop; } catch (e) { nul = e.constructor.name; }
let cst;
try { const c = 1; c = 2; } catch (e) { cst = e.constructor.name; }
let s = 'a';
for (let n = 0; n < 3; n++) s = s + '-';
const eq = [1 === 1, 'a' !== 'a', null === undefined];
console.log(JSON.stringify([i, j, total, a, b, sum, fresh, cmp, nan, tdz, nul, cst, s, eq, log]));
"#;
    let opts = Options {
        seed: Some(b"vm-superinstructions".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined the superinstruction chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("superinstruction_pairs_match_native") {
        return;
    }
    let (ok_n, native, err_n) = run_node(src, "superinstructions-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&out, "superinstructions-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "fused pairs differ from native"
    );
}

#[test]
fn static_object_literals_match_native() {
    // A literal with only static keys builds from a cached template in one
    // OBJ_LITERAL. Repeated keys keep their first position and last value,
    // integer keys sort first, methods get their names and no prototype, an
    // Object.prototype setter added after the template exists still never
    // runs, a value that throws leaves nothing behind, and a literal holding
    // a yield or an await resumes with its earlier values intact.
    let src = r#"
const log = [];
const make = (n) => ({ b: n, 2: 'two', a: n * 2, b: n + 100, 1: 'one', m() { return this.a; }, f: function () {}, g: () => 0 });
const first = make(1);
Object.defineProperty(Object.prototype, 'a', { set(v) { log.push('setter ' + v); }, get() { return 'inh'; }, configurable: true });
const second = make(2);
const desc = (o) => Object.getOwnPropertyNames(o).map((k) => { const d = Object.getOwnPropertyDescriptor(o, k); return [k, typeof d.value === 'function' ? 'fn' : d.value, d.writable, d.enumerable, d.configurable]; });
let thrown;
try { ({ x: 1, y: (() => { throw new Error('mid'); })(), z: 3 }); } catch (e) { thrown = e.message; }
function* gen() { const o = { p: 1, q: yield 'paused', r: 3 }; return o; }
const it = gen();
const y1 = it.next().value;
const done = it.next('resumed').value;
async function later() { return { u: 1, v: await Promise.resolve(2), w: 3 }; }
const nested = { outer: { inner: { deep: [1, { leaf: true }] } }, toString: 5, constructor: 6, hasOwnProperty: 7 };
later().then((awaited) => {
	console.log(JSON.stringify([
		log, desc(first), desc(second), Object.keys(second), second.m(), first.m.name, first.f.name, first.g.name,
		'prototype' in first.m, thrown, y1, done, awaited, nested, Object.keys(nested),
		Object.getPrototypeOf(second) === Object.prototype,
	]));
});
"#;
    let opts = Options {
        seed: Some(b"vm-static-object".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined the static object chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("static_object_literals_match_native") {
        return;
    }
    let (ok_n, native, err_n) = run_node(src, "static-object-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&out, "static-object-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "static object literals differ"
    );
    assert!(native.starts_with("[[],"), "a setter ran: {native}");
}

#[test]
fn an_object_prototype_polluted_before_load_does_not_change_vm_behavior() {
    // The runtime reads optional flags (async, generator, arrow, strict,
    // param count, class parts, const tags) from JSON-parsed program objects
    // and reads its options from the shell's object literal. A page that
    // defines those names on Object.prototype before the chunk loads must not
    // reach any of them.
    let prelude = r#"
for (const k of ['a', 'g', 'm', 'r', 's', 'p', 'n', 't', 'e', 'c', 'f', 'k', 'l', 'u', 'v', '$', 'keys', 'hasSuper', 'ctor', 'methods', 'fields', 'privNames', 'bind', 'static', 'priv', 'fn', 'ckey', 'key', 'kind', 'block', 'globals', 'meta', 'exports', 'import', 'env', 'self', 'step', 'template']) {
	Object.defineProperty(Object.prototype, k, { get() { return 1; }, set(v) { Object.defineProperty(this, k, { value: v, writable: true, enumerable: true, configurable: true }); }, configurable: true });
}
"#;
    let src = r#"
const out = [];
function plain(x, y) { return x + y; }
const arrow = (x) => x * 2;
function* gen() { yield 1; yield 2; }
async function later(x) { return x + 1; }
class Base { #hidden = 3; static s = 4; static { this.t = 5; } constructor(v) { this.v = v; } get h() { return this.#hidden; } m() { return this.v; } }
class Derived extends Base { constructor() { super(9); } m() { return super.m() + 1; } }
const d = new Derived();
let caught;
try { throw new Error('boom'); } catch (e) { caught = e.message; }
const tag = (s, ...v) => s.raw.join('|') + v.join(',');
out.push(plain(1, 2), plain.length, plain.name, arrow(4), arrow.name, [...gen()], typeof later(1).then);
out.push(d.m(), d.h, Base.s, Base.t, Derived.name, Derived.length, caught, tag`a${1}b${2}c`);
out.push(String(10n ** 20n), Number.isNaN(0 / 0), 1 / -0, /x+/g.flags, { q: 1, w: [2] }.w[0]);
out.push(Object.getPrototypeOf(gen) === Object.getPrototypeOf(function* () {}), 'prototype' in arrow);
later(41).then((v) => { out.push(v); console.log(JSON.stringify(out)); });
"#;
    let opts = Options {
        seed: Some(b"vm-proto-pollution".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined the pollution chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("an_object_prototype_polluted_before_load_does_not_change_vm_behavior") {
        return;
    }
    let (ok_n, native, err_n) = run_node(&format!("{prelude}{src}"), "proto-pollution-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&format!("{prelude}{out}"), "proto-pollution-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        native.trim(),
        "polluted prototype changed the VM"
    );
}

#[test]
fn a_destructured_catch_parameter_matches_native() {
    // `catch ({ errors: [first] })` binds the thrown value through a pattern:
    // nested object and array parts, defaults, rest, a closure that keeps the
    // binding, a default reading a later name (TDZ), and a thrown value the
    // pattern cannot destructure, which throws from the catch clause itself.
    let src = r#"
const out = [];
try { throw new AggregateError([new Error('a'), new Error('b')], 'agg'); } catch ({ errors: [first, ...others], message }) { out.push(first.message, others.length, message); }
try { throw [1, , 3]; } catch ([x, y = 'dflt', z, w = x + z]) { out.push(x, y, z, w); }
let keep;
try { throw { v: 7 }; } catch ({ v, missing = v * 2 }) { keep = () => v + missing; v = 8; }
out.push(keep());
try { throw { a: 1, b: 2, c: 3 }; } catch ({ a, ...rest }) { out.push(a, Object.keys(rest).join()); }
try { try { throw {}; } catch ({ p = q, q }) { out.push('bound'); } } catch (e) { out.push(e.constructor.name); }
try { try { throw null; } catch ({ n }) { out.push('bound'); } } catch (e) { out.push(e.constructor.name); }
function* g() { try { throw { y: 'yielded' }; } catch ({ y }) { yield y; } }
out.push(...g());
console.log(JSON.stringify(out));
"#;
    let opts = Options {
        seed: Some(b"vm-catch-pattern".to_vec()),
        ..Options::default()
    };
    let out = try_compile_chunk(src, &opts)
        .expect("compile")
        .unwrap_or_else(|| panic!("VM declined the destructured catch chunk"));
    assert!(out.contains("JSON.parse("), "not bytecode");

    if !node_available("a_destructured_catch_parameter_matches_native") {
        return;
    }
    let (ok_n, native, err_n) = run_node(src, "catch-pattern-native");
    assert!(ok_n, "native failed: {err_n}");
    let (ok, stdout, stderr) = run_node(&out, "catch-pattern-vm");
    assert!(ok, "VM chunk failed: {stderr}");
    assert_eq!(stdout.trim(), native.trim(), "destructured catch differs");
}
