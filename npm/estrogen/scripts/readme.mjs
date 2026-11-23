// Write the package README from the repository README, so the npm page shows
// the same page as GitHub. npm resolves no relative path, so every relative
// link points at GitHub and every relative image at raw.githubusercontent.com,
// both at the version's tag (main for a prerelease such as a nightly, which
// has no tag). npm drops <source>, so each <picture> keeps only its <img>,
// the light chart. Runs on prepack; README.md here is generated, not edited.
import { readFileSync, writeFileSync } from 'node:fs';

const repo = 'Fracital/estrogen';
const root = new URL('../../../', import.meta.url);
const pkg = new URL('../', import.meta.url);

const { version } = JSON.parse(
	readFileSync(new URL('package.json', pkg), 'utf8'),
);
const ref = version.includes('-') ? 'main' : `v${version}`;
const blob = `https://github.com/${repo}/blob/${ref}/`;
const raw = `https://raw.githubusercontent.com/${repo}/${ref}/`;

const relative = (url) => !/^(?:[a-z][a-z0-9+.-]*:|#|\/\/)/i.test(url);
const absolute = (url, base) =>
	relative(url) ? base + url.replace(/^\.\//, '') : url;

let text = readFileSync(new URL('README.md', root), 'utf8');
text = text.replace(
	/<picture>[\s\S]*?(<img\b[^>]*>)[\s\S]*?<\/picture>/g,
	'$1',
);
text = text.replace(
	/\b(src|srcset)="([^"]+)"/g,
	(_, attr, url) => `${attr}="${absolute(url, raw)}"`,
);
text = text.replace(
	/\bhref="([^"]+)"/g,
	(_, url) => `href="${absolute(url, blob)}"`,
);
text = text.replace(/(!?)\[([^\]]*)\]\(([^)\s]+)\)/g, (_, bang, label, url) =>
	bang
		? `![${label}](${absolute(url, raw)})`
		: `[${label}](${absolute(url, blob)})`,
);

writeFileSync(new URL('README.md', pkg), text);
console.log(`readme: wrote README.md from the repository README at ${ref}`);
