// Compare two copies of the VM runtime on the same bytecode. Each workload is
// built once; its chunk's runtime is swapped for runtime A and for runtime B,
// as bench/profile.mjs does, and the two run in alternating fresh processes so
// machine noise lands on both. Prints the median steady-state time of each
// and B's change against A.
//
// usage: node bench/compare.mjs <runtime-a.js> <runtime-b.js>
//          [--bin=path] [--filter=name,name] [--processes=7] [--iterations=5]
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
const positional = process.argv.slice(2).filter((arg) => !arg.startsWith('--'));
const args = Object.fromEntries(
	process.argv
		.slice(2)
		.filter((arg) => arg.startsWith('--'))
		.map((arg) => {
			const [key, ...value] = arg.slice(2).split('=');
			return [key, value.join('=')];
		}),
);
assert.equal(
	positional.length,
	2,
	'usage: node bench/compare.mjs <runtime-a.js> <runtime-b.js>',
);
const bin = resolve(args.bin || join(here, '../target/release/estrogen'));
const processes = Number(args.processes || 7);
const iterations = String(args.iterations || 5);
const filter = args.filter ? args.filter.split(',') : null;
const workloads = readdirSync(join(here, 'workloads'))
	.map((name) => name.replace(/\.mjs$/, ''))
	.filter((name) => !filter || filter.includes(name))
	.sort();

const runtimeBody = (path) => {
	const source = readFileSync(resolve(path), 'utf8');
	return source
		.slice(source.indexOf('(function () {'))
		.trim()
		.replace(/;$/, '');
};
const runtimes = positional.map(runtimeBody);
const median = (values) => {
	const sorted = [...values].sort((a, b) => a - b);
	const mid = sorted.length >> 1;
	return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};

const dir = mkdtempSync(join(tmpdir(), 'estrogen-compare-'));
for (const name of workloads) {
	const file = join(dir, `${name}.mjs`);
	copyFileSync(join(here, 'workloads', `${name}.mjs`), file);
	execFileSync(bin, ['--seed', '62656e6368', '--quiet', file]);
	const chunk = readFileSync(file, 'utf8');
	const head = chunk.match(/^\/\*[^*]*\*\/const (\$[\w$]+)=/);
	assert.ok(head, `${name}: not a VM chunk`);
	const end = chunk.search(/\}\)\(\);(?:var|const) \$/);
	assert.ok(end > 0, `${name}: runtime end not found`);
	const files = runtimes.map((runtime, i) => {
		const out = join(dir, `${name}.${i}.mjs`);
		writeFileSync(out, `${head[0]}\n${runtime}${chunk.slice(end + 4)}`);
		return out;
	});
	const times = [[], []];
	for (let p = 0; p < processes; p++) {
		for (const i of p % 2 ? [1, 0] : [0, 1]) {
			const out = execFileSync(
				process.execPath,
				[join(here, 'child.mjs'), files[i], iterations, '2'],
				{
					encoding: 'utf8',
				},
			);
			times[i].push(median(JSON.parse(out.trim().split('\n').pop()).samples));
		}
	}
	const [a, b] = times.map(median);
	console.log(
		`${name.padEnd(12)} A ${a.toFixed(2).padStart(9)} ms  B ${b.toFixed(2).padStart(9)} ms  ${(((b - a) / a) * 100).toFixed(1).padStart(6)}%`,
	);
}
rmSync(dir, { recursive: true, force: true });
