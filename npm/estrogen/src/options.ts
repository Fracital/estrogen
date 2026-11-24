/**
 * Options shared by the programmatic API ({@link obfuscate}) and the bundler
 * plugins. Each field maps to one estrogen CLI flag, so the same object configures
 * a direct spawn and a plugin run.
 *
 * estrogen rewrites a directory that a bundler has already written. It raises the
 * cost of reading that build. It is not secrecy: a decoder key ships in each
 * file, and anyone with devtools can run the code.
 */
import { fileURLToPath } from 'node:url';

/** A frontend input may be a file path or a file URL from import.meta.url. */
export type CloakInput = string | URL;

/** Optional live injector. Passing this object enables it for the build. */
export interface LiveInjectorOptions {
	/** Output HTML page relative to each dist root. Defaults to index.html. */
	target?: string;
	/** One or more frontend build directories or HTML pages. */
	cloaks: CloakInput | CloakInput[];
	/** Shortcut to show or hide the frontend. Defaults to Ctrl+E. */
	shortcut?: string;
	/** CSS selector for the decoy region to cover; leave unset to cover the viewport. */
	mount?: string;
	/**
	 * Served directory for the runtime and frontends, relative to each dist
	 * root. Defaults to a name derived from the injector config.
	 */
	path?: string;
	/**
	 * Global name for the `show`, `hide`, `toggle` and `select` API. Unset, the
	 * runtime exposes no global.
	 */
	api?: string;
}

/** One reference rewrite on a vendored file (`[[vendor.rewrite]]`). */
export interface VendorRewrite {
	/** The text to find. */
	find: string;
	/** Its replacement. `{stamp}` expands to the per-build stamp. */
	to: string;
	/** Fail the build when `find` matches nothing across the input. Default `true`. */
	required?: boolean;
	/** Fail the build unless `find` matches exactly this many times. */
	count?: number;
}

/** What a {@link VendorInput} hook learns about one file. */
export interface VendorFileInfo {
	/** The file's path relative to `from`, with forward slashes. */
	path: string;
	/** The absolute source file. */
	file: string;
}

/**
 * One vendored input, the same as a `[[vendor]]` table in the config, plus two
 * optional hooks that run in Node before estrogen sees the file. With either
 * hook set, `from` must be a file or a directory, not a glob.
 */
export interface VendorInput {
	/** A file, a directory, or (without hooks) a glob, relative to `cwd`. */
	from: string;
	/** The destination under the dist root. */
	to: string;
	/** `'verbatim'` (the default) copies the file; `'obfuscate'` runs it through estrogen. */
	mode?: 'verbatim' | 'obfuscate';
	/** Insert the per-build stamp before each file's extension. Default `false`. */
	stamp?: boolean;
	/**
	 * Compile each obfuscated JS file as an ES module. Default `false`: a
	 * vendored file's kind comes from its own syntax, and `moduleGlobs` never
	 * applies to it.
	 */
	module?: boolean;
	/** Reference rewrites with required and count assertions. */
	rewrite?: VendorRewrite[];
	/**
	 * Choose each file's destination, relative to `to`. Return a path to place
	 * it there, `undefined` to keep its own path, or `null` to leave it out.
	 */
	rename?: (path: string, info: VendorFileInfo) => string | null | undefined;
	/**
	 * Change a file's contents before estrogen copies it. Return the new
	 * contents, or `undefined` to keep them. Runs after `rename`, only for files
	 * that are kept.
	 */
	transform?: (
		contents: Buffer,
		info: VendorFileInfo,
	) =>
		string | Uint8Array | undefined | Promise<string | Uint8Array | undefined>;
}

export interface Options {
	/**
	 * Directories to rewrite in place. Pass one string or a list. The CLI accepts
	 * `estrogen <dir>...`, so a list runs one process over every directory.
	 *
	 * The plugins fill this in from the build's output directory, so plugin
	 * callers leave it unset. A direct {@link obfuscate} call must set it.
	 */
	dirs?: string | string[];

	/**
	 * Config file for estrogen (`-c`/`--config <file>`). Per-site settings that do
	 * not fit a flag live here.
	 */
	config?: string;

	/**
	 * Canary list file (`--canary <file>`). The list of literals that must not
	 * survive verbatim in the output. estrogen fails nonzero if one does.
	 */
	canary?: string;

	/**
	 * Match canaries without regard to ASCII case (`--canary-ignore-case`), so
	 * `scramjet` also matches `Scramjet`. The default is exact case.
	 */
	canaryIgnoreCase?: boolean;

	/**
	 * Names file (`--names <file>`). The proxy and store names to rename for this
	 * site.
	 */
	names?: string;

	/**
	 * Source map output directory (`--sourcemap <dir>`). Off by default. When set,
	 * estrogen writes maps here, outside the served tree, for private debugging. A
	 * map traces the output back to its source, so keep this directory private
	 * and never ship it.
	 */
	sourcemap?: string;

	/**
	 * Seed for the per-file and per-build randomness (`--seed <hex>`). Fixes the
	 * output so two runs on one input match. Use it for tests and parity harnesses
	 * only. Production builds leave it unset and use real randomness.
	 */
	seed?: string;

