// Compare native and VM execution of STomp's function-wrapper argument paths.
// This uses a disposable fixture under target/consumer-integration/stomp-*.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { runInNewContext } from 'node:vm';

const fixture = resolve('target/consumer-integration/stomp-parity-repro');
const binary = resolve(process.env.ESTROGEN_BIN || 'target/debug/estrogen');
mkdirSync(fixture, { recursive: true });

const cases = [
	[
		'computed-method-name',
		`globalThis.__result = (() => {
const name = 'from';
const hook = {
  [name](thisArg, items, ...rest) { return [thisArg, items, rest]; }
}[name];
const typedArray = Object.getPrototypeOf(Int8Array);
return [hook.name, typeof typedArray[hook.name], typeof typedArray[name]];
})();`,
	],
	[
		'computed-method-number-key',
		`globalThis.__result = (() => {
const key = 42;
const method = { [key]() { return 1; } }[key];
return [method.name, typeof method];
})();`,
	],
	[
		'computed-method-symbol-key',
		`globalThis.__result = (() => {
const key = Symbol('fetch');
const method = { [key]() { return 1; } }[key];
return [method.name, typeof method];
})();`,
	],
	[
		'computed-method-accessor-names',
		`globalThis.__result = (() => {
const key = 'state';
const obj = {
  get [key]() { return 1; },
  set [key](value) { this.raw = value; }
};
const descriptor = Object.getOwnPropertyDescriptor(obj, key);
return [descriptor.get.name, descriptor.set.name];
})();`,
	],
	[
		'computed-method-function-value',
		`globalThis.__result = (() => {
const key = 'state';
const obj = { [key]: function () { return 1; } };
const arrows = { [key]: () => 1 };
return [obj[key].name, arrows[key].name];
})();`,
	],
	[
		'computed-method-explicit-name-workaround',
		`globalThis.__result = (() => {
const name = 'from';
const typedArray = Object.getPrototypeOf(Int8Array);
const hook = { [name](items, ...rest) { return [items, rest]; } }[name];
Reflect.defineProperty(hook, 'name', { value: name, configurable: true });
return [hook.name, typeof typedArray[hook.name], typeof typedArray[name]];
})();`,
	],
	[
		'computed-method-install',
		`globalThis.__result = (() => {
const name = 'from';
const typedArray = Object.getPrototypeOf(Int8Array);
const native = typedArray[name];
const install = (holder, hook, length = false) => {
  const { name } = hook;
  if (length) {
    if (typeof holder[name] !== 'function') throw new TypeError('bad hook key ' + name);
  }
  return [name, typeof holder[name], hook.name];
};
return install(typedArray, {
  [name](thisArg, items, ...rest) { return Reflect.apply(native, this, [items, ...rest]); }
}[name], true);
})();`,
	],
	[
		'direct-class-methods',
		`globalThis.__result = (() => {
const original = function original() {};
class Hook {
  mirrorSource(from, to) { return [typeof from, typeof to, from === original]; }
  mirrorAttributes(from, to) { return this.mirrorSource(from, to); }
  call(fn, callback, enabled = false) { const wrapped = function wrapped() {}; return this.mirrorAttributes(fn, wrapped); }
}
return new Hook().call(original, () => {}, false);
})();`,
	],
	[
		'conditional-comma-arguments',
		`globalThis.__result = (() => {
const original = function original() {};
const shapes = { constructor_: [], method: [] };
class Hook {
  adopt() {}
  wrap(t, e, o = false) {
    let r = 'prototype' in t, { name: i, length: a } = t,
      c = typeof i === 'string' && typeof a === 'number'
        ? (r ? shapes.constructor_ : shapes.method)[a] : void 0, l;
    return c ? (l = c(i, t, e, o), this.mirrorSource(t, l))
      : (l = r ? function (...y) { return e(t, this, y); }
        : { attach(...g) { return e(t, this, g); } }.attach,
        this.mirrorAttributes(t, l)),
      o ? (l.prototype = t.prototype, this.adopt(l, t)) : this.adopt(l),
      this.last;
  }
  mirrorAttributes(from, to) { this.last = [typeof from, typeof to, from === original]; return to; }
}
return new Hook().wrap(original, () => {}, false);
})();`,
	],
	[
		'proxy-wrapper-exact-shape',
		`globalThis.__result = (() => {
const original = function original() {};
const Eu = { constructor_: [], method: [] };
const Or = () => {};
class ProxyModule {
  functionStrings = new WeakMap();
  $_(t,e) { return this.$X(t,e), Reflect.defineProperty(e, 'length', { configurable: true, enumerable: false, value: t.length, writable: false }), Reflect.defineProperty(e,'name',{configurable:true,enumerable:false,value:t.name,writable:false}),e; }
  $X(t,e) { let o = this.functionStrings.get(t); if (o !== void 0) { this.functionStrings.set(e,o);return; } let r = t.toString; this.functionStrings.set(e,Reflect.apply(r,t,[])); }
  adopt() {}
  standIn(wrapper,native,prototypeConstructor = true) { this.$_(native,wrapper); }
  $a(t,e,o=!1) { let r='prototype' in t,{name:i,length:a}=t,c=typeof i=='string'&&typeof a=='number'?(r?Eu.constructor_:Eu.method)[a]:void 0,l;return c?(l=c(i,t,e,o),this.$X(t,l)):(l=r?function(...y){return Or(t,e,o,l,this,y,new.target)}:{attach(...g){return e(t,this,g)}}.attach,this.$_(t,l)),o?(l.prototype=t.prototype,this.standIn(l,t)):this.adopt(l),l; }
}
const p = new ProxyModule();
const wrapped = p.$a(original, () => {}, false);
return [typeof wrapped, p.functionStrings.has(wrapped), p.functionStrings.get(wrapped) === original.toString()];
})();`,
	],
];

