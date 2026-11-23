// Draw the README benchmark charts from bench/run.mjs results. Each chart is
// written twice into the output directory, <name>.svg for a light page and
// <name>-dark.svg for a dark one, then rasterised to PNG at 2x with a headless
// Chromium when one is found (--chrome=path, or Playwright's headless shell).
// The README picks between the two with <picture> and prefers-color-scheme.
//
// usage: node bench/charts.mjs --workloads=results.json --library=library.json
//          [--out=docs/assets/bench] [--chrome=path] [--no-png]
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const args = Object.fromEntries(
	process.argv.slice(2).map((arg) => {
		assert.ok(arg.startsWith('--'), `unknown argument ${arg}`);
		const [key, ...value] = arg.slice(2).split('=');
		return [key, value.length ? value.join('=') : true];
	}),
);
assert.ok(args.workloads, '--workloads=results.json is required');
const workloads = JSON.parse(readFileSync(String(args.workloads), 'utf8'));
const library = args.library
	? JSON.parse(readFileSync(String(args.library), 'utf8'))
	: null;
const outDir = resolve(args.out ?? join(here, '../docs/assets/bench'));
mkdirSync(outDir, { recursive: true });

// The categorical slots of the dataviz reference palette, in their fixed order,
// with the chrome and ink steps for each theme. Both five-slot sets pass the
// palette validator (adjacent CVD and normal-vision floors) on their surface.
const THEMES = {
	light: {
		series: ['#2a78d6', '#eb6834', '#1baf7a', '#eda100', '#e87ba4'],
		surface: '#fcfcfb',
		ink: '#0b0b0b',
		ink2: '#52514e',
		muted: '#898781',
		grid: '#e1e0d9',
		axis: '#c3c2b7',
	},
	dark: {
		series: ['#3987e5', '#d95926', '#199e70', '#c98500', '#d55181'],
		surface: '#1a1a19',
		ink: '#f0efec',
		ink2: '#c3c2b7',
		muted: '#898781',
		grid: '#2c2c2a',
		axis: '#383835',
	},
};
const FONT =
	'system-ui, -apple-system, &quot;Segoe UI&quot;, &quot;Noto Sans&quot;, &quot;Liberation Sans&quot;, sans-serif';

// Every tool variant the harness knows, in legend order. A variant missing
// from the results is left out of the charts, and the colors stay fixed to
// the variant, never to its position among the ones present.
const VARIANTS = [
	['vm', 'estrogen, VM (default)'],
	['literals', 'estrogen, --no-vm'],
	['jso-default', 'javascript-obfuscator, default preset'],
	['jso-medium', 'javascript-obfuscator, medium preset'],
	['jso-high', 'javascript-obfuscator, high preset'],
];
const present = (report) =>
	VARIANTS.map(([key, label], slot) => ({ key, label, slot })).filter(
		({ key }) => report.results[0].variants[key],
	);

