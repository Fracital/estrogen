//! Native parity for statements the VM used to decline: a `for (let ...)`
//! whose head or update makes a closure, `using` and `await using`, BigInt
//! `++`/`--`, sloppy block-level functions (Annex B.3.3), classic globals that
//! share a name with what the wrapper reads, top-level await with top-level
//! declarations in a chunk of unknown kind, the object key, tagged template
//! and `yield` forms, updates whose value is discarded, and VM calls into
//! functions that never read their argument list. Each case logs its
//! evaluation order, values and thrown error class and message, runs natively
//! and as VM output in Node, and must compile: a decline fails the test.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command};

/// How a case runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The body runs in a sync arrow inside a module.
    Fn,
    /// The body runs in an async arrow inside a module.
    AsyncFn,
    /// The body is the top level of a module.
    Module,
    /// The body is a classic script run with `vm.runInThisContext`.
    Classic,
    /// The body is the top level of a chunk of unknown kind, run as a module.
    Unknown,
}

type Case = (&'static str, Mode, &'static str);

/// `log` records an event, `msg` renders a thrown value, `res(id)` is a
/// disposable that logs its disposal and `ares(id)` an async one, and `tick(n)`
/// logs `n` microtask turns, so a case can check where an await lands.
const HELPERS: &str = r#"globalThis.__ev=[];function log(s){globalThis.__ev.push(String(s))}
function msg(e){return e&&typeof e==='object'?e.constructor.name+':'+e.message+(e.constructor.name==='SuppressedError'?'['+msg(e.error)+'|'+msg(e.suppressed)+']':''):typeof e+':'+String(e)}
function res(id,mode){return{id,[Symbol.dispose](){log('dispose:'+id+':'+arguments.length+':'+(this.id===id));if(mode==='throw')throw new Error('d-'+id)}}}
function ares(id,mode){return{id,async [Symbol.asyncDispose](){log('adispose:'+id);await null;log('adone:'+id);if(mode==='throw')throw new Error('a-'+id)}}}
function tick(n){let p=Promise.resolve();for(let i=0;i<n;i++)p=p.then(()=>log('tick'+i))}
"#;

fn node(source: &str, tag: &str, ext: &str) -> (bool, String, String) {
    let path =
        std::env::temp_dir().join(format!("estrogen-stmt-{}-{tag}.{ext}", std::process::id()));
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
        Mode::AsyncFn => format!(
            "{HELPERS}globalThis.__done=(async()=>{{try{{await (async()=>{{{body}}})()}}catch(e){{log('uncaught:'+msg(e))}}}})();"
        ),
        Mode::Module | Mode::Classic | Mode::Unknown => format!("{HELPERS}{body}"),
    }
}

/// The program that runs a chunk and prints its log once it settles. It reads
/// the builtins it needs before the chunk runs, since a classic case can
/// declare a global with the same name.
fn host(mode: Mode, code: &str) -> (String, &'static str) {
    let print = "const __S=JSON.stringify,__P=Promise,__T=setTimeout,__L=console.log;const __p=()=>__P.resolve(globalThis.__done).catch(e=>globalThis.__ev.push('rejected:'+e)).then(()=>__T(()=>__L(__S(globalThis.__ev)),30));";
    match mode {
        Mode::Classic => (
            format!(
                "{print}try{{require('node:vm').runInThisContext({})}}catch(e){{(globalThis.__ev||(globalThis.__ev=[])).push('threw:'+e.name+':'+e.message)}}__p();",
                serde_json::to_string(code).unwrap()
            ),
            "cjs",
        ),
        _ => (format!("{print}\n{code}\n;__p();"), "mjs"),
    }
}

fn check(group: &str, cases: &[Case]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(format!("statement-native-parity-{group}").into_bytes()),
        ..Options::default()
    };
    let mut failures = Vec::new();
    for &(name, mode, body) in cases {
        let source = wrap(mode, body);
        let (native, ext) = host(mode, &source);
        let (ok, expected, error) = node(&native, &format!("{group}-native-{name}"), ext);
        assert!(ok, "native {name} failed: {error}");
        let known_module = matches!(mode, Mode::Fn | Mode::AsyncFn | Mode::Module);
        let outcome = try_compile_chunk_reporting(&source, &options, None, known_module)
            .expect("compile error");
        let code = match outcome {
            VmOutcome::Compiled { code, .. } => code,
            VmOutcome::Declined(reason) => {
                eprintln!("RESULT {name}: declined ({reason})");
                failures.push(format!("{name}: declined ({reason})"));
                continue;
            }
        };
        assert!(code.contains("JSON.parse("), "{name} is not VM output");
        let (vm_host, ext) = host(mode, &code);
        let (ok, actual, error) = node(&vm_host, &format!("{group}-vm-{name}"), ext);
        if !ok || actual != expected {
            eprintln!("RESULT {name}: mismatch\n  native {expected}\n  vm     {actual} {error}");
            failures.push(format!("{name}: mismatch"));
            continue;
        }
        eprintln!("RESULT {name}: match {expected}");
    }
    assert!(
        failures.is_empty(),
        "statement parity failures: {failures:#?}"
    );
}

