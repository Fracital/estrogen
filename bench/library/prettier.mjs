// A real library as a workload: Prettier's browser build (standalone plus the
// Babel and ESTree plugins, about 610 KB of minified ES modules) formats one
// source file 20 times. The harness copies those files from node_modules next
// to this one and builds the whole directory.
import * as babel from './plugins/babel.mjs';
import * as estree from './plugins/estree.mjs';
import * as prettier from './standalone.mjs';

const source = `const make=(n)=>({b:n,a:n*2});class A extends B{#x=1;static y=[1,2,3];async *gen(){for await(const v of this.items){yield v?.value??null}}}export default function f(a,b){if(a){return b.map((x)=>x*2).filter(Boolean)}else{try{throw new Error(\`bad \${a}\`)}catch{return null}}}`;

export async function run() {
	let hash = 0;
	for (let i = 0; i < 20; i++) {
		const out = await prettier.format(source, {
			parser: 'babel',
			plugins: [babel, estree],
		});
		for (let j = 0; j < out.length; j++)
			hash = (hash * 31 + out.charCodeAt(j)) | 0;
	}
	return hash;
}
