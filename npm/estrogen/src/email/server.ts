// HTTP handler and server for POST /api/email/check (@sysce/estrogen/email/server).
// Matches the edge-mail anti-spam webhook contract with optional Bearer auth.

import {
	createServer,
	type IncomingMessage,
	type Server,
	type ServerResponse,
} from 'node:http';
import {
	createEmailSpamGuard,
	type EmailCheckInput,
	type EmailSpamConfig,
} from './score.js';

export interface EmailCheckServerOptions extends EmailSpamConfig {
	/** Optional Bearer token required on Authorization header. Falls back to ESTROGEN_EMAIL_AUTH_TOKEN. */
	authToken?: string;
	/** Endpoint path. Default '/api/email/check'. */
	path?: string;
	/** Max request JSON body bytes. Default 65536. */
	maxBodyBytes?: number;
	/** Bind host for startEmailCheckServer. Default '127.0.0.1'. */
	host?: string;
	/** Listen port for startEmailCheckServer. Default ESTROGEN_EMAIL_PORT or 8788. */
	port?: number;
}

const DEFAULT_PATH = '/api/email/check';
const DEFAULT_MAX_BODY_BYTES = 65_536;
const DEFAULT_HOST = '127.0.0.1';
const DEFAULT_PORT = 8788;

function constantTimeEqual(a: string, b: string): boolean {
	if (a.length !== b.length) return false;
	let diff = 0;
	for (let i = 0; i < a.length; i++) {
		diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
	}
	return diff === 0;
}

function resolveAuthToken(explicit?: string): string | undefined {
	if (explicit !== undefined) {
		return explicit.trim() || undefined;
	}
	const envToken = process.env.ESTROGEN_EMAIL_AUTH_TOKEN?.trim();
	return envToken || undefined;
}

function isAuthorized(
	authHeader: string | string[] | undefined | null,
	expectedToken: string | undefined,
): boolean {
	if (!expectedToken) return true;
	const value = Array.isArray(authHeader) ? authHeader[0] : authHeader;
	if (!value || !value.startsWith('Bearer ')) return false;
	const supplied = value.slice('Bearer '.length).trim();
	return constantTimeEqual(supplied, expectedToken);
}

function sendJson(
	res: ServerResponse,
	status: number,
	body: Record<string, unknown>,
): void {
	const payload = JSON.stringify(body);
	res.statusCode = status;
	res.setHeader('content-type', 'application/json; charset=utf-8');
	res.setHeader('cache-control', 'no-store');
	res.end(payload);
}

async function readBody(
	req: IncomingMessage,
	maxBytes: number,
): Promise<string | null> {
	const chunks: Buffer[] = [];
	let total = 0;
	for await (const chunk of req) {
		const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
		total += buf.length;
		if (total > maxBytes) return null;
		chunks.push(buf);
	}
	return Buffer.concat(chunks).toString('utf8');
}

function isObjectRecord(value: unknown): value is Record<string, unknown> {
	return value !== null && typeof value === 'object' && !Array.isArray(value);
}

/**
 * Create a Node HTTP request listener serving POST /api/email/check and
 * GET /healthz with optional Bearer token authentication.
 */
