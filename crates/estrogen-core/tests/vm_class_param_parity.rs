//! Native parity for classes and parameter lists: `new` of a class that
//! extends `null`, a heritage that is not a constructor or has a bad
//! `prototype`, `super(...)` under V8's skip over default constructors
//! (which leaves a final spread unread) and its error naming, `super()` in an
//! arrow, parameter defaults that read a later parameter, the separate `var`
//! scope of a list with expressions, mapped and unmapped `arguments`, and the
//! class names V8 prints in brand checks and constructor calls. Each case logs
//! its evaluation order, values and thrown error class and message, runs
//! natively and as VM output in Node, and must compile: a decline fails the
//! test.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command, thread};

/// How a case runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The body runs in a sync arrow inside a module.
    Fn,
    /// The body is a sloppy classic script run with `vm.runInThisContext`.
    Classic,
}

type Case = (&'static str, Mode, &'static str);

/// `log` records an event and `msg` renders a thrown value. `it(tag)` is an
/// iterable that logs its evaluation, its iterator lookup and each step, so a
/// case can see whether a spread ran.
const HELPERS: &str = r#"globalThis.__ev=[];function log(s){globalThis.__ev.push(String(s))}
function msg(e){return e&&typeof e==='object'?e.constructor.name+':'+e.message:typeof e+':'+String(e)}
function it(tag){log('eval:'+tag);return{[Symbol.iterator](){log('iter:'+tag);let i=0;return{next(){log('next:'+tag);return{done:i++>1,value:i}}}}}}
"#;

fn node(source: &str, tag: &str, ext: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-class-param-{}-{tag}.{ext}",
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

fn wrap(mode: Mode, body: &str) -> String {
    match mode {
        Mode::Fn => format!(
            "{HELPERS}(()=>{{try{{(()=>{{{body}}})()}}catch(e){{log('uncaught:'+msg(e))}}}})();"
        ),
        Mode::Classic => format!("{HELPERS}try{{{body}}}catch(e){{log('uncaught:'+msg(e))}}"),
    }
}

/// The program that runs a chunk and prints its log once it settles.
fn host(mode: Mode, code: &str) -> (String, &'static str) {
    let print = "const __S=JSON.stringify,__T=setTimeout,__L=console.log;const __p=()=>__T(()=>__L(__S(globalThis.__ev)),30);";
    match mode {
        Mode::Classic => (
            format!(
                "{print}try{{require('node:vm').runInThisContext({})}}catch(e){{(globalThis.__ev||(globalThis.__ev=[])).push('threw:'+e.name+':'+e.message)}}__p();",
                serde_json::to_string(code).unwrap()
            ),
            "cjs",
        ),
        Mode::Fn => (format!("{print}\n{code}\n;__p();"), "mjs"),
    }
}

fn run_case(group: &str, options: &Options, (name, mode, body): Case) -> Result<String, String> {
    let source = wrap(mode, body);
    let (native, ext) = host(mode, &source);
    let (ok, expected, error) = node(&native, &format!("{group}-native-{name}"), ext);
    if !ok {
        return Err(format!("native failed: {error}"));
    }
    let outcome = try_compile_chunk_reporting(&source, options, None, mode == Mode::Fn)
        .map_err(|e| format!("compile error: {e}"))?;
    let code = match outcome {
        VmOutcome::Compiled { code, .. } => code,
        VmOutcome::Declined(reason) => return Err(format!("declined ({reason})")),
    };
    if !code.contains("JSON.parse(") {
        return Err("not VM output".into());
    }
    let (vm_host, ext) = host(mode, &code);
    let (ok, actual, error) = node(&vm_host, &format!("{group}-vm-{name}"), ext);
    if !ok || actual != expected {
        return Err(format!(
            "mismatch\n  native {expected}\n  vm     {actual} {error}"
        ));
    }
    Ok(expected)
}

fn check(group: &str, cases: &[Case]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(format!("class-param-native-parity-{group}").into_bytes()),
        ..Options::default()
    };
    let results: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = cases
            .chunks(cases.len().div_ceil(4))
            .map(|chunk| {
                let options = &options;
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|&case| (case.0, run_case(group, options, case)))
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
            Ok(expected) => eprintln!("RESULT {name}: match {expected}"),
            Err(error) => {
                eprintln!("RESULT {name}: {error}");
                failures.push(name);
            }
        }
    }
    assert!(failures.is_empty(), "{group} parity failures: {failures:?}");
}

