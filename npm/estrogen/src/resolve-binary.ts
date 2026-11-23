import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { arch as processArch, platform as processPlatform } from 'node:process';

/**
 * The npm name of the per-platform binary package for each supported target.
 * Keyed by `<os>-<cpu>` where os is `process.platform` and cpu is
 * `process.arch`.
 */
export const PLATFORM_PACKAGES: Record<string, string> = {
	'linux-x64': '@sysce/estrogen-linux-x64',
	'linux-arm64': '@sysce/estrogen-linux-arm64',
	'darwin-x64': '@sysce/estrogen-darwin-x64',
	'darwin-arm64': '@sysce/estrogen-darwin-arm64',
	'win32-x64': '@sysce/estrogen-win32-x64',
};

/**
 * The `<os>-<cpu>` target key for a platform and arch, or null when the pair is
 * not a supported target. Defaults to the running process.
 */
export function targetKey(
	platform: string = processPlatform,
	arch: string = processArch,
): string | null {
	const key = `${platform}-${arch}`;
	return key in PLATFORM_PACKAGES ? key : null;
}

/**
 * The npm package name that carries the binary for a platform and arch, or null
 * when unsupported. Defaults to the running process.
 */
export function platformPackageName(
	platform: string = processPlatform,
	arch: string = processArch,
): string | null {
	const key = targetKey(platform, arch);
	return key === null ? null : PLATFORM_PACKAGES[key];
}

/**
 * The binary's path inside its package. Windows carries `bin/estrogen.exe`, every
 * other target `bin/estrogen`.
 */
export function binSubpath(platform: string = processPlatform): string {
	return platform === 'win32'
		? join('bin', 'estrogen.exe')
		: join('bin', 'estrogen');
}

/**
 * Thrown when no per-platform binary package resolves for the running system.
 * The message names the target and the package npm would have installed.
 */
export class MissingBinaryError extends Error {
	constructor(message: string) {
		super(message);
		this.name = 'MissingBinaryError';
	}
}

/**
 * The tail of every {@link MissingBinaryError} message: the two ways to run a
 * binary that did not come from a per-platform package.
 */
const OVERRIDE_HINT =
	'To use a binary built elsewhere, set ESTROGEN_BINARY, or pass the ' +
	'binaryPath option to obfuscate() and the plugins.';

/**
 * Locate the estrogen binary for the running platform.
 *
 * Resolution order:
 * 1. `override`, when given, is returned as is (the `binaryPath` option uses
 *    this).
 * 2. Otherwise the `ESTROGEN_BINARY` environment variable, when set, so the
 *    `estrogen` command, {@link obfuscate} and every plugin run the same binary.
 * 3. Otherwise the matching `@sysce/estrogen-<os>-<cpu>` package is resolved
 *    through `req.resolve` and the binary path inside it is returned.
 *
 * `req` is a `require` function anchored in the launcher package, so resolution
 * finds the optional dependency whether npm installed it beside the launcher or
 * hoisted it to a parent `node_modules`. Throws {@link MissingBinaryError} when
 * the platform is unsupported, the package is not installed, or the package
 * has no binary in it.
 */
export function resolveBinaryPath(req: NodeRequire, override?: string): string {
	if (override !== undefined && override !== '') return override;
	const fromEnv = process.env.ESTROGEN_BINARY;
	if (fromEnv !== undefined && fromEnv !== '') return fromEnv;

	const key = targetKey();
	const pkg = platformPackageName();
	if (key === null || pkg === null) {
		const supported = Object.keys(PLATFORM_PACKAGES).join(', ');
		throw new MissingBinaryError(
			`estrogen has no prebuilt binary for ${processPlatform}-${processArch}. ` +
				`Supported targets: ${supported}. ${OVERRIDE_HINT}`,
		);
	}

	let pkgDir: string;
	try {
		pkgDir = dirname(req.resolve(`${pkg}/package.json`));
	} catch {
		throw new MissingBinaryError(
			`estrogen could not find its binary package ${pkg} for ${key}. ` +
				`npm installs it as an optional dependency of @sysce/estrogen, so ` +
				`it is missing after an install with --omit=optional or ` +
				`--no-optional, or when the lockfile was written on another ` +
				`platform. Run "npm install ${pkg}" with the same version as ` +
				`@sysce/estrogen, or reinstall without --omit=optional. ` +
				OVERRIDE_HINT,
		);
	}

	const binary = join(pkgDir, binSubpath());
	if (!existsSync(binary)) {
		throw new MissingBinaryError(
			`estrogen found ${pkg} at ${pkgDir}, but it has no binary at ` +
				`${binary}. Reinstall ${pkg}. ${OVERRIDE_HINT}`,
		);
	}
	return binary;
}