export function createEmailCheckHandler(
	options?: EmailCheckServerOptions,
): (req: IncomingMessage, res: ServerResponse) => Promise<void> {
	const guard = createEmailSpamGuard(options);
	const expectedToken = resolveAuthToken(options?.authToken);
	const checkPath = options?.path ?? DEFAULT_PATH;
	const maxBodyBytes = options?.maxBodyBytes ?? DEFAULT_MAX_BODY_BYTES;

	return async (req: IncomingMessage, res: ServerResponse): Promise<void> => {
		const rawUrl = req.url ?? '/';
		const pathname = rawUrl.split('?', 1)[0];

		if (pathname === '/healthz' && req.method === 'GET') {
			sendJson(res, 200, { ok: true });
			return;
		}
		if (pathname !== checkPath) {
			sendJson(res, 404, { error: 'not found' });
			return;
		}
		if (req.method !== 'POST') {
			sendJson(res, 405, { error: 'method not allowed' });
			return;
		}
		if (!isAuthorized(req.headers.authorization, expectedToken)) {
			sendJson(res, 401, { error: 'unauthorized' });
			return;
		}

		const rawBody = await readBody(req, maxBodyBytes);
		if (rawBody === null) {
			sendJson(res, 413, { error: 'payload too large' });
			return;
		}

		let parsed: unknown;
		try {
			parsed = rawBody ? JSON.parse(rawBody) : {};
		} catch {
			sendJson(res, 400, { error: 'invalid json' });
			return;
		}
		if (!isObjectRecord(parsed)) {
			sendJson(res, 400, { error: 'expected json object' });
			return;
		}

		const result = guard.check(parsed as EmailCheckInput);
		sendJson(res, 200, result as unknown as Record<string, unknown>);
	};
}

/**
 * Web Fetch handler variant for Workers, Deno, Bun, or Astro API routes.
 */
export function createEmailCheckFetchHandler(
	options?: EmailCheckServerOptions,
): (request: Request) => Promise<Response> {
	const guard = createEmailSpamGuard(options);
	const expectedToken = resolveAuthToken(options?.authToken);
	const checkPath = options?.path ?? DEFAULT_PATH;
	const maxBodyBytes = options?.maxBodyBytes ?? DEFAULT_MAX_BODY_BYTES;

	const json = (status: number, body: unknown): Response =>
		new Response(JSON.stringify(body), {
			status,
			headers: {
				'content-type': 'application/json; charset=utf-8',
				'cache-control': 'no-store',
			},
		});

	return async (request: Request): Promise<Response> => {
		const url = new URL(request.url);
		if (url.pathname === '/healthz' && request.method === 'GET') {
			return json(200, { ok: true });
		}
		if (url.pathname !== checkPath) {
			return json(404, { error: 'not found' });
		}
		if (request.method !== 'POST') {
			return json(405, { error: 'method not allowed' });
		}
		if (!isAuthorized(request.headers.get('authorization'), expectedToken)) {
			return json(401, { error: 'unauthorized' });
		}

		const rawBody = await request.text();
		if (Buffer.byteLength(rawBody, 'utf8') > maxBodyBytes) {
			return json(413, { error: 'payload too large' });
		}

		let parsed: unknown;
		try {
			parsed = rawBody ? JSON.parse(rawBody) : {};
		} catch {
			return json(400, { error: 'invalid json' });
		}
		if (!isObjectRecord(parsed)) {
			return json(400, { error: 'expected json object' });
		}

		return json(200, guard.check(parsed as EmailCheckInput));
	};
}

/**
 * Start a loopback Node HTTP server listening for POST /api/email/check.
 */
export function startEmailCheckServer(
	options?: EmailCheckServerOptions,
): Promise<{ server: Server; url: string; close: () => Promise<void> }> {
	const host = options?.host ?? DEFAULT_HOST;
	const envPort = Number(process.env.ESTROGEN_EMAIL_PORT);
	const port =
		options?.port ??
		(Number.isInteger(envPort) && envPort >= 0 ? envPort : DEFAULT_PORT);
	const handler = createEmailCheckHandler(options);

	const server = createServer((req, res) => {
		void handler(req, res).catch(() => {
			if (!res.headersSent) {
				sendJson(res, 500, { error: 'internal error' });
			} else {
				res.end();
			}
		});
	});

	return new Promise((resolve, reject) => {
		server.once('error', reject);
		server.listen(port, host, () => {
			server.off('error', reject);
			const addr = server.address();
			const actualPort = addr && typeof addr === 'object' ? addr.port : port;
			const url = `http://${host}:${actualPort}${options?.path ?? DEFAULT_PATH}`;
			resolve({
				server,
				url,
				close: () =>
					new Promise<void>((res, rej) =>
						server.close((err) => (err ? rej(err) : res())),
					),
			});
		});
	});
}
