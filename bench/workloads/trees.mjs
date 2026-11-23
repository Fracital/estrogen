// Allocation and recursion: build and walk binary trees, plus naive
// recursive fibonacci for raw call overhead.
function build(depth) {
	return depth === 0
		? { l: null, r: null }
		: { l: build(depth - 1), r: build(depth - 1) };
}

function check(node) {
	return node.l === null ? 1 : 1 + check(node.l) + check(node.r);
}

function fib(n) {
	return n < 2 ? n : fib(n - 1) + fib(n - 2);
}

export function run() {
	let total = 0;
	for (let i = 0; i < 120; i++) total += check(build(10));
	return total + fib(22);
}
