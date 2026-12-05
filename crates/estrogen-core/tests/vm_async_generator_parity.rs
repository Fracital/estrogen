//! Native parity for async generators and `for await`: handlers live across
//! `await` and `yield`, `yield*` delegation to async and sync iterables,
//! `for await` inside async generators and with destructuring or member
//! heads, a top-level `for await` in a module, and async generator methods.
//! Each fixture logs every `next`, `throw` and `return` call a delegate or
//! iterator sees, every finally entry, and a chain of microtask ticks, so the
//! comparison checks the order of settlements against other microtasks, not
//! only the final values.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!("estrogen-agen-{}-{tag}.mjs", std::process::id()));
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

/// Shared fixture helpers.
///
/// - `ticks(n)` starts a chain of `n` microtasks that log `t1`..`tn`, so a
///   log shows how many ticks a settlement took.
/// - `it(id, n, mode)` is a sync iterable whose `next` and `return` log;
///   mode `'throw'` makes `return()` throw and `'prim'` makes it return 1.
/// - `ait(id, n, mode)` is an async iterable built from plain methods that
///   return promises. Mode `'throw'` rejects `return()`, `'prim'` resolves it
///   to 1, `'noreturn'` and `'nothrow'` leave the method out.
/// - `full(e)` keeps the error class and V8's message; `badCtor(v)` is a
///   promise whose `constructor` getter throws, so PromiseResolve fails.
/// - `pit(id, vals)` is a sync iterable whose values are given as is, so a
///   promise value tests async-from-sync unwrapping.
const HELPERS: &str = r#"const events=[];const log=(s)=>{events.push(s)};
const msg=(e)=>e instanceof TypeError?'TypeError':e&&e.message!==undefined?e.message:String(e);
const J=(v)=>JSON.stringify(v);const full=(e)=>e&&e.constructor?e.constructor.name+': '+e.message:String(e);
const badCtor=(v)=>{const p=Promise.resolve(v);Object.defineProperty(p,'constructor',{get(){log('ctor');throw new Error('ctor')}});return p};
const ticks=(n=8)=>{let p=Promise.resolve();for(let i=1;i<=n;i++){p=p.then(()=>log('t'+i))}return p};
function it(id,n=2,mode){let i=0;return{[Symbol.iterator](){return{next(v){log('next:'+id+':'+v);return i<n?{value:id+i++,done:false}:{value:'r'+id,done:true}},return(v){log('return:'+id+':'+v);if(mode==='throw')throw new Error('ret-'+id);if(mode==='prim')return 1;return{value:v,done:true}}}}}}
function ait(id,n=2,mode){let i=0;const o={next(v){log('anext:'+id+':'+v);return Promise.resolve(i<n?{value:id+i++,done:false}:{value:'r'+id,done:true})}};if(mode!=='noreturn')o.return=function(v){log('areturn:'+id+':'+v);if(mode==='throw')return Promise.reject(new Error('aret-'+id));if(mode==='prim')return Promise.resolve(1);return Promise.resolve({value:v,done:true})};if(mode!=='nothrow')o.throw=function(e){log('athrow:'+id+':'+msg(e));return Promise.resolve({value:'caught-'+id,done:false})};return{[Symbol.asyncIterator](){log('get:'+id);return o}}}
function pit(id,vals,mode){let i=0;return{[Symbol.iterator](){return{next(v){log('pnext:'+id);return i<vals.length?{value:vals[i++],done:false}:{value:'r'+id,done:true}},return(v){log('preturn:'+id+':'+v);if(mode==='throw')throw new Error('pret-'+id);return{value:v,done:true}}}}}}
"#;

/// Where a case body runs.
#[derive(Clone, Copy)]
enum Mode {
    /// Inside an async function; it may `return`, and an escaping throw is
    /// logged as `uncaught:`.
    Body,
    /// At the top level of a module that the caller knows is a module.
    Module,
}

/// `(name, mode, body)`.
type Case = (&'static str, Mode, &'static str);

use Mode::{Body, Module};