	/**
	 * Worker count (`-j`/`--jobs <n>`). estrogen processes files in parallel; this
	 * caps the workers. Unset lets the binary pick.
	 */
	jobs?: number;

	/**
	 * Check mode (`--check`). Run the passes and the canary check over a finished
	 * output directory without writing changes, and fail with exit code 2 on any
	 * unprotected file: one a run would still obfuscate, or an eligible file no
	 * pass would change. Useful in CI after the protect step.
	 */
	check?: boolean;

	/**
	 * Optimize `.svg` asset files (`--no-optimize-svg` turns it off). On by
	 * default: estrogen shrinks each plain image SVG with the SVGO default job set
	 * (drops metadata and comments, collapses whitespace, rounds path numbers,
	 * removes default attributes) and writes the smaller result. This replaces a
	 * site's separate `svgmin` step. A cloak SVG (one with an inline `<script>`)
	 * is left for the markup pass. Set this to `false` to keep the SVGs as the
	 * bundler wrote them.
	 */
	optimizeSvg?: boolean;

	/**
	 * Minify `.html` shells (`--no-minify-html` turns it off). On by default:
	 * estrogen strips comments and collapses insignificant whitespace before the
	 * cloak pass, leaving `<pre>`, `<textarea>`, `<script>` and `<style>` content
	 * intact. Set this to `false` to keep the HTML as the bundler wrote it.
	 */
	minifyHtml?: boolean;

	/**
	 * Minify `.css` stylesheets (`--no-minify-css` turns it off). On by default:
	 * estrogen minifies each stylesheet with lightningcss. CSS is not an
	 * obfuscation target, so this only shrinks it. Set this to `false` to keep the
	 * CSS as the bundler wrote it.
	 */
	minifyCss?: boolean;

	/**
	 * Compile inline `<script>` bodies to the bytecode VM (`--inline-vm`). Off by
	 * default: inline scripts take the literal pool, because each inline VM chunk
	 * carries its own runtime.
	 */
	inlineVm?: boolean;

	/**
	 * Write the generated comment header. Default `true`. `false` passes
	 * `--no-header`; decoder-backed repeat runs recognize the existing code
	 * structure instead. Decoder-less output needs a fresh build.
	 * Cannot be combined with `marker`.
	 */
	header?: boolean;

	/**
	 * The header comment for each protected file (`--marker <text>`), in place of
	 * `generated by https://estro.help`. An empty string is the legacy spelling of
	 * `header: false`. Cannot be combined with `header: false`.
	 */
	marker?: string;

	/**
	 * Write a JSON report of the run to this file (`--report <file>`), relative
	 * to {@link Options.cwd}: each file's status and protection (`vm`,
	 * `vm-classic`, `vm-shared`, `literals`, `proxy`, `markup`, `minified`), the
	 * reason the VM declined a chunk, every canary leak, and each failed gate.
	 * {@link obfuscate} reads it back into {@link Report.run}, on success and on
	 * failure.
	 */
	report?: string;

	/**
	 * Fail the run (exit 4) when any JS chunk is protected by something other
	 * than the VM (`--require-vm`). A chunk skipped as already obfuscated fails
	 * too unless its code is VM output; through 0.5.7 it always passed.
	 */
	requireVm?: boolean;

	/**
	 * Fail the run (exit 5) when VM chunks turn more than this many functions
	 * into strings (`--max-function-source <n>`).
	 */
	maxFunctionSource?: number;

	/** Inject a selected frontend in a closed shadow overlay after obfuscation. Off by default. */
	injector?: LiveInjectorOptions;

	/**
	 * Glob patterns relative to the dist root that identify ES module scripts
	 * without import/export syntax. Only set these for files actually loaded as
	 * modules. Classic scripts expose top-level var/function on globalThis.
	 */
	moduleGlobs?: string[];

	/**
	 * Glob patterns relative to the dist root for JS files that stay out of the
	 * bytecode VM (`--no-vm-glob`). They take the literal-pool and name passes.
	 * Use for code that rebuilds functions from `fn.toString()`, since a VM
	 * function's source text is the VM call wrapper.
	 */
	noVmGlobs?: string[];

	/**
	 * Keep the source text of a VM function the code turns into a string, such
	 * as `f.toString()`, `String(f)` or `f + ''`, so code that rebuilds it from
	 * its text still runs. On by default. `false` passes `--no-function-source`,
	 * and such a function reads as `[native code]`.
	 */
	functionSource?: boolean;

	/**
	 * Print the warning that lists functions the code turns into strings. On by
	 * default. `false` passes `--no-function-source-warning`.
	 */
	functionSourceWarning?: boolean;

	/**
	 * Files to copy into the dist before obfuscating, as `[[vendor]]` tables in
	 * the config are. Setting this runs `estrogen build`, which also vendors the
	 * config's own `[[vendor]]` inputs, and adds these after them. See
	 * {@link VendorInput} for the `rename` and `transform` hooks.
	 */
	vendor?: VendorInput[];

