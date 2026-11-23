// Browser-level framework adapter compatibility. Reuses an existing Chrome
// debug endpoint and creates only an isolated temporary tab.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { compile } from 'svelte/compiler';
import {
	createEncryptionSession,
	encryptText,
} from '../dist/esm/cloak/server.js';

const endpoint = process.env.ESTROGEN_CDP;
if (!endpoint || typeof WebSocket !== 'function') {
	console.log(
		'SKIP framework browser smoke (set ESTROGEN_CDP and use Node with WebSocket)',
	);
	process.exit(0);
}

const pkg = fileURLToPath(new URL('../', import.meta.url));
const session = createEncryptionSession();
const ciphertext = encryptText('Framework secret', session);
const nextCiphertext = encryptText('Updated secret', session);
const hrefCiphertext = encryptText('/private/framework', session);
const content = `
import {h as preactH, render as preactRender} from 'preact';
import {createApp, h as vueH} from 'vue';
import {render as solidRender} from 'solid-js/web';
import {mount as svelteMount} from 'svelte';
import {createElement as reactH, useState} from 'react';
import {createRoot as reactCreateRoot} from 'react-dom/client';
import {HolyText as PreactText, HolyLink as PreactLink} from './src/cloak/preact.ts';
import {HolyText as VueText, HolyLink as VueLink} from './src/cloak/vue.ts';
import {HolyText as SolidText, HolyLink as SolidLink} from './src/cloak/solid.ts';
import {HolyText as ReactText, HolyProse, HolyInput, HolyRich, HolyDynamic, HolyLink as ReactLink} from './src/cloak/react.ts';
import SvelteText from './src/cloak/svelte/HolyText.svelte';
const props = {text:'Framework secret',ciphertext:${JSON.stringify(ciphertext)}};
const linkProps = {href:'/private/framework',hrefCipher:${JSON.stringify(hrefCiphertext)}};
preactRender(preactH(PreactText,props),document.getElementById('preact'));
preactRender(preactH(PreactLink,linkProps,'Visit'),document.getElementById('preact-link'));
createApp({render(){return vueH(VueText,props)}}).mount('#vue');
createApp({render(){return vueH(VueLink,linkProps,()=> 'Visit')}}).mount('#vue-link');
solidRender(() => SolidText(props),document.getElementById('solid'));
solidRender(() => SolidLink({...linkProps,children:'Visit'}),document.getElementById('solid-link'));
svelteMount(SvelteText,{target:document.getElementById('svelte'),props});
function ReactApp() {
	const [next,setNext] = useState(false);
	window.__updateReactCloak = () => setNext(true);
	window.__routes = window.__routes || [];
	return reactH('main',null,
		reactH(ReactText,{id:'react-title',as:'h2',text:next?'Updated secret':'Framework secret',encrypted:next?${JSON.stringify(nextCiphertext)}:${JSON.stringify(ciphertext)}}),
		reactH(ReactText,{id:'react-plain',as:'span',text:'Unregistered copy'}),
		reactH(ReactText,{id:'react-ellipsis',as:'span',text:'Framework secret',encrypted:${JSON.stringify(ciphertext)},ellipsis:true,className:'ellipsis-user'}),
		reactH(HolyRich,{id:'react-rich',className:'rich-user'},'Framework secret',reactH(HolyDynamic,{className:'dynamic-user'},'dynamic text')),
		reactH(HolyProse,{id:'react-prose',as:'p',text:'Framework secret',encrypted:${JSON.stringify(ciphertext)}}),
		reactH(HolyInput,{id:'react-input',placeholder:'Secret search','aria-label':'Hidden input'}),
			reactH(ReactLink,{id:'react-link',href:'/private/framework',encryptedHref:${JSON.stringify(hrefCiphertext)},text:'Framework secret',encryptedText:${JSON.stringify(ciphertext)},onNavigate:path=>window.__routes.push(path)}),
			reactH(ReactLink,{as:'a',id:'react-native-link',className:'native-user',href:'/private/framework',encryptedHref:${JSON.stringify(hrefCiphertext)},text:'Framework secret',encryptedText:${JSON.stringify(ciphertext)},onNavigate:path=>window.__routes.push('native:'+path)}),
			reactH(ReactLink,{as:'a',id:'react-cancelled-link',href:'/private/framework',encryptedHref:${JSON.stringify(hrefCiphertext)},onClick:event=>event.preventDefault(),onNavigate:path=>window.__routes.push('cancelled:'+path)},'Cancelled')
	);
}
reactCreateRoot(document.getElementById('react')).render(reactH(ReactApp));
window.__frameworksMounted = true;
`;
const bundled = await build({
	stdin: {
		contents: content,
		resolveDir: pkg,
		loader: 'ts',
		sourcefile: 'framework-test.ts',
	},
	plugins: [
		{
			name: 'svelte-component',
			setup(builder) {
				builder.onLoad({ filter: /\.svelte$/ }, async ({ path }) => {
					const component = compile(readFileSync(path, 'utf8'), {
						filename: path,
						generate: 'client',
						css: 'injected',
					});
					return {
						contents: component.js.code,
						loader: 'js',
						resolveDir: dirname(path),
					};
				});
			},
		},
	],
	bundle: true,
	write: false,
	minify: true,
	format: 'iife',
	platform: 'browser',
	target: 'es2022',
	logLevel: 'silent',
});