/// Item 1: an async generator's own try/catch/finally, for-of or for-in that
/// holds a handler live across an `await` or `yield`.
const LIVE_HANDLERS: &[Case] = &[
    (
        "try-catch-await-throw-after",
        Body,
        "async function*g(){try{await null;log('a');throw new Error('x')}catch(e){log('c:'+msg(e));yield 'c'}log('end')}const i=g();ticks();log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "try-catch-await-rejection",
        Body,
        "async function*g(){try{await Promise.reject(new Error('rj'))}catch(e){log('c:'+msg(e))}yield 1}const i=g();ticks();log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "try-finally-yield-return",
        Body,
        "async function*g(){try{yield 1;log('unreached')}finally{log('fin')}}const i=g();await i.next();ticks();log(J(await i.return(5)));log(J(await i.next()))",
    ),
    (
        "try-finally-await-in-finally-return",
        Body,
        "async function*g(){try{yield 1}finally{log('fin');await null;log('fin2')}}const i=g();await i.next();ticks();log(J(await i.return(5)))",
    ),
    (
        "try-catch-yield-consumer-throw",
        Body,
        "async function*g(){try{yield 1}catch(e){log('c:'+msg(e));yield 'again'}yield 'after'}const i=g();await i.next();ticks();log(J(await i.throw(new Error('t'))));log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "try-catch-finally-yield-throw",
        Body,
        "async function*g(){try{yield 1}catch(e){log('c:'+msg(e));await null;yield 'c'}finally{log('fin');await null;log('fin2')}}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "forof-yield-return-closes",
        Body,
        "async function*g(){for(const x of it('a',3)){yield x}}const i=g();log(J(await i.next()));ticks();log(J(await i.return(9)));log(J(await i.next()))",
    ),
    (
        "forof-await-throw-closes",
        Body,
        "async function*g(){for(const x of it('a',3)){await null;if(x==='a1')throw new Error('b');yield x}}const out=[];try{for await(const v of g())out.push(v)}catch(e){log('c:'+msg(e))}log(J(out))",
    ),
    (
        "forof-yield-consumer-throw-closes",
        Body,
        "async function*g(){try{for(const x of it('a',3)){yield x}}catch(e){log('c:'+msg(e))}yield 'z'}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "forof-yield-throw-return-throws",
        Body,
        "async function*g(){for(const x of it('a',3,'throw')){yield x}}const i=g();await i.next();try{await i.throw(new Error('orig'))}catch(e){log('c:'+msg(e))}",
    ),
    (
        "forof-yield-return-return-throws",
        Body,
        "async function*g(){for(const x of it('a',3,'throw')){yield x}}const i=g();await i.next();try{await i.return(1)}catch(e){log('c:'+msg(e))}log(J(await i.next()))",
    ),
    (
        "forin-yield-return",
        Body,
        "async function*g(){const o={p:1,q:2,r:3};try{for(const k in o){yield k}}finally{log('fin')}}const i=g();log(J(await i.next()));log(J(await i.return('x')))",
    ),
    (
        "forin-await-continue",
        Body,
        "async function*g(){const o={p:1,q:2,r:3};for(const k in o){try{await null;if(k==='q')continue;yield k}finally{log('fin:'+k)}}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "nested-try-forof-yield-throw",
        Body,
        "async function*g(){for(const a of it('a')){try{try{yield a}finally{log('f1:'+a);await null}}catch(e){log('c:'+msg(e))}}}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "finally-yield-overrides-return",
        Body,
        "async function*g(){try{yield 1}finally{yield 'fy';log('after-fy')}}const i=g();await i.next();log(J(await i.return(5)));log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "finally-return-overrides-throw",
        Body,
        "async function*g(){try{yield 1}finally{await null;return 'mine'}}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "yield-in-catch-then-return",
        Body,
        "async function*g(){try{throw new Error('x')}catch(e){yield 'in-catch'}finally{log('fin')}}const i=g();log(J(await i.next()));log(J(await i.return(3)))",
    ),
    (
        "return-while-in-finally-yield",
        Body,
        "async function*g(){try{yield 1}finally{log('fin');yield 2;log('unreached')}}const i=g();await i.next();log(J(await i.return(5)));log(J(await i.return(6)));log(J(await i.next()))",
    ),
    (
        "throw-before-start",
        Body,
        "async function*g(){try{log('body');yield 1}finally{log('fin')}}const i=g();ticks();try{await i.throw(new Error('early'))}catch(e){log('c:'+msg(e))}log(J(await i.next()))",
    ),
    (
        "return-before-start-promise",
        Body,
        "async function*g(){try{log('body');yield 1}finally{log('fin')}}const i=g();ticks();log(J(await i.return(Promise.resolve(7))));log(J(await i.next()))",
    ),
    (
        "queued-requests-order",
        Body,
        "async function*g(){try{yield 1;await null;yield 2}finally{log('fin')}}const i=g();ticks();const ps=[i.next(),i.next(),i.return(8),i.next(),i.throw(new Error('late'))];for(const p of ps)p.then(v=>log('ok:'+J(v)),e=>log('err:'+msg(e)));await Promise.allSettled(ps);await ticks(2)",
    ),
    (
        "return-while-running-queued",
        Body,
        "async function*g(){try{await null;log('step');yield 1;yield 2}finally{log('fin')}}const i=g();const a=i.next();const b=i.return(4);ticks();log(J(await a));log(J(await b));log(J(await i.next()))",
    ),
    (
        "finally-await-ticks-on-return",
        Body,
        "async function*g(){try{yield 1}finally{log('fin');await null;log('fin-a');await null;log('fin-b')}}const i=g();await i.next();const p=i.return(2).then(v=>log('ret:'+J(v)));ticks(10);await p;await ticks(2)",
    ),
    (
        "yield-await-in-try",
        Body,
        "async function*g(){try{const v=yield await Promise.resolve('aw');log('got:'+v)}finally{log('fin')}}const i=g();ticks();log(J(await i.next()));log(J(await i.next('in')))",
    ),
    (
        "next-ticks-try-finally",
        Body,
        "async function*g(){try{yield 1;yield 2}finally{log('fin')}}const i=g();const p=i.next().then(v=>log('n1:'+J(v)));ticks();await p;const q=i.next().then(v=>log('n2:'+J(v)));ticks();await q;const r=i.next().then(v=>log('n3:'+J(v)));ticks();await r;await ticks(3)",
    ),
    (
        "labeled-break-forof-finally-await",
        Body,
        "async function*g(){outer:for(const a of it('a')){for(const b of it('b')){try{yield a+b;break outer}finally{log('fin');await null}}}yield 'after'}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "continue-forof-finally-await",
        Body,
        "async function*g(){for(const a of it('a',3)){try{if(a==='a1')continue;yield a}finally{await null;log('fin:'+a)}}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "switch-in-try-yield",
        Body,
        "async function*g(){for(const x of it('a',3)){try{switch(x){case 'a0':yield 'zero';break;case 'a1':await null;continue;default:yield 'd'}}finally{log('fin:'+x)}}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "yield-rejected-promise-caught",
        Body,
        "async function*g(){try{yield Promise.reject(new Error('yr'))}catch(e){log('c:'+msg(e));yield 'ok'}}const i=g();ticks();log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "uncaught-throw-finally-await",
        Body,
        "async function*g(){try{yield 1;throw new Error('boom')}finally{log('fin');await null;log('fin2')}}const i=g();await i.next();try{await i.next()}catch(e){log('c:'+msg(e))}log(J(await i.next()))",
    ),
    (
        "return-promise-awaited-ticks",
        Body,
        "async function*g(){try{yield 1}finally{log('fin')}}const i=g();await i.next();const p=i.return(Promise.resolve(3)).then(v=>log('ret:'+J(v)));ticks(10);await p;await ticks(2)",
    ),
    (
        "throw-ticks-caught",
        Body,
        "async function*g(){try{yield 1}catch(e){log('c');return 'r'}}const i=g();await i.next();const p=i.throw(new Error('x')).then(v=>log('thr:'+J(v)));ticks(10);await p;await ticks(2)",
    ),
    (
        "throw-ticks-uncaught",
        Body,
        "async function*g(){try{yield 1}finally{log('fin')}}const i=g();await i.next();const p=i.throw(new Error('x')).catch(e=>log('rej:'+msg(e)));ticks(10);await p;await ticks(2)",
    ),
];

