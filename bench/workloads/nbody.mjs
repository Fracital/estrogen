// An n-body simulation: floating point arithmetic in tight loops over arrays
// of plain objects.
function bodies() {
	const out = [];
	for (let i = 0; i < 5; i++) {
		out.push({
			x: Math.cos(i) * (i + 1),
			y: Math.sin(i) * (i + 1),
			z: i * 0.1,
			vx: Math.sin(i) * 0.01,
			vy: Math.cos(i) * 0.01,
			vz: 0,
			mass: 1 + i * 0.5,
		});
	}
	return out;
}

function advance(list, dt) {
	for (let i = 0; i < list.length; i++) {
		const a = list[i];
		for (let j = i + 1; j < list.length; j++) {
			const b = list[j];
			const dx = a.x - b.x;
			const dy = a.y - b.y;
			const dz = a.z - b.z;
			const d2 = dx * dx + dy * dy + dz * dz + 0.01;
			const mag = dt / (d2 * Math.sqrt(d2));
			a.vx -= dx * b.mass * mag;
			a.vy -= dy * b.mass * mag;
			a.vz -= dz * b.mass * mag;
			b.vx += dx * a.mass * mag;
			b.vy += dy * a.mass * mag;
			b.vz += dz * a.mass * mag;
		}
	}
	for (const body of list) {
		body.x += dt * body.vx;
		body.y += dt * body.vy;
		body.z += dt * body.vz;
	}
}

function energy(list) {
	let e = 0;
	for (let i = 0; i < list.length; i++) {
		const a = list[i];
		e += 0.5 * a.mass * (a.vx * a.vx + a.vy * a.vy + a.vz * a.vz);
		for (let j = i + 1; j < list.length; j++) {
			const b = list[j];
			const dx = a.x - b.x;
			const dy = a.y - b.y;
			const dz = a.z - b.z;
			e -= (a.mass * b.mass) / Math.sqrt(dx * dx + dy * dy + dz * dz + 0.01);
		}
	}
	return e;
}

export function run() {
	const list = bodies();
	for (let step = 0; step < 48000; step++) advance(list, 0.01);
	return Math.round(energy(list) * 1e6);
}