const esc = (s) =>
	String(s)
		.replace(/&/g, '&amp;')
		.replace(/</g, '&lt;')
		.replace(/>/g, '&gt;')
		.replace(/"/g, '&quot;');
const fmtRatio = (v) =>
	v >= 100
		? `${v.toFixed(0)}x`
		: v >= 10
			? `${v.toFixed(1)}x`
			: `${v.toFixed(2)}x`;
const fmtNumber = (v, digits = 0) =>
	v.toLocaleString('en-US', {
		minimumFractionDigits: digits,
		maximumFractionDigits: digits,
	});
const geomean = (values) =>
	Math.exp(values.reduce((sum, v) => sum + Math.log(v), 0) / values.length);

class Svg {
	constructor(width, height, theme) {
		this.width = width;
		this.height = height;
		this.t = THEMES[theme];
		this.parts = [];
	}
	add(part) {
		this.parts.push(part);
	}
	text(
		x,
		y,
		s,
		{ size = 13, fill = this.t.ink2, anchor = 'start', weight = 400 } = {},
	) {
		this.add(
			`<text x="${x}" y="${y}" font-size="${size}" fill="${fill}" text-anchor="${anchor}" font-weight="${weight}">${esc(s)}</text>`,
		);
	}
	line(x1, y1, x2, y2, stroke, width = 1, dash = '') {
		this.add(
			`<line x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}" stroke="${stroke}" stroke-width="${width}"${dash ? ` stroke-dasharray="${dash}"` : ''}/>`,
		);
	}
	// A horizontal bar anchored at x0 with a 4px rounded data end.
	bar(x0, y, w, h, fill, tip) {
		const r = Math.min(4, w / 2, h / 2);
		const x1 = x0 + Math.max(w, 1);
		this.add(
			`<path d="M${x0},${y}H${x1 - r}Q${x1},${y} ${x1},${y + r}V${y + h - r}Q${x1},${y + h} ${x1 - r},${y + h}H${x0}Z" fill="${fill}"><title>${esc(tip)}</title></path>`,
		);
	}
	header(title, subtitle) {
		this.text(32, 40, title, { size: 22, fill: this.t.ink, weight: 650 });
		this.text(32, 66, subtitle, { size: 14, fill: this.t.muted });
	}
	legend(y, items) {
		let x = 32;
		let row = y;
		for (const { label, slot } of items) {
			const width = 26 + label.length * 7.4;
			if (x + width > this.width - 24) {
				x = 32;
				row += 24;
			}
			this.add(
				`<rect x="${x}" y="${row - 11}" width="12" height="12" rx="2" fill="${this.t.series[slot]}"/>`,
			);
			this.text(x + 18, row, label, { size: 13, fill: this.t.ink2 });
			x += width + 18;
		}
		return row;
	}
	done() {
		return `<svg xmlns="http://www.w3.org/2000/svg" width="${this.width}" height="${this.height}" viewBox="0 0 ${this.width} ${this.height}" font-family="${FONT}"><rect width="100%" height="100%" fill="${this.t.surface}"/>${this.parts.join('')}</svg>\n`;
	}
}

// A log axis on the 1, 3, 10, 30 sequence, from 1x (or the step below the
// smallest value, when one is under 1x) up to the step above the largest.
// Powers of ten are major ticks; the 3s are dotted.
const logAxis = (min, max, left, width) => {
	const steps = [];
	for (let e = -2; e <= 6; e++) steps.push(10 ** e, 3 * 10 ** e);
	const round = (v) => Number(v.toPrecision(2));
	const bottom = round(
		min >= 1 ? 1 : steps.filter((v) => v <= min * 0.95).at(-1),
	);
	const top = round(steps.find((v) => v >= Math.max(max, 3) * 1.05));
	const ticks = steps
		.map(round)
		.filter((v) => v >= bottom && v <= top)
		.map((v) => ({ v, major: Number.isInteger(Math.log10(v)) }));
	const span = Math.log10(top / bottom);
	return {
		x: (v) => left + (Math.log10(Math.max(v, bottom) / bottom) / span) * width,
		ticks,
		labelMinor: true,
		label: (v) => `${v}x`,
	};
};

// A dashed line at 1x marks native speed on an axis that starts below it.
const nativeLine = (svg, axis, top, bottom) => {
	if (axis.ticks[0].v >= 1) return;
	const x = axis.x(1);
	svg.line(x, top, x, bottom, svg.t.ink2, 1.5, '4 3');
	svg.text(x + 4, top - 4, 'native', { size: 11, fill: svg.t.ink2 });
};
const linearAxis = (max, left, width, format) => {
	const raw = max / 4;
	const mag = 10 ** Math.floor(Math.log10(raw));
	const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => max / s <= 4);
	const top = Math.ceil((max * 1.08) / step) * step;
	const ticks = [];
	for (let v = 0; v <= top + 1e-9; v += step) ticks.push({ v, major: true });
	return { x: (v) => left + (v / top) * width, ticks, label: format };
};

const drawAxis = (svg, axis, top, bottom, unit) => {
	for (const { v, major } of axis.ticks) {
		const x = axis.x(v);
		svg.line(x, top, x, bottom, svg.t.grid, 1, major ? '' : '2 4');
		if (major || axis.labelMinor)
			svg.text(x, bottom + 18, axis.label(v), {
				size: 12,
				fill: svg.t.muted,
				anchor: 'middle',
			});
	}
	svg.line(
		axis.x(axis.ticks[0].v),
		top,
		axis.x(axis.ticks[0].v),
		bottom,
		svg.t.axis,
	);
	if (unit)
		svg.text(axis.x(axis.ticks.at(-1).v), bottom + 36, unit, {
			size: 12,
			fill: svg.t.muted,
			anchor: 'end',
		});
};