	/**
	 * Where `estrogen build` writes the vendor manifest (`--manifest`): relative
	 * to each dir, or absolute. `false` writes none (`--no-manifest`), for a
	 * dist served as is where the manifest would be public. The default is
	 * `estrogen-vendor-manifest.json` under each dir.
	 */
	manifest?: string | false;

	/**
	 * Emit the VM runtime once as a shared module that each ES module VM chunk
	 * imports (`--shared-runtime`), instead of inlining a copy in every chunk.
	 * A classic script and a vendored file keep the inline copy.
	 */
	sharedRuntime?: boolean;

	/** Quiet output (`--quiet`). Suppresses progress logging. */
	quiet?: boolean;

	/** Verbose output (`-v`/`--verbose`). Logs per-file detail. */
	verbose?: boolean;

	/**
	 * Path to the estrogen binary. Overrides the per-platform package resolution.
	 * Set it to run a locally built binary or a stub in tests. When unset, the
	 * `ESTROGEN_BINARY` environment variable is used if set, and otherwise the
	 * matching `@sysce/estrogen-<os>-<cpu>` package provides it.
	 */
	binaryPath?: string;

	/** Working directory for the spawned process. Defaults to `process.cwd()`. */
	cwd?: string;

	/**
	 * Extra arguments appended after the flags and before the directories. An
	 * escape hatch for flags this type does not model yet. Prefer a typed field
	 * when one exists.
	 */
	extraArgs?: string[];
}

/**
 * Plugin options: {@link Options} without `dirs`, which a plugin takes from the
 * build's output directory. Everything else carries through to estrogen.
 */
export type PluginOptions = Omit<Options, 'dirs'>;

/**
 * Normalize {@link Options.dirs} to a list. Returns an empty list when unset.
 */
export function normalizeDirs(dirs: Options['dirs']): string[] {
	if (dirs === undefined) return [];
	return Array.isArray(dirs) ? dirs.slice() : [dirs];
}

/**
 * Turn {@link Options} into the estrogen CLI argument vector. The order is flags
 * first, then `extraArgs`, then the directories, matching `estrogen [options]
 * <dir>...`.
 */
export function buildArgs(options: Options): string[] {
	const args: string[] = [];
	if (options.config !== undefined) args.push('--config', options.config);
	if (options.canary !== undefined) args.push('--canary', options.canary);
	if (options.canaryIgnoreCase) args.push('--canary-ignore-case');
	if (options.names !== undefined) args.push('--names', options.names);
	if (options.sourcemap !== undefined)
		args.push('--sourcemap', options.sourcemap);
	if (options.seed !== undefined) args.push('--seed', options.seed);
	if (options.jobs !== undefined) args.push('--jobs', String(options.jobs));
	if (options.check) args.push('--check');
	if (options.optimizeSvg === false) args.push('--no-optimize-svg');
	if (options.minifyHtml === false) args.push('--no-minify-html');
	if (options.minifyCss === false) args.push('--no-minify-css');
	if (options.inlineVm) args.push('--inline-vm');
	if (options.header === false && options.marker !== undefined)
		throw new Error('estrogen: header: false cannot be combined with marker');
	if (options.header === false) args.push('--no-header');
	if (options.marker !== undefined) args.push('--marker', options.marker);
	if (options.report !== undefined) args.push('--report', options.report);
	if (options.requireVm) args.push('--require-vm');
	if (options.maxFunctionSource !== undefined)
		args.push('--max-function-source', String(options.maxFunctionSource));
	if (options.moduleGlobs)
		for (const pattern of options.moduleGlobs)
			args.push('--module-glob', pattern);
	if (options.noVmGlobs)
		for (const pattern of options.noVmGlobs) args.push('--no-vm-glob', pattern);
	if (options.manifest === false) args.push('--no-manifest');
	else if (options.manifest !== undefined)
		args.push('--manifest', options.manifest);
	if (options.sharedRuntime) args.push('--shared-runtime');
	if (options.functionSource === false) args.push('--no-function-source');
	if (options.functionSourceWarning === false)
		args.push('--no-function-source-warning');
	if (options.injector) {
		args.push('--cloak-target', options.injector.target ?? 'index.html');
		const inputs = Array.isArray(options.injector.cloaks)
			? options.injector.cloaks
			: [options.injector.cloaks];
		if (inputs.length === 0)
			throw new Error('estrogen: injector.cloaks must contain a frontend');
		for (const input of inputs) {
			args.push(
				'--cloaks',
				input instanceof URL ? fileURLToPath(input) : input,
			);
		}
		if (options.injector.shortcut)
			args.push('--cloak-shortcut', options.injector.shortcut);
		if (options.injector.mount)
			args.push('--cloak-mount', options.injector.mount);
		if (options.injector.path) args.push('--cloak-path', options.injector.path);
		if (options.injector.api) args.push('--cloak-api', options.injector.api);
	}
	if (options.quiet) args.push('--quiet');
	if (options.verbose) args.push('--verbose');
	if (options.extraArgs) args.push(...options.extraArgs);
	args.push(...normalizeDirs(options.dirs));
	return args;
}
