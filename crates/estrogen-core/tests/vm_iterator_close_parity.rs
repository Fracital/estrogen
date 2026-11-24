//! Native parity for IteratorClose and the getter reads around it. Array
//! destructuring in every form (declarations, assignments, nested patterns,
//! parameters, catch parameters, for-of and for-in heads) closes an
//! unfinished iterator on normal and abrupt completion, leaves a finished or
//! failed one open, and lets the original error win over a failing close.
//! A for-of or for-await head that throws closes the loop's iterator.
//! `delete super.x` throws V8's ReferenceError. Spread, `yield*` and the
//! built-in String, Map and Set iterators are probed for missing or extra
//! reads. Each fixture logs every `Symbol.iterator`, `next`, `done`, `value`
//! and `return` read and call, so the comparison checks the order of side
//! effects, not only the final value.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    let path = std::env::temp_dir().join(format!(
        "estrogen-iterclose-{}-{tag}.mjs",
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

/// Shared fixture helpers. `it(id, n, m)` is a sync iterable of `n` values
/// whose every protocol read and call is logged. `m` picks a fault:
/// `nextThrow`, `nonObj`, `doneThrow` or `valueThrow` at a step index;
/// `retGet` (the `return` getter throws), `none` (no `return`), `notFn`
/// (`return` is 5), `retThrow` and `prim` (`return()` throws or returns 1);
/// `undef` (every value is undefined) and `vals` (the values to yield).
/// `ait` is the async counterpart. `t.ok` and `t.bad` are logged setters,
/// the second one throwing, and `o.p` is a logged getter that returns `t`.
const HELPERS: &str = r#"const events=[];const log=(s)=>{events.push(s)};
const msg=(e)=>e&&e.constructor?e.constructor.name+': '+e.message:String(e);
const thr=(m)=>{throw new Error(m)};
function it(id,n=2,m={}){let i=0;const iter={get next(){log('get next:'+id);return function(){log('next:'+id);const k=i++;if(m.nextThrow===k)throw new Error('next-'+id);if(m.nonObj===k)return 1;const done=k>=n;return{get done(){log('done:'+id);if(m.doneThrow===k)throw new Error('done-'+id);return done},get value(){log('value:'+id);if(m.valueThrow===k)throw new Error('value-'+id);return done?undefined:m.vals?m.vals[k]:m.undef?undefined:id+k}}}},get return(){log('get return:'+id);if(m.retGet)throw new Error('retget-'+id);if(m.none)return undefined;if(m.notFn)return 5;return function(){log('return:'+id);if(m.retThrow)throw new Error('ret-'+id);return m.prim?1:{}}}};return{get [Symbol.iterator](){log('get iter:'+id);return function(){log('iter:'+id);return iter}}}}
function ait(id,n=2,m={}){let i=0;const iter={next(){log('anext:'+id);const k=i++;return Promise.resolve(k<n?{value:m.vals?m.vals[k]:id+k,done:false}:{value:undefined,done:true})},get return(){log('get areturn:'+id);return async function(){log('areturn:'+id);await null;if(m.retThrow)throw new Error('aret-'+id);return{}}}};return{[Symbol.asyncIterator](){log('aiter:'+id);return iter}}}
const t={set ok(v){log('set ok:'+v)},set bad(v){log('set bad:'+v);throw new Error('set-'+v)}};
const o={get p(){log('get o.p');return t}};
const key={toString(){log('tostr');return 'ok'}};
"#;

/// `(name, async wrapper, body)`. The body runs inside a function, so it may
/// `return`; an escaping throw is logged as `uncaught:` with its message.
type Case = (&'static str, bool, &'static str);

