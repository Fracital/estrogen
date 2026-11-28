// Chrome check for the VM's built-in function text. A VM closure must read as
// `function name() { [native code] }` through the Function.prototype.toString
// of every same-origin realm the page can reach: the page itself, frames
// reached by index (`window[0]`, which has no getter), by `contentWindow`,
// `contentDocument.defaultView`, an `<object>`, a popup, a `srcdoc` frame, a
// frame after it navigates, a nested frame, and frames the parser or
// `document.write` inserts. A frame that runs its own VM chunk is read from a
// page with a runtime and from a host page without one. The replaced natives
// must read exactly as they do in a native build, errors they throw keep the
// native stack, and functions estrogen did not make keep their source.
// ESTROGEN_CDP=http://127.0.0.1:9357 node npm/estrogen/test/vm-tostring-browser.mjs
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint || typeof WebSocket !== 'function') {
	console.log('SKIP VM toString browser (set ESTROGEN_CDP, use Node 22+)');
	process.exit(0);
}

const repo = fileURLToPath(new URL('../../../', import.meta.url));
const cli = process.env.ESTROGEN_BIN ?? join(repo, 'target/debug/estrogen');
const temp = mkdtempSync(join(tmpdir(), 'estrogen-vm-tostring-'));
const script = `function secret(a) { return a + 1; }
var reads = secret.name;
globalThis.arrow = (x) => x * 2;
`;
// Read a realm's own toString on `secret`, or the error that stopped it.
const read = `function readRealm(win) {
	try { return win.Function.prototype.toString.call(secret); }
	catch (e) { return 'error: ' + e.message; }
}`;
// The parser inserts a frame, and the next script reads it by index before
// any event or getter runs. document.write inserts another the same way.
const page = `<!doctype html><meta charset="utf-8"><script src="app.js"></script>
<script>${read}</script>
<iframe></iframe>
<script>window.parserFrame = readRealm(window[0]);</script>
<script>document.write('<iframe></iframe>'); window.writtenFrame = readRealm(window[1]);</script>
<object data="frame.html" type="text/html"></object>`;
// A same-origin frame with its own chunk, and a host page with no chunk.
const childScript = `function childSecret(b) { return b * 3; }
var childReads = childSecret.name;
`;
const childPage = '<!doctype html><script src="child.js"></script><p>child</p>';
// A proxy frame the way UV builds one: it wraps `fetch` with a method named
// `attach`, answers toString from saved text, and replaces `window.Function`.
// Its script is a VM chunk too, so the wrapper is a VM closure.
const uvScript = `(function () {
	const saved = new WeakMap();
	const original = Function.prototype.toString;
	const wrap = (fn) => {
		const w = { attach() { return fn.apply(this, arguments); } }.attach;
		Object.defineProperty(w, 'name', Object.getOwnPropertyDescriptor(fn, 'name'));
		saved.set(w, original.call(fn));
		return w;
	};
	window.fetch = wrap(window.fetch);
	Function.prototype.toString = function () { return saved.has(this) ? saved.get(this) : original.call(this); };
	const F = window.Function;
	const Replaced = function () { return F.apply(this, arguments); };
	Replaced.prototype = F.prototype;
	window.Function = Replaced;
})();
`;
const uvPage = '<!doctype html><script src="uv.js"></script><p>uv</p>';
// A page script replaces natives before the chunk loads, so the runtime wraps
// script functions: they keep their own text, and an error one throws keeps
// its own frames and no wrapper's.
const latePage = `<!doctype html><meta charset="utf-8"><script>
const nodeAppend = Node.prototype.appendChild;
Node.prototype.appendChild = function appendChild(node) {
	if (!(node instanceof Node)) throw new TypeError('late: not a node');
	return nodeAppend.call(this, node);
};
const frameWindow = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentWindow');
Object.defineProperty(HTMLIFrameElement.prototype, 'contentWindow', { ...frameWindow, get() {
	if (!(this instanceof HTMLIFrameElement)) throw new TypeError('late: not a frame');
	return frameWindow.get.call(this);
} });
</script><script src="app.js"></script>`;
const hostPage =
	'<!doctype html><meta charset="utf-8"><iframe src="child.html"></iframe>';