/// Item 2: `yield*` inside an async generator.
const DELEGATION: &[Case] = &[
    (
        "ystar-async-gen-values",
        Body,
        "async function*inner(){yield 'i1';await null;yield 'i2';return 'ir'}async function*g(){const r=yield*inner();log('r:'+r);yield 'g'}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-sync-array",
        Body,
        "async function*g(){const r=yield*[1,2,3];log('r:'+r)}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-sync-promise-values",
        Body,
        "async function*g(){yield*pit('p',[Promise.resolve('a'),'b',Promise.resolve('c')])}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-sync-rejected-value",
        Body,
        "async function*g(){try{yield*pit('p',['a',Promise.reject(new Error('pr')),'c'])}catch(e){log('c:'+msg(e))}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-next-forwarding",
        Body,
        "async function*g(){const r=yield*ait('a',3);log('r:'+r)}const i=g();log(J(await i.next('x0')));log(J(await i.next('x1')));log(J(await i.next('x2')));log(J(await i.next('x3')))",
    ),
    (
        "ystar-throw-forwarded-async-gen",
        Body,
        "async function*inner(){try{yield 'i1'}catch(e){log('ic:'+msg(e));yield 'i2'}}async function*g(){yield*inner();yield 'g'}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "ystar-throw-forwarded-iterator",
        Body,
        "async function*g(){const r=yield*ait('a',3);log('r:'+r)}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "ystar-throw-missing-method",
        Body,
        "async function*g(){try{yield*ait('a',3,'nothrow')}catch(e){log('c:'+msg(e))}yield 'z'}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "ystar-throw-missing-method-return-rejects",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){log('n');return Promise.resolve({value:1,done:false})},return(){log('r');return Promise.reject(new Error('rr'))}}}};async function*g(){try{yield*d}catch(e){log('c:'+msg(e))}}const i=g();await i.next();log(J(await i.throw(new Error('t'))))",
    ),
    (
        "ystar-return-forwarded",
        Body,
        "async function*g(){try{yield*ait('a',3)}finally{log('fin')}}const i=g();await i.next();ticks();log(J(await i.return(5)));log(J(await i.next()))",
    ),
    (
        "ystar-return-missing-method",
        Body,
        "async function*g(){try{yield*ait('a',3,'noreturn')}finally{log('fin')}}const i=g();await i.next();ticks();log(J(await i.return(5)));log(J(await i.next()))",
    ),
    (
        "ystar-return-promise-missing-method",
        Body,
        "async function*g(){yield*ait('a',3,'noreturn')}const i=g();await i.next();log(J(await i.return(Promise.resolve(6))))",
    ),
    (
        "ystar-return-sync-missing-method",
        Body,
        "const d={[Symbol.iterator](){return{next(){log('n');return{value:1,done:false}}}}};async function*g(){try{yield*d}finally{log('fin')}}const i=g();await i.next();log(J(await i.return(5)))",
    ),
    (
        "ystar-throw-sync-missing-method",
        Body,
        "async function*g(){try{yield*it('a',3)}catch(e){log('c:'+msg(e))}}const i=g();await i.next();log(J(await i.throw(new Error('t'))))",
    ),
    (
        "ystar-throw-sync-with-method",
        Body,
        "const d={[Symbol.iterator](){return{next(){log('n');return{value:1,done:false}},throw(e){log('th:'+msg(e));return{value:'tv',done:false}}}}};async function*g(){yield*d}const i=g();await i.next();log(J(await i.throw(new Error('t'))))",
    ),
    (
        "ystar-return-sync-with-method",
        Body,
        "async function*g(){try{yield*it('a',3)}finally{log('fin')}}const i=g();await i.next();log(J(await i.return(Promise.resolve(5))))",
    ),
    (
        "ystar-next-nonobject",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve(1)}}}};async function*g(){try{yield*d}catch(e){log('c:'+msg(e))}yield 'z'}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-return-nonobject",
        Body,
        "async function*g(){try{yield*ait('a',3,'prim')}catch(e){log('c:'+msg(e));yield 'c'}}const i=g();await i.next();log(J(await i.return(5)));log(J(await i.next()))",
    ),
    (
        "ystar-throw-nonobject",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},throw(){return Promise.resolve(2)}}}};async function*g(){try{yield*d}catch(e){log('c:'+msg(e))}}const i=g();await i.next();log(J(await i.throw(new Error('t'))))",
    ),
    (
        "ystar-non-iterable",
        Body,
        "async function*g(){try{yield*5}catch(e){log('c:'+msg(e))}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-async-iterator-null-falls-back",
        Body,
        "const d={[Symbol.asyncIterator]:null,[Symbol.iterator](){log('sync');return[7,8][Symbol.iterator]()}};async function*g(){yield*d}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-async-ticks",
        Body,
        "async function*g(){yield*ait('a',2)}const i=g();ticks(12);const p1=i.next().then(v=>log('n1:'+J(v)));await p1;const p2=i.next().then(v=>log('n2:'+J(v)));ticks(12);await p2;const p3=i.next().then(v=>log('n3:'+J(v)));ticks(12);await p3;await ticks(3)",
    ),
    (
        "ystar-sync-ticks",
        Body,
        "async function*g(){yield*it('a',2)}const i=g();ticks(12);const p1=i.next().then(v=>log('n1:'+J(v)));await p1;const p2=i.next().then(v=>log('n2:'+J(v)));ticks(12);await p2;const p3=i.next().then(v=>log('n3:'+J(v)));ticks(12);await p3;await ticks(3)",
    ),
    (
        "ystar-async-gen-ticks",
        Body,
        "async function*inner(){yield 1;yield 2}async function*g(){yield*inner()}const i=g();ticks(12);const p1=i.next().then(v=>log('n1:'+J(v)));await p1;ticks(12);const p2=i.return(5).then(v=>log('r:'+J(v)));await p2;await ticks(3)",
    ),
    (
        "ystar-result-getters",
        Body,
        "const res=(v,d)=>({get done(){log('done:'+v);return d},get value(){log('value:'+v);return v}});let n=0;const d={[Symbol.asyncIterator](){return{next(){n++;return Promise.resolve(res('v'+n,n>2))}}}};async function*g(){const r=yield*d;log('r:'+r)}const i=g();log(J(await i.next()));log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "ystar-value-promise-not-awaited",
        Body,
        "const d={[Symbol.asyncIterator](){let k=0;return{next(){k++;return Promise.resolve(k<2?{value:Promise.resolve('inner'),done:false}:{value:undefined,done:true})}}}};async function*g(){yield*d}const i=g();const r=await i.next();log(String(r.value instanceof Promise)+':'+r.done);log(J(await i.next()))",
    ),
    (
        "ystar-next-method-cached",
        Body,
        "const o={k:0,next(){log('n1');this.next=function(){log('replaced');return Promise.resolve({done:true})};return Promise.resolve(this.k++<3?{value:this.k,done:false}:{done:true})}};const d={[Symbol.asyncIterator](){return o}};async function*g(){yield*d}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-try-catch-delegate-throws",
        Body,
        "async function*inner(){yield 1;await null;throw new Error('inner')}async function*g(){try{yield*inner()}catch(e){log('c:'+msg(e));yield 'recovered'}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-nested-two-levels",
        Body,
        "async function*a(){yield 'a1';const v=yield 'a2';log('a-got:'+v);return 'ar'}async function*b(){const r=yield*a();log('b-r:'+r);return 'br'}async function*g(){const r=yield*b();log('g-r:'+r)}const i=g();log(J(await i.next()));log(J(await i.next()));log(J(await i.next('sent')))",
    ),
    (
        "ystar-nested-throw-forwarded",
        Body,
        "async function*a(){try{yield 'a1'}catch(e){log('a-c:'+msg(e));return 'ar'}}async function*b(){try{return yield*a()}finally{log('b-fin')}}async function*g(){const r=yield*b();log('g-r:'+r);yield 'g'}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "ystar-nested-return-forwarded",
        Body,
        "async function*a(){try{yield 'a1'}finally{log('a-fin');await null}}async function*b(){try{yield*a()}finally{log('b-fin')}}async function*g(){try{yield*b()}finally{log('g-fin')}}const i=g();await i.next();ticks();log(J(await i.return(5)))",
    ),
    (
        "ystar-return-promise-forwarded",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},return(v){log('ret-arg:'+(v instanceof Promise?'promise':v));return Promise.resolve({value:'dv',done:true})}}}};async function*g(){yield*d}const i=g();await i.next();log(J(await i.return(Promise.resolve('pv'))))",
    ),
    (
        "ystar-return-not-done-continues",
        Body,
        "const d={[Symbol.asyncIterator](){let r=0;return{next(){return Promise.resolve({value:'n',done:false})},return(v){r++;log('ret:'+v);return Promise.resolve({value:'rv'+r,done:r>1})}}}};async function*g(){const x=yield*d;log('unreached:'+x)}const i=g();await i.next();log(J(await i.return(1)));log(J(await i.return(2)));log(J(await i.next()))",
    ),
    (
        "ystar-throw-done-resumes",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:'n',done:false})},throw(e){log('th:'+msg(e));return Promise.resolve({value:'tv',done:true})}}}};async function*g(){const x=yield*d;log('x:'+x);yield 'after'}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "ystar-inner-awaits",
        Body,
        "async function*inner(){await null;log('i-a');yield 1;await new Promise(r=>setTimeout(r,2));log('i-b');yield 2}async function*g(){yield 0;yield*inner();yield 3}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-consumer-break",
        Body,
        "async function*inner(){try{yield 1;yield 2}finally{log('i-fin')}}async function*g(){try{yield*inner()}finally{log('g-fin')}}for await(const v of g()){log('v:'+v);break}log('after')",
    ),
    (
        "ystar-throw-ticks",
        Body,
        "async function*g(){yield*ait('a',3)}const i=g();await i.next();const p=i.throw(new Error('t')).then(v=>log('thr:'+J(v)));ticks(12);await p;await ticks(2)",
    ),
    (
        "ystar-return-ticks-sync",
        Body,
        "async function*g(){yield*it('a',3)}const i=g();await i.next();const p=i.return(4).then(v=>log('ret:'+J(v)));ticks(12);await p;await ticks(2)",
    ),
    (
        "ystar-get-iterator-throws",
        Body,
        "const d={[Symbol.asyncIterator](){throw new Error('gi')}};async function*g(){try{yield*d}catch(e){log('c:'+msg(e))}yield 'z'}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-next-throws-sync",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){throw new Error('nt')}}}};async function*g(){try{yield*d}catch(e){log('c:'+msg(e))}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-sync-return-throws",
        Body,
        "async function*g(){try{yield*pit('p',[1,2],'throw')}catch(e){log('c:'+msg(e));yield 'c'}}const i=g();await i.next();log(J(await i.return(3)));log(J(await i.next()))",
    ),
    (
        "ystar-in-arrow-wrapped-gen",
        Body,
        "const mk=(src)=>(async function*(){yield*src})();const out=[];for await(const v of mk(ait('a',2)))out.push(v);log(J(out))",
    ),
];

