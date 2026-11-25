//! Native parity for the text of the TypeErrors a VM chunk throws: calling a
//! non-function or non-constructor, reading a property of null or undefined,
//! array and object destructuring of a bad value, `yield*` and spread of a
//! value that is not iterable, the iterator protocol's method and result
//! checks, class constructors, and private members, plus the ReferenceError
//! of a temporal dead zone read, which names the binding, and the class
//! heritage and super constructor checks. Each case runs as a native module and as the compiled VM
//! chunk in the same Node, and the error class and the exact message must
//! agree. V8 words these messages after the source expression, so the cases
//! cover each expression form the VM labels and the forms V8 reports by type.
use std::{fs, process::Command, thread};

use estrogen_core::{
    options::Options,
    vm::{error_label_case, error_label_checker, try_compile_chunk_with_kind},
};

/// Each body runs at module top level inside `try`, after [`FIXTURES`]; the
/// catch records the error. A body may use `await`.
const CASES: &[(&str, &str)] = &[
    // Calls of a value that is not a function.
    ("call-ident", "const x = 1; x();"),
    ("call-undefined-ident", "let x; x();"),
    ("call-global", "globalThis.nope = 3; nope();"),
    ("call-member", "const a = {}; a.b();"),
    ("call-member-chain", "const a = { b: {} }; a.b.c();"),
    ("call-computed-ident", "const a = {}, k = 'q'; a[k]();"),
    ("call-computed-string", "const a = {}; a['q']();"),
    ("call-computed-string-space", "const a = {}; a['q r']();"),
    ("call-computed-numeric-string", "o['0']();"),
    ("call-computed-template", "o[`k`]();"),
    ("call-computed-number", "const a = {}; a[0]();"),
    ("call-computed-fraction", "o[1.5]();"),
    ("call-computed-exponent", "o[1e21]();"),
    ("call-computed-negative", "o[-1]();"),
    ("call-computed-member", "const a = {}, r = { k: 'q' }; a[r.k]();"),
    ("call-computed-call", "const a = {}, k = () => 'q'; a[k()]();"),
    ("call-optional-member", "const a = {}; a?.b();"),
    ("call-optional-chain", "const a = { b: {} }; a?.b.c();"),
    ("call-optional-computed", "const a = {}, k = 'q'; a?.[k]();"),
    ("call-optional-call", "o.g?.();"),
    ("call-optional-inner", "o.p?.[k]();"),
    ("call-paren", "const a = {}; (a.b)();"),
    ("call-sequence", "const a = {}; (0, a.b)();"),
    ("call-sequence-three", "(0, x, num)();"),
    ("call-spread", "const a = {}; a.b(...[1]);"),
    ("call-args", "const a = {}; a.b(1, 'two');"),
    ("call-result", "const f = () => 1; f()();"),
    ("call-result-args", "const f = () => 1; f(1, 2)(3);"),
    ("call-result-member", "const a = { b: () => ({}) }; a.b().c();"),
    ("call-member-result", "const a = { b: () => 5 }; a.b()();"),
    ("call-construct-member", "new K().p();"),
    ("call-this-member", "const o = { m() { this.z(); } }; o.m();"),
    ("call-this", "const o = { m() { this(); } }; o.m();"),
    ("call-string-value", "const a = { b: 'str' }; a.b();"),
    ("call-literal-string", "'abc'();"),
    ("call-literal-empty-string", "''();"),
    ("call-literal-number", "(5)();"),
    ("call-literal-negative", "(-1)();"),
    ("call-literal-null", "null();"),
    ("call-literal-bigint", "(1n)();"),
    ("call-undefined", "undefined();"),
    ("call-array", "[1, x]();"),
    ("call-array-spread-hole", "[, ...[num]]();"),
    ("call-object", "({ a: 1, b })();"),
    ("call-empty-object", "({})();"),
    ("call-regexp", "/x/gi();"),
    ("call-template", "`t`();"),
    ("call-template-substitutions", "`${num}-${x}`();"),
    ("call-binary", "(num + num)();"),
    ("call-binary-nary", "(num + num + num)();"),
    ("call-binary-mixed", "(num - num + num)();"),
    ("call-inequality", "(num !== x)();"),
    ("call-in", "('p' in o)();"),
    ("call-logical", "(nul || num)();"),
    ("call-logical-nary", "(num && num && num)();"),
    ("call-coalesce", "(nul ?? num)();"),
    ("call-unary", "(-num)();"),
    ("call-typeof", "(typeof num)();"),
    ("call-void", "(void 0)();"),
    ("call-update", "let n = 1; (n++)();"),
    ("call-assignment", "let n; (n = 1)();"),
    ("call-member-assignment", "(o.z = 1)();"),
    ("call-conditional", "(num ? num : x)();"),
    ("call-tagged-result", "const t = () => 1; t`x`();"),
    ("call-in-function", "function f(g) { return g(); } f(7);"),
    ("call-in-arrow", "const f = (o) => o.run(); f({});"),
    ("call-private", "class C { #p = 1; m() { this.#p(); } } new C().m();"),
    (
        "call-super",
        "class A {} class B extends A { m() { super.m(); } } new B().m();",
    ),
    ("tagged-ident", "const t = 3; t``;"),
    ("tagged-member", "const o = {}; o.t`x${1}`;"),
    // Constructor calls.
    ("new-ident", "const X = 1; new X();"),
    ("new-no-args", "const X = 1; new X;"),
    ("new-member", "const a = { b: 2 }; new a.b();"),
    ("new-member-chain", "new o.p.q();"),
    ("new-computed", "const a = {}, k = 'q'; new a[k]();"),
    ("new-arrow", "const X = () => 1; new X();"),
    ("new-method", "new o.m();"),
    ("new-async", "new (async function () {})();"),
    ("new-generator", "new (function* () {})();"),
    ("new-call-result", "new (fx())();"),
    ("new-spread", "const X = {}; new X(...[1]);"),
    ("new-spread-arrow", "new fx(...[1]);"),
    (
        "new-own-type-error",
        "class T { constructor() { throw new TypeError('own text'); } } new T();",
    ),
    // Property reads of null and undefined.
    ("read-undefined", "let a; a.b;"),
    ("read-null", "const a = null; a.b;"),
    ("read-nested", "const a = {}; a.b.c;"),
    ("read-computed-string", "let a; const k = 'b'; a[k];"),
    ("read-computed-number", "let a; a[0];"),
    ("read-computed-number-var", "let a; const k = 3; a[k];"),
    ("read-computed-symbol", "let a; const s = Symbol('q'); a[s];"),
    ("read-computed-iterator", "let a; a[Symbol.iterator];"),
    ("read-computed-object", "let a; a[{}];"),
    ("read-then-call", "let a; a.b();"),
    ("read-optional-then", "x?.y.z();"),
    ("write-undefined", "let a; a.b = 1;"),
    ("write-computed", "let a; a[2] = 1;"),
    // Array destructuring of a value that is not iterable.
    ("array-ident-number", "const x = 1; const [a] = x;"),
    ("array-ident-undefined", "let x; const [a] = x;"),
    ("array-ident-null", "const x = null; const [a] = x;"),
    ("array-ident-object", "const x = {}; const [a] = x;"),
    ("array-ident-uncallable", "const [a] = bad;"),
    ("array-ident-bad-result", "const [a] = bad2;"),
    ("array-literal-null", "const [a] = null;"),
    ("array-literal-undefined", "const [a] = undefined;"),
    ("array-literal-number", "const [a] = 5;"),
    ("array-literal-bigint", "const [a] = 5n;"),
    ("array-literal-regexp", "const [a] = /x/;"),
    ("array-literal-object", "const [a] = { a: 1 };"),
    ("array-function", "const [a] = function () {};"),
    ("array-arrow", "const [a] = () => 1;"),
    ("array-class", "const [a] = class {};"),
    ("array-unary", "const [a] = -num;"),
    ("array-void", "const [a] = void 0;"),
    ("array-conditional", "const [a] = num ? x : y;"),
    ("array-await", "const [a] = await x;"),
    ("array-this", "const [a] = this;"),
    ("array-paren", "const [a] = (x);"),
    ("array-sequence", "const [a] = (0, x);"),
    ("array-logical", "const [a] = x || y;"),
    ("array-assignment", "let z; const [a] = z = x;"),
    ("array-member-undefined", "const o = {}; const [a] = o.p;"),
    ("array-member-object", "const o = { p: {} }; const [a] = o.p;"),
    ("array-member-null", "const [a] = o.n;"),
    ("array-computed", "const [a] = o[k];"),
    ("array-optional", "const [a] = x?.y;"),
    ("array-call", "const f = () => ({}); const [a] = f();"),
    ("array-call-null", "const [a] = (() => null)();"),
    ("array-method-call", "const [a] = o.m();"),
    ("array-call-result-call", "const [a] = h()();"),
    ("array-call-result-call-args", "const [a] = h(1)(2);"),
    ("array-call-result-call-three", "const hh = () => h; const [a] = hh()()();"),
    ("array-call-result-call-null", "const z = () => () => null; const [a] = z()();"),
    ("array-call-result-not-function", "const [a] = q()();"),
    ("array-call-inner-not-function", "const [a] = g()();"),
    ("array-method-call-result-call", "const [a] = o.h()();"),
    ("array-method-call-result-not-function", "const [a] = o.q()();"),
    ("array-tagged-result-call", "const t = () => f; const [a] = t``();"),
    ("array-construct-result-call", "const [a] = new h()();"),
    ("array-assign-call-result-call", "let a; [a] = h()();"),
    ("array-assign-call-result-not-function", "let a; [a] = q()();"),
    ("array-param-default-call-call", "function w([a] = h()()) {} w();"),
    ("array-tagged", "const [a] = f``;"),
    ("array-construct", "const [a] = new K();"),
    ("array-construct-member", "const [a] = new o.K();"),
    ("array-call-not-function", "const [a] = g();"),
    ("array-method-not-function", "const [a] = o.g();"),
    ("array-paren-call-not-function", "const [a] = (g());"),
    ("array-construct-not-constructor", "const [a] = new g();"),
    ("array-let", "const x = {}; let [a, b] = x;"),
    ("array-var", "var [a] = x;"),
    ("array-second-declarator", "const q = 1, [a] = x;"),
    ("array-default", "const [a = 1] = x;"),
    ("array-rest", "const [...a] = x;"),
    ("array-hole", "const [, a] = x;"),
    ("array-assign", "let a, b; const x = {}; [a, b] = x;"),
    ("array-assign-null", "let a, b; const x = null; [a, b] = x;"),
    ("array-assign-call-not-function", "let a; [a] = g();"),
    ("array-nested-assign", "let a, z; z = [a] = x;"),
    ("array-nested", "const x = [1]; const [[a]] = x;"),
    ("array-nested-object", "const x = { p: 1 }; const { p: [a] } = x;"),
    ("array-nested-object-null", "const { p: [a] } = { p: null };"),
    ("array-nested-object-second", "const { z, p: [a] } = { z: 1, p: 1 };"),
    ("array-nested-object-ident", "const { z, p: [a] } = x;"),
    ("array-nested-object-default", "const { p: [a] = 1 } = { p: 2 };"),
    ("array-nested-object-assign", "let a; ({ p: [a] } = { p: null });"),
    ("array-nested-deep", "const { p: { q: [a] } } = { p: { q: 1 } };"),
    ("array-nested-in-nested-array", "const { p: [[a]] } = { p: [1] };"),
    ("array-param-number", "function f([a]) {} f(1);"),
    ("array-param-undefined", "function f([a]) {} f();"),
    ("array-param-null", "function f([a]) {} f(null);"),
    ("array-param-second", "function f(q, [a]) {} f(1, x);"),
    ("array-param-arrow", "const f = ([a]) => a; f({});"),
    ("array-param-default", "function f([a] = 1) {} f();"),
    ("array-param-default-call", "function h([a] = f()) {} h();"),
    ("array-param-default-construct", "function h([a] = new K()) {} h();"),
    ("array-param-default-ident", "function h([a] = x) {} h();"),
    ("array-param-default-not-function", "function h([a] = g()) {} h();"),
    ("array-param-nested-object", "function h({ p: [a] }) {} h({ p: 1 });"),
    (
        "array-param-nested-object-null",
        "function h({ p: [a] }) {} h({ p: null });",
    ),
    ("array-catch", "try { throw 1; } catch ([a]) {}"),
    ("array-catch-nested-object", "try { throw { p: 1 }; } catch ({ p: [a] }) {}"),
    ("for-of-array-pattern", "for (const [a] of [1]) {}"),
    ("for-of-array-pattern-null", "for (const [a] of [null]) {}"),
    ("for-of-array-pattern-let", "for (let [a, b] of [x]) {}"),
    ("for-of-array-pattern-var", "for (var [a] of [1]) {}"),
    ("for-of-array-pattern-assign", "let a; for ([a] of [1]) {}"),
    ("for-of-nested-object", "for (const { p: [a] } of [{ p: 1 }]) {}"),
    (
        "for-await-array-pattern",
        "await (async () => { for await (const [a] of [1]) {} })();",
    ),
    // for-of subjects.
    ("for-of-ident", "for (const a of x) {}"),
    ("for-of-member", "for (const a of o.p) {}"),
    ("for-of-member-null", "for (const a of o.n) {}"),
    ("for-of-computed", "for (const a of o[k]) {}"),
    ("for-of-call", "for (const a of f()) {}"),
    ("for-of-method-call", "for (const a of o.m()) {}"),
    ("for-of-paren-callee", "for (const a of (o.m)()) {}"),
    ("for-of-tagged", "for (const a of f``) {}"),
    ("for-of-construct", "for (const a of new K()) {}"),
    ("for-of-sequence", "for (const a of (0, x)) {}"),
    ("for-of-logical", "for (const a of x || y) {}"),
    ("for-of-coalesce", "for (const a of x ?? y) {}"),
    ("for-of-conditional", "for (const a of num ? x : y) {}"),
    ("for-of-optional-call", "for (const a of f?.()) {}"),
    ("for-of-optional-method", "for (const a of o?.m()) {}"),
    ("for-of-optional-member", "for (const a of x?.y) {}"),
    ("for-of-update", "let n = 1; for (const a of n++) {}"),
    ("for-of-assignment", "let z; for (const a of z = x) {}"),
    ("for-of-array-index", "for (const a of [x][0]) {}"),
    ("for-of-object", "for (const a of { a: 1 }) {}"),
    ("for-of-bad-result", "for (const a of bad2) {}"),
    ("for-of-call-not-function", "for (const a of g()) {}"),
    ("for-of-call-result-call", "for (const a of h()()) {}"),
    ("for-of-method-call-result-call", "for (const a of o.h()()) {}"),
    ("for-of-call-result-member", "for (const a of h().x) {}"),
    ("for-of-call-result-not-function", "for (const a of q()()) {}"),
    ("for-of-call-inner-not-function", "for (const a of g()()) {}"),
    (
        "for-await-call-result-call",
        "await (async () => { for await (const a of h()()) {} })();",
    ),
    (
        "for-await-call-result-not-function",
        "await (async () => { for await (const a of q()()) {} })();",
    ),
    ("for-of-method-not-function", "for (const a of o.g()) {}"),
    ("for-of-construct-not-constructor", "for (const a of new g()) {}"),
    // for-await subjects.
    ("for-await-ident", "await (async () => { for await (const a of x) {} })();"),
    ("for-await-null", "await (async () => { for await (const a of nul) {} })();"),
    ("for-await-member", "await (async () => { for await (const a of o.p) {} })();"),
    ("for-await-call", "await (async () => { for await (const a of f()) {} })();"),
    ("for-await-method-call", "await (async () => { for await (const a of o.m()) {} })();"),
    ("for-await-construct", "await (async () => { for await (const a of new K()) {} })();"),
    ("for-await-logical", "await (async () => { for await (const a of x || y) {} })();"),
    ("for-await-uncallable", "await (async () => { for await (const a of bad) {} })();"),
    ("for-await-bad-result", "await (async () => { for await (const a of bad2) {} })();"),
    (
        "for-await-bad-async-result",
        "await (async () => { for await (const a of { [Symbol.asyncIterator]: () => 1 }) {} })();",
    ),
    ("for-await-call-not-function", "await (async () => { for await (const a of g()) {} })();"),
    ("for-await-construct-not-constructor", "await (async () => { for await (const a of new g()) {} })();"),
    // Object destructuring of null and undefined.
    ("object-literal-null", "const { a } = null;"),
    ("object-literal-undefined", "const { a } = undefined;"),
    ("object-ident-null", "const x = null; const { a } = x;"),
    ("object-ident-undefined", "let x; const { a } = x;"),
    ("object-member-undefined", "const o = {}; const { a } = o.p;"),
    ("object-member-chain", "const { a } = o.p.q;"),
    ("object-call-null", "const f = () => null; const { a } = f();"),
    ("object-method-call-null", "const o = { mn: () => null }; const { a } = o.mn();"),
    ("object-sequence", "const { a } = (0, nul);"),
    ("object-logical", "const { a } = nul || nul;"),
    ("object-coalesce", "const { a } = nul ?? undefined;"),
    ("object-optional", "const { a } = o?.n;"),
    ("object-void", "const { a } = void 0;"),
    ("object-two-properties", "const { a, b } = nul;"),
    ("object-rename", "const x = null; const { a: b } = x;"),
    ("object-number-key", "const x = null; const { 0: a } = x;"),
    ("object-string-key", "const x = null; const { 'a b': a } = x;"),
    ("object-computed-key", "const x = null; const k = 'z'; const { [k]: b } = x;"),
    ("object-computed-string-key", "const { ['a']: a } = nul;"),
    ("object-computed-rest", "const { [k]: a, ...r } = nul;"),
    ("object-empty", "const x = null; const {} = x;"),
    ("object-rest", "const x = null; const { ...r } = x;"),
    ("object-rest-after", "const { a, ...r } = nul;"),
    ("object-default", "const x = null; const { a = 1 } = x;"),
    ("object-default-first", "const { a = 1, b } = nul;"),
    ("object-default-second", "const { a, b = 1 } = nul;"),
    ("object-nested-first", "const { a: { b } } = nul;"),
    ("object-let", "let { a } = nul;"),
    ("object-var", "var { a } = nul;"),
    ("object-second-declarator", "const q = 1, { a } = nul;"),
    ("object-assign", "let a; const x = null; ({ a } = x);"),
    ("object-assign-rename", "let b; ({ a: b } = nul);"),
    ("object-assign-default", "let a; ({ a = 2 } = nul);"),
    ("object-assign-member", "({ a: o.z } = nul);"),
    ("object-assign-empty", "({} = nul);"),
    ("object-assign-rest", "let a; ({ ...a } = nul);"),
    ("object-assign-nested", "let a, z; z = { a } = nul;"),
    ("object-param-null", "function f({ a }) {} f(null);"),
    ("object-param-undefined", "function f({ a }) {} f();"),
    ("object-param-empty", "function f({}) {} f(nul);"),
    ("object-param-computed", "function f({ [k]: a }) {} f(nul);"),
    ("object-param-rest", "function f({ ...a }) {} f(nul);"),
    ("object-param-default-property", "function f({ a = 1 }) {} f(nul);"),
    ("object-param-second", "function f(q, { a }) {} f(1, nul);"),
    ("object-param-arrow", "const f = ({ a }) => a; f(nul);"),
    ("object-param-method", "class C { m({ a }) {} } new C().m(nul);"),
    ("object-param-default-null", "function f({ a } = null) {} f();"),
    ("object-param-default-empty", "function f({} = null) {} f();"),
    ("object-param-nested", "function f({ p: {} }) {} f({ p: null });"),
    ("object-for-of-head", "for (const { a } of [nul]) {}"),
    ("object-for-of-head-empty", "for (const {} of [nul]) {}"),
    ("object-for-of-head-let", "for (let { a } of [nul]) {}"),
    ("object-for-of-head-assign", "let a; for ({ a } of [nul]) {}"),
    ("object-for-of-head-assign-empty", "for ({} of [nul]) {}"),
    ("object-for-of-head-nested", "for (const { p: {} } of [{ p: null }]) {}"),
    ("object-for-of-subject", "for (const { a } of [null]) {}"),
    ("object-for-await-head", "await (async () => { for await (const { a } of [nul]) {} })();"),
    ("object-catch", "try { throw null; } catch ({ a }) {}"),
    ("object-catch-empty", "try { throw null; } catch ({}) {}"),
    ("object-catch-rest", "try { throw null; } catch ({ ...a }) {}"),
    ("object-nested-undefined", "const x = {}; const { p: { a } } = x;"),
    ("object-nested-null", "const x = { p: null }; const { p: { a } } = x;"),
    ("object-nested-empty", "const { p: {} } = { p: null };"),
    ("object-nested-empty-second", "const { z, p: {} } = { z: 1, p: null };"),
    ("object-nested-empty-computed-outer", "const { [k]: {} } = { p: null };"),
    ("object-nested-computed", "const { p: { [k]: a } } = { p: null };"),
    ("object-nested-rest", "const { p: { ...a } } = { p: null };"),
    ("object-nested-deep-empty", "const { p: { q: {} } } = { p: { q: null } };"),
    ("object-nested-assign-empty", "({ p: {} } = { p: null });"),
    ("object-in-array", "const [{ a }] = [null];"),
    ("object-in-array-empty", "const [{}] = [null];"),
    ("object-in-array-rest", "const [{ ...a }] = [null];"),
    ("object-in-array-default", "const [{ a } = null] = [];"),
    ("object-in-array-default-empty", "const [{} = null] = [];"),
    ("object-nested-default", "const { p: { a } = nul } = { p: undefined };"),
    ("object-assign-in-array", "let a; for ([{ a }] of [[null]]) {}"),
    // yield* on a value that is not iterable.
    ("yield-star-number", "function* g() { yield* 5; } g().next();"),
    ("yield-star-ident", "function* g() { const x = {}; yield* x; } g().next();"),
    ("yield-star-undefined", "function* g() { let x; yield* x; } g().next();"),
    ("yield-star-null", "function* g() { yield* null; } g().next();"),
    ("yield-star-boolean", "function* q() { yield* true; } q().next();"),
    ("yield-star-function", "function* q() { yield* function () {}; } q().next();"),
    ("yield-star-bigint", "function* q() { yield* 5n; } q().next();"),
    ("yield-star-paren", "function* q() { yield* (x); } q().next();"),
    ("yield-star-this", "const w = { *q() { yield* this; } }; w.q().next();"),
    ("yield-star-uncallable", "function* q() { yield* bad; } q().next();"),
    ("yield-star-bad-result", "function* q() { yield* bad2; } q().next();"),
    ("yield-star-member", "function* g() { const o = {}; yield* o.p; } g().next();"),
    ("yield-star-member-null", "function* q() { yield* o.n; } q().next();"),
    ("yield-star-computed", "function* q() { yield* o[k]; } q().next();"),
    ("yield-star-index", "function* q() { yield* [x][0]; } q().next();"),
    ("yield-star-call", "function* g() { const f = () => 1; yield* f(); } g().next();"),
    ("yield-star-construct", "function* q() { yield* new K(); } q().next();"),
    ("yield-star-sequence", "function* q() { yield* (0, x); } q().next();"),
    ("yield-star-unary", "function* q() { yield* -num; } q().next();"),
    ("yield-star-conditional", "function* q() { yield* num ? x : y; } q().next();"),
    ("yield-star-logical", "function* q() { yield* x || y; } q().next();"),
    ("yield-star-optional", "function* q() { yield* x?.y; } q().next();"),
    ("yield-star-call-not-function", "function* q() { yield* g(); } q().next();"),
    (
        "yield-star-construct-not-constructor",
        "function* q() { yield* new g(); } q().next();",
    ),
    (
        "async-yield-star-number",
        "async function* g() { yield* 5; } await g().next();",
    ),
    (
        "async-yield-star-ident",
        "async function* g() { const x = {}; yield* x; } await g().next();",
    ),
    (
        "async-yield-star-undefined",
        "async function* g() { let x; yield* x; } await g().next();",
    ),
    (
        "async-yield-star-null",
        "async function* g() { yield* null; } await g().next();",
    ),
    (
        "async-yield-star-member",
        "async function* g() { const o = {}; yield* o.p; } await g().next();",
    ),
    (
        "async-yield-star-member-object",
        "async function* q() { yield* o.p; } await q().next();",
    ),
    (
        "async-yield-star-member-null",
        "async function* q() { yield* o.n; } await q().next();",
    ),
    (
        "async-yield-star-call",
        "async function* q() { yield* f(); } await q().next();",
    ),
    (
        "async-yield-star-uncallable",
        "async function* q() { yield* bad; } await q().next();",
    ),
    (
        "async-yield-star-bad-result",
        "async function* q() { yield* bad2; } await q().next();",
    ),
    (
        "async-yield-star-async-uncallable",
        "async function* q() { yield* { [Symbol.asyncIterator]: 1 }; } await q().next();",
    ),
    (
        "async-yield-star-async-bad-result",
        "async function* q() { yield* { [Symbol.asyncIterator]: () => 1 }; } await q().next();",
    ),
    (
        "async-yield-star-call-not-function",
        "async function* q() { yield* g(); } await q().next();",
    ),
    (
        "async-yield-star-construct-not-constructor",
        "async function* q() { yield* new g(); } await q().next();",
    ),
    (
        "async-yield-star-caught",
        "async function* q() { try { yield* o.p; } catch (e) { yield e.message; } } const r = await q().next(); throw new TypeError(r.value);",
    ),
    (
        "yield-star-in-try",
        "function* w() { try { yield* o.p; } catch (e) { throw e; } } w().next();",
    ),
    (
        "yield-star-in-try-finally",
        "function* w() { try { yield* o.p; } finally {} } w().next();",
    ),
    (
        "yield-star-in-try-catch-finally",
        "function* w() { try { yield* o.p; } catch (e) { throw e; } finally {} } w().next();",
    ),
    (
        "yield-star-in-catch",
        "function* w() { try { throw 1; } catch (e) { yield* o.p; } } w().next();",
    ),
    (
        "yield-star-in-catch-with-finally",
        "function* w() { try { throw 1; } catch (e) { yield* o.p; } finally {} } w().next();",
    ),
    (
        "yield-star-in-finally",
        "function* w() { try {} finally { yield* o.p; } } w().next();",
    ),
    (
        "yield-star-in-nested-try",
        "function* w() { try { try { yield* o.p; } catch (e) { throw e; } } catch (e) { throw e; } } w().next();",
    ),
    (
        "yield-star-in-try-for-of",
        "function* w() { try { for (const a of [1]) { yield* o.p; } } catch (e) { throw e; } } w().next();",
    ),
    (
        "yield-star-in-try-ident",
        "function* w() { try { yield* x; } catch (e) { throw e; } } w().next();",
    ),
    (
        "yield-star-in-try-call-not-function",
        "function* w() { try { yield* g(); } catch (e) { throw e; } } w().next();",
    ),
    (
        "yield-star-in-try-construct",
        "function* w() { try { yield* new q(); } catch (e) { throw e; } } w().next();",
    ),
    (
        "yield-star-in-try-inner-function",
        "function* w() { try { const v = function* () { yield* o.p; }; yield* v(); } catch (e) { throw e; } } w().next();",
    ),
    (
        "async-yield-star-in-try",
        "async function* w() { try { yield* o.p; } catch (e) { throw e; } } await w().next();",
    ),
    (
        "async-yield-star-in-try-catch-finally",
        "async function* w() { try { yield* f(); } catch (e) { throw e; } finally {} } await w().next();",
    ),
    // V8 folds literal operands while it parses, and prints the result.
    ("fold-add", "(1 + 2)();"),
    ("fold-concat", "('a' + 'b')();"),
    ("fold-concat-three", "('a' + 'b' + 'c')();"),
    ("fold-power", "(2 ** 10)();"),
    ("fold-divide-zero", "(1 / 0)();"),
    ("fold-shift", "(1 << 3)();"),
    ("fold-negate-paren", "(-(1))();"),
    ("fold-not", "(!0)();"),
    ("fold-bitwise-not", "(~5)();"),
    ("fold-right-operand", "(num + (1 + 2))();"),
    ("fold-computed-key", "o['a' + 'b']();"),
    ("nary-paren", "((num + num) + num)();"),
    ("nary-literal-tail", "(num + 1 + 2)();"),
    ("array-plus-literal", "const [a] = +1;"),
    ("array-plus-folded", "const [a] = +(1 + 2);"),
    ("array-plus-string", "const [a] = +'1';"),
    ("array-negate-negative", "const [a] = -(-1);"),
    ("array-binary", "const [a] = num + 1;"),
    ("yield-star-binary", "function* w() { yield* (num + 1); } w().next();"),
    ("yield-star-compare", "function* w() { yield* (num == 1); } w().next();"),
    ("yield-star-folded", "function* w() { yield* (1 + 2); } w().next();"),
    ("yield-star-folded-unary", "function* w() { yield* -(-1); } w().next();"),
    ("yield-star-not", "function* w() { yield* !num; } w().next();"),
    ("yield-star-void-name", "function* w() { yield* void num; } w().next();"),
    ("yield-star-negate-string", "function* w() { yield* -'1'; } w().next();"),
    ("yield-star-nary", "function* w() { yield* (num + 1 + 2); } w().next();"),
    ("yield-star-nary-folded-head", "function* w() { yield* (1 + 2 + num); } w().next();"),
    // A name check that sees which binding a reference resolves to.
    ("call-shadowed-function", "function v() {} { const v = 1; v(); }"),
    ("call-shadowed-arrow", "const v = () => 1; function t() { const v = 2; v(); } t();"),
    ("call-shadowed-class", "const v = class {}; { let v = 3; v(); }"),
    ("object-nested-bare-call-result", "const { p: {} } = fx();"),
    ("object-nested-bare-call-result-null", "const { n: {} } = h();"),
    // Spread of a value that is not iterable.
    ("spread-array-ident", "[...num];"),
    ("spread-array-member", "[...o.p];"),
    ("spread-array-call", "[...f()];"),
    ("spread-array-uncallable", "[...bad];"),
    ("spread-array-bad-result", "[...bad2];"),
    ("spread-call-number", "Math.max(...num);"),
    ("spread-call-not-last", "Math.max(...num, 1);"),
    ("spread-call-after-argument", "Math.max(1, ...num);"),
    ("spread-call-null", "Math.max(...nul);"),
    ("spread-call-undefined", "let u; Math.max(...u);"),
    ("spread-method", "o.m(...o.p);"),
    ("spread-new", "new K(...num);"),
    ("spread-new-uncallable", "new K(...bad);"),
    (
        "spread-super",
        "class P { constructor() {} } class C extends P { constructor() { super(...num); } } new C();",
    ),
    (
        "spread-super-null",
        "class P { constructor() {} } class C extends P { constructor() { super(...nul); } } new C();",
    ),
    // The iterator protocol: next, throw and return methods and their results.
    (
        "spread-array-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 1 }; [...it];",
    ),
    (
        "spread-call-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 1 }; Math.max(...it);",
    ),
    (
        "spread-new-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 1 }; new K(...it);",
    ),
    (
        "spread-super-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 1 }; class P { constructor() {} } class C extends P { constructor() { super(...it); } } new C();",
    ),
    (
        "spread-array-bad-next-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return 1; } }; [...it];",
    ),
    (
        "array-bad-next-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return 1; } }; const [a] = it;",
    ),
    (
        "array-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 1 }; const [a] = it;",
    ),
    (
        "for-of-null-next-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return null; } }; for (const a of it) {}",
    ),
    (
        "for-of-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 4 }; for (const a of it) {}",
    ),
    (
        "for-of-bad-return-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { done: false }; }, return() { return 1; } }; for (const a of it) { break; }",
    ),
    (
        "for-of-return-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { done: false }; }, return: 1 }; for (const a of it) { break; }",
    ),
    (
        "yield-star-bad-next-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return 4; } }; function* w() { yield* it; } w().next();",
    ),
    (
        "yield-star-next-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next: 4 }; function* w() { yield* it; } w().next();",
    ),
    (
        "yield-star-no-throw",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; } }; function* w() { yield* it; } const v = w(); v.next(); v.throw(new Error('x'));",
    ),
    (
        "yield-star-no-throw-bad-return-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { return 1; } }; function* w() { yield* it; } const v = w(); v.next(); v.throw(new Error('x'));",
    ),
    (
        "yield-star-throw-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, throw: 1 }; function* w() { yield* it; } const v = w(); v.next(); v.throw(new Error('x'));",
    ),
    (
        "yield-star-bad-throw-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, throw() { return 2; } }; function* w() { yield* it; } const v = w(); v.next(); v.throw(new Error('x'));",
    ),
    (
        "yield-star-bad-return-result",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { return 3; } }; function* w() { yield* it; } const v = w(); v.next(); v.return(5);",
    ),
    (
        "yield-star-return-not-function",
        "const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return: 7 }; function* w() { yield* it; } const v = w(); v.next(); v.return(5);",
    ),
    // Classes and private members.
    ("class-call", "class C {} C();"),
    ("class-expression-call", "const D = class {}; D();"),
    (
        "this-before-super",
        "class P {} class C extends P { constructor() { this.a = 1; super(); } } new C();",
    ),
    (
        "derived-no-super",
        "class P {} class C extends P { constructor() {} } new C();",
    ),
    (
        "derived-return-primitive",
        "class P {} class C extends P { constructor() { return 1; } } new C();",
    ),
    (
        "super-twice",
        "class P {} class C extends P { constructor() { super(); super(); } } new C();",
    ),
    (
        "private-in-primitive",
        "class C { #p = 1; static has(v) { return #p in v; } } C.has(1);",
    ),
    (
        "private-read-foreign",
        "class C { #p = 1; static get(v) { return v.#p; } } C.get({});",
    ),
    (
        "private-write-foreign",
        "class C { #p = 1; static set(v) { v.#p = 2; } } C.set({});",
    ),
    (
        "private-static-read-foreign",
        "class C { static #s = 1; static t(v) { return v.#s; } } C.t({});",
    ),
    (
        "private-getter-only-write",
        "class C { get #a() { return 1; } static t(v) { v.#a = 1; } } C.t(new C());",
    ),
    (
        "private-setter-only-read",
        "class C { set #a(x) {} static t(v) { return v.#a; } } C.t(new C());",
    ),
    (
        "private-method-write",
        "class C { #m() {} static t(v) { v.#m = 1; } } C.t(new C());",
    ),
    // Other runtime TypeErrors.
    ("const-assign", "const a = 1; a = 2;"),
    ("in-primitive", "'a' in 1;"),
    ("instanceof-primitive", "1 instanceof 2;"),
    ("instanceof-no-prototype", "({}) instanceof Object.prototype.toString;"),
    // Reads of a lexical binding before it initializes name the binding.
    ("tdz-let-self", "let w = w;"),
    ("tdz-function-read", "function r() { return w; } r(); let w = 1;"),
    ("tdz-arrow-const", "const r = () => w; r(); const w = 1;"),
    ("tdz-typeof", "typeof w; let w;"),
    ("tdz-assign", "w = 2; let w;"),
    ("tdz-update", "w++; let w = 1;"),
    ("tdz-block", "{ w; let w; }"),
    ("tdz-switch", "switch (1) { case 0: let w = 1; case 1: w; }"),
    ("tdz-closure-in-init", "let w = (() => w)();"),
    ("tdz-destructure-default", "let [a = b, b] = [];"),
    ("tdz-for-head", "for (let i = i; ; ) {}"),
    ("tdz-for-of-head", "for (const v of [v]) {}"),
    ("tdz-loop-body", "for (const n of [1]) { n; w; let w; }"),
    ("tdz-catch-body", "try { throw 1; } catch (e) { w; let w; }"),
    ("tdz-class-declaration", "new C2(); class C2 {}"),
    ("tdz-class-heritage", "class C2 extends C2 {}"),
    ("tdz-class-computed-key", "class C2 { [C2] = 1; }"),
    ("tdz-class-method-later", "class C2 { static m() { return w; } } C2.m(); let w;"),
    ("tdz-callable-const", "r2(); const r2 = () => 1;"),
    ("tdz-param-later", "function w2(a = b, b) {} w2();"),
    ("tdz-param-self", "function w2(a = a) {} w2();"),
    ("tdz-param-destructure", "function w2({ x } = z, z) {} w2();"),
    ("tdz-param-arrow", "((a = b, b) => 0)();"),
    ("tdz-param-method", "({ m(a = b, b) {} }).m();"),
    // Classes that extend null, and heritage values V8 rejects.
    ("extends-null-new", "class A2 extends null {} new A2();"),
    ("extends-null-anonymous", "new (class extends null {})();"),
    ("extends-null-super", "class A2 extends null { constructor() { super(); } } new A2();"),
    ("extends-null-subclass", "class A2 extends null {} class B2 extends A2 {} new B2();"),
    ("extends-number", "class B2 extends 1 {}"),
    ("extends-string", "class B2 extends 'str' {}"),
    ("extends-object", "class B2 extends o {}"),
    ("extends-instance", "class B2 extends new K() {}"),
    ("extends-undefined", "class B2 extends undefined {}"),
    ("extends-symbol", "class B2 extends Symbol('s') {}"),
    ("extends-bad-prototype", "function F2() {} F2.prototype = 1; class B2 extends F2 {}"),
    ("super-target-object", "class B2 extends Object {} Object.setPrototypeOf(B2, {}); new B2();"),
    ("super-target-null-anonymous", "const B2 = [class extends Object {}][0]; Object.setPrototypeOf(B2, null); new B2();"),
    // Private brand checks name the class by its own binding only.
    ("brand-own-name", "class Q2 { #m() {} static t(v) { v.#m(); } } Q2.t({});"),
    ("brand-inferred-name", "const Q2 = class { #m() {} static t(v) { v.#m(); } }; Q2.t({});"),
];