/// `for (let ...)` heads whose initializer, test or update makes a closure.
/// Each iteration has its own environment, copied before the update runs, so
/// an update closure sees the next iteration's binding and an initializer
/// closure sees the first environment only.
const FOR_LET: &[Case] = &[
    (
        "update-closure",
        Mode::Fn,
        "const fs=[];for(let i=0;i<3;fs.push(()=>i),i++){}log(fs.map(f=>f()).join())",
    ),
    (
        "update-and-body-closure",
        Mode::Fn,
        "const fs=[],gs=[];for(let i=0;i<3;fs.push(()=>i),i++){gs.push(()=>i)}log(fs.map(f=>f()).join()+'|'+gs.map(f=>f()).join())",
    ),
    (
        "init-closure",
        Mode::Fn,
        "for(let i=0,f=()=>i;i<3;i++){log(f()+':'+i)}",
    ),
    (
        "init-closure-mutates-first-env",
        Mode::Fn,
        "for(let i=0,inc=()=>++i;i<3;i++){log(inc()+':'+i)}",
    ),
    (
        "init-closure-later-binding",
        Mode::Fn,
        "for(let f=()=>j,j=1;j<3;j++){log(f()+':'+j)}",
    ),
    (
        "test-closure",
        Mode::Fn,
        "const fs=[];for(let i=0;fs.push(()=>i),i<2;i++){}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-continue-break",
        Mode::Fn,
        "const fs=[];for(let i=0;i<9;fs.push(()=>i),i++){if(i%2)continue;if(i>5)break;log(i)}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-two-bindings",
        Mode::Fn,
        "const fs=[];for(let i=0,j=10;i<3;fs.push(()=>i+':'+j),i++,j--){j+=100}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-mutates-next-env",
        Mode::Fn,
        "const fs=[];for(let i=0,f;i<6;f=()=>i++,f(),fs.push(f)){log(i)}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-labeled-continue",
        Mode::Fn,
        "const fs=[];outer:for(let i=0;i<3;fs.push(()=>i),i++){for(let j=0;j<3;j++){if(j===1)continue outer;log(i+''+j)}}log(fs.map(f=>f()).join())",
    ),
    (
        "const-head-closures",
        Mode::Fn,
        "const fs=[];for(const x={n:1};fs.length<2;fs.push(()=>x.n++)){}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-generator",
        Mode::Fn,
        "function*g(){const fs=[];for(let i=0;i<3;fs.push(()=>i),i++){yield i}return fs}const it=g();let r;while(!(r=it.next()).done)log('y'+r.value);log(r.value.map(f=>f()).join())",
    ),
    (
        "update-closure-await",
        Mode::AsyncFn,
        "const fs=[];for(let i=0;i<3;await null,fs.push(()=>i),i++){log(i)}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-return-inside",
        Mode::Fn,
        "function f(){const fs=[];for(let i=0;;fs.push(()=>i),i++){if(i===2)return fs.map(g=>g()).join()}}log(f())",
    ),
    (
        "update-closure-try-finally-break",
        Mode::Fn,
        "const fs=[];for(let i=0;i<5;fs.push(()=>i),i++){try{if(i===2)break}finally{log('fin'+i)}}log(fs.map(f=>f()).join())",
    ),
    (
        "update-closure-throws",
        Mode::Fn,
        "const fs=[];try{for(let i=0;i<5;fs.push(()=>i),i++){if(i===3)throw new Error('stop'+i)}}catch(e){log(msg(e))}log(fs.map(f=>f()).join())",
    ),
    (
        "init-tdz",
        Mode::Fn,
        "try{for(let i=(()=>i)();;){}}catch(e){log(e.constructor.name)}",
    ),
    (
        "destructured-head",
        Mode::Fn,
        "const fs=[];for(let [a,{b}]=[0,{b:10}],c=()=>a;a<3;fs.push(()=>a+':'+b),a++,b--){log(c())}log(fs.map(f=>f()).join())",
    ),
    (
        "head-function-names",
        Mode::Fn,
        "for(let f=()=>1,g=function(){},h=class{};;){log(f.name+g.name+h.name);break}for(let k=()=>1;;){log(k.name);break}",
    ),
    (
        "body-closure-no-update",
        Mode::Fn,
        "const fs=[];for(let i=0;i<3;){fs.push(()=>i);i++}log(fs.map(f=>f()).join())",
    ),
    (
        "classic-top-level",
        Mode::Classic,
        "var fs=[];for(let i=0;i<3;fs.push(()=>i),i++){}log(fs.map(f=>f()).join())",
    ),
];