/// Item 3: `for await` inside an async generator, and with destructuring and
/// member heads.
const FOR_AWAIT: &[Case] = &[
    (
        "fa-in-agen-yield-each",
        Body,
        "async function*g(){for await(const x of ait('a',3)){yield x+'!'}log('done')}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "fa-in-agen-consumer-return",
        Body,
        "async function*g(){try{for await(const x of ait('a',3)){yield x}}finally{log('fin')}}const i=g();log(J(await i.next()));ticks();log(J(await i.return(9)));log(J(await i.next()))",
    ),
    (
        "fa-in-agen-consumer-throw",
        Body,
        "async function*g(){try{for await(const x of ait('a',3)){try{yield x}finally{log('f:'+x)}}}catch(e){log('c:'+msg(e));yield 'c'}}const i=g();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "fa-in-agen-return-noreturn",
        Body,
        "async function*g(){for await(const x of ait('a',3,'noreturn')){yield x}}const i=g();await i.next();log(J(await i.return(2)))",
    ),
    (
        "fa-in-agen-return-rejects",
        Body,
        "async function*g(){for await(const x of ait('a',3,'throw')){yield x}}const i=g();await i.next();try{await i.return(2)}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-in-agen-over-agen",
        Body,
        "async function*src(){try{yield 1;yield 2;yield 3}finally{log('src-fin')}}async function*g(){for await(const x of src()){if(x===2)break;yield x*10}yield 'end'}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "fa-in-agen-ticks",
        Body,
        "async function*g(){for await(const x of ait('a',2)){yield x}}const i=g();const p1=i.next().then(v=>log('n1:'+J(v)));ticks(12);await p1;const p2=i.next().then(v=>log('n2:'+J(v)));ticks(12);await p2;const p3=i.next().then(v=>log('n3:'+J(v)));ticks(12);await p3;await ticks(3)",
    ),
    (
        "fa-array-destructure",
        Body,
        "for await(const [a,b] of pit('p',[[1,2],Promise.resolve([3,4])])){log(a+':'+b)}",
    ),
    (
        "fa-object-destructure-default",
        Body,
        "for await(const {x,y=2,...rest} of pit('p',[{x:1,z:3},{x:4,y:5}])){log(x+':'+y+':'+J(rest))}",
    ),
    (
        "fa-member-head",
        Body,
        "const o={set p(v){log('set:'+v)}};for await(o.p of ait('a',2)){log('body')}",
    ),
    (
        "fa-computed-member-head",
        Body,
        "const o={};let k=0;const key=()=>{log('key');return 'k'+k++};for await(o[key()] of ait('a',2)){}log(J(o))",
    ),
    (
        "fa-array-assignment-head",
        Body,
        "let a,b;for await([a,b] of pit('p',[[1,2],[3,4]])){log(a+b)}log(a+':'+b)",
    ),
    (
        "fa-object-assignment-head",
        Body,
        "let a,o={};for await({a,b:o.q} of pit('p',[{a:1,b:2}])){log(a+':'+o.q)}",
    ),
    (
        "fa-var-destructure",
        Body,
        "for await(var [v,w=9] of pit('p',[[1],[2,3]])){log(v+':'+w)}log('last:'+v+':'+w)",
    ),
    (
        "fa-destructure-throws-closes",
        Body,
        "try{for await(const [a] of ait('a',2)){log('body')}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-destructure-null-closes",
        Body,
        "try{for await(const {a} of pit('p',[null])){log('body')}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-destructure-await-default",
        Body,
        "for await(const {a=await Promise.resolve('d')} of pit('p',[{},{a:1}])){log('a:'+a)}",
    ),
    (
        "fa-destructure-in-agen",
        Body,
        "async function*g(){for await(const [k,v] of pit('p',[['a',1],['b',2]])){yield k+v}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "fa-member-head-in-agen",
        Body,
        "const o={};async function*g(){for await(o.v of ait('a',2)){yield o.v}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "fa-sync-promise-values",
        Body,
        "for await(const x of pit('p',[Promise.resolve('a'),'b'])){log('x:'+x)}",
    ),
    (
        "fa-sync-rejected-value-closes",
        Body,
        "try{for await(const x of pit('p',['a',Promise.reject(new Error('pr')),'c'])){log('x:'+x)}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-sync-break-closes",
        Body,
        "for await(const x of pit('p',['a','b'])){log('x:'+x);break}log('after')",
    ),
    (
        "fa-next-nonobject",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve(3)},return(){log('ret');return Promise.resolve({})}}}};try{for await(const x of d){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-return-nonobject-on-break",
        Body,
        "try{for await(const x of ait('a',2,'prim')){break}}catch(e){log('c:'+msg(e))}log('after')",
    ),
    (
        "fa-return-noncallable",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},return:1}}};try{for await(const x of d){break}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-return-null",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},return:null}}};for await(const x of d){break}log('after')",
    ),
    (
        "fa-next-method-cached",
        Body,
        "let k=0;const o={next(){log('n1');this.next=()=>{log('replaced');return Promise.resolve({done:true})};return Promise.resolve(k++<3?{value:k,done:false}:{done:true})}};const d={[Symbol.asyncIterator](){return o}};for await(const x of d){log('x:'+x)}",
    ),
    (
        "fa-result-getters",
        Body,
        "const res=(v,d)=>({get done(){log('done:'+v);return d},get value(){log('value:'+v);return v}});let n=0;const d={[Symbol.asyncIterator](){return{next(){n++;return Promise.resolve(res('v'+n,n>2))}}}};for await(const x of d){log('x:'+x)}",
    ),
    (
        "fa-ticks-break",
        Body,
        "const p=(async()=>{for await(const x of ait('a',3)){if(x==='a1')break}log('after')})();ticks(12);await p;await ticks(2)",
    ),
    (
        "fa-ticks-plain",
        Body,
        "const p=(async()=>{for await(const x of pit('p',['a','b'])){log('x:'+x)}log('after')})();ticks(12);await p;await ticks(2)",
    ),
    (
        "fa-body-throw-return-rejects",
        Body,
        "try{for await(const x of ait('a',2,'throw')){throw new Error('body')}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-labeled-continue-nested",
        Body,
        "outer:for await(const a of ait('a',2)){for await(const [b] of pit('p',[['x'],['y']])){log(a+b);continue outer}}log('after')",
    ),
    (
        "fa-let-closures",
        Body,
        "const fns=[];for await(let x of ait('a',3)){fns.push(()=>x)}log(fns.map(f=>f()).join())",
    ),
    (
        "fa-destructure-closures",
        Body,
        "const fns=[];for await(const [x] of pit('p',[[1],[2]])){fns.push(()=>x)}log(fns.map(f=>f()).join())",
    ),
    (
        "fa-get-async-iterator-not-callable",
        Body,
        "try{for await(const x of {[Symbol.asyncIterator]:1}){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-iterator-nonobject",
        Body,
        "try{for await(const x of {[Symbol.asyncIterator](){return 1}}){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-return-in-agen-body",
        Body,
        "async function*g(){for await(const x of ait('a',3)){if(x==='a1')return 'early';yield x}}const i=g();log(J(await i.next()));log(J(await i.next()));log(J(await i.next()))",
    ),
];

