// Higher-order functions, closures and array methods: the functional style of
// UI and data code.
function counter(start) {
	let n = start;
	return {
		next: () => ++n,
		add: (k) => (n += k),
		get: () => n,
	};
}

const compose =
	(...fns) =>
	(x) =>
		fns.reduceRight((acc, fn) => fn(acc), x);

export function run() {
	const c = counter(0);
	const inc = (x) => x + 1;
	const dbl = (x) => x * 2;
	const sq = (x) => (x * x) % 10007;
	const pipeline = compose(sq, dbl, inc);
	let total = 0;
	for (let round = 0; round < 300; round++) {
		const values = Array.from({ length: 200 }, (_, i) => i + round);
		total += values
			.map(pipeline)
			.filter((v) => v % 3 !== 0)
			.reduce((acc, v) => (acc + v) % 1000003, 0);
		values.forEach((v) => c.add(v & 3));
		total = (total + c.next() + c.get()) % 1000003;
	}
	return total;
}
