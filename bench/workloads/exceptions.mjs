// Throw, catch and finally on a hot path, plus optional chaining and nullish
// defaults: defensive parsing code.
class ParseError extends Error {
	constructor(at) {
		super(`bad input at ${at}`);
		this.at = at;
	}
}

function parse(text, at) {
	if (text.charCodeAt(at) === 35) throw new ParseError(at);
	return text.charCodeAt(at) - 48;
}

export function run() {
	const input = '0123#5678#9#01234567#89';
	let total = 0;
	let cleanups = 0;
	for (let round = 0; round < 600; round++) {
		for (let i = 0; i < input.length; i++) {
			try {
				total += parse(input, i);
			} catch (error) {
				total += error instanceof ParseError ? error.at : -1;
			} finally {
				cleanups++;
			}
		}
		const config = round % 3 ? { opts: { depth: round % 5 } } : null;
		total += config?.opts?.depth ?? 2;
	}
	return (total + cleanups) % 1000003;
}