/// Item 4: a top-level `for await` in a module.
const MODULES: &[Case] = &[
    (
        "module-fa-basic",
        Module,
        "for await(const x of ait('a',2)){log('x:'+x)}export const done=1;",
    ),
    (
        "module-fa-no-export",
        Module,
        "for await(const x of pit('p',[Promise.resolve(1),2])){log('x:'+x)}",
    ),
    (
        "module-fa-destructure",
        Module,
        "for await(const [a,b] of pit('p',[[1,2],[3,4]])){log(a*b)}export const k=2;",
    ),
    (
        "module-fa-break-finally",
        Module,
        "for await(const x of ait('a',3)){try{if(x==='a1')break;log('x:'+x)}finally{log('fin:'+x)}}",
    ),
    (
        "module-fa-over-agen",
        Module,
        "async function*g(){try{yield 1;yield*ait('a',1);yield 2}finally{log('fin')}}for await(const v of g()){log('v:'+v)}",
    ),
    (
        "module-fa-member-head",
        Module,
        "const o={};for await(o.x of ait('a',2)){log('o:'+o.x)}export{o};",
    ),
    (
        "module-fa-throw-caught",
        Module,
        "try{for await(const x of ait('a',2,'throw')){throw new Error('b')}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "module-fa-ticks",
        Module,
        "ticks(10);for await(const x of ait('a',2)){log('x:'+x)}log('after');await ticks(2);",
    ),
];

