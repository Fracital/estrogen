// obfuscate() passes the function source warning through to stderr and the
// report, and both toggles reach the binary. Runs the debug binary from
// `cargo build`.
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { obfuscate } from '../dist/esm/index.js';

const binaryPath = fileURLToPath(
	new URL('../../../target/debug/estrogen', import.meta.url),
);
const skip = existsSync(binaryPath) ? false : 'run cargo build first';

const CHUNK = `const codec = { encode: (e) => encodeURIComponent(e) };
export const script = 'self.enc=' + codec.encode.toString();
`;

function dist() {
	const dir = mkdtempSync(join(tmpdir(), 'estrogen-function-source-'));
	writeFileSync(join(dir, 'ctl.js'), CHUNK);
	return dir;
}

async function run(options) {
	const dir = dist();
	try {
		const report = await obfuscate({ ...options, dirs: dir, binaryPath });
		const { script } = await import(join(dir, 'ctl.js'));
		return { report, script };
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

test(
	'a kept function is listed and its source survives',
	{ skip },
	async () => {
		const { report, script } = await run({});
		assert.equal(script, 'self.enc=(e) => encodeURIComponent(e)');
		assert.match(
			report.warning,
			/^⚠ estrogen: 1 function keeps its source text, because the code turns it into a string\n/,
		);
		assert.match(report.warning, /encode {2}via codec\.encode\.toString\(\)/);
		assert.match(report.warning, /--no-function-source-warning\n$/);
	},
);

test(
	'functionSourceWarning: false hides only the warning',
	{ skip },
	async () => {
		const { report, script } = await run({ functionSourceWarning: false });
		assert.equal(report.warning, undefined);
		assert.equal(script, 'self.enc=(e) => encodeURIComponent(e)');
	},
);

test('functionSource: false reads native and says so', { skip }, async () => {
	const { report, script } = await run({ functionSource: false });
	assert.match(script, /\[native code\]/);
	assert.match(report.warning, /read(s)? as \[native code\]/);
});
