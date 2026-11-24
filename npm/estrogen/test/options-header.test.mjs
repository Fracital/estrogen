import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';

const require = createRequire(import.meta.url);
const { buildArgs } = require('@sysce/estrogen');

test('header and marker map to their CLI flags', () => {
	assert.deepEqual(buildArgs({ dirs: 'dist' }), ['dist']);
	assert.deepEqual(buildArgs({ dirs: 'dist', header: false }), [
		'--no-header',
		'dist',
	]);
	assert.deepEqual(
		buildArgs({ dirs: 'dist', header: true, marker: 'build 7' }),
		['--marker', 'build 7', 'dist'],
	);
	assert.deepEqual(buildArgs({ dirs: 'dist', marker: '' }), [
		'--marker',
		'',
		'dist',
	]);
});

test('header false rejects every explicit marker value', () => {
	for (const marker of ['build 7', '']) {
		assert.throws(
			() => buildArgs({ dirs: 'dist', header: false, marker }),
			/header: false cannot be combined with marker/,
		);
	}
});