let target;
let socket;
try {
	const created = await fetch(`${endpoint}/json/new?about:blank`, {
		method: 'PUT',
	});
	assert.equal(created.status, 200);
	target = await created.json();
	socket = new WebSocket(target.webSocketDebuggerUrl);
	await new Promise((success, failure) => {
		socket.addEventListener('open', success, { once: true });
		socket.addEventListener('error', failure, { once: true });
	});
	let id = 0;
	const pending = new Map();
	socket.addEventListener('message', ({ data }) => {
		const response = JSON.parse(data);
		const callback = pending.get(response.id);
		if (!callback) return;
		pending.delete(response.id);
		if (response.error)
			callback.reject(new Error(JSON.stringify(response.error)));
		else callback.resolve(response.result);
	});
	const send = (method, params = {}) =>
		new Promise((success, failure) => {
			const requestId = ++id;
			pending.set(requestId, { resolve: success, reject: failure });
			socket.send(JSON.stringify({ id: requestId, method, params }));
		});
	const evaluate = async (expression) => {
		const response = await send('Runtime.evaluate', {
			expression,
			returnByValue: true,
			awaitPromise: true,
		});
		if (response.exceptionDetails)
			throw new Error(
				response.exceptionDetails.text + JSON.stringify(response.result),
			);
		return response.result.value;
	};
	await send('Page.enable');
	await send('Runtime.enable');
	await send('Page.navigate', {
		url: 'data:text/html,<html><body></body></html>',
	});
	await delay(125);
	await evaluate(`
		window.__roots = new WeakMap();
		Object.defineProperty(navigator, 'webdriver', {value:false,configurable:true});
		const attach = Element.prototype.attachShadow;
		Element.prototype.attachShadow = function(options){
			const root = attach.call(this,options);
			window.__roots.set(this,root);
			return root;
		};
		document.body.innerHTML =
			'<div id="eckey" hidden>${session.combinedKeyBase64}</div>' +
				['preact','vue','solid','svelte','preact-link','vue-link','solid-link','react'].map(x => '<div id="'+x+'"></div>').join('');
	`);
	await evaluate(bundled.outputFiles[0].text);
	let result;
	for (let attempt = 0; attempt < 30; attempt++) {
		result = await evaluate(`(() => {
			if (!window.__frameworksMounted) return null;
			return ['preact','vue','solid','svelte'].map(name => {
				const tag = document.querySelector('#'+name+' holy-text');
				return {
					name,
					shadowText: tag ? __roots.get(tag)?.textContent : null,
					closed: tag ? tag.shadowRoot === null : false,
					domText: tag?.textContent,
				};
			});
		})()`);
		if (result?.every((item) => item.shadowText === 'Framework secret')) break;
		await delay(100);
	}
	assert.deepEqual(
		result,
		['preact', 'vue', 'solid', 'svelte'].map((name) => ({
			name,
			shadowText: 'Framework secret',
			closed: true,
			domText: '--------- ------',
		})),
	);
	const links = await evaluate(`(() => {
		return ['preact','vue','solid'].map(name => {
			const tag = document.querySelector('#'+name+'-link holy-link');
			const anchor = __roots.get(tag)?.querySelector('a');
			const before = anchor?.getAttribute('href');
			anchor?.dispatchEvent(new PointerEvent('pointerenter'));
			return {
				name, ciphertextAttribute: !!tag?.getAttribute('href-cipher'),
				plaintextAttribute: tag?.hasAttribute('href'),
				before, after: anchor?.getAttribute('href'),
			};
		});
	})()`);
	assert.deepEqual(
		links,
		['preact', 'vue', 'solid'].map((name) => ({
			name,
			ciphertextAttribute: true,
			plaintextAttribute: false,
			before: '#',
			after: '/private/framework',
		})),
	);
	let react;
	for (let attempt = 0; attempt < 50; attempt++) {
		react = await evaluate(`(() => {
				const title = document.querySelector('#react-title');
				if (!title) return null;
				const link = document.querySelector('#react-link');
				const anchor = __roots.get(link)?.querySelector('a');
				anchor?.dispatchEvent(new PointerEvent('pointerenter'));
				return {
					title: __roots.get(title)?.textContent,
					closed: title.shadowRoot === null,
					light: title.textContent,
					prose: document.querySelector('#react-prose')?.textContent,
					placeholder: document.querySelector('#react-input')?.getAttribute('placeholder'),
					aria: document.querySelector('#react-input')?.getAttribute('aria-label'),
					href: anchor?.getAttribute('href'),
					label: __roots.get(link?.querySelector('holy-text'))?.textContent,
					plainClass: document.querySelector('#react-plain')?.className,
					plainLight: document.querySelector('#react-plain')?.textContent,
					plainShadow: __roots.get(document.querySelector('#react-plain'))?.textContent,
					ellipsisClass: document.querySelector('#react-ellipsis')?.className,
					ellipsisOverflow: getComputedStyle(document.querySelector('#react-ellipsis')).overflow,
					ellipsisText: __roots.get(document.querySelector('#react-ellipsis'))?.querySelector('.holy-ellipsis')?.textContent,
					richClass: document.querySelector('#react-rich')?.className,
					richHost: document.querySelector('#react-rich .obfuscated-text')?.tagName,
					richShadow: __roots.get(document.querySelector('#react-rich .obfuscated-text'))?.textContent,
					dynamicClass: document.querySelector('#react-rich .holy-dynamic')?.className,
				};
			})()`);
		if (
			react?.title === 'Framework secret' &&
			react?.label === 'Framework secret'
		)
			break;
		await delay(100);
	}
	assert.deepEqual(react, {
		title: 'Framework secret',
		closed: true,
		light: '--------- ------',
		prose: 'Framework secret',
		placeholder: 'Secret search',
		aria: 'Hidden input',
		href: '/private/framework',
		label: 'Framework secret',
		plainClass: 'obfuscated-text',
		plainLight: '------------ ----',
		plainShadow: 'Unregistered copy',
		ellipsisClass: 'obfuscated-text ellipsis-user',
		ellipsisOverflow: 'hidden',
		ellipsisText: 'Framework secret',
		richClass: 'holy-rich rich-user',
		richHost: 'SPAN',
		richShadow: 'Framework secret',
		dynamicClass: 'holy-dynamic dynamic-user',
	});
	const routing = await evaluate(`(() => {
			const anchor = __roots.get(document.querySelector('#react-link')).querySelector('a');
			const click = new MouseEvent('click', {button:0,bubbles:true,composed:true,cancelable:true});
			anchor.dispatchEvent(click);
			const modified = new MouseEvent('click', {button:0,ctrlKey:true,bubbles:true,composed:true,cancelable:true});
			anchor.dispatchEvent(modified);
			return {plain: click.defaultPrevented,modified: modified.defaultPrevented,routes:window.__routes};
		})()`);
	assert.deepEqual(routing, {
		plain: true,
		modified: false,
		routes: ['/private/framework'],
	});
	const native = await evaluate(`(() => {
			const anchor = document.querySelector('#react-native-link');
			const before = anchor.getAttribute('href');
			anchor.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true}));
			const afterDown = anchor.getAttribute('href');
				// React synthesizes onPointerLeave from pointerout, matching a
				// browser pointer moving away from the anchor.
				anchor.dispatchEvent(new PointerEvent('pointerout',{bubbles:true,relatedTarget:null}));
			const afterLeave = anchor.getAttribute('href');
			const click = new MouseEvent('click',{button:0,bubbles:true,cancelable:true});
			anchor.dispatchEvent(click);
			const modified = new MouseEvent('click',{button:0,ctrlKey:true,bubbles:true,cancelable:true});
			anchor.dispatchEvent(modified);
			return {
				tag:anchor.tagName, className:anchor.className,
				before,afterDown,afterLeave,
				cipher:!!anchor.getAttribute('data-eclink'),
				plainClickStopped:click.defaultPrevented,
				modifiedPreserved:!modified.defaultPrevented,
				routes:window.__routes.slice(),
			};
		})()`);
	assert.deepEqual(native, {
		tag: 'A',
		className: 'holy-link native-user',
		before: '#',
		afterDown: '/private/framework',
		afterLeave: '#',
		cipher: true,
		plainClickStopped: true,
		modifiedPreserved: true,
		routes: ['/private/framework', 'native:/private/framework'],
	});
	const nativeControls = await evaluate(`(() => {
			const link = document.querySelector('#react-native-link');
			link.dispatchEvent(new FocusEvent('focusin',{bubbles:true}));
			const focused = link.getAttribute('href');
			link.dispatchEvent(new FocusEvent('focusout',{bubbles:true}));
			const blurred = link.getAttribute('href');
			const cancelled = document.querySelector('#react-cancelled-link');
			const event = new MouseEvent('click',{button:0,bubbles:true,cancelable:true});
			cancelled.dispatchEvent(event);
			return {
				focused, blurred,
				cancelledDefault: event.defaultPrevented,
				routes: window.__routes.slice(),
			};
		})()`);
	assert.deepEqual(nativeControls, {
		focused: '/private/framework',
		blurred: '#',
		cancelledDefault: true,
		routes: ['/private/framework', 'native:/private/framework'],
	});
	await evaluate('window.__updateReactCloak()');
	let changed = false;
	for (let attempt = 0; attempt < 40; attempt++) {
		changed = await evaluate(
			`__roots.get(document.querySelector('#react-title'))?.textContent === 'Updated secret'`,
		);
		if (changed) break;
		await delay(100);
	}
	assert.equal(changed, true, 'React must update an existing closed root');
	console.log(
		'PASS framework browser: React legacy hosts/prose/attributes/hydration and Preact/Vue/Solid/Svelte components',
	);
} finally {
	if (socket) socket.close();
	if (target)
		await fetch(`${endpoint}/json/close/${target.id}`).catch(() => {});
}