/// Item 5: async generator methods, in object literals and classes.
const METHODS: &[Case] = &[
    (
        "method-object-try-yield",
        Body,
        "const o={tag:'o',async*m(){try{yield this.tag;await null;yield 2}finally{log('fin')}}};const i=o.m();log(J(await i.next()));log(J(await i.return(4)))",
    ),
    (
        "method-object-ystar",
        Body,
        "const o={async*m(){const r=yield*ait('a',2);log('r:'+r)}};const out=[];for await(const v of o.m())out.push(v);log(J(out))",
    ),
    (
        "method-object-computed-async-iterator",
        Body,
        "const o={data:[1,2],async*[Symbol.asyncIterator](){for(const x of this.data){try{await null;yield x}finally{log('f:'+x)}}}};for await(const v of o){log('v:'+v);if(v===1)break}",
    ),
    (
        "method-class-for-await",
        Body,
        "class C{constructor(){this.src=ait('a',2)}async*m(){for await(const [x] of pit('p',[['q']])){yield x}for await(const y of this.src){yield y}}}const out=[];for await(const v of new C().m())out.push(v);log(J(out))",
    ),
    (
        "method-class-static-ystar-throw",
        Body,
        "class C{static async*m(){try{yield*ait('a',3)}catch(e){log('c:'+msg(e))}}}const i=C.m();await i.next();log(J(await i.throw(new Error('t'))))",
    ),
    (
        "method-class-try-catch-throw",
        Body,
        "class C{async*m(){try{yield 1}catch(e){log('c:'+msg(e));yield 'c'}finally{await null;log('fin')}}}const i=new C().m();await i.next();log(J(await i.throw(new Error('t'))));log(J(await i.next()))",
    ),
    (
        "method-class-forof-return",
        Body,
        "class C{async*m(){for(const x of it('a',3)){yield x}}}const i=new C().m();await i.next();log(J(await i.return(3)))",
    ),
    (
        "method-class-private-ystar",
        Body,
        "class C{#v='pv';async*m(){yield this.#v;yield*[1,2]}}const out=[];for await(const v of new C().m())out.push(v);log(J(out))",
    ),
    (
        "method-object-super-free-forin",
        Body,
        "const o={a:1,b:2,async*keys(){for(const k in this){if(typeof this[k]==='number'){await null;yield k}}}};const out=[];for await(const v of o.keys())out.push(v);log(J(out))",
    ),
    (
        "method-class-computed-name-ystar",
        Body,
        "const n='gen';class C{async*[n](){yield*pit('p',[Promise.resolve('x')])}}const out=[];for await(const v of new C()[n]())out.push(v);log(J(out)+':'+C.prototype[n].name)",
    ),
];

