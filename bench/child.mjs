// Run one benchmark module in a fresh process and print its timings as JSON.
// usage: node bench/child.mjs <module> <iterations> <warmup>
//
// The output goes through references taken before the module loads, and the
// process exits on its own: an obfuscator option such as javascript-obfuscator's
// disableConsoleOutput replaces console methods, and debugProtection leaves an
// interval running, so the module under test can do either and still be timed.
import { performance } from 'node:perf_hooks';
import { pathToFileURL } from 'node:url';

const write = process.stdout.write.bind(process.stdout);
const fail = process.stderr.write.bind(process.stderr);
const exit = process.exit.bind(process);
const [file, iterations = '10', warmup = '3'] = process.argv.slice(2);

const loadStart = performance.now();
const mod = await import(pathToFileURL(file).href);
const loadMs = performance.now() - loadStart;

const firstStart = performance.now();
const checksum = await mod.run();
const firstMs = performance.now() - firstStart;

for (let i = 0; i < Number(warmup); i++) await mod.run();

const samples = [];
for (let i = 0; i < Number(iterations); i++) {
	const start = performance.now();
	const value = await mod.run();
	samples.push(performance.now() - start);
	if (value !== checksum) {
		fail(`checksum changed between runs: ${checksum} then ${value}\n`);
		exit(2);
	}
}

const memory = process.memoryUsage();
write(
	`${JSON.stringify({
		loadMs,
		firstMs,
		samples,
		checksum,
		rss: memory.rss,
		heapUsed: memory.heapUsed,
	})}\n`,
	() => exit(0),
);