/// Binding declarations: when the iterator closes, and what a close error
/// does to the completion.
const DECLARATIONS: &[Case] = &[
    ("decl-one-of-two", false, "const [a]=it('a');log(a)"),
    ("decl-two-of-two", false, "const [a,b]=it('a');log(a+b)"),
    (
        "decl-three-of-two-done",
        false,
        "const [a,b,c]=it('a');log(a+b+c)",
    ),
    (
        "decl-after-done-no-next",
        false,
        "let [a,b,c,d]=it('a',1);log(String(b))",
    ),
    ("decl-empty-pattern", false, "const []=it('a')"),
    ("decl-hole-only", false, "const [,]=it('a')"),
    ("decl-leading-hole", false, "const [,a]=it('a',3);log(a)"),
    ("decl-trailing-hole", false, "const [a,,]=it('a',3);log(a)"),
    (
        "decl-hole-at-done",
        false,
        "const [a,,b]=it('a',1);log(a+b)",
    ),
    ("decl-rest", false, "const [a,...r]=it('a',3);log(a+r)"),
    (
        "decl-rest-only",
        false,
        "const [...r]=it('a');log(r.join())",
    ),
    (
        "decl-rest-nested",
        false,
        "const [...[a,b]]=it('a',3);log(a+b)",
    ),
    ("decl-var", false, "var [a]=it('a');log(a)"),
    (
        "decl-let-default-unused",
        false,
        "let [a=log('d')]=it('a');log(a)",
    ),
    (
        "decl-default-at-done",
        false,
        "let [a=(log('d'),1)]=it('a',0);log(a)",
    ),
    (
        "decl-default-throws",
        false,
        "const [a=thr('d')]=it('a',1,{undef:1})",
    ),
    (
        "decl-default-throws-return-throws",
        false,
        "const [a=thr('d')]=it('a',1,{undef:1,retThrow:1})",
    ),
    (
        "decl-default-throws-return-getter-throws",
        false,
        "const [a=thr('d')]=it('a',1,{undef:1,retGet:1})",
    ),
    (
        "decl-default-throws-return-not-callable",
        false,
        "const [a=thr('d')]=it('a',1,{undef:1,notFn:1})",
    ),
    (
        "decl-default-throws-return-primitive",
        false,
        "const [a=thr('d')]=it('a',1,{undef:1,prim:1})",
    ),
    (
        "decl-default-throws-at-done",
        false,
        "const [a,b=thr('d')]=it('a',1)",
    ),
    (
        "decl-default-names-function",
        false,
        "const [f=function(){}]=it('a',1,{undef:1});log(f.name)",
    ),
    (
        "decl-return-throws",
        false,
        "const [a]=it('a',2,{retThrow:1})",
    ),
    (
        "decl-return-primitive",
        false,
        "const [a]=it('a',2,{prim:1})",
    ),
    (
        "decl-return-not-callable",
        false,
        "const [a]=it('a',2,{notFn:1})",
    ),
    (
        "decl-return-getter-throws",
        false,
        "const [a]=it('a',2,{retGet:1})",
    ),
    (
        "decl-no-return",
        false,
        "const [a]=it('a',2,{none:1});log(a)",
    ),
    (
        "decl-next-throws",
        false,
        "const [a,b]=it('a',2,{nextThrow:1})",
    ),
    (
        "decl-next-non-object",
        false,
        "const [a]=it('a',2,{nonObj:0})",
    ),
    (
        "decl-done-throws",
        false,
        "const [a,b]=it('a',2,{doneThrow:1})",
    ),
    (
        "decl-value-throws",
        false,
        "const [a,b]=it('a',2,{valueThrow:1})",
    ),
    (
        "decl-hole-skips-value",
        false,
        "const [,a]=it('a',3,{valueThrow:0});log(a)",
    ),
    (
        "decl-rest-next-throws",
        false,
        "const [a,...r]=it('a',4,{nextThrow:2})",
    ),
    (
        "decl-nested-inner-closes",
        false,
        "const [[x],y]=it('a',3,{vals:[it('b'),2,3]});log(x+y)",
    ),
    (
        "decl-nested-inner-throws",
        false,
        "const [[x=thr('in')]]=it('a',2,{vals:[it('b',1,{undef:1})]})",
    ),
    (
        "decl-object-in-array-throws",
        false,
        "const [{p}]=it('a',2,{vals:[null]})",
    ),
    (
        "decl-object-in-array-getter-throws",
        false,
        "const [{p}]=it('a',2,{vals:[{get p(){throw new Error('p')}}]})",
    ),
    (
        "decl-array-in-object",
        false,
        "const {q:[a]}={q:it('a')};log(a)",
    ),
    (
        "decl-second-declarator-sees-close",
        false,
        "const [a]=it('a'),[b]=it('b');log(a+b)",
    ),
    ("decl-not-iterable", false, "const [a]={}"),
];

