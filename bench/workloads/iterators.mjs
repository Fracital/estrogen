// Generators, for-of, spread, destructuring, Map and Set: modern iteration
// code.
function* range(start, end, step = 1) {
	for (let i = start; i < end; i += step) yield i;
}

function* pairs(map) {
	for (const [key, value] of map) yield { key, value };
}

export function run() {
	let total = 0;
	for (let round = 0; round < 120; round++) {
		const map = new Map();
		const seen = new Set();
		for (const i of range(0, 300, 1)) {
			const key = `k${i % 97}`;
			map.set(key, (map.get(key) ?? 0) + i);
			seen.add(i % 41);
		}
		for (const { key, value } of pairs(map))
			total = (total + value + key.length) % 1000003;
		const [first, second, ...rest] = [...seen].sort((a, b) => a - b);
		const { length } = rest;
		total = (total + first + second + length + Math.max(...rest)) % 1000003;
		const merged = { ...{ a: round }, ...{ b: total } };
		total = (total + merged.a + (merged.b & 7)) % 1000003;
	}
	return total;
}