/// Protocol edges: getters that throw, PromiseResolve that throws, exact
/// TypeError messages, argument counts, and requests queued while a `yield*`
/// is active or after the generator is done.
const EDGES: &[Case] = &[
    (
        "fa-value-getter-throws-no-close",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false,get value(){throw new Error('vg')}})},return(){log('ret');return Promise.resolve({})}}}};try{for await(const x of d){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-done-getter-throws-no-close",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({get done(){throw new Error('dg')}})},return(){log('ret');return Promise.resolve({})}}}};try{for await(const x of d){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-next-throws-sync-no-close",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){throw new Error('ns')},return(){log('ret');return Promise.resolve({})}}}};try{for await(const x of d){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-next-rejects-no-close",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.reject(new Error('nr'))},return(){log('ret');return Promise.resolve({})}}}};try{for await(const x of d){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-return-getter-throws-on-break",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},get return(){log('get-ret');throw new Error('rg')}}}};try{for await(const x of d){break}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-return-getter-throws-body-throw-wins",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},get return(){log('get-ret');throw new Error('rg')}}}};try{for await(const x of d){throw new Error('body')}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-return-noncallable-body-throw-wins",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return Promise.resolve({value:1,done:false})},return:'x'}}};try{for await(const x of d){throw new Error('body')}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-member-target-throws-closes",
        Body,
        "const o=null;try{for await(o.p of ait('a',2)){}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-messages",
        Body,
        "const run=async(d)=>{try{for await(const x of d){break}}catch(e){log(full(e))}};await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve(3)}}}});await run({[Symbol.asyncIterator](){return{next:1}}});await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})},return(){return Promise.resolve(1)}}}});await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})},return:1}}});await run({[Symbol.iterator](){return{next(){return 3}}}});await run({[Symbol.iterator](){return{next(){return{done:false}},return(){return 3}}}});await run({[Symbol.asyncIterator](){return 3}})",
    ),
    (
        "fa-sync-break-no-return-ticks",
        Body,
        "const p=(async()=>{for await(const x of [1,2,3]){log('x:'+x);break}log('after')})();ticks(10);await p;await ticks(2)",
    ),
    (
        "fa-sync-break-return-ticks",
        Body,
        "const p=(async()=>{for await(const x of pit('p',[1,2])){break}log('after')})();ticks(10);await p;await ticks(2)",
    ),
    (
        "fa-promise-resolve-throws",
        Body,
        "try{for await(const x of pit('p',[badCtor(1),2])){log('x:'+x)}}catch(e){log('c:'+msg(e))}",
    ),
    (
        "fa-thenable-values",
        Body,
        "const th=(v)=>({then(r){log('then:'+v);r(v)}});for await(const x of pit('p',[th('a'),th('b')])){log('x:'+x)}",
    ),
    (
        "agen-await-promise-resolve-throws",
        Body,
        "async function*g(){try{await badCtor(1)}catch(e){log('c:'+msg(e));yield 'c'}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "agen-yield-promise-resolve-throws",
        Body,
        "async function*g(){try{yield badCtor(1)}catch(e){log('c:'+msg(e));yield 'c'}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "agen-return-request-promise-resolve-throws",
        Body,
        "async function*g(){try{yield 1}catch(e){log('c:'+msg(e));yield 'c'}}const i=g();await i.next();log(J(await i.return(badCtor(2))));log(J(await i.next()))",
    ),
    (
        "agen-return-thenable",
        Body,
        "async function*g(){try{yield 1}finally{log('fin')}}const i=g();await i.next();const p=i.return({then(r){log('then');r('tv')}}).then(v=>log('ret:'+J(v)));ticks(8);await p;await ticks(2)",
    ),
    (
        "agen-done-return-then-next-queued",
        Body,
        "async function*g(){yield 1}const i=g();await i.next();await i.next();ticks(6);const ps=[i.return(Promise.resolve('a')),i.next(),i.return('b'),i.throw(new Error('t'))];for(const p of ps)p.then(v=>log('ok:'+J(v)),e=>log('err:'+msg(e)));await Promise.allSettled(ps);await ticks(2)",
    ),
    (
        "agen-unstarted-return-then-queued",
        Body,
        "async function*g(){log('body');yield 1}const i=g();ticks(6);const ps=[i.return(3),i.next(),i.throw(new Error('t')),i.next()];for(const p of ps)p.then(v=>log('ok:'+J(v)),e=>log('err:'+msg(e)));await Promise.allSettled(ps);await ticks(2)",
    ),
    (
        "ystar-queued-requests",
        Body,
        "async function*g(){const r=yield*ait('a',3);log('r:'+r);yield 'g'}const i=g();ticks(12);const ps=[i.next('x'),i.next('y'),i.return(5),i.next('z')];for(const p of ps)p.then(v=>log('ok:'+J(v)),e=>log('err:'+msg(e)));await Promise.allSettled(ps);await ticks(2)",
    ),
    (
        "ystar-queued-throw-sync",
        Body,
        "async function*g(){try{yield*it('a',3)}catch(e){log('c:'+full(e))}}const i=g();ticks(12);const ps=[i.next(),i.throw(new Error('t')),i.next()];for(const p of ps)p.then(v=>log('ok:'+J(v)),e=>log('err:'+msg(e)));await Promise.allSettled(ps);await ticks(2)",
    ),
    (
        "ystar-return-rejected-forwarded-as-throw",
        Body,
        "async function*g(){try{yield*ait('a',3)}catch(e){log('c:'+msg(e))}}const i=g();await i.next();log(J(await i.return(Promise.reject(new Error('rj')))))",
    ),
    (
        "ystar-return-promise-resolve-throws-forwarded-as-throw",
        Body,
        "async function*g(){try{yield*ait('a',3)}catch(e){log('c:'+msg(e))}}const i=g();await i.next();log(J(await i.return(badCtor(1))));log(J(await i.next()))",
    ),
    (
        "ystar-return-rejected-sync-delegate",
        Body,
        "async function*g(){try{const r=yield*it('a',3);log('r:'+r)}finally{log('fin')}}const i=g();await i.next();log(J(await i.return(Promise.reject(new Error('rj')))));log(J(await i.next()))",
    ),
    (
        "ystar-return-rejected-agen-delegate-finishes",
        Body,
        "async function*inner(){try{const v=yield 'i';log('i-got:'+msg(v))}finally{log('i-fin')}}async function*g(){try{const r=yield*inner();log('r:'+r);yield 'after'}finally{log('fin')}}const i=g();await i.next();log(J(await i.return(Promise.reject(new Error('rj')))));log(J(await i.next()))",
    ),
    (
        "ystar-return-rejected-no-throw-method",
        Body,
        "async function*g(){try{yield*ait('a',3,'nothrow')}catch(e){log('c:'+full(e))}yield 'z'}const i=g();await i.next();log(J(await i.return(Promise.reject(new Error('rj')))));log(J(await i.next()))",
    ),
    (
        "ystar-sync-throw-missing-return-throws",
        Body,
        "async function*g(){try{yield*pit('p',[1,2],'throw')}catch(e){log('c:'+msg(e))}}const i=g();await i.next();log(J(await i.throw(new Error('t'))))",
    ),
    (
        "ystar-messages",
        Body,
        "const run=async(d,m,a)=>{async function*g(){yield*d}const i=g();try{await i.next();await i[m](a)}catch(e){log(m+':'+full(e))}};await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve(3)}}}},'next');await run({[Symbol.iterator](){return{next(){return 3}}}},'next');await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})}}}},'throw',1);await run({[Symbol.iterator](){return{next(){return{done:false}}}}},'throw',1);await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})},return(){return Promise.resolve(2)}}}},'return',1);await run({[Symbol.iterator](){return{next(){return{done:false}},return(){return 2}}}},'return',1);await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})},throw(){return Promise.resolve(2)}}}},'throw',1);await run({[Symbol.asyncIterator](){return{next:5}}},'next');await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})},return:5}}},'return',1);await run({[Symbol.asyncIterator](){return{next(){return Promise.resolve({done:false})},throw:5}}},'throw',1)",
    ),
    (
        "ystar-sync-thenable-values-ticks",
        Body,
        "const th=(v)=>({then(r){log('then:'+v);r(v)}});async function*g(){yield*pit('p',[th('a'),'b'])}const i=g();ticks(12);log(J(await i.next()));log(J(await i.next()));log(J(await i.next()))",
    ),
    (
        "ystar-delegate-promise-resolve-throws",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(){return badCtor({value:1,done:false})}}}};async function*g(){try{yield*d}catch(e){log('c:'+msg(e))}}const out=[];for await(const v of g())out.push(v);log(J(out))",
    ),
    (
        "ystar-next-args",
        Body,
        "const d={[Symbol.asyncIterator](){return{next(...a){log('args:'+a.length);return Promise.resolve({value:1,done:a[0]==='stop'})}}}};const s={[Symbol.iterator](){return{next(...a){log('sargs:'+a.length);return{value:1,done:a[0]==='stop'}}}}};async function*g(){yield*d;yield*s}const i=g();await i.next();await i.next('stop');await i.next('stop')",
    ),
    (
        "fa-next-args",
        Body,
        "const d={[Symbol.asyncIterator](){let n=0;return{next(...a){log('args:'+a.length);return Promise.resolve({value:1,done:n++>0})},return(...a){log('rargs:'+a.length);return Promise.resolve({})}}}};const s={[Symbol.iterator](){return{next(...a){log('sargs:'+a.length);return{value:1,done:false}},return(...a){log('srargs:'+a.length);return{}}}}};for await(const x of d){}for await(const x of s){break}",
    ),
    (
        "ystar-delegate-is-agen-object",
        Body,
        "async function*inner(){try{const v=yield 'i';log('i-got:'+v)}finally{log('i-fin')}}async function*g(){const it=inner();yield*it;log('after')}const i=g();await i.next();ticks(10);log(J(await i.next('sent')));await ticks(2)",
    ),
];

