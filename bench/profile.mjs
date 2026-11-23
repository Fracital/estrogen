// Profile one workload in the VM with readable names. The shipped runtime is
// pruned and mangled, so this builds the workload, swaps the chunk's runtime
// for crates/estrogen-core/src/vm/runtime.js as written, runs it under
// --cpu-prof, and prints the functions with the most self time, by runtime.js
// line.
//
// usage: node bench/profile.mjs <workload> [--bin=path] [--iterations=5]
//          [--top=25] [--runtime=path] [--keep]
// --runtime runs another copy of runtime.js, such as an instrumented one.
// --keep leaves the readable chunk on disk and prints its path.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
	copyFileSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const [name, ...rest] = process.argv.slice(2);
assert.ok(name, 'usage: node bench/profile.mjs <workload> [--bin=path]');
const args = Object.fromEntries(
	rest.map((arg) => {
		const [key, ...value] = arg.replace(/^--/, '').split('=');
		return [key, value.join('=')];
	}),
);
const bin = resolve(args.bin || join(here, '../target/release/estrogen'));
const iterations = args.iterations || '5';
const top = Number(args.top || 25);

const dir = mkdtempSync(join(tmpdir(), 'estrogen-profile-'));
const file = join(dir, `${name}.mjs`);
copyFileSync(join(here, 'workloads', `${name}.mjs`), file);
execFileSync(bin, ['--seed', '62656e6368', '--quiet', dir]);

// The chunk binds the runtime first: `const $X=(function(){...})();` followed
// by the string pool, another top-level `var` or `const` that starts with `$`.
const chunk = readFileSync(file, 'utf8');
const head = chunk.match(/^\/\*[^*]*\*\/const (\$[\w$]+)=/);
assert.ok(head, 'not a VM chunk');
const end = chunk.search(/\}\)\(\);(?:var|const) \$/);
assert.ok(end > 0, 'runtime end not found');
const source = readFileSync(
	resolve(
		args.runtime || join(here, '../crates/estrogen-core/src/vm/runtime.js'),
	),
	'utf8',
);
const runtime = source
	.slice(source.indexOf('(function () {'))
	.trim()
	.replace(/;$/, '');
const runtimeLine = source
	.slice(0, source.indexOf('(function () {'))
	.split('\n').length;
writeFileSync(file, `${head[0]}\n${runtime}${chunk.slice(end + 4)}`);

execFileSync(
	process.execPath,
	[
		'--cpu-prof',
		'--cpu-prof-dir',
		dir,
		join(here, 'child.mjs'),
		file,
		iterations,
		'1',
	],
	{ stdio: ['ignore', 'ignore', 'inherit'] },
);
const profile = JSON.parse(
	readFileSync(
		join(
			dir,
			readdirSync(dir).find((f) => f.endsWith('.cpuprofile')),
		),
		'utf8',
	),
);

// Self time per node: samples hit the node itself, timeDeltas weight them.
const self = new Map();
const byId = new Map(profile.nodes.map((node) => [node.id, node]));
for (let i = 0; i < profile.samples.length; i++) {
	const node = byId.get(profile.samples[i]);
	const frame = node.callFrame;
	const inRuntime = frame.url.endsWith(`${name}.mjs`);
	// Line 0 of the rewritten chunk is the binding; runtime.js lines follow.
	const where = inRuntime
		? `runtime.js:${frame.lineNumber - 1 + runtimeLine}`
		: frame.url
			? `${frame.url.split('/').pop()}:${frame.lineNumber + 1}`
			: '(native)';
	const key = `${frame.functionName || '(anonymous)'} ${where}`;
	self.set(key, (self.get(key) ?? 0) + (profile.timeDeltas[i] ?? 0));
}
const total = [...self.values()].reduce((a, b) => a + b, 0);
const rows = [...self.entries()].sort((a, b) => b[1] - a[1]).slice(0, top);
for (const [key, micros] of rows)
	console.log(
		`${((micros / total) * 100).toFixed(1).padStart(5)}%  ${(micros / 1000).toFixed(1).padStart(8)} ms  ${key}`,
	);
if ('keep' in args) console.log(`chunk: ${file}`);
else rmSync(dir, { recursive: true, force: true });