/// `using` declarations: disposal order, errors, and every way out of a block.
const USING: &[Case] = &[
    (
        "block-order",
        Mode::Fn,
        "{using a=res('a'),b=res('b');using c=res('c');log('body')}log('after')",
    ),
    (
        "null-and-undefined",
        Mode::Fn,
        "{using a=null;using b=undefined;using c=res('c');log('body')}log('after')",
    ),
    (
        "body-throws",
        Mode::Fn,
        "try{using a=res('a');log('body');throw new Error('body')}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "dispose-throws",
        Mode::Fn,
        "try{using a=res('a','throw');using b=res('b');log('body')}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "body-and-dispose-throw",
        Mode::Fn,
        "try{using a=res('a','throw'),b=res('b','throw');throw new Error('body')}catch(e){log('caught:'+msg(e));log(Object.getOwnPropertyNames(e).join());log(e instanceof SuppressedError)}",
    ),
    (
        "two-dispose-throws",
        Mode::Fn,
        "try{using a=res('a','throw');using b=res('b','throw');log('body')}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "return-before-dispose",
        Mode::Fn,
        "function f(){using a=res('a');return log('ret'),'v'}log(f())",
    ),
    (
        "return-then-dispose-throws",
        Mode::Fn,
        "function f(){using a=res('a','throw');return 'v'}try{log(f())}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "break-continue",
        Mode::Fn,
        "for(let i=0;i<4;i++){using r=res('r'+i);if(i===1)continue;if(i===2)break;log('body'+i)}log('after')",
    ),
    (
        "labeled-break-nested-blocks",
        Mode::Fn,
        "outer:{using a=res('a');{using b=res('b');for(const x of [1,2]){using c=res('c'+x);if(x===2)break outer}}}log('after')",
    ),
    (
        "inside-try-finally",
        Mode::Fn,
        "try{using a=res('a');try{using b=res('b');throw new Error('x')}finally{log('fin')}}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "function-body",
        Mode::Fn,
        "function f(n){using a=res('f'+n);if(n)return f(n-1);log('base')}f(2);log('after')",
    ),
    (
        "for-of-head",
        Mode::Fn,
        "for(using x of [res('p'),res('q')]){log('body:'+x.id)}log('after')",
    ),
    (
        "for-of-head-break-closes-after-dispose",
        Mode::Fn,
        "const it={i:0,[Symbol.iterator](){return this},next(){return{value:res('v'+this.i++),done:false}},return(){log('return');return{}}};for(using x of it){log('body:'+x.id);if(x.id==='v1')break}log('after')",
    ),
    (
        "for-of-head-non-object",
        Mode::Fn,
        "const it={[Symbol.iterator](){return this},next(){return{value:7,done:false}},return(){log('return');return{}}};try{for(using x of it){log('body')}}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "for-of-head-null",
        Mode::Fn,
        "for(using x of [null,undefined,res('z')]){log('body:'+(x&&x.id))}",
    ),
    (
        "for-head",
        Mode::Fn,
        "for(using a=res('a'),b=res('b');;){log('body');break}log('after')",
    ),
    (
        "switch-case-block",
        Mode::Fn,
        "for(const k of [1,2]){switch(k){case 1:{using a=res('a');log('one')}case 2:{using b=res('b'+k);log('two');break}default:log('def')}log('after'+k)}",
    ),
    (
        "generator-return",
        Mode::Fn,
        "function*g(){using a=res('a');try{yield 1;yield 2}finally{log('fin')}}const i=g();log(JSON.stringify(i.next()));log(JSON.stringify(i.return(9)));log(JSON.stringify(i.next()))",
    ),
    (
        "generator-throw",
        Mode::Fn,
        "function*g(){using a=res('a','throw');yield 1}const i=g();i.next();try{i.throw(new Error('t'))}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "declaration-errors",
        Mode::Fn,
        "for(const v of [1,'s',Symbol('q'),{},{[Symbol.dispose]:1},function(){}]){try{using x=v;log('ok')}catch(e){log(msg(e))}}",
    ),
    (
        "method-read-at-declaration",
        Mode::Fn,
        "const o={get [Symbol.dispose](){log('get');return function(){log('call:'+(this===o))}}};{log('before');using x=o;log('body')}",
    ),
    (
        "failed-add-leaves-earlier-resources",
        Mode::Fn,
        "try{using a=res('a');using b=5;log('unreached')}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "binding-tdz-after-failed-add",
        Mode::Fn,
        "try{using a={[Symbol.dispose](){try{log(typeof b)}catch(e){log('tdz:'+e.constructor.name)}}};using b=5}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "const-binding",
        Mode::Fn,
        "try{using a=res('a');a=1}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "closure-captures-resource",
        Mode::Fn,
        "let f;{using a=res('a');f=()=>a.id}log(f())",
    ),
    (
        "module-top-level",
        Mode::Module,
        "using a=res('a');log('top');{using b=res('b')}log('end')",
    ),
    ("classic-block", Mode::Classic, "{using a=res('a');log('in')}log('out')"),
    (
        "dispose-throws-non-error",
        Mode::Fn,
        "try{using a={[Symbol.dispose](){throw 'str'}};throw 3}catch(e){log('caught:'+msg(e))}",
    ),
];

