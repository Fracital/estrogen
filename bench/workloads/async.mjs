// Promise chains and async functions: request and service worker code. The
// run is async, so the harness awaits it.
async function fetchLike(i) {
	await null;
	return { status: i % 5 === 0 ? 404 : 200, body: `payload-${i}` };
}

async function handle(i) {
	const res = await fetchLike(i);
	if (res.status !== 200) return 0;
	const text = await Promise.resolve(res.body);
	return text.length;
}

export async function run() {
	let total = 0;
	for (let batch = 0; batch < 300; batch++) {
		const results = await Promise.all(
			Array.from({ length: 50 }, (_, i) => handle(batch * 50 + i)),
		);
		for (const r of results) total += r;
	}
	return total;
}