/// Cases whose V8 message spells the name of a function or class binding. A
/// chunk that never reads `.name`, `.constructor` or `new.target` drops those
/// names from its program, error labels included, so with names dropped these
/// cases get V8's typed fallback ("object is not iterable (cannot read
/// property Symbol(Symbol.iterator))", "number 1 is not a function"). With
/// names kept they match native like every other case.
const NAME_DEPENDENT: &[&str] = &[
    "call-computed-call",
    "call-result",
    "call-result-args",
    "call-tagged-result",
    "new-arrow",
    "new-call-result",
    "new-spread-arrow",
    "array-call",
    "array-call-result-call",
    "array-call-result-call-args",
    "array-call-result-call-three",
    "array-call-result-call-null",
    "array-call-result-not-function",
    "array-construct-result-call",
    "array-assign-call-result-not-function",
    "array-param-default-call-call",
    "array-construct",
    "array-param-default-call",
    "array-param-default-construct",
    "for-of-call",
    "for-of-tagged",
    "for-of-construct",
    "for-of-optional-call",
    "for-of-call-result-call",
    "for-of-call-result-member",
    "for-of-call-result-not-function",
    "for-await-call-result-call",
    "for-await-call-result-not-function",
    "for-await-call",
    "object-call-null",
    "object-nested-bare-call-result",
    "object-nested-bare-call-result-null",
    "spread-array-call",
    "spread-new-next-not-function",
    "class-call",
    "class-expression-call",
    "tdz-class-declaration",
    "tdz-class-heritage",
    "tdz-class-computed-key",
    "tdz-callable-const",
    "extends-null-new",
    "extends-null-super",
    "extends-null-subclass",
    "extends-instance",
    "super-target-object",
    "brand-own-name",
];

