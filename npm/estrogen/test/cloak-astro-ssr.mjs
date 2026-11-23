// Verify Astro's request-local cipher contract from the built HTML itself.
// This runs in Node without Chrome so the SSR leak check also runs in CI.
import assert from 'node:assert/strict';
import { createDecipheriv } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const output = fileURLToPath(
	new URL('./fixtures/astro/dist/index.html', import.meta.url),
);
const html = readFileSync(output, 'utf8');
const mainHtml = readFileSync(
	fileURLToPath(
		new URL('./fixtures/astro/dist/main/index.html', import.meta.url),
	),
	'utf8',
);
const key = html.match(/<div id="eckey"[^>]*>([^<]+)<\/div>/)?.[1];
assert.ok(key, 'middleware must render the request encryption key');
const secret = Buffer.from(key, 'base64');
assert.equal(secret.length, 48, 'IV + AES-256 key must use 48 bytes');
const decrypt = (ciphertext) => {
	const decipher = createDecipheriv(
		'aes-256-cbc',
		secret.subarray(16),
		secret.subarray(0, 16),
	);
	return Buffer.concat([
		decipher.update(Buffer.from(ciphertext, 'base64')),
		decipher.final(),
	]).toString('utf8');
};
const attrs = (startTag) => {
	const fields = new Map();
	for (const [, name, value] of startTag.matchAll(/([\w-]+)="([^"]*)"/g)) {
		fields.set(name, value);
	}
	return fields;
};

const texts = [
	...html.matchAll(/<holy-text\b([^>]*)>([^<]*)<\/holy-text>/g),
].map(([, raw, placeholder]) => ({ attributes: attrs(raw), placeholder }));
const links = [...html.matchAll(/<holy-link\b([^>]*)>(.*?)<\/holy-link>/g)].map(
	([, raw, label]) => ({ attributes: attrs(raw), label }),
);
assert.equal(texts.length, 5, 'five cloaked text elements expected');
assert.equal(links.length, 2, 'two cloaked link elements expected');

for (const value of [
	'Private title',
	'/private/route',
	'Open page',
	'Public title',
	'Request-local secret',
	'/private/auto',
	'Auto encrypted label',
	'Span secret title',
	'/span/route',
	'Span secret label',
	'Website2 wrapper title',
	'/wrapped/link',
	'Website2 wrapper label',
	'/wrapped/slot',
	'Website2 slotted label',
]) {
	assert.equal(html.includes(value), false, `SSR plaintext leak: ${value}`);
}

const decrypted = texts.map(({ attributes }) =>
	decrypt(attributes.get('ciphertext')),
);
assert.deepEqual(decrypted, [
	'Public title',
	'Private title',
	'Open page',
	'Request-local secret',
	'Auto encrypted label',
]);
for (const { attributes, placeholder } of texts) {
	assert.ok(
		/^-+(?: -+)*$/.test(placeholder),
		'SSR text must contain dashes only',
	);
	assert.ok(attributes.has('ciphertext'), 'SSR text must have ciphertext');
}

