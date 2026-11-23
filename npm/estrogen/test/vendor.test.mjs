// obfuscate({ vendor }) stages hooked inputs, runs `estrogen build`, and a
// vendored classic script keeps its globals in the VM even where moduleGlobs
// match. Runs the debug binary from `cargo build`.
import assert from 'node:assert/strict';
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';
import { obfuscate } from '../dist/esm/index.js';

const binaryPath = fileURLToPath(
	new URL('../../../target/debug/estrogen', import.meta.url),
);
const skip = existsSync(binaryPath) ? false : 'run cargo build first';

function fixture() {
	const root = mkdtempSync(join(tmpdir(), 'estrogen-vendor-npm-'));
	const pkg = join(root, 'pkg');
	mkdirSync(join(pkg, 'lib'), { recursive: true });
	writeFileSync(
		join(pkg, 'lib', 'bundle.js'),
		"var greeting = '%{GREETING}';\nfunction hello() { return greeting; }\n",
	);
	writeFileSync(join(pkg, 'lib', 'bundle.js.map'), '{"sources":["src.js"]}');
	writeFileSync(join(pkg, 'core.wasm'), Buffer.from([0, 0x61, 0x73, 0x6d]));
	const dist = join(root, 'dist');
	mkdirSync(join(dist, '_astro'), { recursive: true });
	writeFileSync(join(dist, '_astro', 'app.js'), 'export const x = 1;\n');
	return { root, pkg, dist };
}

test(
	'hooks rename, drop and rewrite files before the VM',
	{ skip },
	async () => {
		const { root, pkg, dist } = fixture();
		const before = new Set(readdirSync(tmpdir()));
		try {
			const seen = [];
			const report = await obfuscate({
				dirs: dist,
				binaryPath,
				moduleGlobs: ['_astro/*.js'],
				vendor: [
					{
						from: pkg,
						to: '_astro',
						mode: 'obfuscate',
						rename: (path) => {
							seen.push(path);
							if (path.endsWith('.map')) return null;
							return path === 'lib/bundle.js' ? 'h4sh.js' : undefined;
						},
						transform: (contents, { path }) =>
							path.endsWith('.js')
								? contents.toString().replace('%{GREETING}', 'zq7transformed')
								: undefined,
					},
				],
			});
			assert.deepEqual(seen, [
				'core.wasm',
				'lib/bundle.js',
				'lib/bundle.js.map',
			]);
			const out = readFileSync(join(dist, '_astro', 'h4sh.js'), 'utf8');
			assert.ok(
				out.includes('JSON.parse('),
				'the vendored script is a VM chunk',
			);
			assert.ok(
				!out.includes('zq7transformed'),
				'the transformed text is not plain',
			);
			assert.ok(!out.includes('%{GREETING}'), 'the transform ran');
			const context = vm.createContext({ atob, TextDecoder });
			vm.runInContext(out, context);
			assert.equal(vm.runInContext('hello()', context), 'zq7transformed');
			assert.ok(existsSync(join(dist, '_astro', 'core.wasm')));
			assert.ok(!existsSync(join(dist, '_astro', 'lib')));
			const [manifest] = report.manifests;
			assert.equal(manifest.files['_astro/h4sh.js'], '_astro/h4sh.js');
			// The staging directory is gone after the run.
			const left = readdirSync(tmpdir()).filter(
				(name) => name.startsWith('estrogen-vendor-') && !before.has(name),
			);
			assert.deepEqual(left, []);
		} finally {
			rmSync(root, { recursive: true, force: true });
		}
	},
);

test('a glob with a hook is refused before the binary runs', async () => {
	await assert.rejects(
		obfuscate({
			dirs: 'dist',
			binaryPath: process.execPath,
			vendor: [{ from: 'pkg/**/*.js', to: 'x', rename: () => undefined }],
		}),
		/need a file or a directory, not a glob/,
	);
});

test(
	'manifest false keeps the manifest out of a public dist',
	{ skip },
	async () => {
		const { root, pkg, dist } = fixture();
		try {
			const report = await obfuscate({
				dirs: dist,
				binaryPath,
				manifest: false,
				vendor: [{ from: join(pkg, 'core.wasm'), to: 'core.wasm' }],
			});
			assert.equal(report.manifests, undefined);
			assert.ok(report.args.includes('--no-manifest'));
			assert.ok(existsSync(join(dist, 'core.wasm')));
			assert.ok(!existsSync(join(dist, 'estrogen-vendor-manifest.json')));
		} finally {
			rmSync(root, { recursive: true, force: true });
		}
	},
);

test('a hooked single file keeps `to` as its name', { skip }, async () => {
	const { root, pkg, dist } = fixture();
	try {
		await obfuscate({
			dirs: dist,
			binaryPath,
			manifest: false,
			vendor: [
				{
					from: join(pkg, 'lib', 'bundle.js'),
					to: 'private/worker.js',
					mode: 'obfuscate',
					transform: (contents) =>
						contents.toString().replace('%{GREETING}', 'zq7single'),
				},
			],
		});
		const out = readFileSync(join(dist, 'private', 'worker.js'), 'utf8');
		const context = vm.createContext({ atob, TextDecoder });
		vm.runInContext(out, context);
		assert.equal(vm.runInContext('hello()', context), 'zq7single');
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});
