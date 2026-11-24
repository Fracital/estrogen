//! Native parity for abrupt completions that cross `finally` blocks and open
//! iterators: `break`, `continue` and `return`, labeled and unlabeled, through
//! for-of, for-await-of, for-in, while and switch; finally blocks that replace
//! the pending completion; generators that yield or return during unwinding;
//! and `iterator.return()` that throws. Each fixture logs every `next`,
//! `return()` and finally entry, so the comparison checks the order of side
//! effects, not only the final value.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path =
        std::env::temp_dir().join(format!("estrogen-abrupt-{}-{tag}.mjs", std::process::id()));
    fs::write(&path, source).expect("write fixture");
    let out = Command::new("node").arg(&path).output().expect("run Node");
    fs::remove_file(path).ok();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().into(),
        String::from_utf8_lossy(&out.stderr).trim().into(),
    )
}

/// Shared fixture helpers. `it(id, n, mode)` is a sync iterable of `n` values
/// whose `next` and `return` are logged; mode `'throw'` makes `return()` throw
/// and `'prim'` makes it return a primitive. `ait` is the async counterpart.
const HELPERS: &str = r#"const events=[];const log=(s)=>{events.push(s)};
const msg=(e)=>e instanceof TypeError?'TypeError':e&&e.message!==undefined?e.message:String(e);
function it(id,n=2,mode){let i=0;return{[Symbol.iterator](){return{next(){log('next:'+id);return i<n?{value:id+i++,done:false}:{value:undefined,done:true}},return(){log('return:'+id);if(mode==='throw')throw new Error('ret-'+id);if(mode==='prim')return 1;return{done:true}}}}}}
function ait(id,n=2,mode){let i=0;return{[Symbol.asyncIterator](){return{async next(){log('anext:'+id);return i<n?{value:id+i++,done:false}:{value:undefined,done:true}},async return(){log('areturn:'+id);await null;if(mode==='throw')throw new Error('aret-'+id);return{done:true}}}}}}
"#;

/// `(name, async wrapper, body)`. The body runs inside a function, so it may
/// `return`; an escaping throw is logged as `uncaught:`.
type Case = (&'static str, bool, &'static str);

/// Unlabeled jumps out of a for-of across catch and finally blocks.
const FOR_OF_FINALLY: &[Case] = &[
    (
        "forof-break-finally",
        false,
        "for(const x of it('a')){try{log('body:'+x);break}finally{log('fin')}}log('after')",
    ),
    (
        "forof-continue-finally",
        false,
        "for(const x of it('a',3)){try{log('body:'+x);continue}finally{log('fin:'+x)}}log('after')",
    ),
    (
        "forof-return-finally",
        false,
        "function f(){for(const x of it('a')){try{return x}finally{log('fin')}}}log('ret:'+f())",
    ),
    (
        "forof-break-catch-finally",
        false,
        "for(const x of it('a')){try{try{break}catch(e){log('c')}}finally{log('fin')}}log('after')",
    ),
    (
        "forof-break-two-finally",
        false,
        "for(const x of it('a')){try{try{break}finally{log('f1')}}finally{log('f2')}}log('after')",
    ),
    (
        "forof-break-in-catch-finally",
        false,
        "for(const x of it('a')){try{throw 1}catch(e){log('catch');break}finally{log('fin')}}log('after')",
    ),
    (
        "forof-continue-in-catch-finally",
        false,
        "for(const x of it('a')){try{throw 1}catch(e){log('catch:'+x);continue}finally{log('fin:'+x)}log('unreached')}log('after')",
    ),
    (
        "forof-break-across-catch",
        false,
        "for(const x of it('a')){try{log('b');break}catch(e){log('c')}}log('after')",
    ),
    (
        "nested-forof-break-inner-finally",
        false,
        "for(const a of it('a')){for(const b of it('b')){try{break}finally{log('fin:'+b)}}log('mid:'+a)}log('after')",
    ),
    (
        "nested-forof-try-between-break",
        false,
        "for(const a of it('a')){try{for(const b of it('b')){break}}finally{log('fin:'+a)}}log('after')",
    ),
    (
        "nested-forof-unlabeled-break-catch-between",
        false,
        "for(const a of it('a')){try{for(const b of it('b')){try{break}finally{log('f:'+b)}}}catch(e){log('c')}log('mid:'+a)}log('after')",
    ),
];

