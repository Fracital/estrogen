// Measure what estrogen costs at runtime. Each workload in bench/workloads is
// built several ways (native, the literal-pool pass with --no-vm, the VM, and
// optionally javascript-obfuscator's three shipped presets), then each build
// runs in its own node process: load time, first run, and the median of timed
// runs after warmup. Each variant's build of the whole directory is timed as
// one process. Checksums must match native, and a workload the VM declines
// fails the run instead of being timed as fallback.
//
// --suite=library swaps the ten small workloads for one real library:
// Prettier's browser build from node_modules, driven by bench/library.
//
// usage: node bench/run.mjs [--bin=path] [--runs=3] [--iterations=10]
//          [--warmup=3] [--filter=name,name] [--suite=workloads|library]
//          [--variants=native,literals,vm,jso-default,jso-medium,jso-high]
//          [--out=results.json]
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
	cpSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { cpus, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import { brotliCompressSync, gzipSync } from 'node:zlib';

const here = dirname(fileURLToPath(import.meta.url));
const args = Object.fromEntries(
	process.argv.slice(2).map((arg) => {
		assert.ok(arg.startsWith('--'), `unknown argument ${arg}`);
		const [key, ...value] = arg.slice(2).split('=');
		return [key, value.length ? value.join('=') : true];
	}),
);
const bin = resolve(args.bin ?? join(here, '../target/release/estrogen'));
const runs = Number(args.runs ?? 3);
const iterations = Number(args.iterations ?? 10);
const warmup = Number(args.warmup ?? 3);
const variants = String(args.variants ?? 'native,literals,vm').split(',');
const filter = args.filter ? String(args.filter).split(',') : null;
const suite = String(args.suite ?? 'workloads');
// A fixed seed, hex for "bench", so each run times the same bytecode layout.
const seed = '62656e6368';
const require = createRequire(import.meta.url);
const packageVersion = (name) => {
	try {
		return require(`${name}/package.json`).version;
	} catch {
		return null;
	}
};

// Each item is a set of files copied into every variant's directory, and the
// module the child runs. Sizes are summed over the item's files.
let items;
if (suite === 'workloads') {
	items = readdirSync(join(here, 'workloads'))
		.filter((name) => name.endsWith('.mjs'))
		.map((name) => name.replace(/\.mjs$/, ''))
		.filter((name) => !filter || filter.includes(name))
		.sort()
		.map((name) => ({
			name,
			entry: `${name}.mjs`,
			files: { [`${name}.mjs`]: join(here, 'workloads', `${name}.mjs`) },
		}));
} else if (suite === 'library') {
	const prettier = dirname(require.resolve('prettier/package.json'));
	items = [
		{
			name: 'prettier',
			entry: 'prettier/run.mjs',
			files: {
				'prettier/run.mjs': join(here, 'library/prettier.mjs'),
				'prettier/standalone.mjs': join(prettier, 'standalone.mjs'),
				'prettier/plugins/babel.mjs': join(prettier, 'plugins/babel.mjs'),
				'prettier/plugins/estree.mjs': join(prettier, 'plugins/estree.mjs'),
			},
		},
	];
} else {
	assert.fail(`unknown suite ${suite}`);
}
assert.ok(items.length, 'no workloads selected');

const root = mkdtempSync(join(tmpdir(), 'estrogen-bench-'));
const dirs = {};
for (const variant of variants) {
	dirs[variant] = join(root, variant);
	for (const item of items)
		for (const [path, source] of Object.entries(item.files)) {
			mkdirSync(dirname(join(dirs[variant], path)), { recursive: true });
			cpSync(source, join(dirs[variant], path));
		}
}

// Build each variant's directory in one process and time it: the estrogen
// binary, or a node process running javascript-obfuscator with a preset.
const JSO_PRESETS = {
	'jso-default': 'default',
	'jso-medium': 'medium-obfuscation',
	'jso-high': 'high-obfuscation',
};
const builds = {};
for (const variant of variants) {
	if (variant === 'native') continue;
	let command;
	if (variant === 'literals' || variant === 'vm')
		command = [
			bin,
			[
				'--seed',
				seed,
				'--quiet',
				...(variant === 'literals' ? ['--no-vm'] : []),
				dirs[variant],
			],
		];
	else if (JSO_PRESETS[variant])
		command = [
			process.execPath,
			[join(here, 'jso-build.mjs'), dirs[variant], JSO_PRESETS[variant], seed],
		];
	else assert.fail(`unknown variant ${variant}`);
	const start = performance.now();
	execFileSync(command[0], command[1], { stdio: ['ignore', 'ignore', 'pipe'] });
	builds[variant] = performance.now() - start;
	process.stderr.write(`build ${variant} ${builds[variant].toFixed(0)} ms\n`);
}
if (dirs.vm) {
	for (const item of items)
		for (const path of Object.keys(item.files)) {
			const text = readFileSync(join(dirs.vm, path), 'utf8');
			assert.ok(
				text.includes('JSON.parse('),
				`${path}: the VM declined it, so there is nothing to time`,
			);
		}
}

const median = (values) => {
	const sorted = [...values].sort((a, b) => a - b);
	const mid = sorted.length >> 1;
	return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};

const sizes = (dir, item) => {
	let raw = 0;
	let gzip = 0;
	let brotli = 0;
	for (const path of Object.keys(item.files)) {
		const bytes = readFileSync(join(dir, path));
		raw += bytes.length;
		gzip += gzipSync(bytes, { level: 9 }).length;
		brotli += brotliCompressSync(bytes).length;
	}
	return { bytes: raw, gzip, brotli };
};

const results = [];
for (const { name, entry, ...item } of items) {
	const row = { name, variants: {} };
	for (const variant of variants) {
		const file = join(dirs[variant], entry);
		const processes = [];
		for (let r = 0; r < runs; r++) {
			const out = execFileSync(
				process.execPath,
				[join(here, 'child.mjs'), file, String(iterations), String(warmup)],
				{ encoding: 'utf8', maxBuffer: 1 << 24 },
			);
			processes.push(JSON.parse(out.trim().split('\n').pop()));
		}
		const checksum = processes[0].checksum;
		for (const p of processes) assert.equal(p.checksum, checksum);
		row.variants[variant] = {
			...sizes(dirs[variant], item),
			loadMs: median(processes.map((p) => p.loadMs)),
			firstMs: median(processes.map((p) => p.firstMs)),
			runMs: median(processes.map((p) => median(p.samples))),
			heapUsed: median(processes.map((p) => p.heapUsed)),
			checksum,
		};
		process.stderr.write(
			`${name} ${variant} ${row.variants[variant].runMs.toFixed(2)} ms\n`,
		);
	}
	if (row.variants.native) {
		for (const variant of variants) {
			assert.equal(
				row.variants[variant].checksum,
				row.variants.native.checksum,
				`${name} ${variant} computed a different result than native`,
			);
		}
	}
	results.push(row);
}
rmSync(root, { recursive: true, force: true });

const ratio = (variant, key) =>
	results.map((row) => row.variants[variant][key] / row.variants.native[key]);
const geomean = (values) =>
	Math.exp(values.reduce((sum, v) => sum + Math.log(v), 0) / values.length);
const summary = {};
if (variants.includes('native')) {
	for (const variant of variants.filter((v) => v !== 'native')) {
		summary[variant] = {
			runSlowdown: geomean(ratio(variant, 'runMs')),
			firstRunSlowdown: geomean(ratio(variant, 'firstMs')),
			loadSlowdown: geomean(ratio(variant, 'loadMs')),
			gzipGrowth: geomean(ratio(variant, 'gzip')),
		};
	}
}

const report = {
	suite,
	date: new Date().toISOString(),
	node: process.version,
	cpu: cpus()[0]?.model,
	bin,
	binSha256: execFileSync('sha256sum', [bin], { encoding: 'utf8' }).split(
		' ',
	)[0],
	javascriptObfuscator: packageVersion('javascript-obfuscator'),
	libraryVersion: suite === 'library' ? packageVersion('prettier') : null,
	runs,
	iterations,
	warmup,
	builds,
	results,
	summary,
};
if (args.out)
	writeFileSync(
		resolve(String(args.out)),
		`${JSON.stringify(report, null, 2)}\n`,
	);

const fmt = (n) =>
	n >= 100 ? n.toFixed(0) : n >= 10 ? n.toFixed(1) : n.toFixed(2);
const lines = [];
const others = variants.filter((v) => v !== 'native');
lines.push(
	`| Workload | Native ms | Native gzip | ${others.map((v) => `${v} x | ${v} gzip`).join(' | ')} |`,
);
lines.push(
	`| --- | --- | --- | ${others.map(() => '--- | ---').join(' | ')} |`,
);
for (const row of results) {
	const native = row.variants.native;
	const cells = others.map((v) => {
		const value = row.variants[v];
		return `${fmt(value.runMs / native.runMs)} | ${value.gzip}`;
	});
	lines.push(
		`| ${row.name} | ${fmt(native.runMs)} | ${native.gzip} | ${cells.join(' | ')} |`,
	);
}
lines.push(
	'',
	`Build ms: ${Object.entries(builds)
		.map(([v, ms]) => `${v} ${ms.toFixed(0)}`)
		.join(', ')}`,
);
for (const [variant, s] of Object.entries(summary)) {
	lines.push(
		'',
		`${variant}: geometric mean ${fmt(s.runSlowdown)}x steady state, ${fmt(s.firstRunSlowdown)}x first run, ${fmt(s.loadSlowdown)}x load, ${fmt(s.gzipGrowth)}x gzip size`,
	);
}
console.log(lines.join('\n'));
