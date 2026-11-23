import {
	mkdir,
	mkdtemp,
	readdir,
	readFile,
	rm,
	stat,
	writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import type { VendorFileInfo, VendorInput } from './options.js';

/** The vendor inputs written for `--vendor-file`, and how to remove them. */
export interface StagedVendor {
	/** The JSON file to pass as `--vendor-file`. */
	vendorFile: string;
	/** Remove the staging directory and everything in it. */
	cleanup: () => Promise<void>;
}

/** Characters that make a `from` a glob, as the binary reads it. */
const GLOB = /[*?[\]{}]/;

/** Every file under `dir`, as forward-slash paths relative to it, sorted. */
async function walk(dir: string, base = dir): Promise<string[]> {
	const out: string[] = [];
	const entries = await readdir(dir, { withFileTypes: true });
	entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
	for (const entry of entries) {
		const full = join(dir, entry.name);
		if (entry.isDirectory()) out.push(...(await walk(full, base)));
		else if (entry.isFile())
			out.push(relative(base, full).split(sep).join('/'));
	}
	return out;
}

/** A destination from `rename` must stay inside `to`. */
function checkDestination(input: VendorInput, path: string, dest: string) {
	const parts = dest.split('/');
	if (dest === '' || dest.startsWith('/') || parts.includes('..'))
		throw new Error(
			`estrogen: vendor rename for ${input.from}: ${path} -> ${JSON.stringify(dest)} leaves \`to\``,
		);
}

/**
 * Write the vendor inputs to a JSON file for `--vendor-file`. An input with a
 * `rename` or `transform` hook is staged first: each kept file is written,
 * renamed and transformed, into a temporary directory, and the input points
 * there instead. An input without hooks passes through with `from` resolved
 * against `cwd`.
 */
export async function stageVendor(
	inputs: VendorInput[],
	cwd: string,
): Promise<StagedVendor> {
	const root = await mkdtemp(join(tmpdir(), 'estrogen-vendor-'));
	const cleanup = () => rm(root, { recursive: true, force: true });
	try {
		const tables = [];
		for (const [index, input] of inputs.entries()) {
			const from = resolve(cwd, input.from);
			const table = {
				from,
				to: input.to,
				mode: input.mode ?? 'verbatim',
				stamp: input.stamp ?? false,
				module: input.module ?? false,
				rewrite: input.rewrite ?? [],
			};
			if (input.rename || input.transform) {
				if (GLOB.test(input.from))
					throw new Error(
						`estrogen: vendor ${input.from}: rename and transform need a file or a directory, not a glob`,
					);
				const staged = join(root, String(index));
				const isDir = (await stat(from)).isDirectory();
				const files = isDir ? await walk(from) : [from.split(sep).pop()!];
				let kept = 0;
				let last = staged;
				for (const path of files) {
					const info: VendorFileInfo = {
						path,
						file: isDir ? join(from, ...path.split('/')) : from,
					};
					const renamed = input.rename?.(path, info);
					if (renamed === null) continue;
					const dest = renamed ?? path;
					checkDestination(input, path, dest);
					const contents = await readFile(info.file);
					const changed = await input.transform?.(contents, info);
					const target = join(staged, ...dest.split('/'));
					await mkdir(dirname(target), { recursive: true });
					await writeFile(target, changed ?? contents);
					last = target;
					kept += 1;
				}
				// A hook that drops every file would hand the binary an empty
				// input; say so here, where the cause is.
				if (kept === 0)
					throw new Error(
						`estrogen: vendor ${input.from}: rename left no files`,
					);
				// A single file stays a single file, so `to` means what it does
				// without hooks: the file's name, or a directory that exists.
				table.from = isDir ? staged : last;
			}
			tables.push(table);
		}
		const vendorFile = join(root, 'vendor.json');
		await writeFile(vendorFile, JSON.stringify(tables));
		return { vendorFile, cleanup };
	} catch (error) {
		await cleanup();
		throw error;
	}
}