/// Labeled jumps across finally blocks and nested iterators.
const LABELED: &[Case] = &[
    (
        "labeled-break-outer-forof-inner-finally",
        false,
        "outer:for(const a of it('a')){for(const b of it('b')){try{break outer}finally{log('fin')}}}log('after')",
    ),
    (
        "labeled-continue-outer-forof-inner-finally",
        false,
        "outer:for(const a of it('a')){for(const b of it('b')){try{log('body:'+a+b);continue outer}finally{log('fin:'+b)}}}log('after')",
    ),
    (
        "labeled-break-with-finally-between",
        false,
        "outer:for(const a of it('a')){try{for(const b of it('b')){break outer}}finally{log('finally')}}log('after')",
    ),
    (
        "labeled-break-with-catch-between",
        false,
        "outer:for(const a of it('a')){try{for(const b of it('b')){break outer}}catch(e){log('catch')}}log('after')",
    ),
    (
        "labeled-continue-with-finally-between",
        false,
        "outer:for(const a of it('a')){try{for(const b of it('b')){log('b:'+a+b);continue outer}}finally{log('fin:'+a)}}log('after')",
    ),
    (
        "labeled-continue-with-catch-between",
        false,
        "outer:for(const a of it('a')){try{for(const b of it('b')){continue outer}}catch(e){log('catch')}log('unreached')}log('after')",
    ),
    (
        "labeled-break-three-levels-finally-each",
        false,
        "outer:for(const a of it('a')){try{for(const b of it('b')){try{for(const c of it('c')){try{break outer}finally{log('f3')}}}finally{log('f2')}}}finally{log('f1')}}log('after')",
    ),
    (
        "labeled-continue-middle-three-levels",
        false,
        "for(const a of it('a',1)){mid:for(const b of it('b')){try{for(const c of it('c')){try{log('c:'+b+c);continue mid}finally{log('f3:'+c)}}}finally{log('f2:'+b)}}}log('after')",
    ),
    (
        "labeled-break-numeric-outer-forof-finally",
        false,
        "outer:for(let i=0;i<3;i++){for(const b of it('b')){try{break outer}finally{log('fin:'+i)}}}log('after')",
    ),
    (
        "labeled-break-block-across-forof-finally",
        false,
        "blk:{for(const a of it('a')){try{break blk}finally{log('fin')}}log('unreached')}log('after')",
    ),
    (
        "labeled-break-catch-and-finally-iterators",
        false,
        "outer:for(const a of it('a')){try{for(const b of it('b')){try{break outer}catch(e){log('c')}}}finally{log('f')}}log('after')",
    ),
];