/// Parameters, catch parameters and generator suspensions inside a pattern.
const PARAMETERS: &[Case] = &[
    (
        "param-function",
        false,
        "function f([a]){log('a='+a)}f(it('a'))",
    ),
    (
        "param-arrow-two",
        false,
        "(([a,b])=>log(a+b))(it('a',3))",
    ),
    (
        "param-default-pattern",
        false,
        "function f([a]=it('a')){log(a)}f()",
    ),
    (
        "param-element-default-throws",
        false,
        "function f([a=thr('pd')]){}f(it('a',1,{undef:1}))",
    ),
    (
        "param-second-param-sees-close",
        false,
        "function f([a],b=log('b')){log(a)}f(it('a'))",
    ),
    (
        "param-method-rest",
        false,
        "({m([a,...r]){log(a+r.length)}}).m(it('a',3))",
    ),
    (
        "catch-param",
        false,
        "try{throw it('a')}catch([a]){log(a)}",
    ),
    (
        "catch-param-default-throws",
        false,
        "try{try{throw it('a',1,{undef:1})}catch([a=thr('cd')]){log('unreached')}}catch(e){log('outer:'+msg(e))}",
    ),
    (
        "generator-return-in-default",
        false,
        "function*g(){const [a=yield 'y']=it('a',1,{undef:1});log('unreached')}const i=g();log(JSON.stringify(i.next()));log(JSON.stringify(i.return(5)))",
    ),
    (
        "generator-throw-in-default",
        false,
        "function*g(){const [a=yield 'y']=it('a',1,{undef:1})}const i=g();i.next();try{i.throw(new Error('gt'))}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "generator-assign-return-in-default",
        false,
        "let a;function*g(){[a=yield 'y']=it('a',1,{undef:1})}const i=g();i.next();log(JSON.stringify(i.return(6)))",
    ),
    (
        "generator-return-in-default-return-throws",
        false,
        "function*g(){const [a=yield 'y']=it('a',1,{undef:1,retThrow:1})}const i=g();i.next();try{i.return(5)}catch(e){log('caught:'+msg(e))}",
    ),
    (
        "async-await-in-default",
        true,
        "const [a=await 'w',b]=it('a',3,{vals:[undefined,2,3]});log(a+b)",
    ),
    (
        "async-await-rejects-in-default",
        true,
        "const [a=await Promise.reject(new Error('rj'))]=it('a',1,{undef:1})",
    ),
];

/// Destructuring assignment, including member targets, whose reference is
/// evaluated before the step and stored after it.
const ASSIGNMENTS: &[Case] = &[
    ("assign-one", false, "let a;[a]=it('a');log(a)"),
    (
        "assign-two-of-three",
        false,
        "let a,b;[a,b]=it('a',3);log(a+b)",
    ),
    ("assign-done", false, "let a,b,c;[a,b,c]=it('a');log(a+b+c)"),
    ("assign-empty", false, "[]=it('a')"),
    ("assign-holes", false, "let a;[,a,,]=it('a',4);log(a)"),
    ("assign-rest", false, "let a,r;[a,...r]=it('a',3);log(a+r)"),
    (
        "assign-value-is-source",
        false,
        "let a;const src=it('a');log(String(([a]=src)===src))",
    ),
    ("assign-member-ok", false, "[t.ok]=it('a')"),
    ("assign-member-throws", false, "[t.bad]=it('a')"),
    (
        "assign-member-throws-return-throws",
        false,
        "[t.bad]=it('a',2,{retThrow:1})",
    ),
    (
        "assign-member-reference-first",
        false,
        "[o.p.ok,o.p.ok]=it('a',3)",
    ),
    (
        "assign-computed-key-first",
        false,
        "[o.p[(log('key'),key)]]=it('a')",
    ),
    (
        "assign-member-reference-throws",
        false,
        "[undefinedVar.x]=it('a')",
    ),
    (
        "assign-member-null-base",
        false,
        "const n=null;[n.x]=it('a')",
    ),
    (
        "assign-member-default-throws",
        false,
        "[o.p.ok=thr('md')]=it('a',1,{undef:1})",
    ),
    (
        "assign-member-default-named",
        false,
        "const s={};[s.f=function(){}]=it('a',1,{undef:1});log(s.f.name)",
    ),
    ("assign-rest-member", false, "[...o.p.ok]=it('a')"),
    (
        "assign-rest-member-throws",
        false,
        "[a,...t.bad]=it('a',3);var a",
    ),
    (
        "assign-nested",
        false,
        "let x,y;[[x],y]=it('a',2,{vals:[it('b'),2]});log(x+y)",
    ),
    (
        "assign-nested-object-throws",
        false,
        "let x;[{x}]=it('a',2,{vals:[undefined]})",
    ),
    (
        "assign-object-member-reference-first",
        false,
        "({q:o.p.ok}={get q(){log('get q');return 1}})",
    ),
    (
        "assign-object-computed-member",
        false,
        "({q:o.p[(log('key'),key)]}={get q(){log('get q');return 1}})",
    ),
    (
        "assign-object-computed-key-member",
        false,
        "({[key]:o.p.ok}={get ok(){log('get ok');return 1}})",
    ),
    (
        "assign-object-member-null-source",
        false,
        "({q:o.p.ok}=null)",
    ),
    (
        "assign-object-rest-member",
        false,
        "({a:t.ok,...o.p.ok}={a:1,b:2})",
    ),
    (
        "assign-private",
        false,
        "class C{#x;m(){[this.#x]=it('a');return this.#x}}log(new C().m())",
    ),
    (
        "assign-private-missing-brand",
        false,
        "class C{#x;m(s){[s.#x]=it('a')}}new C().m({})",
    ),
    (
        "assign-super",
        false,
        "class B{set x(v){log('B.x='+v)}}class D extends B{m(){[super.x]=it('a')}}new D().m()",
    ),
    (
        "assign-in-expression",
        false,
        "let a,b;log(String(([a]=it('a'),[b]=it('b'),a+b)))",
    ),
];

