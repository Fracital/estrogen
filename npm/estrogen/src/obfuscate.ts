import { spawn } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { resolve as resolvePath } from 'node:path';
import { getRequire } from './node-require.js';
import { buildArgs, normalizeDirs, type Options } from './options.js';
import {
	EstrogenError,
	functionSourceWarning,
	parseDetails,
	type Report,
} from './report.js';
import { resolveBinaryPath } from './resolve-binary.js';
import { stageVendor } from './vendor.js';

/**
 * Run estrogen over one or more built directories.
 *
 * Resolves the per-platform binary (or uses {@link Options.binaryPath}), spawns
 * it once with the flags and directories from `options`, and collects its
 * output. Resolves with a {@link Report} when estrogen exits 0. Rejects with a
 * {@link EstrogenError} when it exits nonzero or fails to launch; the error carries
 * the partial report.
 *
 * estrogen rewrites the directories in place and raises the cost of reading the
 * build. It is not secrecy: a decoder key ships in each file.
 *
 * @example
 * ```ts
 * import { obfuscate } from '@sysce/estrogen';
 *
 * const report = await obfuscate({ dirs: 'dist', canary: 'canary-list.json' });
 * console.log(report.stdout);
 * ```
 */
export function obfuscate(options: Options): Promise<Report> {
	const dirs = normalizeDirs(options.dirs);
	if (dirs.length === 0) {
		return Promise.reject(
			new EstrogenError(
				'estrogen needs at least one directory to rewrite; set options.dirs.',
				{
					ok: false,
					exitCode: -1,
					dirs,
					binaryPath: options.binaryPath ?? '',
					args: [],
					stdout: '',
					stderr: '',
					durationMs: 0,
				},
			),
		);
	}

	let binaryPath: string;
	try {
		binaryPath = resolveBinaryPath(getRequire(), options.binaryPath);
	} catch (error) {
		return Promise.reject(error);
	}

	if (!options.vendor?.length)
		return run(binaryPath, buildArgs(options), dirs, options);
	return vendorRun(binaryPath, dirs, options);
}

/**
 * Stage the vendor inputs, run `estrogen build` with them, and read each dir's
 * vendor manifest into the report. The staging directory is removed after the
 * run, whether it passed or not.
 */
async function vendorRun(
	binaryPath: string,
	dirs: string[],
	options: Options,
): Promise<Report> {
	const cwd = options.cwd ?? process.cwd();
	const staged = await stageVendor(options.vendor ?? [], cwd);
	try {
		const args = [
			'build',
			'--vendor-file',
			staged.vendorFile,
			...buildArgs(options),
		];
		const report = await run(binaryPath, args, dirs, options);
		const manifest = options.manifest;
		if (manifest === false) return report;
		report.manifests = await Promise.all(
			dirs.map((dir) =>
				readFile(
					resolvePath(
						resolvePath(cwd, dir),
						manifest ?? 'estrogen-vendor-manifest.json',
					),
					'utf8',
				)
					.then((text) => JSON.parse(text) as unknown)
					.catch(() => undefined),
			),
		);
		return report;
	} finally {
		await staged.cleanup();
	}
}

/** Spawn the binary once with `args` and collect its output. */
function run(
	binaryPath: string,
	args: string[],
	dirs: string[],
	options: Options,
): Promise<Report> {
	const started = Date.now();

	return new Promise<Report>((resolve, reject) => {
		// The binary sees a pipe, so ask it for color when this process
		// writes its warning to a terminal.
		const color =
			process.stderr.isTTY &&
			process.env.NO_COLOR === undefined &&
			process.env.FORCE_COLOR === undefined;
		const child = spawn(binaryPath, args, {
			cwd: options.cwd ?? process.cwd(),
			stdio: ['ignore', 'pipe', 'pipe'],
			env: color ? { ...process.env, FORCE_COLOR: '1' } : process.env,
		});

		let stdout = '';
		let stderr = '';
		child.stdout.setEncoding('utf8');
		child.stderr.setEncoding('utf8');
		child.stdout.on('data', (chunk: string) => {
			stdout += chunk;
		});
		child.stderr.on('data', (chunk: string) => {
			stderr += chunk;
		});

		child.on('error', (error) => {
			const report: Report = {
				ok: false,
				exitCode: -1,
				dirs,
				binaryPath,
				args,
				stdout,
				stderr,
				durationMs: Date.now() - started,
			};
			reject(
				new EstrogenError(`estrogen failed to start: ${error.message}`, report),
			);
		});

		child.on('close', async (code, signal) => {
			const exitCode = code ?? -1;
			const run =
				options.report === undefined
					? undefined
					: await readFile(
							resolvePath(options.cwd ?? process.cwd(), options.report),
							'utf8',
						)
							.then((text) => JSON.parse(text) as unknown)
							.catch(() => undefined);
			// A plugin never prints stderr, so pass the warning through here.
			const warning = functionSourceWarning(stderr);
			if (warning !== undefined) process.stderr.write(warning);
			const report: Report = {
				ok: exitCode === 0,
				exitCode,
				dirs,
				binaryPath,
				args,
				stdout,
				stderr,
				durationMs: Date.now() - started,
				details: parseDetails(stdout),
				warning,
				run,
			};
			if (report.ok) {
				resolve(report);
				return;
			}
			const reason = signal ? `signal ${signal}` : `exit code ${exitCode}`;
			reject(new EstrogenError(`estrogen exited with ${reason}.`, report));
		});
	});
}