/// Jumps through for-in, while, do-while and switch.
const OTHER_LOOPS: &[Case] = &[
    (
        "forin-break-finally",
        false,
        "const o={p:1,q:2,r:3};for(const k in o){try{log('k:'+k);if(k==='q')break}finally{log('fin:'+k)}}log('after')",
    ),
    (
        "forin-continue-finally",
        false,
        "const o={p:1,q:2};for(const k in o){try{continue}finally{log('fin:'+k)}}log('after')",
    ),
    (
        "forin-labeled-break-across-forof",
        false,
        "const o={p:1,q:2};outer:for(const k in o){for(const x of it('a')){try{break outer}finally{log('fin:'+k)}}}log('after')",
    ),
    (
        "forin-labeled-continue-across-forof",
        false,
        "const o={p:1,q:2};outer:for(const k in o){for(const x of it(k)){try{continue outer}finally{log('fin:'+k)}}}log('after')",
    ),
    (
        "while-labeled-break-across-forof-finally",
        false,
        "let i=0;outer:while(i<3){i++;for(const x of it('a')){try{if(i===2)break outer;continue outer}finally{log('fin:'+i)}}}log('after:'+i)",
    ),
    (
        "dowhile-continue-finally",
        false,
        "let i=0;do{try{i++;if(i<3)continue;log('three')}finally{log('fin:'+i)}}while(i<3);log('after:'+i)",
    ),
    (
        "switch-break-in-forof-finally",
        false,
        "for(const x of it('a')){switch(x){case 'a0':try{log('case');break}finally{log('fin')}default:log('def')}log('post:'+x)}log('after')",
    ),
    (
        "switch-continue-forof-finally",
        false,
        "for(const x of it('a')){switch(x){case 'a0':try{continue}finally{log('fin:'+x)}}log('post:'+x)}log('after')",
    ),
    (
        "switch-labeled-break-forof-finally",
        false,
        "outer:for(const x of it('a')){switch(x){case 'a0':for(const y of it('b')){try{break outer}finally{log('fin')}}}}log('after')",
    ),
    (
        "switch-labeled-break-switch-across-forof",
        false,
        "sw:switch(1){case 1:for(const y of it('b')){try{break sw}finally{log('fin')}}log('unreached')}log('after')",
    ),
];

/// Returns across nested iterators and handlers.
const RETURNS: &[Case] = &[
    (
        "return-nested-iterators-finally",
        false,
        "function f(){for(const a of it('a')){try{for(const b of it('b')){try{return a+b}finally{log('f2')}}}finally{log('f1')}}}log('ret:'+f())",
    ),
    (
        "return-nested-iterators-catch",
        false,
        "function f(){for(const a of it('a')){try{for(const b of it('b')){return a+b}}catch(e){log('c')}}}log('ret:'+f())",
    ),
];

