import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const script = resolve(
	dirname(fileURLToPath(import.meta.url)),
	'website2-vendor-inventory.mjs',
);

test('website2 dynamic vendors are not silently included in built-asset VM counts', () => {
	const run = (args) =>
		spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' });
	const normal = run([]);
	assert.equal(normal.status, 0, normal.stderr);
	const report = JSON.parse(normal.stdout);
	assert.ok(report.summary.vendorRegistryEntries >= 100);
	assert.ok(report.summary.vendorJavascript >= 20);
	assert.ok(report.summary.ruffleJavascript >= 1);
	assert.ok(report.summary.unprotected >= 1);
	assert.equal(report.summary.generatedServiceWorkerJavascript, 1);
	assert.ok(report.summary.byEngine['/uv/'].files);
	assert.ok(report.summary.byEngine['/scram/'].files);
	assert.ok(
		report.summary.totalEnumeratedDynamicJavascript >
			report.summary.vendorJavascript,
	);
	const strict = run(['--require-full-vm']);
	assert.equal(strict.status, 1, strict.stderr);
	assert.match(
		strict.stderr,
		/strict dynamically served JavaScript VM gate failed/,
	);
});

const built = resolve('target/consumer-integration/website2-vendored/app');
test(
	'a website2 build compiles every served script to the VM',
	{
		skip: existsSync(resolve(built, 'dist/server/proxy-build.json'))
			? false
			: 'build target/consumer-integration/website2-vendored first',
	},
	() => {
		const run = spawnSync(process.execPath, [script, '--require-full-vm'], {
			encoding: 'utf8',
			env: { ...process.env, WEBSITE2_VENDOR_FIXTURE: built },
		});
		assert.equal(run.status, 0, run.stderr);
		const { summary } = JSON.parse(run.stdout);
		assert.equal(summary.built, true);
		assert.equal(summary.vendorJavascript, 27);
		assert.ok(summary.builtJavascript > 100);
		assert.equal(summary.vm, summary.totalEnumeratedDynamicJavascript);
		assert.equal(summary.missing, 0);
	},
);