/// `await using` declarations: the awaits, their microtask turns, and errors.
const AWAIT_USING: &[Case] = &[
    (
        "block-order",
        Mode::AsyncFn,
        "{await using a=ares('a'),b=ares('b');log('body')}log('after')",
    ),
    (
        "ticks-async",
        Mode::AsyncFn,
        "tick(8);{await using a=ares('a');log('body')}log('after')",
    ),
    (
        "ticks-sync-fallback",
        Mode::AsyncFn,
        "tick(6);{await using a=res('s');log('body')}log('after')",
    ),
    (
        "ticks-null",
        Mode::AsyncFn,
        "tick(6);{await using a=null;log('body')}log('after')",
    ),
    (
        "ticks-null-then-sync",
        Mode::AsyncFn,
        "tick(6);{using s=res('s');await using a=null;log('body')}log('after')",
    ),
    (
        "ticks-sync-then-null",
        Mode::AsyncFn,
        "tick(6);{await using a=null;using s=res('s');log('body')}log('after')",
    ),
    (
        "ticks-two-nulls",
        Mode::AsyncFn,
        "tick(6);{await using a=null,b=undefined;log('body')}log('after')",
    ),
    (
        "ticks-not-reached",
        Mode::AsyncFn,
        "tick(6);{if(true){log('skip')}else{await using a=ares('a')}}log('after')",
    ),
    (
        "ticks-declaration-not-evaluated",
        Mode::AsyncFn,
        "tick(6);{log('first');if(globalThis.__ev.length>99){}}for(let i=0;i<1;i++){if(i===0)continue;await using a=ares('a')}log('after')",
    ),
    (
        "mixed-order",
        Mode::AsyncFn,
        "tick(10);{using s1=res('s1');await using a=ares('a');using s2=res('s2');await using b=null;log('body')}log('after')",
    ),
    (
        "async-dispose-rejects",
        Mode::AsyncFn,
        "try{await using a=ares('a','throw'),b=ares('b','throw');throw new Error('body')}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "sync-fallback-throws",
        Mode::AsyncFn,
        "try{await using a=res('a','throw');log('body')}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "declaration-errors",
        Mode::AsyncFn,
        "for(const v of [1,{},{[Symbol.asyncDispose]:1},{[Symbol.asyncDispose]:undefined,[Symbol.dispose]:1},{[Symbol.asyncDispose]:null,[Symbol.dispose](){throw new Error('sd')}}]){try{await using x=v;log('ok')}catch(e){log(msg(e))}}",
    ),
    (
        "getter-order",
        Mode::AsyncFn,
        "const o={get [Symbol.asyncDispose](){log('get-async')},get [Symbol.dispose](){log('get-sync');return()=>log('call')}};{await using x=o;log('body')}log('after')",
    ),
    (
        "dispose-returns-thenable",
        Mode::AsyncFn,
        "tick(8);{await using a={[Symbol.asyncDispose](){log('d');return{then(r){log('then');r(1)}}}};log('body')}log('after')",
    ),
    (
        "return-awaits-disposal",
        Mode::AsyncFn,
        "async function f(){await using a=ares('a');return 'v'}log(await f())",
    ),
    (
        "break-continue",
        Mode::AsyncFn,
        "for(let i=0;i<3;i++){await using a=ares('a'+i);if(i===0)continue;if(i===1)break}log('after')",
    ),
    (
        "for-of-head",
        Mode::AsyncFn,
        "for(await using x of [ares('p'),null,res('q')]){log('body')}log('after')",
    ),
    (
        "for-await-head",
        Mode::AsyncFn,
        "async function*g(){yield ares('p');yield ares('q')}for await(await using x of g()){log('body:'+x.id);if(x.id==='q')break}log('after')",
    ),
    (
        "for-await-using-sync",
        Mode::AsyncFn,
        "async function*g(){yield res('p');yield res('q')}for await(using x of g()){log('body:'+x.id)}log('after')",
    ),
    (
        "async-generator-return",
        Mode::AsyncFn,
        "async function*g(){await using a=ares('a');yield 1;yield 2}const i=g();log(JSON.stringify(await i.next()));log(JSON.stringify(await i.return(5)))",
    ),
    (
        "module-top-level",
        Mode::Module,
        "await using a=ares('a');log('top');{await using b=ares('b')}log('end')",
    ),
];

/// BigInt operands of `++` and `--`, and the errors around them.
const BIGINT_UPDATE: &[Case] = &[
    (
        "identifier",
        Mode::Fn,
        "let x=1n;log(x++);log(x);log(++x);log(x--);log(--x);log(typeof x)",
    ),
    (
        "members",
        Mode::Fn,
        "const o={x:10n,y:-1n},k='y';log(o.x++);log(++o.x);log(o.x--);log(--o.x);log(o[k]++);log(++o[k]);log(o[k]--);log(--o[k]);log(typeof o.x+typeof o[k])",
    ),
    (
        "private-field",
        Mode::Fn,
        "class C{#v=5n;run(){log(this.#v++);log(++this.#v);log(this.#v--);log(--this.#v);return typeof this.#v}}log(new C().run())",
    ),
    (
        "super-members",
        Mode::Fn,
        "const base={x:1n,y:5n,s:Symbol()};const o={__proto__:base,run(){const k='y';log(super.x++);log(this.x);log(++super.x);log(super[k]--);log(--super[k]);log(typeof this.x+typeof this.y);try{super.s++}catch(e){log(msg(e))}}};o.run()",
    ),
    (
        "super-accessors-in-class",
        Mode::Fn,
        "class A{get v(){log('get');return 9n}set v(x){log('set:'+x+':'+typeof x)}}class B extends A{m(){log(super.v++);log(--super['v'])}}new B().m()",
    ),
    (
        "value-of-returns-bigint",
        Mode::Fn,
        "let x={valueOf(){log('valueOf');return 41n}};log(x++);log(x);let y={valueOf(){log('v2');return 7n}};log(--y)",
    ),
    (
        "numbers-strings-and-others",
        Mode::Fn,
        "let a='5',b=null,c=undefined,d=-0,e=true,f=[2];log(a++ +':'+a);log(++b);log(c++ +':'+c);log(Object.is(d++,-0)+':'+d);log(--e);log(f++ +':'+f)",
    ),
    (
        "mixing-errors",
        Mode::Fn,
        "let x=1n;try{x+=1}catch(e){log(msg(e))}try{log(x+1)}catch(e){log(msg(e))}let s=Symbol('s');try{s++}catch(e){log(msg(e))}try{++s}catch(e){log(msg(e))}const o={s:Symbol()};try{o.s--}catch(e){log(msg(e))}log(x++ + 1n)",
    ),
    (
        "const-after-conversion",
        Mode::Fn,
        "const c={valueOf(){log('valueOf');return 1n}};try{c++}catch(e){log(msg(e))}",
    ),
    (
        "getter-setter-order",
        Mode::Fn,
        "const o={get x(){log('get');return 3n},set x(v){log('set:'+v+':'+typeof v)}};log(o.x++);log(--o.x);const p={get [Symbol.toPrimitive](){log('prim')}};",
    ),
    (
        "classic-global",
        Mode::Classic,
        "var g=9007199254740993n;g++;log(g);++g;log(g);g--;log(typeof g)",
    ),
];