fn check(cases: &[Case]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"async-generator-native-parity".to_vec()),
        ..Options::default()
    };
    let mut failures = Vec::new();
    for &(name, mode, body) in cases {
        let (source, known_module) = match mode {
            Body => (
                format!(
                    "globalThis.__observed=(async()=>{{{HELPERS}try{{await (async()=>{{{body}}})()}}catch(e){{log('uncaught:'+msg(e))}}return events}})();\nPromise.resolve(globalThis.__observed).then(v=>console.log(JSON.stringify(v)));\n"
                ),
                false,
            ),
            Module => (
                format!("{HELPERS}{body}\nconsole.log(JSON.stringify(events));\n"),
                true,
            ),
        };
        let (ok, expected, error) = node(&source, &format!("native-{name}"));
        assert!(ok, "native {name} failed: {error}");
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
        let (ok, actual, error) = node(&code, &format!("vm-{name}"));
        if !ok || actual != expected {
            eprintln!("RESULT {name}: mismatch\n  native {expected}\n  vm     {actual} {error}");
            failures.push(format!("{name}: mismatch"));
            continue;
        }
        eprintln!("RESULT {name}: match");
    }
    assert!(
        failures.is_empty(),
        "async generator parity failures: {failures:#?}"
    );
}

#[test]
fn handlers_live_across_await_and_yield() {
    check(LIVE_HANDLERS);
}

#[test]
fn yield_star_in_async_generators() {
    check(DELEGATION);
}

#[test]
fn for_await_heads_and_async_generators() {
    check(FOR_AWAIT);
}

#[test]
fn top_level_for_await_in_modules() {
    check(MODULES);
}

#[test]
fn async_generator_methods() {
    check(METHODS);
}

#[test]
fn protocol_edges() {
    check(EDGES);
}
