//! Native parity for the class and `super` forms that used to fall back to the
//! literal pool: a computed super member read or call (`super[k]`,
//! `super[k]()`), compound, logical, update and destructuring writes through
//! `super`, `super` in an object literal method, getter or setter, and an
//! anonymous class named from a computed key or a default value. Each fixture
//! runs natively and as VM output in Node, and logs every key conversion,
//! getter, setter and iterator step, so the comparison checks V8's evaluation
//! order and its error text, not only the final value. Every fixture must
//! compile: a decline fails the test.
use estrogen_core::{
    options::Options,
    vm::{try_compile_chunk_reporting, VmOutcome},
};
use std::{fs, process::Command};

fn node(source: &str, tag: &str) -> (bool, String, String) {
    // `.cjs` keeps a chunk without a directive sloppy, so object literal
    // methods exercise the silent failed-write path.
    let path = std::env::temp_dir().join(format!(
        "estrogen-super-class-{}-{tag}.cjs",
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

/// Shared fixture helpers. `t(name, fn)` runs `fn` and logs its result or the
/// class and message of what it threw. `mk(tag)` is a base whose `x`, `y` and
/// `z` accessors and `f` method log each use. `key(k, fn)` is a computed key
/// whose conversion is logged and may run `fn` first. `it(id, n)` is an
/// iterable of `n` values whose `next` is logged; it has no `return`, so the
/// fixtures do not depend on when a destructuring pattern closes it.
const HELPERS: &str = r#"const events=[];const log=(...a)=>{events.push(a.map(String).join(' '))};
const show=(v)=>typeof v==='symbol'?v.toString():typeof v==='function'?'fn:'+v.name:String(v);
const t=(n,f)=>{try{log(n,'=',show(f()))}catch(e){log(n,'threw',e&&e.constructor&&e.constructor.name,e&&e.message)}};
function mk(tag){const o={};for(const k of ['x','y','z']){Object.defineProperty(o,k,{get(){log(tag+'.get '+k);return tag+k},set(v){log(tag+'.set '+k+'='+show(v))},configurable:true})}o.f=function(...a){log(tag+'.f',this===undefined?'undef':typeof this,a.join());return tag};return o}
const key=(k,fn)=>({toString(){log('toKey '+show(k));if(fn)fn();return k}});
function it(id,n){let i=0;return{[Symbol.iterator](){return{next(){log('next:'+id);return i<n?{value:id+i++,done:false}:{value:undefined,done:true}}}}}}
"#;

/// `(name, strict, async, body)`. A strict fixture is a `'use strict'`
/// script; the body runs inside an arrow, which may be async.
type Case = (&'static str, bool, bool, &'static str);

/// `super[k]` reads and calls.
const COMPUTED_MEMBER: &[Case] = &[
    (
        "computed-read-order",
        false,
        false,
        "const A=mk('A'),O=mk('O');class C{r1(){return super[key('x',()=>Object.setPrototypeOf(C.prototype,O))]}r2(){return super[(log('keyexpr'),Object.setPrototypeOf(C.prototype,O),'y')]}}Object.setPrototypeOf(C.prototype,A);t('r1',()=>new C().r1());Object.setPrototypeOf(C.prototype,A);t('r2',()=>new C().r2())",
    ),
    (
        "computed-call-order",
        false,
        false,
        "const A=mk('A'),O=mk('O');class C{c1(){return super[key('f',()=>Object.setPrototypeOf(C.prototype,O))]((log('arg'),1),2)}c2(){return super[(log('keyexpr'),'f')]((log('arg'),Object.setPrototypeOf(C.prototype,O),1))}c3(a){return super['f'](...a,9)}}Object.setPrototypeOf(C.prototype,A);t('c1',()=>new C().c1());Object.setPrototypeOf(C.prototype,A);t('c2',()=>new C().c2());t('c3',()=>new C().c3([7,8]))",
    ),
    (
        "computed-symbol-keys",
        true,
        false,
        "const s=Symbol('s'),u=Symbol();class A{get[s](){log('A get s',this.tag);return 's!'}[u](){return 'u:'+this.tag}*[Symbol.iterator](){yield this.tag}static[s](){return 'static '+this.name}}class B extends A{constructor(){super();this.tag='b'}rs(){return super[s]}ru(){return super[u]()}ri(){return[...super[Symbol.iterator].call(this)].join()}static ss(){return super[s]()}}const b=new B();t('rs',()=>b.rs());t('ru',()=>b.ru());t('ri',()=>b.ri());t('ss',()=>B.ss());t('missing',()=>b.constructor.prototype.rs.call({}))",
    ),
    (
        "computed-numeric-and-coerced-keys",
        true,
        false,
        "class A{}A.prototype[0]='zero';A.prototype['1.5']='onehalf';A.prototype.null='nul';A.prototype.undefined='undef';class B extends A{m(k){return super[k]}}const b=new B();for(const k of [0,'0',1.5,null,undefined,{toString(){return '0'}}])t(String(k),()=>b.m(k));t('sym-desc',()=>b.m(Symbol.for('q')))",
    ),
    (
        "computed-getter-receiver-and-static",
        true,
        false,
        "class A{get who(){return 'A sees '+this.id}static get kind(){return 'static '+this.id}}class B extends A{constructor(){super();this.id='inst'}m(k){return super[k]}static sm(k){return super[k]}}B.id='cls';t('inst',()=>new B().m('who'));t('static',()=>B.sm('kind'))",
    ),
    (
        "computed-null-prototype",
        true,
        false,
        "class C{r(k){return super[k]}s(){return super.x}c(k){return super[k]()}}Object.setPrototypeOf(C.prototype,null);const c=new C();t('read',()=>c.r('x'));t('read-sym',()=>c.r(Symbol('q')));t('static-read',()=>c.s());t('call',()=>c.c('f'))",
    ),
    (
        "computed-before-super-call",
        true,
        false,
        "class D extends Object{constructor(w){t('w'+w,()=>{if(w===1)return super[(log('key'),'x')];if(w===2)return super[(log('key'),'f')]((log('arg'),1));if(w===3)return super.x;if(w===4)return super.toString()});super()}}for(let i=1;i<=4;i++)new D(i)",
    ),
    (
        "computed-in-arrows-fields-and-blocks",
        true,
        false,
        "class A{get g(){return 'g of '+this.n}static get sg(){return 'sg of '+this.n}}class B extends A{n='i';f=super['g'];a=()=>super[(log('arrow key'),'g')];static n='s';static sf=super['sg'];static{log('block',super['sg'])}m(){const k='g';return(()=>()=>super[k])()()}}const b=new B();t('field',()=>b.f);t('arrow',()=>b.a());t('nested',()=>b.m());t('static-field',()=>B.sf)",
    ),
    (
        "optional-chains-and-tagged-templates",
        true,
        false,
        "class A{tag(s,...v){return this.id+':'+s.raw.join('|')+':'+v.join()}m(){return 'm'+this.id}get o(){return{deep:'d'}}}class B extends A{id='b';c1(){return super.m?.()}c2(){return super.nope?.()}c3(k){return super[k]?.()}c4(){return super.o?.deep}c5(){return super.nope?.deep}c6(){return super.tag`a${1}b${2}`}c7(k){return super[k]`x${3}`}}const b=new B();for(const n of ['c1','c2','c4','c5','c6'])t(n,()=>b[n]());t('c3',()=>b.c3('m'));t('c3-missing',()=>b.c3('zz'));t('c7',()=>b.c7('tag'))",
    ),
    (
        "computed-call-not-callable",
        true,
        false,
        "class A{}A.prototype.v=1;class B extends A{a(){return super.v()}b(k){return super[k]()}c(){return super.missing()}}const b=new B();t('a',()=>b.a());t('b',()=>b.b('v'));t('c',()=>b.c())",
    ),
];

/// Compound, logical, update and destructuring writes through `super`.
const SUPER_WRITES: &[Case] = &[
    (
        "compound-order",
        true,
        false,
        "const A=mk('A'),O=mk('O');class C{c1(){return super.x+=(log('rhs'),Object.setPrototypeOf(C.prototype,O),2)}c2(){return super[key('x')]+=(log('rhs'),Object.setPrototypeOf(C.prototype,O),2)}c3(){return super[key('y',()=>Object.setPrototypeOf(C.prototype,O))]-=1}}for(const n of ['c1','c2','c3']){Object.setPrototypeOf(C.prototype,A);t(n,()=>new C()[n]())}",
    ),
    (
        "compound-operators",
        true,
        false,
        "class A{}class B extends A{run(){const out=[];const ops=[()=>super.v+=3,()=>super.v-=1,()=>super.v*=4,()=>super.v/=2,()=>super.v%=5,()=>super.v**=2,()=>super.v<<=2,()=>super.v>>=1,()=>super.v>>>=1,()=>super.v&=7,()=>super.v|=8,()=>super.v^=3,()=>super['v']+='s'];for(const op of ops)out.push(op());return out.join()+' own:'+Object.hasOwn(this,'v')}}A.prototype.v=10;t('ops',()=>new B().run());t('proto-unchanged',()=>A.prototype.v)",
    ),
    (
        "update-forms",
        true,
        false,
        "const A=mk('A'),O=mk('O');class C{u1(){return super.x++}u2(){return ++super.y}u3(){return super[{toString(){log('tk');return 'z'}}]--}u4(){return --super[key('x')]}u5(){const r={valueOf(){log('valueOf');Object.setPrototypeOf(C.prototype,O);return 5}};Object.defineProperty(A,'w',{get(){log('A.get w');return r},set(v){log('A.set w='+v)},configurable:true});Object.defineProperty(O,'w',{get(){log('O.get w');return r},set(v){log('O.set w='+v)},configurable:true});return super.w++}}for(const n of ['u1','u2','u3','u4','u5']){Object.setPrototypeOf(C.prototype,A);t(n,()=>new C()[n]())}class S{}S.prototype.s='5';class T extends S{m(){return[super.s++,this.s,++super['s'],this.s].join()}}t('string',()=>new T().m())",
    ),
    (
        "logical-forms",
        true,
        false,
        "const A=mk('A'),O=mk('O');class C{l1(){return super[key('x')]&&=(log('rhs'),Object.setPrototypeOf(C.prototype,O),2)}l2(){return super[key('x')]??=(log('rhs'),2)}l3(){return super.y||=(log('rhs'),3)}}for(const n of ['l1','l2','l3']){Object.setPrototypeOf(C.prototype,A);t(n,()=>new C()[n]())}class P{}P.prototype.n=null;P.prototype.z=0;class Q extends P{m(){return[super.n??=(log('nn'),'set-n'),super.z||=(log('zz'),'set-z'),super.z&&=(log('az'),'and-z'),super['n']??=(log('nn2'),'again')].join()+' own:'+Object.keys(this).join('|')}}t('values',()=>new Q().m())",
    ),
    (
        "array-destructuring",
        true,
        false,
        "const A=mk('A'),O=mk('O');class C{d1(){[super.x]=it('a',1)}d2(){[super[(log('keyexpr1'),'x')],super[(log('keyexpr2'),'y')]]=it('b',2)}d3(){[super.x=(log('default'),Object.setPrototypeOf(C.prototype,O),9)]=it('c',0)}d4(){[,super.y,...super[(log('restkey'),'z')]]=it('d',4)}d5(){[[super.x],{p:super.y}]=[it('e',1),{get p(){log('get p');return 'P'}}]}}for(const n of ['d1','d2','d3','d4','d5']){Object.setPrototypeOf(C.prototype,A);t(n,()=>new C()[n]())}",
    ),
    (
        "object-destructuring",
        true,
        false,
        "const A=mk('A'),O=mk('O');class C{o1(){({a:super[(log('keyexpr1'),'x')],b:super[(log('keyexpr2'),'y')]}={get a(){log('get a');Object.setPrototypeOf(C.prototype,O);return 1},get b(){log('get b');return 2}})}o2(){({[key('a')]:super[key('x')]}={a:'v'})}o3(){({a:super.x=(log('default'),7)}={a:undefined})}o4(){({a:super.y,...super.z}={a:1,b:2,c:3})}o5(){return({a:super.x}={a:5}).a}}for(const n of ['o1','o2','o3','o4','o5']){Object.setPrototypeOf(C.prototype,A);t(n,()=>new C()[n]())}",
    ),
    (
        "loop-heads",
        true,
        false,
        "const A=mk('A'),O=mk('O');class C{f1(){for(super.x of[1,2])log('body')}f2(){for(super[key('x')]of[1,2]){log('body');Object.setPrototypeOf(C.prototype,O)}}f3(){for(super.y in{p:1,q:2})log('body')}f4(){for([super.x,super[(log('k'),'y')]]of[[1,2],[3,4]])log('body')}f5(){for({a:super.z}of[{a:'A1'}]);}}for(const n of ['f1','f2','f3','f4','f5']){Object.setPrototypeOf(C.prototype,A);t(n,()=>new C()[n]())}",
    ),
    (
        "receiver-gets-the-data-property",
        true,
        false,
        "class A{}A.prototype.d=1;class B extends A{m(){super.d+=1;super['e']=5;[super.f]=[6];({g:super['g']}={g:7});super.h??=8;super.i=super.i||9;super.d++;return JSON.stringify(this)+' '+JSON.stringify(Object.keys(A.prototype))}static sm(){super['sp']=1;super.sq+=1;return Object.hasOwn(B,'sp')+' '+B.sq+' '+Object.hasOwn(A,'sp')}}t('inst',()=>new B().m());t('static',()=>B.sm())",
    ),
    (
        "strict-failures",
        true,
        false,
        "class H{}Object.defineProperty(H.prototype,'go',{get(){return 1}});Object.defineProperty(H.prototype,'ro',{value:1});class M extends H{}class C extends M{a(){super.go=1}b(){super.ro=1}c(){Object.preventExtensions(this);super.nx=1}d(){Object.defineProperty(this,'own',{value:1});super.own=1}e(){Object.defineProperty(this,'acc',{get(){},configurable:true});super.acc=1}f(){super['ro']+=1}g(){super.ro++}h(){[super['go']]=[1]}i(){({a:super.ro}={a:2})}j(){for(super.go of[1]);}k(){super[Symbol('s')]=1;return 'ok'}l(){super.ro??=1;return 'short'}}for(const n of 'abcdefghijkl')t(n,()=>new C()[n]())",
    ),
    (
        "null-prototype-writes",
        true,
        false,
        "class C{a(){super.x=1}b(){super['y']=1}c(){super.x+=1}d(){super['x']++}e(){[super.x]=it('n',1)}f(){super[(log('key'),'x')]=(log('rhs'),1)}g(){super.x??=1}}Object.setPrototypeOf(C.prototype,null);for(const n of 'abcdefg')t(n,()=>new C()[n]())",
    ),
    (
        "writes-before-super-call",
        true,
        false,
        "class D extends Object{constructor(w){t('w'+w,()=>{if(w===1)super[(log('key'),'x')]=(log('rhs'),1);if(w===2)super.x+=(log('rhs'),1);if(w===3)super[(log('key'),'x')]++;if(w===4)[super.x]=(log('rhs'),it('a',1));if(w===5)[super[(log('key'),'x')]]=(log('rhs'),it('b',1));if(w===6)({a:super[(log('key'),'x')]}=(log('rhs'),{get a(){log('get a');return 1}}));if(w===7)for(super.x of(log('rhs'),it('c',1)))log('body');if(w===8)super.x=(log('rhs'),1);if(w===9)super.y??=(log('rhs'),1)});super()}}for(let i=1;i<=9;i++)new D(i)",
    ),
    (
        "throws-propagate",
        true,
        false,
        "class A{get g(){throw new RangeError('getter')}set s(v){throw new SyntaxError('setter '+v)}}class B extends A{a(){super[(()=>{throw new Error('key')})()]=1}b(){super.s=(()=>{throw new Error('rhs')})()}c(){super.g+=1}d(){super.s+=1}e(){super['s']=2}f(){[super.s]=[3]}g(){super[{toString(){throw new TypeError('tokey')}}]+=1}h(){super.s++}}for(const n of 'abcdefgh')t(n,()=>new B()[n]())",
    ),
    (
        "symbol-key-writes",
        true,
        false,
        "const s=Symbol('s'),g=Symbol('g');class A{get[g](){log('A get g',this.id);return 1}set[g](v){log('A set g',v,this.id)}}class B extends A{id='b';m(){super[s]=1;super[s]+=1;super[g]+=1;super[g]++;[super[g]]=[9];({a:super[s]}={a:7});return String(this[s])+' '+Object.getOwnPropertySymbols(this).map(String).join()}}t('m',()=>new B().m())",
    ),
    (
        "async-and-generator-methods",
        true,
        true,
        "class A{m(){return 'A.m'}}A.prototype.v=1;class B extends A{async am(k){await null;return super[k]()+'/'+(super.v+=1)}*gm(k){const a=super[k]();yield a;super.v=(yield 'mid')+1;yield super.v}async*ag(k){yield super[k]();await null;super[k+'x']??=(yield 'ask');yield this.mx}}const b=new B();const g=b.gm('m');log(g.next().value,g.next().value,g.next(41).value,b.v);log(await b.am('m'),b.v);const a=b.ag('m');log((await a.next()).value,(await a.next()).value,(await a.next('given')).value)",
    ),
    (
        "setter-and-getter-receivers",
        true,
        false,
        "class A{set v(x){log('A.set v',x,this.id)}get v(){log('A.get v',this.id);return 1}static set sv(x){log('A static set',x,this.name)}}class B extends A{constructor(){super();this.id='b'}m(){super.v+=1;super['v']=5;[super.v]=[6];super.v++;super['v']??=7}static sm(){super.sv=1;super['sv']=2}}new B().m();B.sm()",
    ),
];

/// `super` in object literal methods, getters and setters.
const OBJECT_LITERAL: &[Case] = &[
    (
        "literal-methods-and-accessors",
        true,
        false,
        "const base={m(){return 'base.m '+this.id},get g(){return 'base.g '+this.id},set s(v){log('base.s',v,this.id)},[Symbol.for('k')](){return 'sym '+this.id}};const k='dyn';base[k]=function(){return 'base.dyn '+this.id};const o={__proto__:base,id:'o',m(){return super.m()+'!'},get g(){return super.g+'?'},set s(v){super.s=v+1},[k](){return super[k]()},get[k+'G'](){return super.g},[Symbol.for('k')](){return super[Symbol.for('k')]()}};t('m',()=>o.m());t('g',()=>o.g);o.s=1;t('dyn',()=>o.dyn());t('dynG',()=>o.dynG);t('sym',()=>o[Symbol.for('k')]());t('names',()=>[o.m.name,Object.getOwnPropertyDescriptor(o,'g').get.name,Object.getOwnPropertyDescriptor(o,'s').set.name,o.dyn.name,Object.getOwnPropertyDescriptor(o,'dynG').get.name,o[Symbol.for('k')].name].join())",
    ),
    (
        "literal-home-is-fixed",
        true,
        false,
        "const p1={who(){return 'p1 '+this.id}},p2={who(){return 'p2 '+this.id}};const o={id:'o',m(){return super.who()}};Object.setPrototypeOf(o,p1);t('p1',()=>o.m());Object.setPrototypeOf(o,p2);t('p2',()=>o.m());const other={id:'other',m:o.m};t('borrowed',()=>other.m());t('call',()=>o.m.call({id:'called'}));const q={__proto__:{who(){return 'q proto'}},m:o.m};t('moved',()=>q.m())",
    ),
    (
        "literal-static-keys-only",
        true,
        false,
        "const base={x:1,y:2};const o={__proto__:base,a:1,b:'two',m(){return super.x+super.y+this.a}};t('m',()=>o.m());t('keys',()=>Object.keys(o).join());const o2={a:1,m(){return super.hasOwnProperty('a')}};t('o2',()=>o2.m())",
    ),
    (
        "literal-arrows-and-nesting",
        true,
        false,
        "const base={v:'base',w(){return 'w:'+this.n}};const o={__proto__:base,n:'o',m(){const f=()=>()=>super.v;return f()()},k(){return[1].map(()=>super.w()).join()},inner(){const o2={__proto__:{v:'inner-base'},m(){return super.v}};return o2.m()+'/'+super.v},cls(){class X{y(){return 'X.y'}}return new(class extends X{y(){return super.y()+'+'}})().y()+'/'+super.v},d(a=super.v){return a}};for(const n of ['m','k','inner','cls','d'])t(n,()=>o[n]())",
    ),
    (
        "literal-sloppy-writes",
        false,
        false,
        "const base=Object.defineProperty({},'ro',{value:1});Object.defineProperty(base,'go',{get(){return 2}});const o={__proto__:base,m(){super.ro=5;super['ro']=6;super.ro+=1;super.go=3;[super.ro]=[4];return 'silent '+Object.hasOwn(this,'ro')},n(){return this===globalThis?'global':typeof this},w(){super.q=1;return Object.hasOwn(globalThis,'q')}};t('m',()=>o.m());t('this',()=>o.n.call(undefined));t('global-receiver',()=>o.w.call(undefined));delete globalThis.q",
    ),
    (
        "literal-strict-writes",
        true,
        false,
        "const base=Object.defineProperty({},'ro',{value:1});Object.defineProperty(base,'go',{get(){return 2}});const o={__proto__:base,a(){super.ro=5},b(){super['ro']=6},c(){super.ro+=1},d(){super.go=3},e(){[super.ro]=[4]},f(){super.x=1},g(){return super.x}};for(const n of 'abcde')t(n,()=>o[n]());t('prim',()=>o.f.call('str'));t('num',()=>o.f.call(5));t('undef',()=>o.f.call(undefined));t('read-undef',()=>o.g.call(undefined))",
    ),
    (
        "literal-null-prototype",
        true,
        false,
        "const o={__proto__:null,r(){return super.x},w(){super['y']=1},c(){return super.m()}};t('r',()=>o.r());t('w',()=>o.w());t('c',()=>o.c());const nul=Object.create(null);Object.defineProperty(nul,'ro',{value:1});const p={__proto__:nul,m(){super.ro=1}};t('nullproto-receiver',()=>p.m.call(Object.create(null)));t('array-receiver',()=>p.m.call([]))",
    ),
    (
        "literal-async-and-generator-methods",
        true,
        true,
        "const base={v:'b',*g(){yield 'base-gen'},async a(){return 'base-async'}};const o={__proto__:base,async m(){await null;return super.v+':'+await super.a()},*gen(){yield super.v;yield*super.g()},async*ag(){yield super.v;await null;yield super['v']+'2'}};log(await o.m());log([...o.gen()].join());const out=[];for await(const v of o.ag())out.push(v);log(out.join())",
    ),
    (
        "literal-proto-method-key",
        true,
        false,
        "const o={__proto__(){return 'own'}};t('own',()=>Object.hasOwn(o,'__proto__'));t('proto',()=>Object.getPrototypeOf(o)===Object.prototype);t('call',()=>o.__proto__());const p={['__proto__']:1};t('computed',()=>Object.hasOwn(p,'__proto__'))",
    ),
    (
        "literal-super-writes",
        true,
        false,
        "const base={set s(v){log('base set',v,this.id)},get s(){return 1}};const o={__proto__:base,id:'o',m(){super.s+=1;super['s']++;[super.s]=[7];({a:super['s']}={a:8});super.s??=9;super.t=1;return Object.keys(this).join()}};t('m',()=>o.m())",
    ),
];

/// Anonymous classes named from a computed key or a default value.
const CLASS_NAMES: &[Case] = &[
    (
        "computed-key-class-names",
        true,
        false,
        "const k1=()=>'q',s=Symbol('desc'),e=Symbol();const o={[('k'+1)]:class{},[s]:class{},[e]:class{},[42]:class{},[key('conv')]:class{static{log('block sees',this.name)}static n=this.name},[key('withstatic')]:class{static name(){return 'own'}},named:class Inner{},[key('ext')]:class extends(log('heritage'),Object){}};for(const k of ['k1',42,'conv','ext','named'])t(String(k),()=>o[k].name);t('sym',()=>o[s].name);t('empty-sym',()=>o[e].name);t('static-field',()=>o.conv.n);t('own-name',()=>typeof o.withstatic.name);t('inner',()=>o.named.name);t('desc',()=>{const d=Object.getOwnPropertyDescriptor(o.withstatic,'name');return[d.writable,d.enumerable,d.configurable].join()});const p={[k1()]:class{static a(){}static b=1}};t('order',()=>Object.getOwnPropertyNames(p.q).join())",
    ),
    (
        "computed-key-functions",
        true,
        false,
        "const s=Symbol('f');const o={[s]:function(){},['a'+'r']:()=>{},[key('m')](){},get[key('g')](){return 1},n:function(){}};t('sym',()=>o[s].name);t('arrow',()=>o.ar.name);t('method',()=>o.m.name);t('getter',()=>Object.getOwnPropertyDescriptor(o,'g').get.name);t('static',()=>o.n.name)",
    ),
    (
        "default-value-names",
        true,
        false,
        "const{a=class{}}={};const[b=class{}]=[];function f(c=class{},d=function(){},e=()=>{}){return[c.name,d.name,e.name].join()}let g,h,i;({g=class{}}={});[h=class{static{log('h block',this.name)}}]=[];({i:i=class{}}={});const o={};[o.p=class{}]=[];const{j=class Named{}}={};const{k=(class{})}={};const{l=function(){}}={};t('a',()=>a.name);t('b',()=>b.name);t('params',()=>f());t('g',()=>g.name);t('h',()=>h.name);t('i',()=>i.name);t('member',()=>o.p.name);t('named',()=>j.name);t('paren',()=>k.name);t('fn',()=>l.name)",
    ),
    (
        "computed-class-field-names",
        true,
        false,
        "const k='kk',s=Symbol('ss');class X{[k]=class{};[s]=()=>{};[key('f')]=function(){};[key('p')]=(class{});static[key('st')]=class{static{log('static block',this.name)}};static[s]=function(){};plain=class{};named=class N{};[key('v')]=1}const x=new X();t('inst-class',()=>x.kk.name);t('inst-arrow',()=>x[s].name);t('inst-fn',()=>x.f.name);t('paren',()=>x.p.name);t('static-class',()=>X.st.name);t('static-fn',()=>X[s].name);t('plain',()=>x.plain.name);t('named',()=>x.named.name);t('value',()=>x.v);t('again',()=>new X().kk===x.kk)",
    ),
    (
        "default-value-not-taken",
        true,
        false,
        "const{a=(log('default a'),class{})}={a:class Given{}};const[b=(log('default b'),class{})]=[null];t('a',()=>a.name);t('b',()=>b)",
    ),
];

fn check(cases: &[Case]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let options = Options {
        seed: Some(b"super-class-native-parity".to_vec()),
        ..Options::default()
    };
    let mut failures = Vec::new();
    for &(name, strict, is_async, body) in cases {
        let directive = if strict { "'use strict';" } else { "" };
        let source = if is_async {
            format!(
                "{directive}globalThis.__observed=(async()=>{{{HELPERS}try{{await(async()=>{{{body}}})()}}catch(e){{log('uncaught',e&&e.message)}}return events}})();"
            )
        } else {
            format!(
                "{directive}globalThis.__observed=(()=>{{{HELPERS}try{{(()=>{{{body}}})()}}catch(e){{log('uncaught',e&&e.message)}}return events}})();"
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
        "super and class parity failures: {failures:#?}"
    );
}

#[test]
fn computed_super_members_match_native() {
    check(COMPUTED_MEMBER);
}

#[test]
fn super_writes_match_native() {
    check(SUPER_WRITES);
}

#[test]
fn object_literal_super_matches_native() {
    check(OBJECT_LITERAL);
}

#[test]
fn anonymous_class_names_match_native() {
    check(CLASS_NAMES);
}

/// `delete super.x` always throws a ReferenceError in V8. The VM compiles it
/// to DELETE_SUPER instead of declining; vm_iterator_close_parity.rs checks
/// the throw and the computed key order against node.
#[test]
fn delete_through_super_compiles() {
    let options = Options::default();
    for body in ["delete super.x", "delete super[k]"] {
        let source =
            format!("class A{{}}class B extends A{{m(k){{try{{{body}}}catch(e){{return e}}}}}}");
        let outcome =
            try_compile_chunk_reporting(&source, &options, None, false).expect("compile error");
        assert!(
            !matches!(outcome, VmOutcome::Declined(_)),
            "expected {body} to compile"
        );
    }
}