/// Values the cases share. The class is read without `.constructor` or
/// `.name`, so the chunk does not opt in to keeping function names.
const FIXTURES: &str = "const kinds = { TypeError, ReferenceError, RangeError, SyntaxError, Error };\nconst x = {}, y = {}, nul = null, num = 5, k = 'p', g = 1, f = () => ({}), fx = () => 1, h = () => f, q = () => 1;\nconst o = { p: {}, n: null, g: 1, K: class {}, m() { return {}; }, h: () => f, q: () => 1 };\nconst bad = { [Symbol.iterator]: 1 }, bad2 = { [Symbol.iterator]: () => 1 };\nclass K {}\nlet result = ['no error'];\ntry {\n";
const EPILOGUE: &str = "\n} catch (e) {\n\tresult = [Object.keys(kinds).find((k) => Object.getPrototypeOf(e) === kinds[k].prototype), e.message];\n}\nconsole.log(JSON.stringify(result));\nexport {};\n";
/// Reading a `.name` makes the chunk keep its callable names.
const KEEP_NAMES: &str = "void Error.name;\n";

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-error-message-{}-{tag}.mjs",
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

/// Compile `source` to a VM chunk and run it.
fn run_vm(name: &str, source: &str, tag: &str) -> Result<String, String> {
    let options = Options {
        seed: Some(b"error-message-native-parity".to_vec()),
        ..Options::default()
    };
    let vm = try_compile_chunk_with_kind(source, &options, None, true)
        .map_err(|e| format!("compile {name}: {e}"))?
        .ok_or_else(|| format!("VM fallback {name}"))?;
    let (ok, actual, error) = node(&vm, &format!("vm-{tag}-{name}"));
    if !ok {
        return Err(format!("VM {name} failed: {error}"));
    }
    Ok(actual)
}