/// Loop heads: an array pattern head over each value, and a head whose
/// assignment throws, which closes the loop's iterator.
const LOOP_HEADS: &[Case] = &[
    (
        "forof-const-array-head",
        false,
        "for(const [a] of it('o',2,{vals:[it('a'),it('b')]}))log(a)",
    ),
    (
        "forof-var-array-head",
        false,
        "for(var [a,b] of it('o',1,{vals:[it('a',3)]}))log(a+b)",
    ),
    (
        "forof-assign-array-head",
        false,
        "let a;for([a] of it('o',1,{vals:[it('a')]}))log(a)",
    ),
    ("forof-member-head-throws", false, "for(t.bad of it('a')){log('body')}"),
    (
        "forof-member-head-throws-second",
        false,
        "let n=0;const s={set x(v){if(n++)throw new Error('second')}};for(s.x of it('a',3)){log('body')}",
    ),
    (
        "forof-member-head-reference-throws",
        false,
        "for(undefinedVar.x of it('a')){}",
    ),
    (
        "forof-member-head-return-throws",
        false,
        "for(t.bad of it('a',2,{retThrow:1})){}",
    ),
    (
        "forof-pattern-head-default-throws",
        false,
        "for(const [a=thr('hd')] of it('o',1,{vals:[it('a',1,{undef:1})]})){}",
    ),
    (
        "forof-object-head-null",
        false,
        "for(const {p} of it('a',1,{vals:[null]})){}",
    ),
    (
        "forof-assign-object-head-throws",
        false,
        "let p;for({p} of it('a',1,{vals:[undefined]})){}",
    ),
    (
        "forof-assign-pattern-member-throws",
        false,
        "for([t.bad] of it('o',1,{vals:[it('a')]})){}",
    ),
    (
        "forof-let-head-closure",
        false,
        "const fs=[];for(let [a] of it('o',2,{vals:[it('a'),it('b')]}))fs.push(()=>a);log(fs.map(f=>f()).join())",
    ),
    (
        "forin-array-head",
        false,
        "for(const [a,b] in {xy:1,zw:2})log(a+b)",
    ),
    (
        "forin-assign-array-head",
        false,
        "let a,b;for([a,,b] in {xyz:1})log(a+b)",
    ),
    (
        "generator-return-in-forof-head",
        false,
        "function*g(){for(const [a=yield 'y'] of it('o',1,{vals:[it('a',1,{undef:1})]})){}}const i=g();i.next();log(JSON.stringify(i.return(3)))",
    ),
    (
        "forawait-member-head-throws",
        true,
        "for await(t.bad of ait('a')){log('body')}",
    ),
    (
        "forawait-member-head-throws-areturn-throws",
        true,
        "for await(t.bad of ait('a',2,{retThrow:1})){}",
    ),
    (
        "forawait-pattern-head-throws",
        true,
        "for await(const [a=thr('ah')] of ait('a',1,{vals:[it('b',1,{undef:1})]})){}",
    ),
    (
        "forawait-sync-member-head-throws",
        true,
        "for await(t.bad of it('a')){}",
    ),
    (
        "forawait-array-head",
        true,
        "for await(const [a] of ait('o',2,{vals:[it('a'),it('b')]}))log(a)",
    ),
];

