// Obfuscate every .mjs file under a directory in place with
// javascript-obfuscator, using one of its shipped presets unchanged. The
// harness times this process the same way it times the estrogen binary.
//
// usage: node bench/jso-build.mjs <dir> <preset> <seed>
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import JavaScriptObfuscator from 'javascript-obfuscator';

const [dir, preset, seed] = process.argv.slice(2);

const walk = (path) =>
	readdirSync(path, { withFileTypes: true }).flatMap((entry) =>
		entry.isDirectory()
			? walk(join(path, entry.name))
			: entry.name.endsWith('.mjs')
				? [join(path, entry.name)]
				: [],
	);

for (const file of walk(dir)) {
	const result = JavaScriptObfuscator.obfuscate(readFileSync(file, 'utf8'), {
		optionsPreset: preset,
		seed,
		sourceType: 'module',
	});
	writeFileSync(file, result.getObfuscatedCode());
}