/// Updates whose value is discarded (an expression statement, a for loop's
/// update, a sequence element before the last) compile as prefix updates.
/// They must read, convert and write exactly as the postfix form does.
const DISCARDED_UPDATE: &[Case] = &[
    (
        "for-update-sequence",
        Mode::Fn,
        "let i=0,j=10;for(;i<3;i++,j--)log(i+':'+j);log(i+':'+j);for(let k=0;k<2;k++)log('k'+k)",
    ),
    (
        "accessors-and-value-of",
        Mode::Fn,
        "const o={get x(){log('get');return{valueOf(){log('vo');return 2}}},set x(v){log('set:'+v)}};o.x++;o['x']--;let y={valueOf(){log('vy');return 5n}};y++;log(typeof y+':'+y);const a=[1];a[0]++;a.length--;log(a.length)",
    ),
    (
        "sequence-value-kept",
        Mode::Fn,
        "let a=1,b=2;const r=(a++,b++);log(r+':'+a+':'+b);log((a--,b--,a++));log(a);let p=0;(p++);((p++,p++));log(p)",
    ),
    (
        "errors",
        Mode::Fn,
        "const c=1;try{c++}catch(e){log(msg(e))}log(c);try{t++;let t=0}catch(e){log(msg(e))}let s=Symbol();try{s--}catch(e){log(msg(e))}try{undef++}catch(e){log(msg(e))}",
    ),
    (
        "non-numbers",
        Mode::Fn,
        "let s='7';s++;log(typeof s+s);let u;u--;log(u);let n=null;n++;log(n);let d=-0;d--;d++;log(Object.is(d,0))",
    ),
    (
        "module-top-level",
        Mode::Module,
        "let m=1n;m++;for(let i=0;i<2;i++)m--;log(m)",
    ),
];

/// VM-to-VM calls into functions that never read their argument list take
/// the arguments straight off the stack. Arity mismatches, receivers, `this`
/// and errors must match native, as must functions that do read the list.
const CALL_ARGS: &[Case] = &[
    (
        "arity-and-order",
        Mode::Fn,
        "function f(a,b){return a+':'+b}log(f());log(f(1));log(f(1,2,3));log(f(log('x1'),log('x2'),log('x3')));function z(){return 0}log(z(1,2))",
    ),
    (
        "receivers-and-this",
        Mode::Fn,
        "const o={v:3,m(a){return this===o?'me:'+a:'no'},n(){const a=(x)=>this.v+x;return a(1,2)}};log(o.m(5,6));log(o.n());function g(){return typeof this}log(g());log(o['m'](1))",
    ),
    (
        "errors",
        Mode::Fn,
        "const o={};try{o.nope(1)}catch(e){log(msg(e))}try{o.x.y(1)}catch(e){log(msg(e))}let u;try{u(1)}catch(e){log(msg(e))}function t(a){throw new Error('t'+a)}try{t(4)}catch(e){log(msg(e))}",
    ),
    (
        "reads-arguments",
        Mode::Fn,
        "function h(a){return arguments.length+':'+a}log(h(1,2,3));function r(a,...b){return b.length+':'+a}log(r(1,2,3));function d(a,b=a+1){return b}log(d(1));function k({x},[y]){return x+y}log(k({x:1},[2]))",
    ),
    (
        "recursion",
        Mode::Fn,
        "function fib(n){return n<2?n:fib(n-1)+fib(n-2)}log(fib(15));const o={c(n){return n?this.c(n-1)+1:0}};log(o.c(50))",
    ),
    (
        "sloppy-this",
        Mode::Classic,
        "function t(){return this===globalThis}log(t());var o={m(x){return this===o&&x}};log(o.m(7));function s(a){return a+arguments.length}log(s(1,2))",
    ),
];

