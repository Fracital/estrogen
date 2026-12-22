// Zero-dependency CI and local step runner for estrogen.
// Handles both normal developer checkouts and holywisp-ci's bwrap sandbox,
// where the working copy has no node_modules/ and /home/dev/src/estrogen is
// mounted read-only.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync, symlinkSync } from 'node:fs';
import { join, resolve } from 'node:path';

const FALLBACK_REPO = '/home/dev/src/estrogen';
const ROOT = process.cwd();
const NPM_DIR = join(ROOT, 'npm', 'estrogen');

function firstExisting(candidates) {
	for (const candidate of candidates) {
		if (candidate && existsSync(candidate)) return candidate;
	}
	return null;
}

function run(cmd, args, opts = {}) {
	const result = spawnSync(cmd, args, {
		stdio: 'inherit',
		cwd: opts.cwd ?? ROOT,
		env: opts.env ?? process.env,
	});
	if (result.error) {
		console.error(`ci-step: failed to launch ${cmd}: ${result.error.message}`);
		process.exit(1);
	}
	if ((result.status ?? 1) !== 0) {
		process.exit(result.status ?? 1);
	}
}

function runAsync(cmd, args, opts = {}) {
	return new Promise((resolveExit) => {
		const child = spawn(cmd, args, {
			stdio: 'inherit',
			cwd: opts.cwd ?? ROOT,
			env: opts.env ?? process.env,
		});
		child.on('error', (err) => {
			console.error(`ci-step: failed to launch ${cmd}: ${err.message}`);
			resolveExit(1);
		});
		child.on('close', (code) => {
			resolveExit(code ?? 1);
		});
	});
}

async function runParallel(tasks) {
	const codes = await Promise.all(
		tasks.map(([cmd, args, opts]) => runAsync(cmd, args, opts)),
	);
	const failed = codes.find((code) => code !== 0);
	if (failed !== undefined) {
		process.exit(failed);
	}
}

function findPrettier() {
	return firstExisting([
		join(ROOT, 'node_modules', '.bin', 'prettier'),
		join(FALLBACK_REPO, 'node_modules', '.bin', 'prettier'),
	]);
}

function findTsc() {
	return firstExisting([
		join(NPM_DIR, 'node_modules', '.bin', 'tsc'),
		join(FALLBACK_REPO, 'npm', 'estrogen', 'node_modules', '.bin', 'tsc'),
	]);
}

function findCargo() {
	return (
		firstExisting(['/home/dev/.cargo/bin/cargo', process.env.CARGO]) ?? 'cargo'
	);
}

function findEstrogenBin() {
	return firstExisting([
		process.env.ESTROGEN_BIN,
		join(ROOT, 'target', 'release', 'estrogen'),
		join(ROOT, 'target', 'debug', 'estrogen'),
		join(FALLBACK_REPO, 'target', 'release', 'estrogen'),
		join(FALLBACK_REPO, 'target', 'debug', 'estrogen'),
	]);
}