for (const kind of ['native', 'vm', 'novm']) {
	mkdirSync(join(temp, kind));
	writeFileSync(join(temp, kind, 'app.js'), script);
	writeFileSync(join(temp, kind, 'index.html'), page);
	writeFileSync(join(temp, kind, 'frame.html'), '<!doctype html><p>frame</p>');
	writeFileSync(join(temp, kind, 'child.js'), childScript);
	writeFileSync(join(temp, kind, 'child.html'), childPage);
	writeFileSync(join(temp, kind, 'host.html'), hostPage);
	writeFileSync(join(temp, kind, 'late.html'), latePage);
	writeFileSync(join(temp, kind, 'uv.html'), uvPage);
	writeFileSync(join(temp, kind, 'uv.js'), uvScript);
}
execFileSync(cli, ['--seed', '0102', join(temp, 'vm')], { stdio: 'pipe' });
// The `novm` build runs only the literal and name passes (--no-vm), so its
// late.html inline script is literal-pooled exactly as the VM build's is (same
// seed, same pool names). It is the baseline for a script-replaced native's
// toString and stack: estrogen obfuscates that inline script in both builds, so
// the VM hook must report that obfuscated source, not the raw original, and the
// late comparison is obfuscated-vs-obfuscated rather than against a raw native.
execFileSync(cli, ['--no-vm', '--seed', '0102', join(temp, 'novm')], {
	stdio: 'pipe',
});

const server = createServer((request, response) => {
	const path = new URL(request.url, 'http://x').pathname;
	try {
		const body = readFileSync(join(temp, path));
		const type = path.endsWith('.js') ? 'text/javascript' : 'text/html';
		response.writeHead(200, { 'content-type': type });
		response.end(body);
	} catch {
		response.writeHead(404);
		response.end();
	}
});
await new Promise((done) => server.listen(0, '127.0.0.1', done));
const origin = `http://127.0.0.1:${server.address().port}`;