/// Object literal method keys, tagged templates and `yield` forms. These are
/// listed as declines in older docs; each must compile and match.
const KEYS_TEMPLATES_YIELD: &[Case] = &[
    (
        "method-keys",
        Mode::Fn,
        "const k='dyn',s=Symbol('sym');const o={a(){return 'a'},'b c'(){return 'bc'},0(){return 0},1.5(){return 1.5},1e3(){return 1e3},0x10(){return 16},[k](){return k},[s](){return 's'},*g(){yield 1},async am(){return 2},get gg(){return 'g'},set ss(v){log('set:'+v)},[`t${k}`](){return 't'}};for(const key of Reflect.ownKeys(o))log(String(key)+':'+(typeof o[key]==='function'?o[key].name:o[key]));o.ss=1",
    ),
    (
        "data-keys",
        Mode::Fn,
        "const o={1.5:'a',1e21:'b',0.000001:'c',1e-7:'d',0x1f:'e',0o7:'f',0b11:'g',1n:'h',[2n]:'i','':'j'};log(JSON.stringify(Object.entries(o)))",
    ),
    (
        "pattern-keys",
        Mode::Fn,
        "const o={1.5:'a',1e21:'b',1:'c','x y':'d',2:'e',16:'f'};const{1.5:a,1e21:b,1n:c,'x y':d,[1+1]:e,0x10:f}=o;log([a,b,c,d,e,f].join());let g,h;({1.5:g,0x10:h}=o);log(g+h)",
    ),
    (
        "method-key-names",
        Mode::Fn,
        "const o={1.5(){},0.1(){},1e21(){},1n(){},get 2.5(){return 1},set 2.5(v){}};log(Object.keys(o).join());log(o['1.5'].name+'|'+o['0.1'].name+'|'+o['1e+21'].name+'|'+o['1'].name+'|'+Object.getOwnPropertyDescriptor(o,'2.5').get.name)",
    ),
    (
        "class-and-assignment-keys",
        Mode::Fn,
        "class C{1.5(){}static 1e21(){}0.1=1;get 1e-7(){return 1}2n(){}}const c=new C();log(Object.getOwnPropertyNames(C.prototype).join()+'|'+Object.getOwnPropertyNames(C).join()+'|'+Object.keys(c).join());log(C.prototype['1.5'].name+C['1e+21'].name+C.prototype['2'].name);let a,b,r;({1.5:a,1e400:b,...r}={1.5:1,Infinity:2,0.5:3});log(a+':'+b+':'+JSON.stringify(r))",
    ),
    (
        "tagged-forms",
        Mode::Fn,
        "function tag(s,...v){return (this&&this.n||'u')+':'+JSON.stringify(s)+JSON.stringify(s.raw)+v.join()}const o={n:'o',tag,inner:{n:'i',tag}};log(tag`a${1}b`);log(o.tag`x${2}`);log(o['tag']`y`);log(o.inner.tag`z${3}${4}`);log((0,o.tag)`w`);log((o.tag)`p`);log(tag`\\unicode and \\u{` + 'ok');log(String.raw`a\\n${1}b`)",
    ),
    (
        "tagged-identity-and-freeze",
        Mode::Fn,
        "const seen=[];const t=s=>{seen.push(s);return s};for(let i=0;i<2;i++)t`same${i}`;t`other`;log(seen[0]===seen[1]);log(seen[0]===seen[2]);log(Object.isFrozen(seen[0])+':'+Object.isFrozen(seen[0].raw)+':'+Array.isArray(seen[0]))",
    ),
    (
        "tagged-call-chains",
        Mode::Fn,
        "const mk=p=>(s,...v)=>p+s.join('_')+v.join();log(mk('a')`x${1}y`);const o={f(){return(s)=>this.n+s[0]},n:'N'};log(o.f()`q`);class K{static t(s){return this.name+s[0]}}log(K.t`k`)",
    ),
    (
        "tagged-optional-chain-in-parens",
        Mode::Fn,
        "const o={n:'o',t(s){return this.n+s[0]}};log((o?.t)`a`);log((o?.['t'])`b`);const u=undefined;try{(u?.t)`c`}catch(e){log(msg(e))}",
    ),
    (
        "call-optional-chain-in-parens",
        Mode::Fn,
        "const o={n:'o',t(){return this&&this.n}};log((o?.t)());log((o?.['t'])());const u=null;try{(u?.t)()}catch(e){log(msg(e))}log((o.t)())",
    ),
    (
        "yield-positions",
        Mode::Fn,
        "function*g(){const a=[yield 'a',yield 'b'];const o={[yield 'k']:yield 'v',...(yield 's')};log(JSON.stringify(a)+JSON.stringify(o));log(`${yield 't'}!`);log((yield 'c')?(yield 'd'):0);switch(yield 'sw'){case 1:log('one')}try{yield 'try'}finally{log('fin:'+(yield 'fy'))}return yield* [7,8]}const it=g();let r=it.next(),n=0;while(!r.done){log('got:'+r.value);r=it.next(r.value==='s'?{z:1}:r.value==='sw'?1:++n)}log('ret:'+r.value)",
    ),
    (
        "yield-as-argument-and-operand",
        Mode::Fn,
        "function*g(){log(Math.max(yield 1,yield 2));log((yield 3)+(yield 4));log(typeof(yield 5));const f=yield 6;log(f(yield 7));yield;log('end')}const it=g();it.next();for(const v of [9,3,10,20,'x',a=>a*2,21,0,0])log(JSON.stringify(it.next(v)))",
    ),
    (
        "yield-star-forms",
        Mode::Fn,
        "function*inner(){const x=yield 'i1';log('inner got '+x);return 'iret'}function*g(){const r=yield*inner();log('r='+r);yield*'ab';yield*[1,[2]]}log(JSON.stringify([...g()]));const it=g();it.next();log(JSON.stringify(it.next('sent')))",
    ),
    (
        "yield-in-loops-and-closures",
        Mode::Fn,
        "function*g(){for(let i=0;i<3;i++){const f=()=>i;yield f}for(const k in {a:1,b:2})yield k;let j=0;do{yield 'd'+j}while(++j<2)}log([...g()].map(v=>typeof v==='function'?v():v).join())",
    ),
];