/// `new` of a class that extends `null`: its default constructor, and an
/// explicit one that calls `super()`, throw because the class's
/// [[Prototype]] is Function.prototype, which is not a constructor. A
/// constructor that returns an object does not throw.
const EXTENDS_NULL: &[Case] = &[
    (
        "default-ctor",
        Mode::Fn,
        "class A extends null {}try{new A()}catch(e){log(msg(e))}log(Object.getPrototypeOf(A.prototype)===null);log(Object.getPrototypeOf(A)===Function.prototype)",
    ),
    (
        "anonymous",
        Mode::Fn,
        "try{new (class extends null {})()}catch(e){log(msg(e))}",
    ),
    (
        "const-named",
        Mode::Fn,
        "const A=class extends null {};try{new A()}catch(e){log(msg(e))}",
    ),
    (
        "explicit-super",
        Mode::Fn,
        "class A extends null{constructor(){log('body');super();log('after')}}try{new A()}catch(e){log(msg(e))}",
    ),
    (
        "explicit-super-args",
        Mode::Fn,
        "class A extends null{constructor(){super(log('arg'),...it('s'))}}try{new A()}catch(e){log(msg(e))}",
    ),
    (
        "no-super",
        Mode::Fn,
        "class A extends null{constructor(){}}try{new A()}catch(e){log(msg(e))}",
    ),
    (
        "returns-object",
        Mode::Fn,
        "class A extends null{constructor(){return{a:1}}}const o=new A();log(JSON.stringify(o));log(o instanceof A)",
    ),
    (
        "returns-instance",
        Mode::Fn,
        "class A extends null{constructor(){return Object.create(new.target.prototype)}m(){return 'm'}}const o=new A();log(o.m());log(o instanceof A);log(Object.getPrototypeOf(Object.getPrototypeOf(o)))",
    ),
    (
        "field",
        Mode::Fn,
        "class A extends null{x=log('field')}try{new A()}catch(e){log(msg(e))}",
    ),
    (
        "reflect-construct",
        Mode::Fn,
        "class A extends null {}try{Reflect.construct(A,[],Object)}catch(e){log(msg(e))}",
    ),
    (
        "subclass-default",
        Mode::Fn,
        "class A extends null {}class B extends A {}try{new B()}catch(e){log(msg(e))}",
    ),
    (
        "subclass-explicit",
        Mode::Fn,
        "class A extends null {}class B extends A{constructor(){super()}}try{new B()}catch(e){log(msg(e))}",
    ),
    (
        "subclass-field",
        Mode::Fn,
        "class A extends null {}class B extends A{x=1}try{new B()}catch(e){log(msg(e))}",
    ),
    (
        "subclass-field-middle",
        Mode::Fn,
        "class A extends null {}class M extends A{x=1}class B extends M{constructor(){super()}}try{new B()}catch(e){log(msg(e))}",
    ),
    (
        "static-super",
        Mode::Fn,
        "class A extends null{static m(){return super.toString===Function.prototype.toString}}log(A.m())",
    ),
    (
        "method-super-null",
        Mode::Fn,
        "class A extends null{constructor(){return Object.create(A.prototype)}m(){return super.x}}try{new A().m()}catch(e){log(msg(e))}",
    ),
    (
        "names-kept",
        Mode::Fn,
        "void Error.name;class A extends null {}class B extends A {}for(const C of [A,B,class extends null {}])try{new C()}catch(e){log(msg(e))}",
    ),
];