function run(source) {
	const sandbox = { atob, btoa, Uint8Array, TextDecoder };
	runInNewContext(source, sandbox, { timeout: 10000 });
	return JSON.parse(JSON.stringify(sandbox.__result));
}

const native = [];
for (const [name, source] of cases) {
	const file = resolve(fixture, `${name}.js`);
	writeFileSync(file, source);
	native.push([name, run(source)]);
}

execFileSync(binary, ['-j', '1', fixture], { stdio: 'pipe', timeout: 120000 });
let failures = 0;
const knownMismatches = new Set([
	'computed-method-name',
	'computed-method-number-key',
	'computed-method-symbol-key',
	'computed-method-accessor-names',
	'computed-method-function-value',
	'computed-method-install',
]);
const mismatches = [];
for (const [name, expected] of native) {
	const code = readFileSync(resolve(fixture, `${name}.js`), 'utf8');
	const isVm =
		/^\/\* generated by https:\/\/estro\.help \*\//.test(code) &&
		code.includes('JSON.parse(');
	let result;
	try {
		result = run(code);
	} catch (error) {
		result = `${error.name}: ${error.message}`;
	}
	const matches = JSON.stringify(result) === JSON.stringify(expected);
	console.log(
		`${matches && isVm ? 'PASS' : 'FAIL'} ${name}: vm=${isVm}, native=${JSON.stringify(expected)}, compiled=${JSON.stringify(result)}`,
	);
	if (!isVm || !matches) {
		failures++;
		mismatches.push(name);
	}
}
if (process.env.STOMP_EXPECT_CURRENT_FAILURE === '1') {
	assert.deepEqual(
		mismatches.filter((name) => !knownMismatches.has(name)),
		[],
		'Unexpected failure outside known computed-name regression cases',
	);
	console.log(
		`${mismatches.length} known computed-name parity regressions remain`,
	);
} else {
	assert.equal(
		failures,
		0,
		`${failures} STomp computed-name parity fixtures failed`,
	);
}