// Grouped horizontal bars, one group per workload, on a log axis of the
// steady-state slowdown against native.
function slowdownChart(report, theme) {
	const items = present(report);
	const bar = 12;
	const gap = 2;
	const groupGap = 22;
	const groupHeight = items.length * (bar + gap) - gap;
	const top = 100;
	const plotHeight =
		report.results.length * (groupHeight + groupGap) - groupGap;
	const legendY = top + plotHeight + 70;
	const svg = new Svg(960, legendY + 40, theme);
	const left = 150;
	const width = 960 - left - 60;
	const values = report.results.flatMap((row) =>
		items.map(({ key }) => row.variants[key].runMs / row.variants.native.runMs),
	);
	const axis = logAxis(Math.min(...values), Math.max(...values), left, width);
	svg.header(
		'Steady-state slowdown against native',
		`Median of ${report.runs} processes x ${report.iterations} timed calls, log scale; 1x is native speed`,
	);
	drawAxis(svg, axis, top - 10, top + plotHeight + 8, 'times native run time');
	nativeLine(svg, axis, top - 10, top + plotHeight + 8);
	report.results.forEach((row, g) => {
		const y0 = top + g * (groupHeight + groupGap);
		svg.text(left - 14, y0 + groupHeight / 2 + 5, row.name, {
			size: 14,
			fill: svg.t.ink,
			anchor: 'end',
		});
		items.forEach(({ key, label, slot }, i) => {
			const ratio = row.variants[key].runMs / row.variants.native.runMs;
			const y = y0 + i * (bar + gap);
			const x0 = axis.x(axis.ticks[0].v);
			svg.bar(
				x0,
				y,
				axis.x(ratio) - x0,
				bar,
				svg.t.series[slot],
				`${row.name}, ${label}: ${fmtRatio(ratio)}`,
			);
		});
	});
	svg.legend(legendY, items);
	return svg.done();
}

// Small multiples: one panel per measure, one bar per tool variant, each bar
// labeled with its value. Panels never share an axis.
function panelsChart(title, subtitle, panels, items, theme) {
	const bar = 22;
	const gap = 2;
	const top = 128;
	const plotHeight = items.length * (bar + gap) - gap;
	const legendY = top + plotHeight + 80;
	const svg = new Svg(960, legendY + 40, theme);
	svg.header(title, subtitle);
	const panelWidth = (960 - 64 - (panels.length - 1) * 40) / panels.length;
	panels.forEach((panel, p) => {
		const left = 32 + p * (panelWidth + 40);
		const plotWidth = panelWidth - 64;
		const max = Math.max(
			...items.map(({ key }) => panel.value(key)),
			panel.ref ?? 0,
		);
		const axis =
			panel.scale === 'log'
				? logAxis(
						Math.min(...items.map(({ key }) => panel.value(key))),
						max,
						left,
						plotWidth,
					)
				: linearAxis(max, left, plotWidth, panel.tick);
		svg.text(left, top - 30, panel.title, {
			size: 15,
			fill: svg.t.ink,
			weight: 600,
		});
		drawAxis(svg, axis, top - 12, top + plotHeight + 6, panel.unit);
		if (panel.scale === 'log')
			nativeLine(svg, axis, top - 12, top + plotHeight + 6);
		if (panel.ref !== undefined) {
			const x = axis.x(panel.ref);
			svg.line(x, top - 12, x, top + plotHeight + 6, svg.t.ink2, 1.5, '4 3');
			svg.text(x + 4, top - 16, panel.refLabel, { size: 11, fill: svg.t.ink2 });
		}
		items.forEach(({ key, label, slot }, i) => {
			const value = panel.value(key);
			const y = top + i * (bar + gap);
			const x0 = axis.x(axis.ticks[0].v);
			const w = axis.x(value) - x0;
			svg.bar(
				x0,
				y,
				w,
				bar,
				svg.t.series[slot],
				`${label}: ${panel.format(value)}`,
			);
			svg.text(x0 + w + 6, y + bar / 2 + 4.5, panel.format(value), {
				size: 12,
				fill: svg.t.ink,
			});
		});
	});
	svg.legend(legendY, items);
	return svg.done();
}