/// A heritage that is not a constructor or null, or whose `prototype` is not
/// an object or null, throws V8's TypeError after every computed key and
/// before any static element, as V8 orders it. The `prototype` getter runs
/// once.
const EXTENDS_INVALID: &[Case] = &[
    (
        "primitives",
        Mode::Fn,
        "for(const v of [1,'x','he\"y',undefined,true,1n,Symbol('q'),{},{a:1},[],[1,2],Object.create(null)])try{class B extends v{}}catch(e){log(msg(e))}",
    ),
    (
        "class-instance",
        Mode::Fn,
        "class K {}const k=new K();try{class B extends k{}}catch(e){log(msg(e))}",
    ),
    (
        "function-values",
        Mode::Fn,
        "const vals=[()=>1,{m(){}}.m,function*(){},async function(){}];for(const v of vals)try{class B extends v{}}catch(e){log(e.constructor.name);log(e.message.startsWith('Class extends value '));log(e.message.endsWith(' is not a constructor or null'))}",
    ),
    (
        "bad-prototype",
        Mode::Fn,
        "for(const p of [1,'abc',undefined,Symbol('q'),true]){function F(){}F.prototype=p;try{class B extends F{}}catch(e){log(msg(e))}}",
    ),
    (
        "bound-function",
        Mode::Fn,
        "const f=function(){}.bind();try{class B extends f{}}catch(e){log(msg(e))}",
    ),
    (
        "null-prototype",
        Mode::Fn,
        "function F(){}F.prototype=null;class B extends F{}log(Object.getPrototypeOf(B.prototype)===null);log(Object.getPrototypeOf(B)===F)",
    ),
    (
        "function-prototype",
        Mode::Fn,
        "function F(){}F.prototype=function g(){};class B extends F{}log(Object.getPrototypeOf(B.prototype)===F.prototype)",
    ),
    (
        "prototype-getter-order",
        Mode::Fn,
        "let n=0;const F=new Proxy(function(){},{get(t,k){if(k==='prototype'){log('proto');n++;return {}}return t[k]}});class B extends F{[(log('key'),'k')](){}static [(log('skey'),'s')]=log('sinit')}log(n);log(typeof B.prototype.k)",
    ),
    (
        "throws-before-keys",
        Mode::Fn,
        "try{class B extends 1{[(log('key'),'k')](){}}}catch(e){log(msg(e))}",
    ),
    (
        "bad-prototype-before-keys",
        Mode::Fn,
        "function F(){}F.prototype=2;try{class B extends F{static [(log('key'),'k')]=1}}catch(e){log(msg(e))}",
    ),
    (
        "heritage-evaluates-once",
        Mode::Fn,
        "let n=0;class P{}const g=()=>(n++,P);class B extends g(){}log(n);log(new B() instanceof P)",
    ),
    (
        "class-expression",
        Mode::Fn,
        "try{const C=class extends 1{}}catch(e){log(msg(e))}try{(class D extends undefined{})}catch(e){log(msg(e))}",
    ),
    (
        "self-reference",
        Mode::Fn,
        "try{class K extends K{}}catch(e){log(e.constructor.name)}",
    ),
];