/// Finally blocks that break, continue, return or throw over a pending completion.
const OVERRIDES: &[Case] = &[
    (
        "finally-break-overrides-throw",
        false,
        "for(const x of it('a')){try{throw new Error('lost')}finally{log('fin');break}}log('after')",
    ),
    (
        "finally-break-overrides-return",
        false,
        "function f(){for(const x of it('a')){try{return 'lost'}finally{log('fin');break}}return 'after'}log('ret:'+f())",
    ),
    (
        "finally-continue-overrides-break",
        false,
        "for(const x of it('a',3)){try{log('b:'+x);break}finally{log('fin:'+x);continue}}log('after')",
    ),
    (
        "finally-continue-overrides-throw-while",
        false,
        "let i=0;while(i<3){i++;try{throw i}finally{log('fin:'+i);continue}}log('after:'+i)",
    ),
    (
        "finally-break-overrides-labeled-continue",
        false,
        "outer:for(const a of it('a')){for(const b of it('b')){try{continue outer}finally{log('fin');break}}log('mid:'+a)}log('after')",
    ),
    (
        "finally-labeled-break-overrides-return",
        false,
        "function f(){outer:for(const a of it('a')){for(const b of it('b')){try{return 'lost'}finally{log('fin');break outer}}}return 'after'}log('ret:'+f())",
    ),
    (
        "finally-return-overrides-throw",
        false,
        "function f(){for(const x of it('a')){try{throw 1}finally{return 'fin'}}}log('ret:'+f())",
    ),
    (
        "finally-return-overrides-break",
        false,
        "function f(){for(const x of it('a')){try{break}finally{log('fin');return 'r'}}return 'after'}log('ret:'+f())",
    ),
    (
        "finally-return-overrides-return",
        false,
        "function f(){try{for(const x of it('a')){try{return 1}finally{return 2}}}finally{log('outer')}}log('ret:'+f())",
    ),
    (
        "finally-throw-overrides-break",
        false,
        "try{for(const x of it('a')){try{break}finally{throw new Error('fin')}}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
    (
        "finally-throw-overrides-return",
        false,
        "function f(){for(const x of it('a','2','throw')){try{return 1}finally{throw new Error('fin')}}}try{f()}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "nested-finally-both-break",
        false,
        "for(const x of it('a')){try{try{throw 1}finally{log('f1');break}}finally{log('f2')}}log('after')",
    ),
    (
        "nested-finally-inner-continue-outer-break",
        false,
        "for(const x of it('a',3)){try{try{break}finally{log('f1:'+x);continue}}finally{log('f2:'+x)}}log('after')",
    ),
    (
        "finally-break-inner-loop-only",
        false,
        "for(const x of it('a')){try{break}finally{for(const y of it('b')){try{break}finally{log('inner')}}log('fin')}}log('after')",
    ),
    (
        "finally-break-in-loop-many",
        false,
        "let n=0;for(let i=0;i<2000;i++){try{n++}finally{continue}}log('n:'+n)",
    ),
    (
        "finally-break-out-of-nested-finally-body",
        false,
        "for(const x of it('a')){try{log('t')}finally{try{log('t2')}finally{log('f2');break}}}log('after')",
    ),
    (
        "finally-throw-caught-then-reused",
        false,
        "for(let i=0;i<3;i++){try{try{log('t'+i)}finally{throw i}}catch(e){log('c'+e)}try{if(i===1)continue}finally{log('f'+i)}}log('after')",
    ),
];

/// An `iterator.return()` that throws or returns a primitive.
const RETURN_THROWS: &[Case] = &[
    (
        "iterator-return-throws-on-break",
        false,
        "try{for(const x of it('a',2,'throw')){try{break}finally{log('fin')}}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
    (
        "iterator-return-throws-labeled-outer-closed",
        false,
        "try{outer:for(const a of it('a')){try{for(const b of it('b',2,'throw')){break outer}}finally{log('fin')}}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
    (
        "iterator-return-throws-labeled-outer-catch",
        false,
        "try{outer:for(const a of it('a')){try{for(const b of it('b',2,'throw')){break outer}}catch(e){log('inner-catch:'+msg(e))}log('mid')}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
    (
        "iterator-return-throws-on-return",
        false,
        "function f(){for(const a of it('a')){try{for(const b of it('b',2,'throw')){return 1}}finally{log('fin')}}}try{log('ret:'+f())}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "iterator-return-throws-swallowed-on-throw",
        false,
        "try{for(const a of it('a',2,'throw')){try{throw new Error('body')}finally{log('fin')}}}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "iterator-return-primitive-on-continue-outer",
        false,
        "try{outer:for(const a of it('a')){for(const b of it('b',2,'prim')){try{continue outer}finally{log('fin')}}}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
    (
        "iterator-return-throws-continue-outer-finally",
        false,
        "try{outer:for(const a of it('a')){try{for(const b of it('b',2,'throw')){continue outer}}finally{log('fin:'+a)}}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
];

/// Sync generators that yield, break or return while unwinding.
const GENERATORS: &[Case] = &[
    (
        "gen-return-yield-in-finally",
        false,
        "function*g(){try{yield 1}finally{log('fin');yield 2;log('fin2')}}const i=g();log(JSON.stringify(i.next()));log(JSON.stringify(i.return(9)));log(JSON.stringify(i.next()));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-return-closes-forof-after-finally",
        false,
        "function*g(){for(const x of it('a')){try{yield x}finally{log('fin:'+x)}}}const i=g();i.next();log(JSON.stringify(i.return(7)))",
    ),
    (
        "gen-return-nested-iterators-finally-yield",
        false,
        "function*g(){for(const a of it('a')){try{for(const b of it('b')){try{yield a+b}finally{log('f2');yield 'y2'}}}finally{log('f1');yield 'y1'}}}const i=g();i.next();log(JSON.stringify(i.return(7)));log(JSON.stringify(i.next()));log(JSON.stringify(i.next()));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-finally-break-overrides-consumer-return",
        false,
        "function*g(){for(const x of it('a')){try{yield x}finally{log('fin');break}}yield 'after'}const i=g();i.next();log(JSON.stringify(i.return(9)));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-finally-return-overrides-consumer-return",
        false,
        "function*g(){try{yield 1}finally{return 'mine'}}const i=g();i.next();log(JSON.stringify(i.return(9)))",
    ),
    (
        "gen-finally-continue-overrides-consumer-throw",
        false,
        "function*g(){for(const x of it('a',3)){try{yield x}finally{log('fin:'+x);continue}}}const i=g();log(JSON.stringify(i.next()));log(JSON.stringify(i.throw(new Error('t'))));log(JSON.stringify(i.next()));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-labeled-break-across-finally-yield",
        false,
        "function*g(){outer:for(const a of it('a')){for(const b of it('b')){try{yield b;break outer}finally{log('fin');yield 'fy'}}}yield 'after'}log(JSON.stringify([...g()]))",
    ),
    (
        "gen-return-iterator-return-throws",
        false,
        "function*g(){for(const x of it('a',2,'throw')){try{yield x}finally{log('fin')}}}const i=g();i.next();try{i.return(1)}catch(e){log('caught:'+msg(e))}log(JSON.stringify(i.next()))",
    ),
    (
        "gen-throw-yield-in-finally",
        false,
        "function*g(){try{yield 1}finally{yield 'f'}}const i=g();i.next();log(JSON.stringify(i.throw(new Error('x'))));try{i.next()}catch(e){log('caught:'+msg(e))}",
    ),
];

/// Async functions and for-await-of.
const ASYNC: &[Case] = &[
    (
        "await-forof-break-finally-await",
        true,
        "for(const x of it('a')){try{break}finally{await null;log('fin')}}log('after')",
    ),
    (
        "forawait-break-finally",
        true,
        "for await(const x of ait('a')){try{break}finally{log('fin')}}log('after')",
    ),
    (
        "forawait-continue-finally",
        true,
        "for await(const x of ait('a')){try{continue}finally{log('fin:'+x)}}log('after')",
    ),
    (
        "forawait-return-finally",
        true,
        "async function f(){for await(const x of ait('a')){try{return x}finally{log('fin')}}}log('ret:'+await f())",
    ),
    (
        "forawait-labeled-break-outer-across-forof",
        true,
        "outer:for await(const a of ait('a')){for(const b of it('b')){try{break outer}finally{log('fin')}}}log('after')",
    ),
    (
        "forawait-labeled-continue-outer-across-forof",
        true,
        "outer:for await(const a of ait('a')){for(const b of it('b')){try{continue outer}finally{log('fin:'+a)}}}log('after')",
    ),
    (
        "forof-labeled-break-across-forawait",
        true,
        "outer:for(const a of it('a')){for await(const b of ait('b')){try{break outer}finally{log('fin')}}}log('after')",
    ),
    (
        "forawait-return-throws",
        true,
        "try{for await(const x of ait('a',2,'throw')){try{break}finally{log('fin')}}}catch(e){log('caught:'+msg(e))}log('after')",
    ),
    (
        "forawait-finally-break-overrides-throw",
        true,
        "for await(const x of ait('a')){try{throw 1}finally{log('fin');break}}log('after')",
    ),
];

/// Async generators, including the ticks a return takes to settle.
const ASYNC_GENERATORS: &[Case] = &[
    (
        "agen-return-yield-in-finally",
        true,
        "async function*g(){try{yield 1}finally{log('fin');yield 2;await null;log('fin2')}}const i=g();log(JSON.stringify(await i.next()));log(JSON.stringify(await i.return(9)));log(JSON.stringify(await i.next()));log(JSON.stringify(await i.next()))",
    ),
    (
        "agen-return-closes-forawait",
        true,
        "async function*g(){for await(const x of ait('a')){try{yield x}finally{log('fin:'+x)}}}const i=g();await i.next();log(JSON.stringify(await i.return(7)))",
    ),
    (
        "agen-return-closes-forof-after-finally",
        true,
        "async function*g(){for(const x of it('a')){try{yield x}finally{log('fin:'+x);await null}}}const i=g();await i.next();log(JSON.stringify(await i.return(7)))",
    ),
    (
        "agen-finally-break-overrides-consumer-return",
        true,
        "async function*g(){for(const x of it('a')){try{yield x}finally{log('fin');break}}yield 'after'}const i=g();await i.next();log(JSON.stringify(await i.return(9)));log(JSON.stringify(await i.next()))",
    ),
    (
        "agen-labeled-break-forawait-finally-yield",
        true,
        "async function*g(){outer:for await(const a of ait('a')){for(const b of it('b')){try{yield b;break outer}finally{log('fin');yield 'fy'}}}yield 'after'}const out=[];for await(const v of g())out.push(v);log(JSON.stringify(out))",
    ),
    (
        "agen-return-rejected-promise-thrown-at-yield",
        true,
        "async function*g(){try{yield 1}catch(e){log('caught:'+msg(e));yield 'recovered'}finally{log('fin')}}const i=g();await i.next();log(JSON.stringify(await i.return(Promise.reject(new Error('rej')))));log(JSON.stringify(await i.next()))",
    ),
    (
        "agen-return-statement-awaited-before-finally",
        true,
        "async function*g(){try{yield 1;return new Promise(r=>setTimeout(()=>{log('resolved');r(5)},5))}finally{log('fin')}}const i=g();await i.next();log(JSON.stringify(await i.next()))",
    ),
    (
        "agen-return-statement-rejection-caught",
        true,
        "async function*g(){try{return Promise.reject(new Error('r'))}catch(e){log('caught:'+msg(e));yield 'y'}finally{log('fin')}}const out=[];for await(const v of g())out.push(v);log(JSON.stringify(out))",
    ),
    (
        "agen-tick-order-return-request",
        true,
        "async function*g(){try{yield 1}finally{log('fin')}}const i=g();await i.next();const p=i.return(3).then(v=>log('ret:'+JSON.stringify(v)));Promise.resolve().then(()=>log('t1')).then(()=>log('t2')).then(()=>log('t3'));await p;await null;await null",
    ),
    (
        "agen-tick-order-return-statement",
        true,
        "async function*g(){yield 1;return 2}const i=g();await i.next();const p=i.next().then(v=>log('ret:'+JSON.stringify(v)));Promise.resolve().then(()=>log('t1')).then(()=>log('t2')).then(()=>log('t3'));await p;await null;await null",
    ),
    (
        "agen-tick-order-fall-off-end",
        true,
        "async function*g(){yield 1}const i=g();await i.next();const p=i.next().then(v=>log('ret:'+JSON.stringify(v)));Promise.resolve().then(()=>log('t1')).then(()=>log('t2')).then(()=>log('t3'));await p;await null;await null",
    ),
    (
        "agen-tick-order-return-before-start",
        true,
        "async function*g(){yield 1}const i=g();const p=i.return(4).then(v=>log('ret:'+JSON.stringify(v)));Promise.resolve().then(()=>log('t1')).then(()=>log('t2')).then(()=>log('t3'));await p;await null;await null",
    ),
];

/// Label chains and a plain continue in a lexical for-await.
const LABEL_CHAINS: &[Case] = &[
    (
        "forawait-plain-continue-lexical",
        true,
        "for await(const x of ait('a',3)){if(x==='a1')continue;log('body:'+x)}log('after')",
    ),
    (
        "label-chain-continue-outer-name",
        false,
        "a:b:for(const x of it('a',3)){for(const y of it('b')){try{continue a}finally{log('fin:'+x)}}}log('after')",
    ),
    (
        "label-chain-break-both-names",
        false,
        "a:b:for(const x of it('a',3)){if(x==='a0')continue b;try{break a}finally{log('fin:'+x)}}log('after')",
    ),
    (
        "label-chain-block",
        false,
        "a:b:{try{break a}finally{log('fin')}}log('after')",
    ),
];

/// Scope chains, closures and delegation after a routed jump.
const SCOPES: &[Case] = &[
    (
        "scope-for-let-continue-through-finally-closures",
        false,
        "const fns=[];for(let i=0;i<3;i++){try{fns.push(()=>i);if(i<2)continue;log('last')}finally{log('fin:'+i)}}log(fns.map(f=>f()).join())",
    ),
    (
        "scope-blocks-break-through-finally",
        false,
        "const keep='k';for(const x of it('a')){let a='a';{let b='b';try{let c='c';{let d='d';log(a+b+c+d);break}}finally{log('fin:'+a+b)}}}log('after:'+keep)",
    ),
    (
        "scope-blocks-continue-from-finally-body",
        false,
        "const keep='k';const fns=[];for(let i=0;i<3;i++){try{log('t'+i)}finally{let z=i;{let w=z*2;fns.push(()=>w);continue}}}log(fns.map(f=>f()).join()+keep)",
    ),
    (
        "scope-labeled-continue-for-let-across-forof",
        false,
        "const fns=[];outer:for(let i=0;i<2;i++){for(const x of it('a'+i)){let y=x;try{fns.push(()=>i+y);continue outer}finally{log('fin:'+y)}}}log(fns.map(f=>f()).join())",
    ),
    (
        "switch-return-in-forof-finally",
        false,
        "function f(){for(const x of it('a')){switch(x){case 'a0':try{return 'r'}finally{log('fin')}}}}log('ret:'+f())",
    ),
    (
        "forof-head-destructure-throws-closes",
        false,
        "try{for(const [a] of it('a')){log('body')}}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "gen-consumer-return-during-routed-break",
        false,
        "function*g(){for(const a of it('a')){try{for(const b of it('b')){try{break}finally{log('f2');yield 'in-f2'}}log('mid');yield 'mid'}finally{log('f1')}}}const i=g();log(JSON.stringify(i.next()));log(JSON.stringify(i.return(8)));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-forin-continue-finally-yield",
        false,
        "function*g(){const o={p:1,q:2};for(const k in o){try{continue}finally{yield k}}}log(JSON.stringify([...g()]))",
    ),
    (
        "gen-yield-star-return-runs-finally",
        false,
        "function*inner(){try{yield 'i1';yield 'i2'}finally{log('inner-fin')}}function*g(){try{yield*inner()}finally{log('outer-fin')}}const i=g();i.next();log(JSON.stringify(i.return(4)))",
    ),
    (
        "gen-return-iterator-return-throws-caught-in-body",
        false,
        "function*g(){try{for(const x of it('a',2,'throw')){try{yield x}finally{log('fin')}}}catch(e){log('caught:'+msg(e));yield 'c'}finally{log('outer')}}const i=g();i.next();log(JSON.stringify(i.return(1)));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-yield-star-return-without-return-method",
        false,
        "function*g(){try{yield*{[Symbol.iterator](){return{next(){return{value:'d',done:false}}}}}}finally{log('fin')}}const i=g();i.next();log(JSON.stringify(i.return(6)))",
    ),
    (
        "gen-yield-star-return-overridden-by-finally-yield",
        false,
        "function*inner(){try{yield 'i1'}finally{log('inner-fin')}}function*g(){try{yield*inner()}finally{yield 'outer-y';log('outer-fin')}}const i=g();i.next();log(JSON.stringify(i.return(4)));log(JSON.stringify(i.next()))",
    ),
    (
        "gen-yield-star-nonobject-result-catchable",
        false,
        "function*g(){try{yield*{[Symbol.iterator](){return{next(){return 1}}}}}catch(e){log('caught:'+msg(e))}yield 'after'}log(JSON.stringify([...g()]))",
    ),
    (
        "agen-return-iterator-return-throws-caught-in-body",
        true,
        "async function*g(){try{for(const x of it('a',2,'throw')){try{yield x}finally{log('fin')}}}catch(e){log('caught:'+msg(e));yield 'c'}finally{log('outer')}}const i=g();await i.next();log(JSON.stringify(await i.return(1)));log(JSON.stringify(await i.next()))",
    ),
    (
        "agen-return-forawait-areturn-throws-caught",
        true,
        "async function*g(){try{for await(const x of ait('a',2,'throw')){yield x}}catch(e){log('caught:'+msg(e));yield 'c'}}const i=g();await i.next();log(JSON.stringify(await i.return(1)));log(JSON.stringify(await i.next()))",
    ),
    (
        "forawait-break-from-finally-with-await",
        true,
        "for await(const x of ait('a',3)){try{throw new Error('lost')}finally{await null;log('fin:'+x);if(x==='a1')break;continue}}log('after')",
    ),
    (
        "agen-yield-star-return-runs-finally",
        true,
        "async function*inner(){try{yield 'i1';yield 'i2'}finally{log('inner-fin')}}async function*g(){try{yield*inner()}finally{log('outer-fin')}}const i=g();await i.next();log(JSON.stringify(await i.return(4)))",
    ),
    (
        "agen-return-promise-awaited",
        true,
        "async function*g(){try{yield 1}finally{log('fin')}}const i=g();await i.next();const p=i.return(new Promise(r=>setTimeout(()=>{log('resolved');r(5)},5)));log('requested');log(JSON.stringify(await p))",
    ),
];

fn check(cases: &[Case]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"abrupt-completion-native-parity".to_vec()),
        ..Options::default()
    };
    let mut failures = Vec::new();
    for &(name, is_async, body) in cases {
        let source = if is_async {
            format!(
                "globalThis.__observed=(async()=>{{{HELPERS}try{{await (async()=>{{{body}}})()}}catch(e){{log('uncaught:'+msg(e))}}return events}})();"
            )
        } else {
            format!(
                "globalThis.__observed=(()=>{{{HELPERS}try{{(()=>{{{body}}})()}}catch(e){{log('uncaught:'+msg(e))}}return events}})();"
            )
        };
        let tail =
            "\nPromise.resolve(globalThis.__observed).then(v=>console.log(JSON.stringify(v)));\n";
        let (ok, expected, error) = node(&format!("{source}{tail}"), &format!("native-{name}"));
        assert!(ok, "native {name} failed: {error}");
        let outcome =
            try_compile_chunk_reporting(&source, &options, None, false).expect("compile error");
        let code = match outcome {
            VmOutcome::Compiled { code, .. } => code,
            VmOutcome::Declined(reason) => {
                eprintln!("RESULT {name}: declined ({reason})");
                failures.push(format!("{name}: declined ({reason})"));
                continue;
            }
        };
        let (ok, actual, error) = node(&format!("{code}{tail}"), &format!("vm-{name}"));
        if !ok || actual != expected {
            eprintln!("RESULT {name}: mismatch\n  native {expected}\n  vm     {actual} {error}");
            failures.push(format!("{name}: mismatch"));
            continue;
        }
        eprintln!("RESULT {name}: match");
    }
    assert!(
        failures.is_empty(),
        "abrupt completion parity failures: {failures:#?}"
    );
}

#[test]
fn for_of_jumps_across_finally() {
    check(FOR_OF_FINALLY);
}

#[test]
fn labeled_jumps_across_finally_and_iterators() {
    check(LABELED);
}

#[test]
fn for_in_while_and_switch_jumps() {
    check(OTHER_LOOPS);
}

#[test]
fn returns_across_iterators() {
    check(RETURNS);
}

#[test]
fn finally_overrides_pending_completion() {
    check(OVERRIDES);
}

#[test]
fn iterator_return_throws() {
    check(RETURN_THROWS);
}

#[test]
fn generators_unwind_in_order() {
    check(GENERATORS);
}

#[test]
fn async_functions_and_for_await() {
    check(ASYNC);
}

#[test]
fn async_generators_unwind_in_order() {
    check(ASYNC_GENERATORS);
}

#[test]
fn label_chains_and_for_await_continue() {
    check(LABEL_CHAINS);
}

#[test]
fn scope_chains_after_routed_jumps() {
    check(SCOPES);
}
