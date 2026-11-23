import { createRequestCloak } from '@sysce/estrogen/cloak/server';
import { defineMiddleware } from 'astro:middleware';

// This intentionally mirrors website2's proposed migration: one key per
// request, one synchronous context and an async encryptText Astro local.
export const onRequest = defineMiddleware(async (context, next) => {
	const cloak = createRequestCloak();
	context.locals.clientKey = cloak.clientKey;
	context.locals.cloakSession = cloak.session;
	context.locals.encryptText = cloak.encryptText;
	context.locals.isMainWebsite = context.url.pathname.startsWith('/main');
	return next();
});
