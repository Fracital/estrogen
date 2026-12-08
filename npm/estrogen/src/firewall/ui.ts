// 1:1 security verification widget (ported from eli.gift/recycle captcha.css
// and captcha.html) and full-page interstitial layout with Ray ID footer.

import {
	createInteractionTracker,
	detectBot,
	type BotDetectionResult,
	type InteractionTelemetry,
} from './detect.js';
import { solvePow, type PowSolution } from './pow.js';
import { generateRayId } from './ray.js';

export type FirewallTheme = 'dark' | 'light' | 'auto';
export type FirewallMode = 'managed' | 'interactive';
export type FirewallStatus = 'idle' | 'verifying' | 'success' | 'failed';

export interface FirewallChallengePayload {
	rayId: string;
	nonce: string;
	difficulty: number;
	issuedAt: number;
	expiresAt: number;
	signature: string;
}

export interface FirewallVerificationResult {
	ok: boolean;
	rayId: string;
	detection: BotDetectionResult;
	pow?: PowSolution;
	interaction?: InteractionTelemetry;
	serverResponse?: unknown;
}

export interface FirewallWidgetMarkupOptions {
	status?: FirewallStatus;
	theme?: FirewallTheme;
	brandName?: string;
	privacyUrl?: string;
	helpUrl?: string;
	verifyLabel?: string;
	verifyingLabel?: string;
	successLabel?: string;
	failedLabel?: string;
}

export interface FirewallInterstitialMarkupOptions extends FirewallWidgetMarkupOptions {
	siteName?: string;
	siteIconUrl?: string;
	heading?: string;
	message?: string;
	rayId: string;
}

export interface MountFirewallOptions extends FirewallWidgetMarkupOptions {
	/** 'managed' runs silent checks first (screenshot flow); 'interactive' shows checkbox first. */
	mode?: FirewallMode;
	/** Optional server-issued signed challenge. When omitted, a local Ray ID + PoW nonce are generated. */
	challenge?: FirewallChallengePayload;
	/** Local PoW difficulty when no server challenge is provided. Default 12. */
	difficulty?: number;
	/** Optional server verify endpoint (POST JSON). */
	verifyUrl?: string;
	/** Minimum time in ms to display the verifying spinner so transitions feel natural. Default 600. */
	minVerifyMs?: number;
	/** Reload the page automatically after server verification succeeds. Default false. */
	reloadOnSuccess?: boolean;
	onVerified?: (result: FirewallVerificationResult) => void;
	onFailed?: (result: FirewallVerificationResult) => void;
}

export interface FirewallHandle {
	rayId: string;
	getStatus(): FirewallStatus;
	retry(): void;
	destroy(): void;
}