assert.deepEqual(
	links.map(({ attributes }) => decrypt(attributes.get('href-cipher'))),
	['/private/route', '/private/auto'],
);
for (const link of links) {
	assert.equal(
		link.attributes.has('href'),
		false,
		'cloaked link must not ship href',
	);
	assert.ok(
		link.label.includes('<holy-text ciphertext='),
		'cloaked label must use HolyText',
	);
}
assert.equal(texts[3].attributes.get('id'), 'auto-text');
assert.equal(links[1].attributes.get('id'), 'auto-link');
const spanHost = html.match(/<span id="span-text"([^>]*)>([^<]*)<\/span>/);
assert.ok(spanHost, 'website2 text must keep a native span host');
assert.ok(/^-+(?: -+)*$/.test(spanHost[2]));
const spanAttrs = attrs(spanHost[1]);
assert.equal(spanAttrs.get('class'), 'legacy-inline');
assert.equal(decrypt(spanAttrs.get('data-ectext')), 'Span secret title');
const spanLink = html.match(
	/<span id="span-link"([^>]*)><span data-ectext="([^"]+)">([^<]*)<\/span><\/span>/,
);
assert.ok(spanLink, 'website2 link must keep native nested spans');
const spanLinkAttrs = attrs(spanLink[1]);
assert.equal(spanLinkAttrs.get('class'), 'legacy-route');
assert.equal(spanLinkAttrs.get('data-target'), '_blank');
assert.equal(spanLinkAttrs.has('href'), false);
assert.equal(decrypt(spanLinkAttrs.get('data-eclink')), '/span/route');
assert.equal(decrypt(spanLink[2]), 'Span secret label');
assert.ok(/^-+(?: -+)*$/.test(spanLink[3]));
const wrappedTitle = html.match(
	/<span id="wrapped-text"([^>]*)>([^<]*)<\/span>/,
);
assert.ok(wrappedTitle);
assert.equal(attrs(wrappedTitle[1]).get('class'), 'wrapped-title');
assert.equal(
	decrypt(attrs(wrappedTitle[1]).get('data-ectext')),
	'Website2 wrapper title',
);
const wrappedLink = html.match(
	/<span id="wrapped-link"([^>]*)><span data-ectext="([^"]+)">([^<]*)<\/span><\/span>/,
);
assert.ok(wrappedLink);
assert.equal(attrs(wrappedLink[1]).get('class'), 'wrapped-link');
assert.equal(
	decrypt(attrs(wrappedLink[1]).get('data-eclink')),
	'/wrapped/link',
);
assert.equal(decrypt(wrappedLink[2]), 'Website2 wrapper label');
const wrappedSlot = html.match(
	/<span id="wrapped-slot"([^>]*)><b><span data-ectext="([^"]+)">([^<]*)<\/span><\/b><\/span>/,
);
assert.ok(wrappedSlot);
assert.equal(
	decrypt(attrs(wrappedSlot[1]).get('data-eclink')),
	'/wrapped/slot',
);
assert.equal(decrypt(wrappedSlot[2]), 'Website2 slotted label');
assert.match(html, /<span id="direct-title"[^>]*>Direct website title<\/span>/);
assert.match(html, /<a id="direct-link"[^>]*href="\/public">Direct link<\/a>/);
// Without a `plain` prop, the main website follows the flag in Astro.locals.
// An explicit plain={false} still encrypts even on that main domain.
assert.match(
	mainHtml,
	/<span id="plain-auto-title">Main site visible title<\/span>/,
);
assert.match(
	mainHtml,
	/<a id="plain-auto-link" href="\/main\/link">Main site visible link<\/a>/,
);
assert.match(
	mainHtml,
	/<a id="plain-with-span-host" href="\/main\/native">Main native link<\/a>/,
);
assert.equal(mainHtml.includes('Forced encrypted title'), false);
const forced = mainHtml.match(
	/<holy-text id="forced-cloak-text" ciphertext="([^"]+)">/,
);
assert.ok(
	forced,
	'explicit cloak mode must retain encrypted text in the main site',
);
const mainKey = mainHtml.match(/<div id="eckey"[^>]*>([^<]+)<\/div>/)?.[1];
assert.ok(mainKey);
const rawKey = Buffer.from(mainKey, 'base64');
const decipher = createDecipheriv(
	'aes-256-cbc',
	rawKey.subarray(16),
	rawKey.subarray(0, 16),
);
assert.equal(
	Buffer.concat([
		decipher.update(Buffer.from(forced[1], 'base64')),
		decipher.final(),
	]).toString('utf8'),
	'Forced encrypted title',
);
console.log(
	'PASS Astro SSR: encrypted custom elements, native spans, plain-domain defaults and explicit override',
);