/// `super(...)` in a class constructor runs V8's search for a non-default
/// constructor: default derived constructors without instance members are
/// skipped, and when the chain ends at a default base constructor the
/// instance is made without reading a final spread argument. The skip holds
/// only while the array iterator protector is intact.
const SUPER_CALLS: &[Case] = &[
    (
        "spread-default-base",
        Mode::Fn,
        "class P {}class C extends P{constructor(){super(...it('s'))}}log(new C() instanceof C)",
    ),
    (
        "spread-number-default-base",
        Mode::Fn,
        "class P {}class C extends P{constructor(){super(...5)}}log(new C() instanceof P)",
    ),
    (
        "spread-leading-args",
        Mode::Fn,
        "class P {}class C extends P{constructor(){super(log('a'),log('b'),...it('s'))}}new C()",
    ),
    (
        "spread-default-chain",
        Mode::Fn,
        "class Q {}class P extends Q {}class C extends P{constructor(){super(...it('s'))}}log(new C() instanceof Q)",
    ),
    (
        "spread-explicit-parent",
        Mode::Fn,
        "class P{constructor(...a){log('P:'+a.length)}}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "spread-field-parent",
        Mode::Fn,
        "class P{x=log('Px')}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "spread-private-parent",
        Mode::Fn,
        "class P{#m(){}}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "spread-static-parent",
        Mode::Fn,
        "class P{static x=1;static m(){}}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "spread-field-middle",
        Mode::Fn,
        "class Q {}class P extends Q{y=log('Py')}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "spread-function-parent",
        Mode::Fn,
        "function P(){log('P')}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "spread-not-final",
        Mode::Fn,
        "class P {}class C extends P{constructor(){super(...it('s'),1)}}new C()",
    ),
    (
        "spread-two",
        Mode::Fn,
        "class P {}class C extends P{constructor(){super(...it('a'),...it('b'))}}new C()",
    ),
    (
        "spread-in-arrow",
        Mode::Fn,
        "class P {}class C extends P{constructor(){const f=()=>super(...it('s'));f()}}log(new C() instanceof C)",
    ),
    (
        "spread-own-fields-after",
        Mode::Fn,
        "class P {}class C extends P{z=log('Cz');constructor(){super(...it('s'));log('body')}}new C()",
    ),
    (
        "spread-protector-array-proto",
        Mode::Fn,
        "const av=Array.prototype[Symbol.iterator];Array.prototype[Symbol.iterator]=function(){return av.call(this)};class P {}class C extends P{constructor(){super(...it('s'))}}new C();try{class D extends P{constructor(){super(...5)}}new D()}catch(e){log(msg(e))}",
    ),
    (
        "spread-protector-next",
        Mode::Fn,
        "const ip=Object.getPrototypeOf([][Symbol.iterator]());const an=ip.next;ip.next=function(){return an.call(this)};class P {}class C extends P{constructor(){super(...it('s'))}}new C()",
    ),
    (
        "protector-naming",
        Mode::Fn,
        "void Error.name;const av=Array.prototype[Symbol.iterator];Array.prototype[Symbol.iterator]=function(){return av.call(this)};class A extends null {}class B extends A {}class E extends A{constructor(){super()}}for(const C of [B,E])try{new C()}catch(e){log(msg(e))}",
    ),
    (
        "new-target",
        Mode::Fn,
        "class P{constructor(){log(new.target.name)}}class Q extends P {}class C extends Q{constructor(){super(...[])}}void Error.name;new C();log(Object.getPrototypeOf(new C())===C.prototype)",
    ),
    (
        "dynamic-parent",
        Mode::Fn,
        "class Q{constructor(){log('Q')}}class R{constructor(){log('R')}}class C extends Q{constructor(){super()}}class D extends Q {}Object.setPrototypeOf(C,R);Object.setPrototypeOf(D,R);new C();new D()",
    ),
    (
        "dynamic-parent-skip",
        Mode::Fn,
        "class Q{constructor(){log('Q')}}class P extends Q {}class R{constructor(){log('R')}}class C extends P{constructor(){super()}}Object.setPrototypeOf(P,R);new C()",
    ),
    (
        "not-constructor-names",
        Mode::Fn,
        "void Error.name;const ar=()=>1;const o={m(){}};async function af(){}const targets=[ar,o.m,af,{},Object.create(null),[1,2],null,()=>2];for(const t of targets){class B extends Object{constructor(){super(...it('s'))}}Object.setPrototypeOf(B,t);try{new B()}catch(e){log(msg(e))}}",
    ),
    (
        "not-constructor-default",
        Mode::Fn,
        "void Error.name;class B extends Object {}Object.setPrototypeOf(B,{});try{new B()}catch(e){log(msg(e))}const D=[class extends Object {}][0];Object.setPrototypeOf(D,null);try{new D()}catch(e){log(msg(e))}",
    ),
    (
        "arrow-names",
        Mode::Fn,
        "void Error.name;class B extends Object{constructor(){const f=()=>super();f()}}Object.setPrototypeOf(B,null);try{new B()}catch(e){log(msg(e))}class D extends Object{constructor(){(()=>super())()}}Object.setPrototypeOf(D,null);try{new D()}catch(e){log(msg(e))}",
    ),
    (
        "twice-runs-parent",
        Mode::Fn,
        "class P{constructor(){log('P')}}class C extends P{constructor(){super();try{super(log('arg'))}catch(e){log(msg(e))}}}new C()",
    ),
    (
        "twice-default-base",
        Mode::Fn,
        "class P {}class C extends P{constructor(){super();try{super(...it('s'))}catch(e){log(msg(e))}}}new C()",
    ),
    (
        "default-derived-args",
        Mode::Fn,
        "class P{constructor(...a){log(a.join())}}class C extends P {}new C(1,2,3)",
    ),
    (
        "derived-return-checks",
        Mode::Fn,
        "class P {}class C extends P{constructor(){return 1}}try{new C()}catch(e){log(msg(e))}class D extends P{constructor(){return undefined}}try{new D()}catch(e){log(msg(e))}",
    ),
];

