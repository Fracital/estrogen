/**
 * The result of an estrogen run, resolved by {@link obfuscate}. estrogen exits 0 on
 * success and nonzero on failure, so a resolved report always has
 * `exitCode === 0`; a failed run rejects with a {@link EstrogenError} instead.
 */
export interface Report {
	/** True when estrogen exited 0. */
	ok: boolean;
	/**
	 * The process exit code. 0 on success, 1 for an error, 2 for an unprotected
	 * file under `check`, 3 for a canary in the output, 4 for a non-VM chunk
	 * under `requireVm`, and 5 for `maxFunctionSource` exceeded.
	 */
	exitCode: number;
	/** The directories estrogen was asked to rewrite. */
	dirs: string[];
	/** The binary that ran. */
	binaryPath: string;
	/** The argument vector passed to the binary. */
	args: string[];
	/** Captured standard output. */
	stdout: string;
	/** Captured standard error. */
	stderr: string;
	/** Wall-clock run time in milliseconds. */
	durationMs: number;
	/**
	 * The function source warning from stderr, when the build turns a VM
	 * function into a string. {@link obfuscate} also writes it to
	 * `process.stderr`. See {@link Options.functionSourceWarning}.
	 */
	warning?: string;
	/**
	 * With {@link Options.vendor} set, each dir's vendor manifest, read from
	 * {@link Options.manifest} (default `estrogen-vendor-manifest.json`), in
	 * `dirs` order: the build stamp and the map from each vendored file's public
	 * path to its served path. An entry is undefined when that dir has no
	 * manifest there. Absent when `manifest` is `false`.
	 */
	manifests?: unknown[];
	/**
	 * Structured detail, when the binary prints a JSON object on stdout. The
	 * shape is the binary's own and may grow; read it defensively.
	 */
	details?: unknown;
	/**
	 * The JSON run report, read back from {@link Options.report} when it is set
	 * and the binary wrote it. Its `version` field names the shape; read it
	 * defensively.
	 */
	run?: unknown;
}

/**
 * Thrown when estrogen exits nonzero or fails to launch. Carries the partial
 * {@link Report} so a caller can read the exit code, stderr, and the command
 * that ran.
 */
export class EstrogenError extends Error {
	/** The report captured up to the failure. */
	readonly report: Report;

	constructor(message: string, report: Report) {
		super(message);
		this.name = 'EstrogenError';
		this.report = report;
	}
}

/**
 * Parse a structured detail object out of estrogen's stdout. estrogen may print a
 * JSON object as its last non-empty line. Return it when present, otherwise
 * undefined. A line that is not JSON is ignored, not an error.
 */
export function parseDetails(stdout: string): unknown {
	const lines = stdout.split('\n');
	for (let i = lines.length - 1; i >= 0; i -= 1) {
		const line = lines[i].trim();
		if (line === '') continue;
		if (line[0] !== '{') return undefined;
		try {
			return JSON.parse(line);
		} catch {
			return undefined;
		}
	}
	return undefined;
}

/**
 * Pull the function source warning out of estrogen's stderr: the block from
 * its `⚠ estrogen:` headline through the line that says how to hide it.
 * Returns undefined when stderr has no such block.
 */
export function functionSourceWarning(stderr: string): string | undefined {
	const lines = stderr.split(/(?<=\n)/);
	const start = lines.findIndex((line) => line.includes('⚠ estrogen:'));
	if (start === -1) return undefined;
	const end = lines.findIndex(
		(line, index) =>
			index > start && line.includes('--no-function-source-warning'),
	);
	return lines.slice(start, end === -1 ? undefined : end + 1).join('');
}
