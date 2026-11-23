// Check every source-built decoy file through the real Fracital host router.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';

const base = process.env.FRACITAL_TEST_URL ?? 'http://127.0.0.1:8137';
const origin = new URL(base);
assert.equal(origin.protocol, 'http:');
assert.ok(['127.0.0.1', 'localhost', '[::1]'].includes(origin.hostname));
const root = resolve(
	process.env.FRACITAL_TEST_CLOAKS_DIR ??
		'target/consumer-integration/cloaks-fracital',
);
function files(dir) {
	return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
		const path = join(dir, entry.name);
		return entry.isDirectory() ? files(path) : entry.isFile() ? [path] : [];
	});
}
function loader(host) {
	const prefix = /health|care|well|life/i.test(host)
		? 'analytics'
		: /learn|study|academy|college/i.test(host)
			? 'insights'
			: 'metrics';
	const token = createHash('sha256')
		.update(`${host}:l`)
		.digest('hex')
		.slice(0, 8);
	return `/${prefix}/t${token}.js`;
}
const hosts = readdirSync(root)
	.filter((host) => /^[a-z0-9-]+(?:\.[a-z0-9-]+)+$/.test(host))
	.filter((host) => {
		try {
			return statSync(join(root, host, 'dist/index.html')).isFile();
		} catch {
			return false;
		}
	})
	.sort();
assert.equal(hosts.length, 15, 'missing built decoy hosts');
let pages = 0,
	assets = 0,
	bytes = 0;
for (const host of hosts) {
	const dist = join(root, host, 'dist');
	let pageCount = 0;
	for (const file of files(dist)) {
		const path = relative(dist, file).replaceAll('\\', '/');
		const html = path.endsWith('.html');
		const pathname =
			html && path.endsWith('index.html')
				? `/${path.slice(0, -'index.html'.length)}`
				: `/${path}`;
		const response = await fetch(new URL(pathname, origin), {
			headers: { 'x-forwarded-host': host },
		});
		assert.equal(
			response.status,
			200,
			`${host}${pathname} must serve HTTP 200`,
		);
		const actual = Buffer.from(await response.arrayBuffer());
		const original = readFileSync(file);
		bytes += actual.length;
		if (html) {
			const text = actual.toString('utf8');
			const title = original
				.toString('utf8')
				.match(/<title\b[^>]*>[\s\S]*?<\/title>/i)?.[0];
			assert.ok(title, `${host}${pathname} must have a title`);
			assert.ok(text.includes(title), `${host}${pathname} lost its page title`);
			assert.equal(
				text.split(loader(host)).length - 1,
				1,
				`${host}${pathname} expected exactly one loader`,
			);
			assert.ok(
				!text.includes('id="__frx_host__"'),
				`${host}${pathname} leaked app host`,
			);
			pages++;
			pageCount++;
		} else {
			assert.deepEqual(
				actual,
				original,
				`${host}${pathname} differs from built source`,
			);
			assets++;
		}
	}
	console.log(`PASS ${host}: ${pageCount} HTML pages and all assets`);
}
console.log(
	`PASS decoy routes: ${hosts.length} hosts, ${pages} pages, ${assets} byte-identical assets, ${bytes} bytes`,
);