/// `super()` and `this` in arrows inside a derived constructor share the
/// constructor's `this` binding.
const SUPER_ARROWS: &[Case] = &[
    (
        "arrow-super",
        Mode::Fn,
        "class P{constructor(a){this.a=a}}class C extends P{constructor(){const f=()=>super(1);log(f()===this)}}log(JSON.stringify(new C()))",
    ),
    (
        "arrow-this-before-super",
        Mode::Fn,
        "class P {}class C extends P{constructor(){const f=()=>this;try{f()}catch(e){log(msg(e))}super();log(f()===this)}}new C()",
    ),
    (
        "nested-arrows",
        Mode::Fn,
        "class P{constructor(){this.p=1}}class C extends P{constructor(){const f=()=>()=>super();f()();log(this.p)}}new C()",
    ),
    (
        "arrow-fields",
        Mode::Fn,
        "class P{constructor(){this.a=1}}class C extends P{x=this.a+1;constructor(){(()=>super())();log(this.x)}}new C()",
    ),
    (
        "arrow-twice",
        Mode::Fn,
        "class P{constructor(){log('P')}}class C extends P{constructor(){const f=()=>super();f();try{f()}catch(e){log(msg(e))}}}new C()",
    ),
    (
        "arrow-new-target",
        Mode::Fn,
        "class P {}class C extends P{constructor(){const f=()=>new.target===C;super();log(f())}}new C()",
    ),
    (
        "arrow-super-member",
        Mode::Fn,
        "class P{m(){return 'pm'}}class C extends P{constructor(){super();const f=()=>super.m();log(f())}}new C()",
    ),
    (
        "async-arrow-super",
        Mode::Fn,
        "class P{constructor(){this.p=1}}class C extends P{constructor(){(async()=>{super()})();log(this.p)}}new C()",
    ),
    (
        "arrow-return-without-super",
        Mode::Fn,
        "class P {}class C extends P{constructor(){return (()=>{})()}}try{new C()}catch(e){log(msg(e))}",
    ),
];

/// Parameter scope: a default that reads a later or its own parameter
/// throws, a closure in a default sees the later parameter once bound, and a
/// list with expressions gives the body's `var`s their own scope.
const PARAMS: &[Case] = &[
    (
        "later-param",
        Mode::Fn,
        "var b='outer';function f(a=b,b){return a}try{log(f())}catch(e){log(msg(e))}log(f(1))",
    ),
    (
        "self-param",
        Mode::Fn,
        "function f(a=a){return a}try{f()}catch(e){log(msg(e))}",
    ),
    (
        "earlier-param",
        Mode::Fn,
        "function f(a,b=a){return b}log(f(3))",
    ),
    (
        "arrow",
        Mode::Fn,
        "const f=(a=b,b)=>a;try{f()}catch(e){log(msg(e))}",
    ),
    (
        "object-method",
        Mode::Fn,
        "const o={m(a=b,b){return a}};try{o.m()}catch(e){log(msg(e))}",
    ),
    (
        "class-method-and-ctor",
        Mode::Fn,
        "class C{constructor(a=b,b){}m(x=y,y){}}try{new C()}catch(e){log(msg(e))}try{C.prototype.m()}catch(e){log(msg(e))}",
    ),
    (
        "destructure-default",
        Mode::Fn,
        "function f({x}=y,y){return x}try{f()}catch(e){log(msg(e))}",
    ),
    (
        "destructure-inner-default",
        Mode::Fn,
        "function f({x=y},y){return x}try{f({})}catch(e){log(msg(e))}log(f({x:1}))",
    ),
    (
        "array-destructure",
        Mode::Fn,
        "function f([x=y],y){return x}try{f([])}catch(e){log(msg(e))}",
    ),
    (
        "computed-key",
        Mode::Fn,
        "function f({[k]:x},k){return x}try{f({})}catch(e){log(msg(e))}",
    ),
    (
        "rest-read",
        Mode::Fn,
        "function f(a=r,...r){return a}try{f()}catch(e){log(msg(e))}",
    ),
    (
        "closure-later",
        Mode::Fn,
        "const f=(a=()=>b,b)=>a();log(f(undefined,7))",
    ),
    (
        "closure-called-early",
        Mode::Fn,
        "function f(a=(()=>b)(),b){return a}try{f()}catch(e){log(msg(e))}",
    ),
    (
        "typeof-assign-update",
        Mode::Fn,
        "function f(a=typeof b,b){}function g(a=(b=1),b){}function h(a=b++,b){}for(const fn of [f,g,h])try{fn()}catch(e){log(msg(e))}",
    ),
    (
        "var-scope",
        Mode::Fn,
        "var x='outer';function f(a=()=>x){var x=1;return [a(),x]}log(f())",
    ),
    (
        "var-scope-param-name",
        Mode::Fn,
        "function f(a=()=>x,x){var x;return [a(),x]}log(f(undefined,2));function g(a=()=>x,x){var x=3;return [a(),x]}log(g(undefined,2))",
    ),
    (
        "var-scope-param-copy",
        Mode::Fn,
        "function f(x,a=()=>x){var x;x=9;return [a(),x]}log(f(5))",
    ),
    (
        "var-scope-function",
        Mode::Fn,
        "function f(a=()=>g){function g(){}return a()===g}try{f()}catch(e){log(msg(e))}var g2='outer';function h(a=()=>g2){function g2(){}return typeof a()}log(h())",
    ),
    (
        "body-let-not-visible",
        Mode::Fn,
        "var z='outer';function f(a=()=>z){let z=4;return a()}log(f())",
    ),
    (
        "length",
        Mode::Fn,
        "log([function(a,b=b,c){},function(a,{b},c=1){},(a,b,...c)=>0].map((f)=>f.length).join())",
    ),
    (
        "generator-and-async",
        Mode::Fn,
        "function* g(a=b,b){}try{g()}catch(e){log(msg(e))}async function h(a=b,b){}h().catch((e)=>log('async:'+msg(e)))",
    ),
    (
        "sloppy-later-param",
        Mode::Classic,
        "var b='outer';function f(a=b,b){return a}try{log(f())}catch(e){log(msg(e))}",
    ),
    (
        "sloppy-var-scope",
        Mode::Classic,
        "function f(a=()=>x,x){var x=3;return [a(),x]}log(f(undefined,2))",
    ),
];

