import assert from 'node:assert/strict';
import {
	existsSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { check, fmt, lint, tidy } from '@sysce/estrogen';

const binPath =
	process.env.ESTROGEN_BIN ||
	resolve(
		fileURLToPath(new URL('../../../target/debug/estrogen', import.meta.url)),
	);

test(
	'estrogen tidy, fmt, lint, and check run via Node API',
	{ skip: !existsSync(binPath) },
	async () => {
		const dir = mkdtempSync(join(tmpdir(), 'estrogen-tidy-'));
		try {
			const file = join(dir, 'sample.ts');
			writeFileSync(
				file,
				[
					"import { b } from './b.js';",
					"import fs from 'node:fs';",
					'var x = 1;',
					'if (x == 1) console.log(b, fs);',
				].join('\n'),
			);
			const badMd = join(dir, 'note.md');
			writeFileSync(badMd, 'bad ' + String.fromCharCode(0x2014) + ' dash\n');

			const first = await tidy({ cwd: dir, binaryPath: binPath });
			assert.equal(first.ok, false);
			assert.equal(first.fmt.files_changed, 1);
			assert.ok(first.lint.errors >= 2);
			assert.ok(
				first.check.diagnostics.some((d) => d.rule.includes('em-dash')),
			);

			const formatted = await fmt({
				cwd: dir,
				binaryPath: binPath,
				write: true,
			});
			assert.equal(formatted.ok, true);
			const afterFmt = readFileSync(file, 'utf8');
			assert.ok(afterFmt.indexOf('node:fs') < afterFmt.indexOf('./b.js'));

			const linted = await lint({
				cwd: dir,
				binaryPath: binPath,
				fix: true,
			});
			assert.equal(linted.files_fixed, 1);
			const afterLint = readFileSync(file, 'utf8');
			assert.match(afterLint, /let x = 1;/);
			assert.match(afterLint, /x === 1/);

			const lintPass2 = await lint({
				cwd: dir,
				binaryPath: binPath,
				fix: true,
			});
			assert.equal(lintPass2.files_fixed, 1);
			assert.match(readFileSync(file, 'utf8'), /const x = 1;/);

			const lintClean = await lint({ cwd: dir, binaryPath: binPath });
			assert.equal(lintClean.ok, true);
			assert.equal(lintClean.errors, 0);

			const checked = await check({
				cwd: dir,
				binaryPath: binPath,
				prose: true,
			});
			assert.equal(checked.ok, false);
			assert.ok(checked.diagnostics.length >= 1);
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	},
);
