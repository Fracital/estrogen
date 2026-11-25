// The launcher loop: ESTROGEN_BINARY set to node_modules/.bin/estrogen, the
// launcher itself, made the launcher spawn itself with the same environment
// with no end. A vibeOS build did this and ran devbox out of memory with
// 4,000+ copies of `estrogen --version`.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
	chmodSync,
	copyFileSync,
	mkdirSync,
	mkdtempSync,
	rmSync,
	symlinkSync,
	writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
	LAUNCHER_DEPTH_ENV,
	LauncherLoopError,
	platformPackageName,
	resolveLaunchTarget,
} from '../dist/esm/resolve-binary.js';

const here = dirname(fileURLToPath(import.meta.url));
const posix = process.platform !== 'win32' && platformPackageName() !== null;

// An install with the real launcher, a stub native binary that prints its
// launcher depth, and the .bin symlink npm writes.
function withInstall(fn) {
	const root = mkdtempSync(join(tmpdir(), 'estrogen-launcher-'));
	try {
		const modules = join(root, 'node_modules');
		const launcherPkg = join(modules, '@sysce', 'estrogen');
		mkdirSync(join(launcherPkg, 'bin'), { recursive: true });
		mkdirSync(join(launcherPkg, 'dist', 'esm'), { recursive: true });
		writeFileSync(
			join(launcherPkg, 'package.json'),
			JSON.stringify({ name: '@sysce/estrogen', type: 'module' }),
		);
		const launcher = join(launcherPkg, 'bin', 'estrogen.js');
		copyFileSync(join(here, '..', 'bin', 'estrogen.js'), launcher);
		chmodSync(launcher, 0o755);
		copyFileSync(
			join(here, '..', 'dist', 'esm', 'resolve-binary.js'),
			join(launcherPkg, 'dist', 'esm', 'resolve-binary.js'),
		);
		const platformPkg = join(modules, ...platformPackageName().split('/'));
		mkdirSync(join(platformPkg, 'bin'), { recursive: true });
		writeFileSync(
			join(platformPkg, 'package.json'),
			JSON.stringify({ name: platformPackageName() }),
		);
		const native = join(platformPkg, 'bin', 'estrogen');
		writeFileSync(
			native,
			`#!/bin/sh\necho "native 9.9.9 depth=$${LAUNCHER_DEPTH_ENV}"\n`,
		);
		chmodSync(native, 0o755);
		mkdirSync(join(modules, '.bin'));
		const dotBin = join(modules, '.bin', 'estrogen');
		symlinkSync(join('..', '@sysce', 'estrogen', 'bin', 'estrogen.js'), dotBin);
		return fn({
			dotBin,
			native,
			launcher,
			require: createRequire(join(launcherPkg, 'package.json')),
		});
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
}

test('a native ESTROGEN_BINARY is followed', { skip: !posix }, () =>
	withInstall((install) => {
		const target = resolveLaunchTarget(install.require, install.launcher, {
			ESTROGEN_BINARY: '/opt/estrogen-rc',
		});
		assert.equal(target.binary, '/opt/estrogen-rc');
		assert.equal(target.ignored, undefined);
		assert.equal(target.env[LAUNCHER_DEPTH_ENV], '1');
	}),
);

test(
	'ESTROGEN_BINARY naming the launcher runs the platform binary',
	{ skip: !posix },
	() =>
		withInstall((install) => {
			const target = resolveLaunchTarget(install.require, install.launcher, {
				ESTROGEN_BINARY: install.dotBin,
			});
			assert.equal(target.binary, install.native);
			assert.equal(target.ignored, install.dotBin);
		}),
);

test(
	'a launcher spawned by a launcher does not follow ESTROGEN_BINARY',
	{ skip: !posix },
	() =>
		withInstall((install) => {
			// Another install's launcher, which the symlink check alone misses.
			const target = resolveLaunchTarget(install.require, install.launcher, {
				ESTROGEN_BINARY: '/elsewhere/node_modules/.bin/estrogen',
				[LAUNCHER_DEPTH_ENV]: '1',
			});
			assert.equal(target.binary, install.native);
			assert.equal(target.env[LAUNCHER_DEPTH_ENV], '2');
			assert.throws(
				() =>
					resolveLaunchTarget(install.require, install.launcher, {
						[LAUNCHER_DEPTH_ENV]: '2',
					}),
				LauncherLoopError,
			);
		}),
);

test(
	'the launcher with ESTROGEN_BINARY=.bin/estrogen runs once',
	{ skip: !posix },
	() =>
		withInstall((install) => {
			const run = spawnSync(install.dotBin, ['--version'], {
				encoding: 'utf8',
				timeout: 20000,
				env: { ...process.env, ESTROGEN_BINARY: install.dotBin },
			});
			assert.equal(run.error, undefined, 'the launcher did not finish');
			assert.equal(run.status, 0, run.stderr);
			assert.equal(run.stdout.trim(), 'native 9.9.9 depth=1');
			assert.match(
				run.stderr,
				/is an estrogen launcher, not the native binary/,
			);
		}),
);