/// `arguments`: a sloppy function with simple parameters maps each passed
/// index to its parameter, and every other function gets an unmapped object.
/// A default may read `arguments`.
const ARGUMENTS: &[Case] = &[
    (
        "mapped-param-write",
        Mode::Classic,
        "function f(a,b){a=2;return [arguments[0],arguments[1],arguments.length]}log(f(1))",
    ),
    (
        "mapped-index-write",
        Mode::Classic,
        "function f(a){arguments[0]=3;return a}log(f(1))",
    ),
    (
        "unpassed-not-mapped",
        Mode::Classic,
        "function f(a,b){b=2;arguments[1]=5;return [b,arguments[1],arguments.length]}log(f(1))",
    ),
    (
        "extra-args",
        Mode::Classic,
        "function f(a){arguments[1]=4;return [a,arguments[1],arguments.length]}log(f(1,2))",
    ),
    (
        "callee",
        Mode::Classic,
        "function f(a){return arguments.callee===f}log(f(1));const d=(function(a){return Object.getOwnPropertyDescriptor(arguments,'callee')})(1);log(d.writable+','+d.enumerable+','+d.configurable)",
    ),
    (
        "tag-and-shape",
        Mode::Classic,
        "function f(a,b){return [Object.prototype.toString.call(arguments),Array.isArray(arguments),Object.keys(arguments).join(),[...arguments].join()]}log(f(1,2))",
    ),
    (
        "delete-breaks-mapping",
        Mode::Classic,
        "function f(a){delete arguments[0];a=2;arguments[0]=3;return [a,arguments[0]]}log(f(1))",
    ),
    (
        "define-breaks-mapping",
        Mode::Classic,
        "function f(a){Object.defineProperty(arguments,'0',{value:5,writable:false});a=6;return [a,arguments[0]]}log(f(1))",
    ),
    (
        "freeze",
        Mode::Classic,
        "function f(a){a=2;Object.freeze(arguments);a=3;return [a,arguments[0]]}log(f(1))",
    ),
    (
        "default-unmapped",
        Mode::Classic,
        "function f(a=0){a=2;return arguments[0]}log(f(1));function g(a=0){arguments[0]=3;return a}log(g(1))",
    ),
    (
        "rest-unmapped",
        Mode::Classic,
        "function f(a,...r){a=2;return arguments[0]}log(f(1))",
    ),
    (
        "destructure-unmapped",
        Mode::Classic,
        "function f(a,{b}){a=2;return arguments[0]}log(f(1,{}))",
    ),
    (
        "unmapped-callee-throws",
        Mode::Classic,
        "function f(a=1){return arguments.callee}try{f()}catch(e){log(e.constructor.name)}",
    ),
    (
        "strict-unmapped",
        Mode::Classic,
        "function f(a){'use strict';a=2;return arguments[0]}log(f(1))",
    ),
    (
        "in-default",
        Mode::Classic,
        "function f(a,b=arguments.length){return b}log(f(1));function g(a,b=(arguments[0]=5,a)){return b}log(g(1))",
    ),
    (
        "in-default-strict",
        Mode::Fn,
        "function f(a,b=arguments.length){return b}log(f(1));const g=function(a,b=()=>arguments[0]){return b()};log(g(4))",
    ),
    (
        "arrow-reads-outer",
        Mode::Classic,
        "function f(a){const g=()=>{arguments[0]=7;return a};return g()}log(f(1))",
    ),
    (
        "nested-function-own",
        Mode::Classic,
        "function f(a){function g(b){return arguments[0]}return g(2)+a}log(f(1))",
    ),
    (
        "generator-mapped",
        Mode::Classic,
        "function* g(a){a=2;yield arguments[0]}log(g(1).next().value)",
    ),
    (
        "method-mapped",
        Mode::Classic,
        "const o={m(a){arguments[0]=9;return a}};log(o.m(1))",
    ),
    (
        "eight-params",
        Mode::Classic,
        "function f(a,b,c,d,e,g,h,i){i=8;arguments[0]=0;return [a,arguments[7]]}log(f(1,2,3,4,5,6,7,1))",
    ),
    (
        "var-arguments-default",
        Mode::Classic,
        "function f(a=1){return typeof arguments}log(f())",
    ),
];

