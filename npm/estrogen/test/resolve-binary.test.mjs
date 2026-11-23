// Binary resolution: the binaryPath option, then ESTROGEN_BINARY, then the
// per-platform package. Bug 37: obfuscate() and the plugins ignored
// ESTROGEN_BINARY, so a build that set it ran the installed binary instead.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { resolveBinaryPath } from '../dist/esm/resolve-binary.js';

const require = createRequire(import.meta.url);

function withEnv(value, fn) {
	const saved = process.env.ESTROGEN_BINARY;
	if (value === undefined) delete process.env.ESTROGEN_BINARY;
	else process.env.ESTROGEN_BINARY = value;
	try {
		return fn();
	} finally {
		if (saved === undefined) delete process.env.ESTROGEN_BINARY;
		else process.env.ESTROGEN_BINARY = saved;
	}
}

test('ESTROGEN_BINARY is used when no binaryPath is given', () => {
	withEnv('/opt/estrogen-rc', () => {
		assert.equal(resolveBinaryPath(require), '/opt/estrogen-rc');
		assert.equal(resolveBinaryPath(require, ''), '/opt/estrogen-rc');
	});
});

test('binaryPath wins over ESTROGEN_BINARY', () => {
	withEnv('/opt/estrogen-rc', () => {
		assert.equal(
			resolveBinaryPath(require, '/opt/estrogen-option'),
			'/opt/estrogen-option',
		);
	});
});

test('an empty ESTROGEN_BINARY falls through to the platform package', () => {
	withEnv('', () => {
		let resolved;
		try {
			resolved = resolveBinaryPath(require);
		} catch (error) {
			// No platform package in this checkout: the error is the
			// missing-package one, not an empty path.
			assert.match(error.message, /ESTROGEN_BINARY/);
			return;
		}
		assert.notEqual(resolved, '');
	});
});