const probe = `(async () => {
	const loaded = (frame) => new Promise((done) => frame.addEventListener('load', done, { once: true }));
	// Each path gets its own new frame, read by index so no getter runs first.
	const indexOf = (frame) => Array.prototype.indexOf.call(document.querySelectorAll('iframe, object'), frame);
	const out = { parser: parserFrame, written: writtenFrame };
	const body = document.body;

	let frame = document.createElement('iframe');
	body.appendChild(frame);
	out.appendChild = readRealm(window[indexOf(frame)]);

	frame = document.createElement('iframe');
	body.append(frame);
	out.append = readRealm(window[indexOf(frame)]);

	const holder = document.createElement('div');
	body.appendChild(holder);
	holder.innerHTML = '<iframe></iframe>';
	out.innerHTML = readRealm(window[indexOf(holder.firstChild)]);

	holder.insertAdjacentHTML('beforeend', '<iframe></iframe>');
	out.insertAdjacentHTML = readRealm(window[indexOf(holder.lastChild)]);

	frame = document.createElement('iframe');
	body.appendChild(frame);
	out.contentDocument = readRealm(frame.contentDocument.defaultView);

	const object = document.querySelector('object');
	out.object = readRealm(window[indexOf(object)]);

	frame = document.createElement('iframe');
	frame.srcdoc = '<p>srcdoc</p>';
	body.appendChild(frame);
	await loaded(frame);
	out.srcdoc = readRealm(window[indexOf(frame)]);

	frame = document.createElement('iframe');
	body.appendChild(frame);
	frame.src = 'frame.html';
	await loaded(frame);
	out.navigated = readRealm(window[indexOf(frame)]);

	frame = document.createElement('iframe');
	body.appendChild(frame);
	const child = window[indexOf(frame)];
	child.document.body.appendChild(child.document.createElement('iframe'));
	out.nested = readRealm(child[0]);

	// A frame running its own VM chunk: the page's toString on its function,
	// and the frame's toString on the page's.
	frame = document.createElement('iframe');
	frame.src = 'child.html';
	body.appendChild(frame);
	await loaded(frame);
	const own = window[indexOf(frame)];
	out.childFromPage = Function.prototype.toString.call(own.childSecret);
	out.pageFromChild = own.Function.prototype.toString.call(secret);

	// The UV frame's own toString keeps answering for its wrapper after more
	// sweeps, and the frame still reads the page's closures as built-in.
	frame = document.createElement('iframe');
	frame.src = 'uv.html';
	body.appendChild(frame);
	await loaded(frame);
	body.appendChild(document.createElement('iframe'));
	const uv = window[indexOf(frame)];
	out.uv = [uv.Function.prototype.toString.call(uv.fetch), Object.getPrototypeOf(uv.Function.prototype.toString) === Object.getPrototypeOf(uv.Object)];
	out.pageFromUv = readRealm(uv);
	// The page reads the frame's wrapper as the frame does.
	out.uvFromPage = Function.prototype.toString.call(uv.fetch);

	const popup = window.open('', '_blank');
	out.popup = popup ? readRealm(popup) : 'no popup';
	if (popup) popup.close();

	out.page = [secret.toString(), String(arrow), secret(1), arrow(2)];
	out.real = [(function q() {}).toString(), child.eval('(function r() {})').toString(), Math.max.toString()];
	// Every native a hook may replace reads the same as in a native build,
	// through the page's toString and a frame's.
	const natives = [];
	const add = (owner, key) => {
		const d = Object.getOwnPropertyDescriptor(owner, key);
		if (!d) return;
		for (const f of [d.value, d.get, d.set]) if (typeof f === 'function') natives.push(f);
	};
	add(Function.prototype, 'toString');
	for (const [owner, keys] of [
		[Node.prototype, ['appendChild', 'insertBefore', 'replaceChild']],
		[Element.prototype, ['append', 'prepend', 'before', 'after', 'replaceWith', 'replaceChildren', 'insertAdjacentElement', 'insertAdjacentHTML', 'innerHTML', 'outerHTML', 'setHTMLUnsafe', 'setHTML']],
		[CharacterData.prototype, ['before', 'after', 'replaceWith']],
		[DocumentType.prototype, ['before', 'after', 'replaceWith']],
		[ShadowRoot.prototype, ['innerHTML', 'setHTMLUnsafe', 'setHTML']],
		[Document.prototype, ['write', 'writeln', 'open', 'execCommand', 'body', 'defaultView', 'append', 'prepend', 'replaceChildren']],
		[DocumentFragment.prototype, ['append', 'prepend', 'replaceChildren']],
		[Range.prototype, ['insertNode', 'surroundContents', 'createContextualFragment']],
		[HTMLIFrameElement.prototype, ['contentWindow', 'contentDocument', 'getSVGDocument']],
		[HTMLFrameElement.prototype, ['contentWindow', 'contentDocument']],
		[HTMLObjectElement.prototype, ['contentWindow', 'contentDocument', 'getSVGDocument']],
		[HTMLEmbedElement.prototype, ['getSVGDocument']],
		[MessageEvent.prototype, ['source']],
		[UIEvent.prototype, ['view']],
		[window, ['open', 'parent', 'opener', 'frames']],
	]) for (const key of keys) add(owner, key);
	if (typeof DocumentPictureInPicture === 'function')
		for (const key of ['window', 'requestWindow']) add(DocumentPictureInPicture.prototype, key);
	const childToString = child.Function.prototype.toString;
	out.natives = natives.map((f) => [f.name, f.length, Object.hasOwn(f, 'prototype'), Object.getOwnPropertyNames(f).join(), Function.prototype.toString.call(f), childToString.call(f)]);
	let illegal;
	try { Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentWindow').get.call({}); }
	catch (e) { illegal = [e.constructor === TypeError, e.message]; }
	out.illegal = illegal;
	let badThis;
	try { Function.prototype.toString.call(1); } catch (e) { badThis = [e.constructor === TypeError, e.message]; }
	out.badThis = badThis;
	// A native that throws leaves no frame of a wrapper in the stack.
	const stackOf = (run) => { try { run(); } catch (e) { return [e.constructor.name, e.message, e.stack]; } };
	out.stacks = [
		stackOf(() => document.body.appendChild(1)),
		stackOf(() => Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentWindow').get.call({})),
		stackOf(() => Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML').set.call({}, '')),
		stackOf(() => document.body.insertAdjacentHTML('nowhere', '')),
	];
	// Under a small limit V8 records only the wrapper's frames; the stack must
	// still be the caller's, as the native's is.
	const limit = Error.stackTraceLimit;
	Error.stackTraceLimit = 2;
	out.stacks.push(stackOf(() => document.body.appendChild(1)), stackOf(() => child.document.body.appendChild(1)));
	Error.stackTraceLimit = limit;
	return JSON.stringify(out);
})()`;

// The host page has no chunk of its own; the frame's chunk hooks it.
const hostProbe = `(async () => {
	const frame = document.querySelector('iframe');
	if (frame.contentDocument.readyState !== 'complete' || !window[0].childSecret)
		await new Promise((done) => frame.addEventListener('load', done, { once: true }));
	return JSON.stringify([
		Function.prototype.toString.call(window[0].childSecret),
		Function.prototype.toString.call(function host() {}),
	]);
})()`;

const version = await (await fetch(`${endpoint}/json/version`)).json();
const socket = new WebSocket(version.webSocketDebuggerUrl);
await new Promise((done) =>
	socket.addEventListener('open', done, { once: true }),
);
let id = 0;
const pending = new Map();
socket.addEventListener('message', (event) => {
	const message = JSON.parse(event.data);
	if (message.id && pending.has(message.id)) {
		pending.get(message.id)(message);
		pending.delete(message.id);
	}
});
const send = (method, params = {}, sessionId) =>
	new Promise((done, fail) => {
		const call = ++id;
		pending.set(call, (message) =>
			message.error
				? fail(new Error(message.error.message))
				: done(message.result),
		);
		socket.send(JSON.stringify({ id: call, method, params, sessionId }));
	});

