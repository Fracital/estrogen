// String building, slicing, regular expressions and template literals, the
// shape of templating and URL handling code.
const words = ['alpha', 'beta', 'gamma', 'delta', 'epsilon', 'zeta', 'eta'];

function slug(text) {
	return text
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, '-')
		.replace(/^-|-$/g, '');
}

function render(row) {
	return `<li data-id="${row.id}" class="${row.kind}">${row.title} (${row.tags.join(', ')})</li>`;
}

export function run() {
	let hash = 0;
	for (let i = 0; i < 4500; i++) {
		const title = `${words[i % 7]} ${words[(i * 3) % 7]} Item #${i}!`;
		const row = {
			id: slug(title),
			kind: i % 2 ? 'odd' : 'even',
			title,
			tags: words.slice(i % 5, (i % 5) + 2),
		};
		const html = render(row);
		const parts = html.split('"');
		for (const part of parts) {
			for (let c = 0; c < part.length; c += 7)
				hash = (hash * 33 + part.charCodeAt(c)) | 0;
		}
		if (/gamma.*#\d+/.test(title)) hash ^= i;
		hash = (hash + html.indexOf('</li>') + html.padStart(80, '.').length) | 0;
	}
	return hash;
}