export function escapeHtml(str: string): string {
	return str
		.replace(/&/g, '&amp;')
		.replace(/</g, '&lt;')
		.replace(/>/g, '&gt;')
		.replace(/"/g, '&quot;')
		.replace(/'/g, '&#39;');
}

/** Default gopher SVG icon from eli.gift/recycle for the widget branding corner. */
export const DEFAULT_BRAND_SVG =
	'<svg class="efw-brand-icon" xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32.000001" aria-hidden="true">' +
	'<g transform="translate(0,-1020.3622)">' +
	'<ellipse fill="#384e54" cx="-907.35657" cy="479.90009" rx="3.5793996" ry="3.8207953" transform="matrix(-0.49169095,-0.87076978,-0.87076978,0.49169095,0,0)" />' +
	'<ellipse transform="matrix(0.49169095,-0.87076978,0.87076978,0.49169095,0,0)" ry="3.8207953" rx="3.5793996" cy="507.8461" cx="-891.57654" fill="#384e54" />' +
	'<path fill="#384e54" d="m 16.091693,1021.3642 c -1.105749,0.01 -2.210341,0.049 -3.31609,0.09 C 6.8422558,1021.6738 2,1026.3942 2,1032.3622 c 0,2.9786 0,13 0,20 l 28,0 c 0,-8 0,-16 0,-20 0,-5.9683 -4.667345,-10.4912 -10.59023,-10.908 -1.10575,-0.078 -2.212328,-0.099 -3.318077,-0.09 z" />' +
	'<path d="m 4.6078867,1025.0462 c 0.459564,0.2595 1.818262,1.2013 1.980983,1.648 0.183401,0.5035 0.159385,1.0657 -0.114614,1.551 -0.346627,0.6138 -1.005341,0.9487 -1.696421,0.9365 -0.339886,-0.01 -1.720283,-0.6372 -2.042561,-0.8192 -0.97754,-0.5519 -1.350795,-1.7418 -0.833686,-2.6576 0.517109,-0.9158 1.728749,-1.2107 2.706299,-0.6587 z" fill="#76e1fe" />' +
	'<rect fill="#000000" width="3.0866659" height="3.5313663" x="14.406213" y="1035.6842" ry="0.62426329" />' +
	'<path fill="#76e1fe" d="m 16,1023.3622 c -9,0 -12,3.7153 -12,9 l 0,20 24,0 c -0.04889,-7.3562 0,-18 0,-20 0,-5.2848 -3,-9 -12,-9 z" />' +
	'<path fill="#76e1fe" d="m 27.074073,1025.0462 c -0.45957,0.2595 -1.818257,1.2013 -1.980979,1.648 -0.183401,0.5035 -0.159384,1.0657 0.114614,1.551 0.346627,0.6138 1.005335,0.9487 1.696415,0.9365 0.33988,-0.01 1.72029,-0.6372 2.04256,-0.8192 0.97754,-0.5519 1.35079,-1.7418 0.83369,-2.6576 -0.51711,-0.9158 -1.72876,-1.2107 -2.7063,-0.6587 z" />' +
	'<circle fill="#ffffff" cx="21.175734" cy="1030.3542" r="4.6537542" />' +
	'<circle r="4.8316345" cy="1030.3542" cx="10.339486" fill="#ffffff" />' +
	'<rect fill="#000000" width="3.6673687" height="4.1063409" x="14.115863" y="1035.9174" ry="0.72590536" />' +
	'<rect ry="0.72590536" y="1035.2253" x="14.115863" height="4.1063409" width="3.6673687" fill="#fffcfb" />' +
	'<path fill="#000000" d="m 19.999735,1036.5289 c 0,0.838 -0.871228,1.2682 -2.144766,1.1659 -0.02366,0 -0.04795,-0.6004 -0.254147,-0.5832 -0.503669,0.042 -1.095902,-0.02 -1.685964,-0.02 -0.612939,0 -1.206342,0.1826 -1.68549,0.017 -0.110233,-0.038 -0.178298,0.5838 -0.261532,0.5816 -1.243685,-0.033 -2.078803,-0.3383 -2.078803,-1.1618 0,-1.2118 1.815635,-2.1941 4.055351,-2.1941 2.239704,0 4.055351,0.9823 4.055351,2.1941 z" />' +
	'<path d="m 19.977414,1035.7004 c 0,0.5685 -0.433659,0.8554 -1.138091,1.0001 -0.291933,0.06 -0.630371,0.096 -1.003719,0.1166 -0.56405,0.032 -1.207782,0.031 -1.89122,0.031 -0.672834,0 -1.307182,0 -1.864904,-0.029 -0.306268,-0.017 -0.589429,-0.043 -0.843164,-0.084 -0.813833,-0.1318 -1.324962,-0.417 -1.324962,-1.0344 0,-1.1601 1.805642,-2.1006 4.03303,-2.1006 2.227377,0 4.03303,0.9405 4.03303,2.1006 z" fill="#c38c74" />' +
	'<ellipse cy="1033.8501" cx="15.944382" fill="#23201f" rx="2.0801733" ry="1.343747" />' +
	'<circle fill="#171311" cx="12.414201" cy="1030.3542" r="1.9630634" />' +
	'<circle r="1.9630634" cy="1030.3542" cx="23.110121" fill="#171311" />' +
	'<path d="m 5.0055377,1027.2727 c -1.170435,-1.0835 -2.026973,-0.7721 -2.044172,-0.7463" fill="none" stroke="#384e54" stroke-width="0.39730874" stroke-linecap="round" />' +
	'<path fill="none" stroke="#384e54" stroke-width="0.39730874" stroke-linecap="round" d="m 4.3852457,1026.9152 c -1.158557,0.036 -1.346704,0.6303 -1.33881,0.6523" />' +
	'<path fill="none" stroke="#384e54" stroke-width="0.39730874" stroke-linecap="round" d="m 26.630533,1027.1724 c 1.17043,-1.0835 2.02697,-0.7721 2.04417,-0.7463" />' +
	'<path d="m 27.321773,1026.673 c 1.15856,0.036 1.3467,0.6302 1.3388,0.6522" fill="none" stroke="#384e54" stroke-width="0.39730874" stroke-linecap="round" />' +
	'</g></svg>';

/** Default site icon SVG shown beside the hostname on the full-page interstitial. */
export const DEFAULT_SITE_ICON_SVG =
	'<svg class="efw-site-icon" viewBox="0 0 24 24" fill="none" aria-hidden="true">' +
	'<path d="M12 2L4 5.5v6.09c0 5.05 3.41 9.76 8 10.91 4.59-1.15 8-5.86 8-10.91V5.5L12 2z" stroke="currentColor" stroke-width="1.8"/>' +
	'<circle cx="12" cy="11.5" r="2.2" fill="currentColor"/>' +
	'</svg>';

/**
 * Widget stylesheet ported 1:1 from eli.gift/recycle captcha.css with both
 * dark-mode (matching the interstitial screenshot) and light-mode tokens.
 */
export const FIREWALL_WIDGET_CSS = `
.efw-widget {
  position: relative;
  display: inline-block;
}
.efw-box {
  background-color: var(--efw-box-bg, #232323);
  border: 1px solid var(--efw-box-border, #797979);
  border-radius: 0;
  box-sizing: border-box;
  display: flex;
  width: 300px;
  height: 65px;
  user-select: none;
  padding: 10px 15px;
  gap: 7px;
  justify-content: space-between;
  align-items: center;
  color: var(--efw-box-fg, #ffffff);
  font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, "Noto Sans", sans-serif;
  font-size: 14px;
  font-weight: 400;
  font-style: normal;
}
.efw-theme-light .efw-box,
.efw-box.efw-theme-light {
  --efw-box-bg: #fafafa;
  --efw-box-border: #e0e0e0;
  --efw-box-fg: #232323;
  --efw-cb-bg: #ffffff;
  --efw-cb-border: #6d6d6d;
  --efw-brand-muted: #555555;
}
.efw-theme-dark .efw-box,
.efw-box.efw-theme-dark {
  --efw-box-bg: #232323;
  --efw-box-border: #797979;
  --efw-box-fg: #ffffff;
  --efw-cb-bg: #232323;
  --efw-cb-border: #999999;
  --efw-brand-muted: #d9d9d9;
}
.efw-box .efw-cb-container {
  align-items: center;
  display: none;
  gap: 12px;
}
.efw-box[data-status="idle"] .efw-status-idle,
.efw-box[data-status="verifying"] .efw-status-verifying,
.efw-box[data-status="success"] .efw-status-success,
.efw-box[data-status="failed"] .efw-status-failed {
  display: flex;
}
.efw-box .efw-cb-c {
  align-items: center;
  cursor: pointer;
  display: flex;
  text-align: left;
}
.efw-box .efw-cb-lb {
  display: grid;
  place-items: center;
  cursor: pointer;
}
.efw-box .efw-cb-lb input {
  cursor: pointer;
  grid-area: 1/1;
  height: 24px;
  margin: 0;
  opacity: 0;
  width: 24px;
  z-index: 2;
}
.efw-box .efw-cb-lb .efw-cb-i {
  animation: efw-scale-up-center 0.4s cubic-bezier(0.55, 0.085, 0.68, 0.53) both;
  background: var(--efw-cb-bg, #1c1c1c);
  border: 2px solid var(--efw-cb-border, #8a8a8a);
  border-radius: 3px;
  box-sizing: border-box;
  grid-area: 1/1;
  height: 24px;
  position: relative;
  transition: all 0.1s ease-in;
  width: 24px;
  z-index: 1;
}
.efw-box .efw-cb-lb input:active ~ .efw-cb-i,
.efw-box .efw-cb-lb input:focus ~ .efw-cb-i {
  border: 2px solid #c44d0e;
}
.efw-box .efw-cb-lb input:checked ~ .efw-cb-i {
  background-color: #ffffff;
  border-radius: 5px;
  opacity: 1;
  transform: rotate(0deg) scale(1);
}
.efw-box .efw-cb-lb .efw-cb-i::after {
  border-radius: 5px;
  content: "";
  position: absolute;
}
.efw-box .efw-cb-lb input:checked ~ .efw-cb-i::after {
  border: solid #c44d0e;
  border-radius: 0;
  border-width: 0 4px 4px 0;
  height: 12px;
  left: 5px;
  top: 0;
  transform: rotate(45deg) scale(1);
  width: 6px;
}
.efw-box .efw-cb-lb .efw-cb-lb-t {
  grid-column: 2;
  margin-left: 10px;
  white-space: nowrap;
}
.efw-box .efw-verifying-text,
.efw-box .efw-success-text,
.efw-box .efw-fail-text {
  white-space: nowrap;
}
.efw-box .efw-spinner-i {
  animation: efw-spin 5s linear infinite;
  display: flex;
  height: 30px;
  width: 30px;
}
.efw-box .efw-circle {
  stroke-width: 3px;
  stroke-linecap: round;
  stroke: #038127;
  stroke-dasharray: 0, 100, 0;
  stroke-dashoffset: 200;
  stroke-miterlimit: 1;
  stroke-linejoin: round;
}
.efw-box .efw-success-i,
.efw-box .efw-fail-i {
  border-radius: 50%;
  display: flex;
  height: 30px;
  width: 30px;
  stroke-width: 1px;
  fill: #f8f8f8;
  stroke: #f8f8f8;
  stroke-miterlimit: 10;
}
.efw-box .efw-success-i {
  animation: efw-scale-up-center 0.3s cubic-bezier(0.55, 0.085, 0.68, 0.53) both;
  stroke-width: 6px;
  box-shadow: inset 0 0 0 #038127;
}
.efw-box .efw-success-circle {
  fill: #038127;
  stroke: #038127;
}
.efw-box .efw-p1 {
  fill: none;
  stroke: #ffffff;
  stroke-dasharray: 242;
  stroke-dashoffset: 242;
  animation: efw-stroke 0.4s cubic-bezier(0.65, 0, 0.45, 1) forwards;
  animation-delay: 0.25s;
}
.efw-box .efw-success-text {
  animation: efw-fade-in 0.8s forwards;
  opacity: 0;
}
.efw-box .efw-fail-i {
  animation: efw-scale-up-center 0.6s cubic-bezier(0.55, 0.085, 0.68, 0.53) both, efw-fillfail 0.4s ease-in-out 0.2s forwards;
  box-shadow: inset 0 0 0 #de1303;
}
.efw-box .efw-failure-circle {
  fill: #de1303;
  stroke: #de1303;
}
.efw-box .efw-failure-cross {
  fill: #ffffff;
  stroke: none;
  animation: efw-fade-in 0.2s ease-out 0.3s backwards;
}
.efw-box .efw-branding {
  display: inline-flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
  flex-shrink: 0;
}
.efw-box .efw-brand-row {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.efw-box .efw-brand-icon {
  width: 32px;
  height: 32px;
  display: block;
}
.efw-box .efw-brand-name {
  font-size: 9px;
  font-weight: 700;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  color: var(--efw-box-fg, #ffffff);
  line-height: 1;
}
.efw-box .efw-brand-links {
  font-size: 9px;
  color: var(--efw-brand-muted, #d9d9d9);
  display: inline-flex;
  gap: 4px;
  line-height: 1.1;
}
.efw-box .efw-brand-links a {
  color: inherit;
  text-decoration: underline;
}
@keyframes efw-spin {
  to { transform: rotate(1turn); }
}
@keyframes efw-stroke {
  to { stroke-dashoffset: 0; }
}
@keyframes efw-scale-up-center {
  0% { transform: scale(0.01); }
  to { transform: scale(1); }
}
@keyframes efw-fade-in {
  0% { opacity: 0; }
  to { opacity: 1; }
}
@keyframes efw-fillfail {
  to { box-shadow: inset 0 30px 0 0 #de1303; }
}
`.trim();

/**
 * Full-page security verification interstitial stylesheet matching the dark
 * verification layout with Ray ID footer (plus light theme support).
 */
export const FIREWALL_PAGE_CSS = `
*{box-sizing:border-box;margin:0;padding:0}
html{line-height:1.15;-webkit-text-size-adjust:100%;color:#313131;font-family:system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Helvetica Neue",Arial,"Noto Sans",sans-serif,"Apple Color Emoji","Segoe UI Emoji","Segoe UI Symbol","Noto Color Emoji"}
body{display:flex;flex-direction:column;height:100vh;min-height:100vh}
.efw-page {
  flex: 1;
  min-height: 100vh;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  background-color: #000000;
  color: #d9d9d9;
}
.efw-page.efw-theme-light {
  background-color: #ffffff;
  color: #313131;
}
@media (prefers-color-scheme: light) {
  .efw-page.efw-theme-auto {
    background-color: #ffffff;
    color: #313131;
  }
  .efw-page.efw-theme-auto .efw-box {
    --efw-box-bg: #fafafa;
    --efw-box-border: #e0e0e0;
    --efw-box-fg: #232323;
    --efw-cb-bg: #ffffff;
    --efw-cb-border: #6d6d6d;
    --efw-brand-muted: #555555;
  }
  .efw-page.efw-theme-auto .efw-site-title,
  .efw-page.efw-theme-auto .efw-heading {
    color: #313131;
  }
  .efw-page.efw-theme-auto .efw-footer {
    border-top-color: #d9d9d9;
    color: #313131;
  }
}
.efw-main-wrapper {
  flex: 1;
}
.efw-main {
  margin: 8rem auto;
  padding: 0 1.5rem;
  max-width: 60rem;
}
@media (width <= 720px) {
  .efw-main {
    margin-top: 4rem;
  }
}
.efw-header {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  margin-bottom: 1rem;
}
.efw-site-icon {
  width: 2rem;
  height: 2rem;
  flex-shrink: 0;
  border-radius: 4px;
  color: #ffffff;
}
.efw-page.efw-theme-light .efw-site-icon {
  color: #313131;
}
.efw-site-title {
  margin: 0;
  font-size: 2.5rem;
  font-weight: 500;
  line-height: 1.2;
  color: #ffffff;
}
.efw-page.efw-theme-light .efw-site-title {
  color: #313131;
}
.efw-heading {
  margin: 0 0 1rem;
  font-size: 1.5rem;
  font-weight: 500;
  line-height: 1.3;
  color: #ffffff;
}
.efw-page.efw-theme-light .efw-heading {
  color: #313131;
}
.efw-message {
  margin: 0 0 2.25rem;
  font-size: 1rem;
  line-height: 1.5;
  max-width: 52rem;
  color: #d9d9d9;
}
.efw-page.efw-theme-light .efw-message {
  color: #313131;
}
.efw-footer-wrap {
  width: 100%;
  max-width: 60rem;
  margin: 0 auto;
  padding: 0 1.5rem 1.75rem;
}
.efw-footer {
  padding-top: 1.25rem;
  border-top: 1px solid #d9d9d9;
  text-align: center;
  font-size: 0.78rem;
  line-height: 1.8;
  color: #d9d9d9;
}
.efw-page.efw-theme-light .efw-footer {
  border-top-color: #d9d9d9;
  color: #313131;
}
.efw-footer-sep {
  margin: 0 0.4rem;
  font-weight: 700;
}
.efw-footer a {
  color: #4da3ff;
  text-decoration: underline;
}
.efw-page.efw-theme-light .efw-footer a {
  color: #0051c3;
}
#challenge-error-text {
  background-image: url("data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIzMiIgaGVpZ2h0PSIzMiIgZmlsbD0ibm9uZSI+PHBhdGggZmlsbD0iI0IyMEYwMyIgZD0iTTE2IDNhMTMgMTMgMCAxIDAgMTMgMTNBMTMuMDE1IDEzLjAxNSAwIDAgMCAxNiAzbTAgMjRhMTEgMTEgMCAxIDEgMTEtMTEgMTEuMDEgMTEuMDEgMCAwIDEtMTEgMTEiLz48cGF0aCBmaWxsPSIjQjIwRjAzIiBkPSJNMTcuMDM4IDE4LjYxNUgxNC44N0wxNC41NjMgOS41aDIuNzgzem0tMS4wODQgMS40MjdxLjY2IDAgMS4wNTcuMzg4LjQwNy4zODkuNDA3Ljk5NCAwIC41OTYtLjQwNy45ODQtLjM5Ny4zOS0xLjA1Ny4zODktLjY1IDAtMS4wNTYtLjM4OS0uMzk4LS4zODktLjM5OC0uOTg0IDAtLjU5Ny4zOTgtLjk4NS40MDYtLjM5NyAxLjA1Ni0uMzk3Ii8+PC9zdmc+");
  background-repeat: no-repeat;
  background-size: contain;
  padding-left: 34px;
  display: inline-block;
  line-height: 32px;
}
`.trim();

/** Render the 300x65 verification widget HTML. */
export function renderWidgetMarkup(opts?: FirewallWidgetMarkupOptions): string {
	const status = opts?.status ?? 'verifying';
	const theme = opts?.theme ?? 'dark';
	const brandName = escapeHtml(opts?.brandName ?? 'Estrogen');
	const verifyLabel = escapeHtml(opts?.verifyLabel ?? 'Verify you are human');
	const verifyingLabel = escapeHtml(opts?.verifyingLabel ?? 'Verifying...');
	const successLabel = escapeHtml(opts?.successLabel ?? 'Success!');
	const failedLabel = escapeHtml(opts?.failedLabel ?? 'Verification failed');

	const links: string[] = [];
	if (opts?.privacyUrl) {
		links.push(
			`<a href="${escapeHtml(opts.privacyUrl)}" rel="noopener noreferrer" target="_blank">Privacy</a>`,
		);
	}
	if (opts?.helpUrl) {
		links.push(
			`<a href="${escapeHtml(opts.helpUrl)}" rel="noopener noreferrer" target="_blank">Help</a>`,
		);
	}
	const linksHtml =
		links.length > 0
			? `<div class="efw-brand-links">${links.join('<span>&middot;</span>')}</div>`
			: '';

	return (
		`<div class="efw-widget efw-theme-${escapeHtml(theme)}">` +
		`<div class="efw-box efw-theme-${escapeHtml(theme)}" data-status="${escapeHtml(status)}" tabindex="-1">` +
		`<div class="efw-cb-container efw-status-idle">` +
		`<div class="efw-cb-c" role="group" aria-label="${verifyLabel}">` +
		`<label class="efw-cb-lb"><input type="checkbox" class="efw-checkbox" /><span class="efw-cb-i"></span><span class="efw-cb-lb-t">${verifyLabel}</span></label>` +
		`</div></div>` +
		`<div class="efw-cb-container efw-status-verifying" role="status" aria-live="polite">` +
		`<div class="efw-spinner-container">` +
		`<svg class="efw-spinner-i" viewBox="0 0 30 30" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">` +
		`<line x1="15" x2="15" y1="1.5" y2="5.5" class="efw-circle"></line>` +
		`<line x1="24.5459" x2="24.5459" y1="5.45405" y2="10.45405" transform="rotate(45 24.5459 5.45405)" class="efw-circle"></line>` +
		`<line x1="28.5" x2="28.5" y1="15" y2="20" transform="rotate(90 28.5 15)" class="efw-circle"></line>` +
		`<line x1="24.5459" x2="24.5459" y1="24.546" y2="29.546" transform="rotate(135 24.5459 24.546)" class="efw-circle"></line>` +
		`<line x1="15" x2="15" y1="28.5" y2="33.5" transform="rotate(180 15 28.5)" class="efw-circle"></line>` +
		`<line x1="5.4541" x2="5.4541" y1="24.5459" y2="29.5459" transform="rotate(-135 5.4541 24.5459)" class="efw-circle"></line>` +
		`<line x1="1.5" x2="1.5" y1="15" y2="20" transform="rotate(-90 1.5 15)" class="efw-circle"></line>` +
		`<line x1="5.45408" x2="5.45408" y1="5.45404" y2="10.45404" transform="rotate(-45 5.45408 5.45404)" class="efw-circle"></line>` +
		`</svg></div>` +
		`<div class="efw-verifying-msg"><span class="efw-verifying-text">${verifyingLabel}</span></div>` +
		`</div>` +
		`<div class="efw-cb-container efw-status-success" role="status" aria-live="polite">` +
		`<svg class="efw-success-i" viewBox="0 0 52 52" aria-hidden="true">` +
		`<circle class="efw-success-circle" cx="26" cy="26" r="25"></circle>` +
		`<path class="efw-p1" d="m13,26l9.37,9l17.63,-18"></path>` +
		`</svg><span class="efw-success-text">${successLabel}</span>` +
		`</div>` +
		`<div class="efw-cb-container efw-status-failed" role="alert">` +
		`<svg class="efw-fail-i" viewBox="0 0 30 30" aria-hidden="true">` +
		`<circle class="efw-failure-circle" cx="15" cy="15" r="15"></circle>` +
		`<path class="efw-failure-cross" d="M15.9288 16.2308H13.4273L13.073 7H16.2832L15.9288 16.2308ZM14.6781 19.1636C15.1853 19.1636 15.5918 19.3129 15.8976 19.6117C16.2103 19.9105 16.3666 20.2927 16.3666 20.7583C16.3666 21.2169 16.2103 21.5956 15.8976 21.8944C15.5918 22.1932 15.1853 22.3425 14.6781 22.3425C14.1778 22.3425 13.7713 22.1932 13.4586 21.8944C13.1529 21.5956 13 21.2169 13 20.7583C13 20.2997 13.1529 19.921 13.4586 19.6222C13.7713 19.3164 14.1778 19.1636 14.6781 19.1636Z"></path>` +
		`</svg><div class="efw-failure-msg"><span class="efw-fail-text">${failedLabel}</span></div>` +
		`</div>` +
		`<div class="efw-branding">${DEFAULT_BRAND_SVG}${linksHtml}</div>` +
		`</div></div>`
	);
}

/** Render the full-page security verification interstitial HTML fragment. */
export function renderInterstitialMarkup(
	opts: FirewallInterstitialMarkupOptions,
): string {
	const theme = opts.theme ?? 'dark';
	const siteName = escapeHtml(opts.siteName ?? 'this site');
	const heading = escapeHtml(
		opts.heading ?? 'Performing security verification',
	);
	const message = escapeHtml(
		opts.message ??
			'This website uses a security service to protect against malicious bots. This page is displayed while the website verifies you are not a bot.',
	);
	const brandName = escapeHtml(opts.brandName ?? 'Estrogen');
	const rayId = escapeHtml(opts.rayId);
	const iconHtml = opts.siteIconUrl
		? `<img class="efw-site-icon" src="${escapeHtml(opts.siteIconUrl)}" alt="" width="32" height="32" />`
		: DEFAULT_SITE_ICON_SVG;
	const privacyPart = opts.privacyUrl
		? `<span class="efw-footer-sep">|</span><a href="${escapeHtml(opts.privacyUrl)}" rel="noopener noreferrer" target="_blank">Privacy</a>`
		: '';

	return (
		`<div class="efw-page efw-theme-${escapeHtml(theme)}">` +
		`<div class="efw-main-wrapper" role="main"><div class="efw-main">` +
		`<div class="efw-header">${iconHtml}<h1 class="efw-site-title">${siteName}</h1></div>` +
		`<h2 class="efw-heading">${heading}</h2>` +
		`<p class="efw-message">${message}</p>` +
		`<div class="efw-widget-slot">${renderWidgetMarkup(opts)}</div>` +
		`<noscript><div class="efw-heading" style="margin-top:1.5rem"><span id="challenge-error-text">Enable JavaScript and cookies to continue</span></div></noscript>` +
		`</div></div>` +
		`<div class="efw-footer-wrap"><footer class="efw-footer">` +
		`<div>Ray ID: <span class="efw-ray">${rayId}</span></div>` +
		`<div>Performance and Security by <span>${brandName}</span>${privacyPart}</div>` +
		`</footer></div></div>`
	);
}

const STYLE_ELEMENT_ID = 'estrogen-firewall-styles';

function ensureStyles(doc: Document, includePage: boolean): void {
	let styleEl = doc.getElementById(STYLE_ELEMENT_ID);
	const css = includePage
		? `${FIREWALL_WIDGET_CSS}\n${FIREWALL_PAGE_CSS}`
		: FIREWALL_WIDGET_CSS;
	if (!styleEl) {
		styleEl = doc.createElement('style');
		styleEl.id = STYLE_ELEMENT_ID;
		styleEl.textContent = css;
		(doc.head ?? doc.documentElement).appendChild(styleEl);
	} else if (includePage && !styleEl.textContent?.includes('.efw-page')) {
		styleEl.textContent = css;
	}
}

/**
 * Mount the interactive or managed firewall widget into `container`, running
 * real browser bot detection + SHA-256 PoW and optional server submission.
 */
export function mountFirewall(
	container: HTMLElement,
	opts?: MountFirewallOptions,
): FirewallHandle {
	const doc = container.ownerDocument ?? document;
	ensureStyles(doc, false);

	const mode: FirewallMode = opts?.mode ?? 'managed';
	const rayId = opts?.challenge?.rayId ?? generateRayId();
	const nonce = opts?.challenge?.nonce ?? generateRayId();
	const difficulty = opts?.challenge?.difficulty ?? opts?.difficulty ?? 12;
	const minVerifyMs = opts?.minVerifyMs ?? 600;

	let status: FirewallStatus = mode === 'managed' ? 'verifying' : 'idle';
	let destroyed = false;
	let inFlight = false;
	let abortController: AbortController | undefined;

	container.innerHTML = renderWidgetMarkup({ ...opts, status });
	const box = container.querySelector('.efw-box') as HTMLElement | null;
	const checkbox = container.querySelector(
		'.efw-checkbox',
	) as HTMLInputElement | null;
	const tracker = createInteractionTracker(doc);

	const setStatus = (next: FirewallStatus): void => {
		status = next;
		box?.setAttribute('data-status', next);
	};

	const runVerification = async (
		interaction?: InteractionTelemetry,
	): Promise<void> => {
		if (destroyed || inFlight) return;
		inFlight = true;
		abortController?.abort();
		abortController = new AbortController();
		setStatus('verifying');

		const startedAt = Date.now();
		try {
			const detection = await detectBot({ interaction });
			if (destroyed) return;

			if (detection.verdict === 'bot') {
				const wait = Math.max(0, minVerifyMs - (Date.now() - startedAt));
				if (wait > 0) await new Promise((r) => setTimeout(r, wait));
				if (destroyed) return;
				setStatus('failed');
				opts?.onFailed?.({ ok: false, rayId, detection, interaction });
				return;
			}

			// In managed mode, escalate suspect environments to an interactive
			// trusted-click challenge rather than silently passing.
			if (
				mode === 'managed' &&
				!interaction &&
				detection.verdict === 'suspect'
			) {
				const wait = Math.max(0, minVerifyMs - (Date.now() - startedAt));
				if (wait > 0) await new Promise((r) => setTimeout(r, wait));
				if (destroyed) return;
				if (checkbox) checkbox.checked = false;
				setStatus('idle');
				return;
			}

			const pow = await solvePow(rayId, nonce, difficulty, {
				signal: abortController.signal,
			});
			if (destroyed) return;

			let serverResponse: unknown;
			if (opts?.verifyUrl) {
				const res = await fetch(opts.verifyUrl, {
					method: 'POST',
					credentials: 'same-origin',
					headers: { 'content-type': 'application/json' },
					body: JSON.stringify({
						rayId,
						nonce,
						counter: pow.counter,
						difficulty,
						issuedAt: opts.challenge?.issuedAt,
						expiresAt: opts.challenge?.expiresAt,
						signature: opts.challenge?.signature,
						verdict: detection.verdict,
						score: detection.score,
						signalsHash: detection.signalsHash,
						elapsedMs: pow.elapsedMs,
						trusted: interaction ? interaction.trusted : true,
					}),
				});
				serverResponse = await res.json().catch(() => undefined);
				if (!res.ok) {
					setStatus('failed');
					opts?.onFailed?.({
						ok: false,
						rayId,
						detection,
						pow,
						interaction,
						serverResponse,
					});
					return;
				}
			}

			const wait = Math.max(0, minVerifyMs - (Date.now() - startedAt));
			if (wait > 0) await new Promise((r) => setTimeout(r, wait));
			if (destroyed) return;

			setStatus('success');
			opts?.onVerified?.({
				ok: true,
				rayId,
				detection,
				pow,
				interaction,
				serverResponse,
			});
			if (opts?.reloadOnSuccess && typeof location !== 'undefined') {
				setTimeout(() => location.reload(), 650);
			}
		} catch {
			if (destroyed) return;
			setStatus('failed');
		} finally {
			inFlight = false;
		}
	};

	const onCheckboxClick = (event: Event): void => {
		if (status !== 'idle' || inFlight) {
			event.preventDefault();
			return;
		}
		const ix = tracker.snapshot(event);
		void runVerification(ix);
	};

	checkbox?.addEventListener('click', onCheckboxClick);

	if (mode === 'managed') {
		void runVerification();
	}

	return {
		rayId,
		getStatus: () => status,
		retry(): void {
			if (destroyed) return;
			if (checkbox) checkbox.checked = false;
			if (mode === 'managed') {
				void runVerification();
			} else {
				setStatus('idle');
			}
		},
		destroy(): void {
			destroyed = true;
			abortController?.abort();
			checkbox?.removeEventListener('click', onCheckboxClick);
			tracker.dispose();
		},
	};
}

export interface MountFirewallInterstitialOptions extends MountFirewallOptions {
	siteName?: string;
	siteIconUrl?: string;
	heading?: string;
	message?: string;
	/** Target container. Defaults to `document.body`. */
	target?: HTMLElement;
}

/**
 * Mount the full-page security verification interstitial (title, hostname,
 * 300x65 widget, and Ray ID footer) into `target` (default `document.body`).
 */
export function mountFirewallInterstitial(
	opts?: MountFirewallInterstitialOptions,
): FirewallHandle {
	const target = opts?.target ?? document.body;
	const doc = target.ownerDocument ?? document;
	ensureStyles(doc, true);
	if (typeof doc.title === 'string') {
		doc.title = 'Just a moment...';
	}
	const rayId = opts?.challenge?.rayId ?? generateRayId();
	const siteName =
		opts?.siteName ??
		(typeof location !== 'undefined' && location.hostname
			? location.hostname
			: 'this site');

	target.innerHTML = renderInterstitialMarkup({
		...opts,
		siteName,
		rayId,
		status: (opts?.mode ?? 'managed') === 'managed' ? 'verifying' : 'idle',
	});
	const slot = target.querySelector('.efw-widget-slot') as HTMLElement;
	return mountFirewall(slot, {
		...opts,
		challenge: opts?.challenge ?? {
			rayId,
			nonce: generateRayId(),
			difficulty: opts?.difficulty ?? 12,
			issuedAt: Date.now(),
			expiresAt: Date.now() + 120_000,
			signature: '',
		},
	});
}
