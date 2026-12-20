// @sysce/estrogen/email: inbound email anti-spam scoring primitives.
export { checkEmailSpam, createEmailSpamGuard } from './score.js';
export type {
	AuthCheckResult,
	EmailCheckInput,
	EmailCheckResult,
	EmailSpamConfig,
	EmailSpamGuard,
	EmailVerdict,
} from './score.js';