/// Sloppy-mode block functions (Annex B.3.3), in functions and at the top
/// level of a classic script, and function declarations in switch cases.
const ANNEX_B: &[Case] = &[
    (
        "function-block-binds-var",
        Mode::Classic,
        "(function(){const r=[];r.push(typeof f);{r.push(typeof f);function f(){return 1}r.push(typeof f)}r.push(typeof f+f());log(r.join())})()",
    ),
    (
        "function-duplicates-in-block",
        Mode::Classic,
        "(function(){{function f(){return 1}function f(){return 2}}log(typeof f+f())})()",
    ),
    (
        "function-catch-parameter",
        Mode::Classic,
        "(function(){try{throw 1}catch(f){{function f(){return 1}}log(typeof f)}log(typeof f)})()",
    ),
    (
        "function-parameter-blocks-var",
        Mode::Classic,
        "(function(f){{function f(){return 1}}log(typeof f)})(5)",
    ),
    (
        "function-enclosing-let-blocks-var",
        Mode::Classic,
        "(function(){{let f=1;{function f(){}}log(typeof f)}log(typeof f)})()",
    ),
    (
        "function-loop-head-blocks-var",
        Mode::Classic,
        "(function(){for(let f of [1]){function f(){}}for(const g in {a:1}){function g(){}}log(typeof f+typeof g)})()",
    ),
    (
        "function-nested-block-under-block-function",
        Mode::Classic,
        "(function(){{function f(){return 'outer'}{function f(){return 'inner'}}}log(f())})()",
    ),
    (
        "function-each-evaluation",
        Mode::Classic,
        "(function(){const r=[];{function f(){return 1}}r.push(f());f=9;r.push(f);{function f(){return 2}}r.push(f());log(r.join())})()",
    ),
    (
        "function-in-loop",
        Mode::Classic,
        "(function(){var r=[typeof f];for(var i=0;i<2;i++){r.push(typeof f);function f(){return i}}log(r.join()+f())})()",
    ),
    (
        "function-if-statement",
        Mode::Classic,
        "(function(){if(true)function f(){return 4};if(false);else function g(){return 5};log(f()+g())})()",
    ),
    (
        "function-labeled",
        Mode::Classic,
        "(function(){log(typeof f);l:function f(){return 5};{m:function g(){return 6}}log(f()+g())})()",
    ),
    (
        "function-switch-case",
        Mode::Classic,
        "(function(){log(typeof f);switch(1){case 0:function f(){return 'f'}case 1:log(typeof f)}log(typeof f)})()",
    ),
    (
        "function-var-same-name",
        Mode::Classic,
        "(function(){var f=1;log(typeof f);{function f(){}}log(typeof f)})()",
    ),
    (
        "function-generator-not-hoisted",
        Mode::Classic,
        "(function(){{function*g(){}async function h(){}}log(typeof g+typeof h)})()",
    ),
    (
        "function-arrow",
        Mode::Classic,
        "(()=>{{function f(){return 'a'}}log(typeof f)})()",
    ),
    (
        "function-arguments-name",
        Mode::Classic,
        "(function(){log(typeof arguments);{function arguments(){}}log(typeof arguments)})()",
    ),
    (
        "function-strict-not-hoisted",
        Mode::Classic,
        "(function(){'use strict';{function f(){}}log(typeof f)})()",
    ),
    (
        "global-block-binds-var",
        Mode::Classic,
        "log(typeof gf+':'+JSON.stringify(Object.getOwnPropertyDescriptor(globalThis,'gf')));{log(typeof gf);function gf(){return 1}}log(typeof gf+':'+gf()+':'+Object.getOwnPropertyDescriptor(globalThis,'gf').configurable)",
    ),
    (
        "global-key-order",
        Mode::Classic,
        "{function ka(){}}var kb;function kc(){}{function kd(){}}log(Object.keys(globalThis).filter(k=>/^k[a-d]$/.test(k)).join())",
    ),
    (
        "global-top-level-let-blocks-var",
        Mode::Classic,
        "let gl=1;{function gl(){}}log(typeof gl+':'+Object.hasOwn(globalThis,'gl'))",
    ),
    (
        "global-in-loop-and-if",
        Mode::Classic,
        "for(var i=0;i<2;i++){function gi(){return i}}if(true)function gj(){return 'j'};log(gi()+gj())",
    ),
    (
        "global-switch-and-try",
        Mode::Classic,
        "switch(1){case 1:function gs(){return 's'}}try{function gt(){return 't'}}finally{}log(gs()+gt())",
    ),
    (
        "global-accessor-property",
        Mode::Classic,
        "Object.defineProperty(globalThis,'acc',{get(){return 1},set(v){log('set:'+typeof v)},configurable:true});{function acc(){}}log(typeof acc)",
    ),
    (
        "global-strict-script",
        Mode::Classic,
        "'use strict';{function gstrict(){}}log(typeof gstrict)",
    ),
    (
        "function-closure-keeps-block-binding",
        Mode::Classic,
        "(function(){{function f(){return 1}var g=()=>f}f=2;log(typeof g()+':'+f)})()",
    ),
    (
        "function-in-class-method-is-strict",
        Mode::Classic,
        "class K{m(){{function f(){}}return typeof f}}log(new K().m())",
    ),
    (
        "global-labeled-top-level",
        Mode::Classic,
        "log(typeof lt);lab:function lt(){return 1};log(lt()+':'+Object.getOwnPropertyDescriptor(globalThis,'lt').configurable)",
    ),
    (
        "global-catch-simple-parameter",
        Mode::Classic,
        "try{throw 1}catch(gc){{function gc(){}}log(typeof gc)}log(typeof gc)",
    ),
    (
        "global-var-and-block-function",
        Mode::Classic,
        "var gav=1;log(typeof gav);{function gav(){}}log(typeof gav)",
    ),
    (
        "module-switch-case-function",
        Mode::Fn,
        "switch(2){case 1:function f(){return 'f'}case 2:log(typeof f+f())}",
    ),
];

