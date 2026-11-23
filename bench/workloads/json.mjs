// JSON round trips and object traversal: config, API and state code.
function makeTree(depth, breadth, seed) {
	if (depth === 0) return { leaf: true, value: seed % 101, label: `n${seed}` };
	const children = [];
	for (let i = 0; i < breadth; i++)
		children.push(makeTree(depth - 1, breadth, seed * 7 + i));
	return { leaf: false, children, weight: seed % 13, tags: ['a', 'b'] };
}

function sum(node) {
	if (node.leaf) return node.value;
	let total = node.weight;
	for (const child of node.children) total += sum(child);
	return total;
}

export function run() {
	const tree = makeTree(5, 4, 1);
	let total = 0;
	for (let i = 0; i < 8; i++) {
		const text = JSON.stringify(tree);
		const copy = JSON.parse(text);
		total = (total + sum(copy) + text.length) % 1000003;
		const keys = Object.keys(copy).concat(Object.keys(copy.children[0]));
		total += keys.length;
	}
	return total;
}