/// Run one case natively, then through the VM with callable names dropped and
/// with them kept. Returns a failure description, or the native output.
fn run_case(name: &str, body: &str) -> Result<String, String> {
    let source = format!("{FIXTURES}{body}{EPILOGUE}");
    let (ok, expected, error) = node(&source, &format!("native-{name}"));
    if !ok {
        return Err(format!("native {name} failed: {error}"));
    }
    let dropped = run_vm(name, &source, "dropped")?;
    let kept = run_vm(name, &format!("{KEEP_NAMES}{source}"), "kept")?;
    if kept != expected {
        return Err(format!("native {expected} vm with names kept {kept}"));
    }
    match (NAME_DEPENDENT.contains(&name), dropped == expected) {
        (false, false) => Err(format!("native {expected} vm {dropped}")),
        (true, true) => Err(format!(
            "listed as name dependent but matches native with names dropped: {expected}"
        )),
        _ => Ok(expected),
    }
}

#[test]
fn type_error_messages_match_native() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let results: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = CASES
            .chunks(CASES.len().div_ceil(4))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(name, body)| (*name, run_case(name, body)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("case thread"))
            .collect()
    });
    let mut failures = Vec::new();
    for (name, result) in results {
        match result {
            Ok(expected) => eprintln!("PASS {name}: {expected}"),
            Err(error) => {
                eprintln!("FAIL {name}: {error}");
                failures.push(name.to_string());
            }
        }
    }
    assert!(failures.is_empty(), "VM messages differ: {failures:?}");
}