/// A classic script's global declaration that shares a name with a builtin
/// the wrapper and runtime read.
const WRAPPER_NAMES: &[Case] = &[
    (
        "var-json",
        Mode::Classic,
        "var JSON={parse(){return 'mine'}};log(JSON.parse('1'));log(typeof globalThis.JSON.stringify)",
    ),
    (
        "function-object",
        Mode::Classic,
        "log(typeof Object+':'+Object.name);function Object(){return 'o'}log(Object());const d=globalThis.Reflect.getOwnPropertyDescriptor(globalThis,'Object');log(d.enumerable+':'+d.configurable+':'+d.writable)",
    ),
    (
        "let-promise",
        Mode::Classic,
        "let Promise=function(){log('fake')};(async()=>{await 0;log('awaited')})();log(typeof Promise)",
    ),
    (
        "var-promise-async",
        Mode::Classic,
        "var Promise=function(){log('fake')};async function f(){await null;return 1}f().then(v=>log('then:'+v));log('sync')",
    ),
    (
        "const-atob-class-reflect",
        Mode::Classic,
        "const atob=()=>'a';class Reflect{static x(){return 'r'}}log(atob()+Reflect.x())",
    ),
    (
        "function-json-and-symbol",
        Mode::Classic,
        "function JSON(){return 'j'}function Symbol(){return 's'}log(JSON()+Symbol()+typeof globalThis.JSON);for(const x of [1])log(x)",
    ),
    (
        "var-object-reassigned",
        Mode::Classic,
        "var Object=5,TypeError=6,Array=7;log(Object+TypeError+Array);const o={a:1,...{b:2}};log(JSON.stringify(o));log([...'ab'].join())",
    ),
    (
        "strict-function-and-class",
        Mode::Classic,
        "'use strict';function Map(){return 'm'}class Set{}log(Map()+typeof Set+Object.keys(globalThis).includes('Map'));const d=globalThis.Reflect.getOwnPropertyDescriptor(globalThis,'Map');log(d.enumerable+':'+d.configurable);log([...new globalThis.Set([1,2])].length)",
    ),
    (
        "annex-b-reserved-name",
        Mode::Classic,
        "log(typeof Array.isArray);{function Array(){return 'a'}}log(Array()+typeof globalThis.Array.isArray);log([1,2].map(x=>x*2).join())",
    ),
    (
        "seen-by-later-code",
        Mode::Classic,
        "var Symbol=1;function Error(m){this.m=m}setTimeout(()=>log('later:'+globalThis.Symbol+':'+typeof globalThis.Error),0);try{null.x}catch(e){log(e instanceof TypeError)}",
    ),
    (
        "function-undefined-fails",
        Mode::Classic,
        "log('ran');function undefined(){}",
    ),
];

/// Top-level declarations in a chunk of unknown kind that awaits at its top
/// level, which can only run as a module.
const UNKNOWN_TLA: &[Case] = &[
    (
        "declarations",
        Mode::Unknown,
        "const x=await Promise.resolve(1);let y=2;var z=3;function f(){return x+y+z}class C{m(){return f()}}log(new C().m());log(typeof this);log(Object.hasOwn(globalThis,'z')+':'+Object.hasOwn(globalThis,'f'))",
    ),
    (
        "strict-functions",
        Mode::Unknown,
        "function t(){return this}log(typeof t());await null;try{undeclared=1}catch(e){log(msg(e))}",
    ),
    (
        "module-strict-free-write",
        Mode::Module,
        "globalThis.gw=1;gw=2;log(gw);try{undeclaredModuleName=1}catch(e){log(msg(e))}log(Object.hasOwn(globalThis,'undeclaredModuleName'))",
    ),
    (
        "for-await-top-level",
        Mode::Unknown,
        "let n=0;for await(const v of [1,Promise.resolve(2)])n+=v;log(n)",
    ),
];

#[test]
fn for_let_closures_get_per_iteration_environments() {
    check("for-let", FOR_LET);
}

#[test]
fn using_declarations_dispose_like_native() {
    check("using", USING);
}

#[test]
fn await_using_declarations_dispose_like_native() {
    check("await-using", AWAIT_USING);
}

#[test]
fn bigint_update_expressions() {
    check("bigint", BIGINT_UPDATE);
}

#[test]
fn discarded_updates_match_postfix() {
    check("discarded", DISCARDED_UPDATE);
}

#[test]
fn calls_without_an_argument_list() {
    check("callargs", CALL_ARGS);
}

#[test]
fn object_keys_tagged_templates_and_yield() {
    check("keys", KEYS_TEMPLATES_YIELD);
}

#[test]
fn sloppy_block_functions_follow_annex_b() {
    check("annex-b", ANNEX_B);
}

#[test]
fn classic_globals_named_like_wrapper_builtins() {
    check("wrapper-names", WRAPPER_NAMES);
}

#[test]
fn unknown_kind_top_level_await_declarations() {
    check("unknown-tla", UNKNOWN_TLA);
}