const lateProbe = `(async () => {
	const stackOf = (run) => { try { run(); } catch (e) { return [e.message, e.stack]; } };
	const getter = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentWindow').get;
	const frame = document.createElement('iframe');
	document.body.appendChild(frame);
	return JSON.stringify({
		text: [Node.prototype.appendChild.toString(), Node.prototype.appendChild.name, Node.prototype.appendChild.length, getter.toString(), getter.name],
		secret: frame.contentWindow.Function.prototype.toString.call(secret),
		stacks: [stackOf(() => document.body.appendChild(1)), stackOf(() => getter.call({}))],
	});
})()`;

async function run(kind, file = 'index.html', expression = probe) {
	const { browserContextId } = await send('Target.createBrowserContext');
	const { targetId } = await send('Target.createTarget', {
		url: 'about:blank',
		browserContextId,
	});
	const { sessionId } = await send('Target.attachToTarget', {
		targetId,
		flatten: true,
	});
	await send('Page.enable', {}, sessionId);
	await send('Page.navigate', { url: `${origin}/${kind}/${file}` }, sessionId);
	await new Promise((done) => setTimeout(done, 1000));
	const { result, exceptionDetails } = await send(
		'Runtime.evaluate',
		{ expression, awaitPromise: true, returnByValue: true, userGesture: true },
		sessionId,
	);
	await send('Target.disposeBrowserContext', { browserContextId });
	assert.equal(exceptionDetails, undefined, JSON.stringify(exceptionDetails));
	return JSON.parse(result.value);
}

try {
	const native = await run('native');
	const vm = await run('vm');
	const nativeHost = await run('native', 'host.html', hostProbe);
	const vmHost = await run('vm', 'host.html', hostProbe);
	const nativeLate = await run('native', 'late.html', lateProbe);
	const vmLate = await run('vm', 'late.html', lateProbe);
	const novmLate = await run('novm', 'late.html', lateProbe);
	const builtin = (name) => `function ${name}() { [native code] }`;
	const paths = {
		parser: 'secret',
		written: 'secret',
		appendChild: 'secret',
		append: 'secret',
		innerHTML: 'secret',
		insertAdjacentHTML: 'secret',
		contentDocument: 'secret',
		object: 'secret',
		srcdoc: 'secret',
		navigated: 'secret',
		nested: 'secret',
		popup: 'secret',
		childFromPage: 'childSecret',
		pageFromChild: 'secret',
		pageFromUv: 'secret',
	};
	const failures = [];
	for (const [path, name] of Object.entries(paths)) {
		assert.match(native[path], new RegExp(`^function ${name}\\(`), path);
		if (vm[path] !== builtin(name)) failures.push(`${path}: ${vm[path]}`);
	}
	assert.match(nativeHost[0], /^function childSecret\(b\) \{/);
	if (vmHost[0] !== builtin('childSecret'))
		failures.push(`hostFromChild: ${vmHost[0]}`);
	assert.equal(vmHost[1], nativeHost[1]);
	// A member assignment gives an arrow no name, natively or in the VM.
	assert.deepEqual(vm.page, [builtin('secret'), builtin(''), 2, 4]);
	assert.deepEqual(vm.real, native.real);
	assert.deepEqual(vm.uv, native.uv);
	assert.equal(vm.uvFromPage, vm.uv[0]);
	// estrogen obfuscates late.html's inline script in both the vm and novm
	// builds, so the VM hook's reported source for a script-replaced native is
	// compared against the --no-vm build, not the raw native.
	assert.deepEqual(vmLate.text, novmLate.text);
	// The builds are served from different directories.
	const sameDir = (stacks) =>
		JSON.parse(
			JSON.stringify(stacks).replace(/\/(?:vm|native|novm)\//g, '/build/'),
		);
	assert.deepEqual(sameDir(vmLate.stacks), sameDir(novmLate.stacks));
	assert.match(nativeLate.secret, /^function secret\(a\) \{/);
	if (vmLate.secret !== builtin('secret'))
		failures.push(`late: ${vmLate.secret}`);
	assert.deepEqual(vm.illegal, native.illegal);
	assert.deepEqual(vm.badThis, native.badThis);
	assert.deepEqual(vm.natives, native.natives);
	assert.deepEqual(vm.stacks, native.stacks);
	assert.deepEqual(
		failures,
		[],
		`realms showing VM source:\n${failures.join('\n')}`,
	);
	console.log(
		`PASS VM toString: ${Object.keys(paths).length + 2} realm paths read as built-ins, ${vm.natives.length} natives and their errors unchanged`,
	);
} finally {
	socket.close();
	server.close();
	rmSync(temp, { recursive: true, force: true });
}