function fallbackProseCheck() {
	const emDash = String.fromCharCode(0x2014);
	const attribution =
		/co-authored-by:.*\b(claude|anthropic|copilot|chatgpt|openai|gemini|codex|cursor)\b|generated with \[?claude/i;
	const ruleFiles = new Set(['AGENTS.md', 'CLAUDE.md', 'scripts/ci-step.mjs']);
	const listed = spawnSync('git', ['ls-files', '-z'], {
		cwd: ROOT,
		encoding: 'utf8',
	});
	if ((listed.status ?? 1) !== 0) {
		console.error('ci-step: git ls-files failed');
		process.exit(1);
	}
	const files = listed.stdout
		.split('\0')
		.filter((f) =>
			/\.(md|ts|tsx|js|mjs|cjs|json|yml|yaml|html|css|txt)$/i.test(f),
		);
	const problems = [];
	for (const file of files) {
		let text;
		try {
			text = readFileSync(join(ROOT, file), 'utf8');
		} catch {
			continue;
		}
		const lines = text.split('\n');
		for (let i = 0; i < lines.length; i++) {
			const line = lines[i];
			if (!ruleFiles.has(file) && line.includes(emDash)) {
				problems.push(`${file}:${i + 1}: em dash`);
			}
			if (!ruleFiles.has(file) && attribution.test(line)) {
				problems.push(`${file}:${i + 1}: AI attribution`);
			}
		}
	}
	if (problems.length > 0) {
		console.error(problems.join('\n'));
		process.exit(1);
	}
	console.log(`ci-step prose: ${files.length} file(s) ok`);
}

async function withNpmNodeModules(fn) {
	const localMods = join(NPM_DIR, 'node_modules');
	const fallbackMods = join(FALLBACK_REPO, 'npm', 'estrogen', 'node_modules');
	let linked = false;
	if (!existsSync(localMods) && existsSync(fallbackMods)) {
		symlinkSync(fallbackMods, localMods, 'dir');
		linked = true;
	}
	try {
		await fn();
	} finally {
		if (linked) {
			rmSync(localMods, { force: true });
		}
	}
}

const [step, ...rest] = process.argv.slice(2);
const checkOnly = rest.includes('--check');

async function main() {
	if (step === 'format') {
		const tasks = [];
		const prettier = findPrettier();
		if (prettier) {
			tasks.push([
				prettier,
				[checkOnly ? '--check' : '--write', '--log-level', 'warn', '.'],
			]);
		} else {
			const est = findEstrogenBin();
			if (!est) {
				console.error('ci-step format: neither prettier nor estrogen found');
				process.exit(1);
			}
			tasks.push([est, ['fmt', checkOnly ? '--check' : '--write']]);
		}
		if (checkOnly) {
			tasks.push([findCargo(), ['fmt', '--check']]);
		}
		await runParallel(tasks);
	} else if (step === 'lint') {
		const est = findEstrogenBin();
		if (est) {
			run(est, ['lint', 'npm/estrogen/src', 'npm/estrogen/test']);
			return;
		}
		const tsc = findTsc();
		if (!tsc) {
			console.error('ci-step lint: tsc not found');
			process.exit(1);
		}
		await withNpmNodeModules(async () => {
			await runParallel([
				[findCargo(), ['fmt', '--check']],
				[tsc, ['-p', 'tsconfig.json'], { cwd: NPM_DIR }],
			]);
		});
	} else if (step === 'prose') {
		const est = findEstrogenBin();
		if (est) {
			run(est, ['check', '--prose']);
		} else {
			fallbackProseCheck();
		}
	} else if (step === 'build') {
		const tsc = findTsc();
		if (!tsc) {
			console.error('ci-step build: tsc not found');
			process.exit(1);
		}
		await withNpmNodeModules(async () => {
			rmSync(join(NPM_DIR, 'dist'), { recursive: true, force: true });
			await runParallel([
				[tsc, ['-p', 'tsconfig.esm.json'], { cwd: NPM_DIR }],
				[tsc, ['-p', 'tsconfig.cjs.json'], { cwd: NPM_DIR }],
			]);
			run(process.execPath, ['scripts/fixup.mjs'], { cwd: NPM_DIR });
		});
	} else if (step === 'test') {
		const est = findEstrogenBin();
		const env = est
			? { ...process.env, ESTROGEN_BIN: resolve(est) }
			: process.env;
		await withNpmNodeModules(async () => {
			run(
				process.execPath,
				[
					'--test',
					'test/cloak.test.mjs',
					'test/cloak-span.test.mjs',
					'test/firewall.test.mjs',
					'test/email.test.mjs',
					'test/tidy.test.mjs',
				],
				{ cwd: NPM_DIR, env },
			);
		});
	} else {
		console.error(
			'usage: node scripts/ci-step.mjs <format [--check]|lint|prose|build|test>',
		);
		process.exit(2);
	}
}

await main();
