import { spawn } from 'node:child_process';
import { getRequire } from './node-require.js';
import { resolveBinaryPath } from './resolve-binary.js';

/** Severity of a lint, format, or hygiene diagnostic. */
export type TidySeverity = 'error' | 'warn';

/** Structured diagnostic emitted by `estrogen lint`, `fmt`, `check`, and `tidy`. */
export interface TidyDiagnostic {
	file: string;
	line: number;
	col: number;
	rule: string;
	severity: TidySeverity;
	message: string;
	fixable: boolean;
}

/** Shared options for Node wrappers around `estrogen` dev-tooling commands. */
export interface BaseTidyOptions {
	paths?: string[];
	cwd?: string;
	config?: string;
	binaryPath?: string;
}

export interface LintOptions extends BaseTidyOptions {
	fix?: boolean;
}

export interface LintReport {
	ok: boolean;
	exitCode: number;
	files_checked: number;
	files_fixed: number;
	errors: number;
	warnings: number;
	diagnostics: TidyDiagnostic[];
	elapsed_ms: number;
}

export interface FmtOptions extends BaseTidyOptions {
	check?: boolean;
	write?: boolean;
	sortImports?: boolean;
}

export interface FmtReport {
	ok: boolean;
	exitCode: number;
	files_checked: number;
	files_changed: number;
	changed_files: string[];
	errors: TidyDiagnostic[];
	elapsed_ms: number;
}

export interface CheckOptions extends BaseTidyOptions {
	prose?: boolean;
	changelog?: boolean;
	changelogFold?: boolean;
	release?: string;
	dryRun?: boolean;
	commits?: [string, string];
	strictSlop?: boolean;
}

export interface CheckReport {
	ok: boolean;
	exitCode: number;
	files_checked: number;
	commits_checked: number;
	fragments_checked: number;
	diagnostics: TidyDiagnostic[];
	elapsed_ms: number;
}

export interface TidyOptions extends BaseTidyOptions {
	fix?: boolean;
	strictSlop?: boolean;
	sortImports?: boolean;
}

export interface TidyReport {
	ok: boolean;
	exitCode: number;
	fmt: Omit<FmtReport, 'ok' | 'exitCode'>;
	lint: Omit<LintReport, 'ok' | 'exitCode'>;
	check: Omit<CheckReport, 'ok' | 'exitCode'>;
	elapsed_ms: number;
}

function runJson<T extends object>(
	args: string[],
	options?: BaseTidyOptions,
): Promise<T & { ok: boolean; exitCode: number }> {
	let binaryPath: string;
	try {
		binaryPath = resolveBinaryPath(getRequire(), options?.binaryPath);
	} catch (err) {
		return Promise.reject(err);
	}

	const fullArgs = [...args, '--json'];
	if (options?.config) {
		fullArgs.push('--config', options.config);
	}
	if (options?.paths?.length) {
		fullArgs.push(...options.paths);
	}

	return new Promise((resolve, reject) => {
		const child = spawn(binaryPath, fullArgs, {
			cwd: options?.cwd,
			stdio: ['ignore', 'pipe', 'pipe'],
		});
		let stdout = '';
		let stderr = '';
		child.stdout.setEncoding('utf8');
		child.stderr.setEncoding('utf8');
		child.stdout.on('data', (chunk) => {
			stdout += chunk;
		});
		child.stderr.on('data', (chunk) => {
			stderr += chunk;
		});
		child.on('error', reject);
		child.on('close', (code) => {
			const exitCode = code ?? -1;
			try {
				const parsed = JSON.parse(stdout) as T;
				resolve({ ...parsed, exitCode, ok: exitCode === 0 });
			} catch (err) {
				reject(
					new Error(
						`estrogen ${args[0]} failed (exit ${exitCode}): ${stderr.trim() || String(err)}`,
					),
				);
			}
		});
	});
}

/** Run `estrogen lint --json`. */
export function lint(options?: LintOptions): Promise<LintReport> {
	const args = ['lint'];
	if (options?.fix) args.push('--fix');
	return runJson<Omit<LintReport, 'ok' | 'exitCode'>>(args, options);
}

/** Run `estrogen fmt --json`. */
export function fmt(options?: FmtOptions): Promise<FmtReport> {
	const args = ['fmt'];
	if (options?.check) args.push('--check');
	else if (options?.write) args.push('--write');
	if (options?.sortImports === false) args.push('--no-sort-imports');
	return runJson<Omit<FmtReport, 'ok' | 'exitCode'>>(args, options);
}

/** Run `estrogen check --json`. */
export function check(options?: CheckOptions): Promise<CheckReport> {
	const args = ['check'];
	if (options?.prose) args.push('--prose');
	if (options?.changelog) args.push('--changelog');
	if (options?.changelogFold) args.push('--changelog-fold');
	if (options?.release) args.push('--release', options.release);
	if (options?.dryRun) args.push('--dry-run');
	if (options?.commits) {
		args.push('--commits', options.commits[0], options.commits[1]);
	}
	if (options?.strictSlop) args.push('--strict-slop');
	return runJson<Omit<CheckReport, 'ok' | 'exitCode'>>(args, options);
}

/** Run `estrogen tidy --json`. */
export function tidy(options?: TidyOptions): Promise<TidyReport> {
	const args = ['tidy'];
	if (options?.fix) args.push('--fix');
	if (options?.strictSlop) args.push('--strict-slop');
	if (options?.sortImports === false) args.push('--no-sort-imports');
	return runJson<Omit<TidyReport, 'ok' | 'exitCode'>>(args, options);
}