/// `delete super.x` and `delete super[k]`: a ReferenceError after the key
/// evaluates, without converting the key or reading the property.
const DELETE_SUPER: &[Case] = &[
    (
        "delete-super-static",
        false,
        "class B{get x(){log('get x');return 1}}class D extends B{m(){return delete super.x}}log(String(new D().m()))",
    ),
    (
        "delete-super-computed",
        false,
        "class B{}class D extends B{m(){return delete super[(log('k'),key)]}}new D().m()",
    ),
    (
        "delete-super-computed-key-throws",
        false,
        "class B{}class D extends B{m(){return delete super[thr('k')]}}new D().m()",
    ),
    (
        "delete-super-caught",
        false,
        "class B{}class D extends B{m(){try{delete super.x}catch(e){log(msg(e));return 'c'}}}log(new D().m())",
    ),
    (
        "delete-super-static-method",
        false,
        "class B{static x=1}class D extends B{static m(){delete super.x}}D.m()",
    ),
    (
        "delete-super-object-literal",
        false,
        "({m(){delete super.x}}).m()",
    ),
    (
        "delete-super-arrow",
        false,
        "class B{}class D extends B{m(){return ()=>delete super['x']}}new D().m()()",
    ),
    (
        "delete-super-before-super-call",
        false,
        "class B{}class D extends B{constructor(){try{delete super.x}catch(e){log('ctor:'+msg(e))}super()}}new D()",
    ),
    (
        "delete-super-computed-before-super-call",
        false,
        "class B{}class D extends B{constructor(){try{delete super[(log('k'),'x')]}catch(e){log('ctor:'+msg(e))}super()}}new D()",
    ),
    (
        "delete-super-parenthesized",
        false,
        "class B{}class D extends B{m(){return delete (super.x)}}new D().m()",
    ),
    (
        "delete-super-in-field",
        false,
        "class B{}class D extends B{f=(()=>{try{delete super.x}catch(e){log('field:'+msg(e))}})()}new D()",
    ),
];