function summaryChart(report, theme) {
	const items = present(report);
	const ratio = (key, field) =>
		geomean(
			report.results.map(
				(row) => row.variants[key][field] / row.variants.native[field],
			),
		);
	return panelsChart(
		'The benchmark suite at a glance',
		`Geometric means over ${report.results.length} workloads against native; build time is one run over all ${report.results.length} files`,
		[
			{
				title: 'Slowdown, steady state',
				scale: 'log',
				unit: 'times native',
				value: (key) => ratio(key, 'runMs'),
				format: fmtRatio,
			},
			{
				title: 'Size, gzip',
				scale: 'log',
				unit: 'times native',
				value: (key) => ratio(key, 'gzip'),
				format: fmtRatio,
			},
			{
				title: 'Build time',
				scale: 'linear',
				unit: 'ms',
				tick: (v) => fmtNumber(v),
				value: (key) => report.builds[key],
				format: (v) => `${fmtNumber(v)} ms`,
			},
		],
		items,
		theme,
	);
}

function libraryChart(report, theme) {
	const items = present(report);
	const row = report.results[0];
	const kb = (v) => v / 1024;
	return panelsChart(
		'A real library: Prettier formatting a file',
		`Prettier ${report.libraryVersion ?? ''} standalone with the Babel and ESTree plugins, ${fmtNumber(kb(row.variants.native.bytes))} KB minified; the dashed line is native`,
		[
			{
				title: 'Format 20 times',
				scale: 'linear',
				unit: 'ms',
				tick: (v) => fmtNumber(v),
				value: (key) => row.variants[key].runMs,
				format: (v) => `${fmtNumber(v, v < 100 ? 1 : 0)} ms`,
				ref: row.variants.native.runMs,
				refLabel: 'native',
			},
			{
				title: 'Size, gzip',
				scale: 'linear',
				unit: 'KB',
				tick: (v) => fmtNumber(v),
				value: (key) => kb(row.variants[key].gzip),
				format: (v) => `${fmtNumber(v)} KB`,
				ref: kb(row.variants.native.gzip),
				refLabel: 'native',
			},
			{
				title: 'Build time',
				scale: 'linear',
				unit: 'ms',
				tick: (v) => fmtNumber(v),
				value: (key) => report.builds[key],
				format: (v) => `${fmtNumber(v)} ms`,
			},
		],
		items,
		theme,
	);
}

const findChrome = () => {
	if (args.chrome) return String(args.chrome);
	const cache = join(homedir(), '.cache/ms-playwright');
	if (!existsSync(cache)) return null;
	for (const dir of readdirSync(cache).sort().reverse()) {
		for (const sub of [
			'chrome-linux/headless_shell',
			'chrome-headless-shell-linux64/chrome-headless-shell',
		]) {
			const path = join(cache, dir, sub);
			if (dir.startsWith('chromium_headless_shell') && existsSync(path))
				return path;
		}
	}
	return null;
};

const chrome = args['no-png'] ? null : findChrome();
const charts = { slowdown: slowdownChart, summary: summaryChart };
if (library) charts.library = (theme) => libraryChart(library, theme);
for (const [name, draw] of Object.entries(charts)) {
	for (const theme of ['light', 'dark']) {
		const svg = name === 'library' ? draw(theme) : draw(workloads, theme);
		const base = join(outDir, theme === 'light' ? name : `${name}-dark`);
		writeFileSync(`${base}.svg`, svg);
		if (!chrome) continue;
		const [, w, h] = svg.match(/width="(\d+)" height="(\d+)"/);
		const profile = mkdtempSync(join(tmpdir(), 'estrogen-charts-'));
		try {
			execFileSync(
				chrome,
				[
					'--headless',
					'--disable-gpu',
					'--hide-scrollbars',
					`--user-data-dir=${profile}`,
					`--window-size=${w},${h}`,
					'--force-device-scale-factor=2',
					`--screenshot=${base}.png`,
					`file://${base}.svg`,
				],
				{ stdio: 'ignore', timeout: 60000 },
			);
		} finally {
			rmSync(profile, { recursive: true, force: true });
		}
	}
	process.stderr.write(`${name}: ${join(outDir, name)}{,-dark}.svg\n`);
}
if (!chrome && !args['no-png'])
	process.stderr.write('no headless Chromium found; wrote SVG only\n');