/// V8 names a class in a private brand check by its own binding only, and
/// in a class constructor call by its inferred name.
const NAMES: &[Case] = &[
    (
        "brand-own-name",
        Mode::Fn,
        "void Error.name;class C{#m(){}static t(v){v.#m()}}try{C.t({})}catch(e){log(msg(e))}class S{static #m(){}static t(v){v.#m()}}try{S.t({})}catch(e){log(msg(e))}const N=class D{#m(){}static t(v){v.#m()}};try{N.t({})}catch(e){log(msg(e))}",
    ),
    (
        "brand-inferred-name",
        Mode::Fn,
        "void Error.name;const C=class{#m(){}static t(v){v.#m()}};try{C.t({})}catch(e){log(msg(e))}let L;L=class{get #a(){return 1}static t(v){return v.#a}};try{L.t({})}catch(e){log(msg(e))}const o={P:class{#m(){}static t(v){v.#m()}}};try{o.P.t({})}catch(e){log(msg(e))}function f(Q=class{static #m(){}static t(v){v.#m()}}){try{Q.t({})}catch(e){log(msg(e))}}f()",
    ),
    (
        "constructor-call-names",
        Mode::Fn,
        "void Error.name;const k='K1';let L;let O;const vals=[(()=>{const C=class{};return C})(),{C:class{}}.C,{[k]:class{}}.K1,(L=class{}),(O||=class{}),[class{}][0]];for(const C of vals)try{C()}catch(e){log(msg(e))}",
    ),
    (
        "logical-assignment-names",
        Mode::Fn,
        "void Error.name;let a;a||=function(){};let b=0;b&&=()=>0;let c;c??=class{};log(a.name+','+b+','+c.name)",
    ),
];

#[test]
fn class_extends_null_throws_on_construct() {
    check("extends-null", EXTENDS_NULL);
}

#[test]
fn invalid_class_heritage_messages() {
    check("extends-invalid", EXTENDS_INVALID);
}

#[test]
fn super_calls_skip_default_constructors() {
    check("super-calls", SUPER_CALLS);
}

#[test]
fn super_in_arrows_binds_the_constructor_this() {
    check("super-arrows", SUPER_ARROWS);
}

#[test]
fn parameter_defaults_and_var_scope() {
    check("params", PARAMS);
}

#[test]
fn mapped_and_unmapped_arguments() {
    check("arguments", ARGUMENTS);
}

#[test]
fn class_names_in_messages() {
    check("names", NAMES);
}