/// Other iterator consumers: spread, `yield*` and built-in iterators.
const CONSUMERS: &[Case] = &[
    ("spread-array", false, "log([...it('a')].join())"),
    ("spread-array-mixed", false, "log([0,...it('a'),3].join())"),
    (
        "spread-call",
        false,
        "((...r)=>log(r.join()))(...it('a'))",
    ),
    ("spread-new", false, "new (function(...r){log(r.join())})(...it('a'))"),
    ("spread-next-throws", false, "[...it('a',3,{nextThrow:1})]"),
    ("spread-value-throws", false, "[...it('a',3,{valueThrow:1})]"),
    ("array-from", false, "log(Array.from(it('a')).join())"),
    (
        "yield-star-break",
        false,
        "function*g(){yield* it('a',3)}for(const x of g()){log(x);break}",
    ),
    (
        "yield-star-destructure",
        false,
        "function*g(){yield* it('a',3)}const [x]=g();log(x)",
    ),
    (
        "yield-star-finally-destructure",
        false,
        "function*inner(){try{yield 1;yield 2}finally{log('ifin')}}function*g(){yield* inner()}const [x]=g();log(x)",
    ),
    (
        "yield-star-next-read-once",
        false,
        "function*g(){const r=yield* it('a',2);log('r='+r)}log([...g()].join())",
    ),
    (
        "yield-star-result-passed-through",
        false,
        "const res={done:false,value:1};const d={[Symbol.iterator](){return this},next(){return res}};function*g(){yield* d}log(String(g().next()===res))",
    ),
    (
        "yield-star-return-forwarded",
        false,
        "function*g(){yield* it('a',3)}const i=g();i.next();log(JSON.stringify(i.return(5)))",
    ),
    (
        "yield-star-return-not-callable",
        false,
        "function*g(){yield* it('a',3,{notFn:1})}const i=g();i.next();i.return(5)",
    ),
    (
        "yield-star-return-primitive",
        false,
        "function*g(){yield* it('a',3,{prim:1})}const i=g();i.next();i.return(5)",
    ),
    (
        "yield-star-throw-missing",
        false,
        "function*g(){yield* it('a',3)}const i=g();i.next();i.throw(new Error('t'))",
    ),
    (
        "yield-star-throw-missing-return-primitive",
        false,
        "function*g(){yield* it('a',3,{prim:1})}const i=g();i.next();i.throw(new Error('t'))",
    ),
    (
        "yield-star-throw-missing-no-return",
        false,
        "function*g(){yield* it('a',3,{none:1})}const i=g();i.next();i.throw(new Error('t'))",
    ),
    (
        "yield-star-throw-forwarded",
        false,
        "const d={[Symbol.iterator](){return this},next(){return{done:false,value:1}},throw(e){log('throw:'+e);return{done:true,value:'t'}}};function*g(){const r=yield* d;log('r='+r)}const i=g();i.next();log(JSON.stringify(i.throw('x')))",
    ),
    (
        "yield-star-throw-not-callable",
        false,
        "const d={[Symbol.iterator](){return this},next(){return{done:false,value:1}},throw:5};function*g(){yield* d}const i=g();i.next();i.throw(1)",
    ),
    (
        "yield-star-next-not-callable-traced",
        false,
        "function*g(){yield* (()=>({[Symbol.iterator](){return this},next:5}))()}g().next()",
    ),
    (
        "yield-star-next-not-callable-name",
        false,
        "const d={[Symbol.iterator](){return this},next:5};function*g(){yield* d}g().next()",
    ),
    (
        "yield-star-not-iterable-caught",
        false,
        "function*g(){try{yield* 5}catch(e){log('caught:'+msg(e));yield 'c'}}log(JSON.stringify([...g()]))",
    ),
    (
        "yield-star-done-getter-throws-caught",
        false,
        "const d={[Symbol.iterator](){return this},next(){return{get done(){throw new Error('dg')}}}};function*g(){try{yield* d}catch(e){log('caught:'+msg(e))}}log(JSON.stringify([...g()]))",
    ),
    (
        "yield-star-in-destructuring-default",
        false,
        "function*g(){const [a=yield* it('b',1)]=it('a',1,{undef:1});log('a='+a)}const i=g();log(JSON.stringify(i.next()));log(JSON.stringify(i.return(2)))",
    ),
    (
        "builtin-array-iterator-return-read",
        false,
        "const P=Object.getPrototypeOf([][Symbol.iterator]());Object.defineProperty(P,'return',{get(){log('get AIP.return');return undefined},configurable:true});try{const [a]=[1,2];log(a);const [b,c]=[3];log(b);let d;[d]=[4,5];for(const e of [6,7])break}finally{delete P.return}",
    ),
    (
        "builtin-string",
        false,
        "const [a,b,...r]='h\\u00e9llo';log(a+b+r.join())",
    ),
    (
        "builtin-map-set",
        false,
        "const MP=Object.getPrototypeOf(new Map()[Symbol.iterator]());Object.defineProperty(MP,'return',{get(){log('get MIP.return');return undefined},configurable:true});try{const [[k,v]]=new Map([[1,2],[3,4]]);log(k+v);const [s]=new Set([5,6]);log(s)}finally{delete MP.return}",
    ),
    (
        "builtin-map-entries-pattern",
        false,
        "for(const [k,v] of new Map([['a',1]]))log(k+v)",
    ),
];

fn check(cases: &[Case]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"iterator-close-native-parity".to_vec()),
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
        "iterator close parity failures: {failures:#?}"
    );
}

#[test]
fn array_binding_declarations_close() {
    check(DECLARATIONS);
}

#[test]
fn parameters_catch_and_suspensions_close() {
    check(PARAMETERS);
}

#[test]
fn destructuring_assignments_close() {
    check(ASSIGNMENTS);
}

#[test]
fn loop_heads_close() {
    check(LOOP_HEADS);
}

#[test]
fn delete_super_throws() {
    check(DELETE_SUPER);
}

#[test]
fn spread_yield_star_and_builtins() {
    check(CONSUMERS);
}