/// A call or construct the program ships no label for gets its label derived
/// from the bytecode when it throws. At every site of every case, with names
/// dropped and kept, the runtime must find the label call_site.rs rendered,
/// or none where it rendered none.
#[test]
fn derived_labels_match_call_site_rendering() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let mut script = error_label_checker();
    script.push_str("const cases = [\n");
    for (name, body) in CASES {
        let source = format!("{FIXTURES}{body}{EPILOGUE}");
        for (mode, source) in [
            ("dropped", source.clone()),
            ("kept", format!("{KEEP_NAMES}{source}")),
        ] {
            let case = error_label_case(&source, "error-message-native-parity")
                .unwrap_or_else(|| panic!("{name} does not compile"));
            let tag = serde_json::to_string(&format!("{name} {mode}")).unwrap();
            script.push_str(&format!("\t[{tag}, {case}],\n"));
        }
    }
    script
        .push_str("];\nconsole.log(JSON.stringify(cases.map(([name, c]) => [name, check(c)])));\n");
    let (ok, stdout, stderr) = node(&script, "derived-labels");
    assert!(ok, "label check failed: {stderr}");
    let results: Vec<(String, serde_json::Value)> =
        serde_json::from_str(&stdout).expect("label check output");
    let mut total = std::collections::BTreeMap::<String, u64>::new();
    let mut wrong = Vec::new();
    for (name, result) in results {
        for (ship, n) in result["count"].as_object().expect("counts") {
            *total.entry(ship.clone()).or_default() += n.as_u64().unwrap_or(0);
        }
        if result["wrong"] != 0 {
            wrong.push(format!("{name}: {}", result["bad"]));
        }
    }
    eprintln!("sites by how they ship: {total:?}");
    assert!(total["d"] > 0, "no site derives its label");
    assert!(
        wrong.is_empty(),
        "derived labels differ:\n{}",
        wrong.join("\n")
    );
}
