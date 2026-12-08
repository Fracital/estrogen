// Server/edge firewall for @sysce/estrogen/firewall/server.
// Uses Web Crypto HMAC-SHA256 so it runs identically on Node 18+, Cloudflare
// Workers/Pages, Deno, Bun, Astro SSR, Express, and Fastify.

import { bytesToHex, sha256Hex, verifyPow } from './pow.js';
import { generateRayId, isValidRayId } from './ray.js';
import {
	escapeHtml,
	FIREWALL_PAGE_CSS,
	FIREWALL_WIDGET_CSS,
	renderInterstitialMarkup,
	type FirewallChallengePayload,
	type FirewallMode,
	type FirewallTheme,
} from './ui.js';

export interface FirewallServerConfig {
	/** Secret key used to HMAC-sign challenges and clearance cookies. */
	secret: string | Uint8Array;
	/** Clearance cookie name. Default '__estrogen_fw'. */
	cookieName?: string;
	/** Clearance cookie lifetime in seconds. Default 86400 (24 hours). */
	cookieMaxAgeSeconds?: number;
	/** Challenge validity window in seconds. Default 120 (2 minutes). */
	challengeTtlSeconds?: number;
	/** Required SHA-256 leading zero bits. Default 14. */
	difficulty?: number;
	/** Maximum allowed client bot-detection score. Default 45. */
	maxScore?: number;
	/** Set Secure attribute on clearance cookie. Default true. */
	secureCookie?: boolean;
	/** Path the interstitial POSTs solutions to. Default '/__estrogen_fw/verify'. */
	verifyPath?: string;
	/** Default interstitial site name (hostname). */
	siteName?: string;
	/** Default interstitial brand name. Default 'Estrogen'. */
	brandName?: string;
	/** Default theme. Default 'dark'. */
	theme?: FirewallTheme;
	/** Default challenge mode. Default 'managed'. */
	mode?: FirewallMode;
	privacyUrl?: string;
	helpUrl?: string;
}

export interface FirewallSubmission {
	rayId: string;
	nonce: string;
	counter: number;
	difficulty: number;
	issuedAt: number;
	expiresAt: number;
	signature: string;
	verdict: string;
	score: number;
	signalsHash?: string;
	elapsedMs?: number;
	trusted?: boolean;
}

export interface FirewallVerifyResult {
	ok: boolean;
	rayId: string;
	reason?: string;
	token?: string;
	setCookie?: string;
}

export interface RenderInterstitialOptions {
	siteName?: string;
	siteIconUrl?: string;
	heading?: string;
	message?: string;
	brandName?: string;
	theme?: FirewallTheme;
	mode?: FirewallMode;
	verifyPath?: string;
	privacyUrl?: string;
	helpUrl?: string;
}

export interface FirewallServer {
	issueChallenge(): Promise<FirewallChallengePayload>;
	verifySubmission(
		submission: FirewallSubmission,
		userAgent?: string,
	): Promise<FirewallVerifyResult>;
	hasClearance(
		cookieHeader: string | null | undefined,
		userAgent?: string,
	): Promise<boolean>;
	renderInterstitialHtml(opts?: RenderInterstitialOptions): Promise<{
		html: string;
		rayId: string;
		challenge: FirewallChallengePayload;
	}>;
}

const encoder = new TextEncoder();
const MAX_USED_NONCES = 8192;

function toSecretBytes(secret: string | Uint8Array): Uint8Array {
	const bytes = typeof secret === 'string' ? encoder.encode(secret) : secret;
	if (bytes.length < 16) {
		throw new Error('firewall: secret must be at least 16 bytes');
	}
	return bytes;
}

function constantTimeEqual(a: string, b: string): boolean {
	if (a.length !== b.length) return false;
	let diff = 0;
	for (let i = 0; i < a.length; i++) {
		diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
	}
	return diff === 0;
}

async function importHmacKey(secretBytes: Uint8Array): Promise<CryptoKey> {
	const copy = new Uint8Array(secretBytes.length);
	copy.set(secretBytes);
	return globalThis.crypto.subtle.importKey(
		'raw',
		copy,
		{ name: 'HMAC', hash: 'SHA-256' },
		false,
		['sign'],
	);
}

async function hmacHex(key: CryptoKey, message: string): Promise<string> {
	const sig = await globalThis.crypto.subtle.sign(
		'HMAC',
		key,
		encoder.encode(message),
	);
	return bytesToHex(new Uint8Array(sig));
}

function uaDigest(userAgent?: string): string {
	return sha256Hex(userAgent ?? '').slice(0, 16);
}

function parseCookie(
	cookieHeader: string | null | undefined,
	name: string,
): string | undefined {
	if (!cookieHeader) return undefined;
	const parts = cookieHeader.split(';');
	for (let i = 0; i < parts.length; i++) {
		const part = parts[i].trim();
		if (part.startsWith(`${name}=`)) {
			return part.slice(name.length + 1);
		}
	}
	return undefined;
}

/**
 * Self-contained inline browser script embedded into the HTML interstitial so
 * sites can serve a single HTML response with zero external script dependencies.
 */
function buildInlineClientScript(
	challenge: FirewallChallengePayload,
	verifyPath: string,
	mode: FirewallMode,
): string {
	const payloadJson = JSON.stringify({ challenge, verifyPath, mode }).replace(
		/</g,
		'\\u003c',
	);
	return `(function(){
var CFG=${payloadJson};
var CH=CFG.challenge;
var box=document.querySelector('.efw-box');
var cb=document.querySelector('.efw-checkbox');
var mountedAt=Date.now();
var moves=0;
var busy=false;
document.addEventListener('pointermove',function(){if(moves<1000)moves++;},{passive:true});
document.addEventListener('mousemove',function(){if(moves<1000)moves++;},{passive:true});
var K=new Uint32Array([0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2]);
var W=new Uint32Array(64);
var enc=new TextEncoder();
function sha256(str){
  var d=enc.encode(str),l=d.length,bl=l*8,pl=((l+9+63)>>6)<<6,b=new Uint8Array(pl);
  b.set(d,0);b[l]=0x80;var v=new DataView(b.buffer);
  v.setUint32(pl-8,Math.floor(bl/4294967296),false);v.setUint32(pl-4,bl>>>0,false);
  var h0=0x6a09e667,h1=0xbb67ae85,h2=0x3c6ef372,h3=0xa54ff53a,h4=0x510e527f,h5=0x9b05688c,h6=0x1f83d9ab,h7=0x5be0cd19;
  for(var o=0;o<pl;o+=64){
    for(var i=0;i<16;i++)W[i]=v.getUint32(o+i*4,false);
    for(var i=16;i<64;i++){var x=W[i-15],y=W[i-2];W[i]=(W[i-16]+(((x>>>7)|(x<<25))^((x>>>18)|(x<<14))^(x>>>3))+W[i-7]+(((y>>>17)|(y<<15))^((y>>>19)|(y<<13))^(y>>>10)))>>>0;}
    var a=h0,b0=h1,c=h2,d0=h3,e=h4,f=h5,g=h6,h=h7;
    for(var i=0;i<64;i++){
      var S1=((e>>>6)|(e<<26))^((e>>>11)|(e<<21))^((e>>>25)|(e<<7));
      var t1=(h+S1+((e&f)^(~e&g))+K[i]+W[i])>>>0;
      var S0=((a>>>2)|(a<<30))^((a>>>13)|(a<<19))^((a>>>22)|(a<<10));
      var t2=(S0+((a&b0)^(a&c)^(b0&c)))>>>0;
      h=g;g=f;f=e;e=(d0+t1)>>>0;d0=c;c=b0;b0=a;a=(t1+t2)>>>0;
    }
    h0=(h0+a)>>>0;h1=(h1+b0)>>>0;h2=(h2+c)>>>0;h3=(h3+d0)>>>0;h4=(h4+e)>>>0;h5=(h5+f)>>>0;h6=(h6+g)>>>0;h7=(h7+h)>>>0;
  }
  var out=new Uint8Array(32),ov=new DataView(out.buffer);
  ov.setUint32(0,h0,false);ov.setUint32(4,h1,false);ov.setUint32(8,h2,false);ov.setUint32(12,h3,false);
  ov.setUint32(16,h4,false);ov.setUint32(20,h5,false);ov.setUint32(24,h6,false);ov.setUint32(28,h7,false);
  return out;
}
function lz(b){var n=0;for(var i=0;i<b.length;i++){if(b[i]===0){n+=8;continue;}n+=Math.clz32(b[i])-24;break;}return n;}
function detect(ix){
  var score=0,hard=false,ua=String(navigator.userAgent||'');
  if(navigator.webdriver){score+=100;hard=true;}
  try{if(Object.prototype.hasOwnProperty.call(navigator,'webdriver')){score+=90;hard=true;}}catch(_){}
  var ag=['__playwright__binding__','__pwInitScripts','__puppeteer_evaluation_script__','callPhantom','_phantom','phantom','__nightmare','_selenium','domAutomation','domAutomationController','__webdriver_evaluate'];
  for(var i=0;i<ag.length;i++){if(window[ag[i]]!==undefined||document[ag[i]]!==undefined){score+=100;hard=true;break;}}
  if(/HeadlessChrome|PhantomJS|Playwright|Puppeteer|Selenium|curl\\/|Wget\\/|python-requests/i.test(ua)){score+=100;hard=true;}
  if(window.outerWidth===0&&window.outerHeight===0&&window.innerWidth>0)score+=45;
  if(screen.width===0||screen.height===0||screen.colorDepth===0)score+=50;
  if(!Array.isArray(navigator.languages)||navigator.languages.length===0)score+=35;
  if(typeof navigator.hardwareConcurrency==='number'&&navigator.hardwareConcurrency===0)score+=35;
  if(/Chrome\\/\\d+/.test(ua)&&!/CriOS|EdgiOS|FxiOS|Android|Mobile/i.test(ua)&&typeof window.chrome==='undefined')score+=35;
  if(ix){
    if(!ix.trusted){score+=100;hard=true;}
    if(ix.elapsedMs<60)score+=40;
    if(!ix.keyboard&&ix.pointerMoves===0&&ix.clientX===0&&ix.clientY===0)score+=45;
  }
  return {verdict:hard||score>=80?'bot':score>=35?'suspect':'human',score:score,hard:hard};
}
function solve(cbDone){
  var c=0,pre=CH.rayId+':'+CH.nonce+':',t0=Date.now();
  function step(){
    for(var i=0;i<2048;i++,c++){
      if(lz(sha256(pre+c))>=CH.difficulty){cbDone(c,Date.now()-t0);return;}
      if(c>2000000){cbDone(-1,Date.now()-t0);return;}
    }
    setTimeout(step,0);
  }
  step();
}
function setStatus(s){if(box)box.setAttribute('data-status',s);}
function run(ix){
  if(busy)return;busy=true;setStatus('verifying');
  var t0=Date.now(),det=detect(ix);
  if(det.verdict==='bot'){
    setTimeout(function(){setStatus('failed');busy=false;},Math.max(0,600-(Date.now()-t0)));
    return;
  }
  if(CFG.mode==='managed'&&!ix&&det.verdict==='suspect'){
    setTimeout(function(){if(cb)cb.checked=false;setStatus('idle');busy=false;},Math.max(0,600-(Date.now()-t0)));
    return;
  }
  solve(function(counter,elapsed){
    if(counter<0){setStatus('failed');busy=false;return;}
    fetch(CFG.verifyPath,{
      method:'POST',
      credentials:'same-origin',
      headers:{'content-type':'application/json'},
      body:JSON.stringify({
        rayId:CH.rayId,nonce:CH.nonce,counter:counter,difficulty:CH.difficulty,
        issuedAt:CH.issuedAt,expiresAt:CH.expiresAt,signature:CH.signature,
        verdict:det.verdict,score:det.score,elapsedMs:elapsed,trusted:ix?ix.trusted:true
      })
    }).then(function(r){
      var w=Math.max(0,600-(Date.now()-t0));
      setTimeout(function(){
        if(r.ok){setStatus('success');setTimeout(function(){location.reload();},650);}
        else{setStatus('failed');busy=false;}
      },w);
    }).catch(function(){setStatus('failed');busy=false;});
  });
}
if(cb){
  cb.addEventListener('click',function(e){
    if(box.getAttribute('data-status')!=='idle'||busy){e.preventDefault();return;}
    run({trusted:Boolean(e.isTrusted),elapsedMs:Date.now()-mountedAt,pointerMoves:moves,keyboard:e.detail===0&&e.clientX===0&&e.clientY===0&&e.isTrusted===true,clientX:e.clientX||0,clientY:e.clientY||0});
  });
}
if(CFG.mode==='managed')run();
})();`;
}

/**
 * Create a server-side firewall instance with signed challenges, SHA-256 PoW
 * verification, replay protection, and HMAC-signed clearance cookies.
 */
export function createFirewall(config: FirewallServerConfig): FirewallServer {
	const secretBytes = toSecretBytes(config.secret);
	const cookieName = config.cookieName ?? '__estrogen_fw';
	const cookieMaxAge = config.cookieMaxAgeSeconds ?? 86400;
	const challengeTtl = config.challengeTtlSeconds ?? 120;
	const difficulty = config.difficulty ?? 14;
	const maxScore = config.maxScore ?? 45;
	const secureCookie = config.secureCookie ?? true;
	const verifyPath = config.verifyPath ?? '/__estrogen_fw/verify';
	const defaultTheme: FirewallTheme = config.theme ?? 'dark';
	const defaultMode: FirewallMode = config.mode ?? 'managed';

	let keyPromise: Promise<CryptoKey> | undefined;
	const getKey = (): Promise<CryptoKey> => {
		keyPromise ??= importHmacKey(secretBytes);
		return keyPromise;
	};

	const usedNonces = new Set<string>();
	const recordNonce = (nonce: string): boolean => {
		if (usedNonces.has(nonce)) return false;
		if (usedNonces.size >= MAX_USED_NONCES) {
			const oldest = usedNonces.values().next().value;
			if (oldest !== undefined) usedNonces.delete(oldest);
		}
		usedNonces.add(nonce);
		return true;
	};

	const signChallenge = async (
		rayId: string,
		nonce: string,
		diff: number,
		issuedAt: number,
		expiresAt: number,
	): Promise<string> => {
		const key = await getKey();
		return hmacHex(
			key,
			`ch:${rayId}:${nonce}:${diff}:${issuedAt}:${expiresAt}`,
		);
	};

	const signClearance = async (
		rayId: string,
		expiresAt: number,
		uaHash: string,
	): Promise<string> => {
		const key = await getKey();
		return hmacHex(key, `cl:${rayId}:${expiresAt}:${uaHash}`);
	};

	return {
		async issueChallenge(): Promise<FirewallChallengePayload> {
			const rayId = generateRayId();
			const nonce = generateRayId();
			const issuedAt = Date.now();
			const expiresAt = issuedAt + challengeTtl * 1000;
			const signature = await signChallenge(
				rayId,
				nonce,
				difficulty,
				issuedAt,
				expiresAt,
			);
			return { rayId, nonce, difficulty, issuedAt, expiresAt, signature };
		},

		async verifySubmission(
			sub: FirewallSubmission,
			userAgent?: string,
		): Promise<FirewallVerifyResult> {
			const rayId = isValidRayId(sub?.rayId) ? sub.rayId : '0000000000000000';
			if (!sub || !isValidRayId(sub.rayId) || !isValidRayId(sub.nonce)) {
				return { ok: false, rayId, reason: 'malformed challenge identifiers' };
			}
			const now = Date.now();
			if (
				typeof sub.issuedAt !== 'number' ||
				typeof sub.expiresAt !== 'number' ||
				sub.expiresAt < now ||
				sub.issuedAt > now + 30_000
			) {
				return { ok: false, rayId, reason: 'challenge expired' };
			}
			const expectedSig = await signChallenge(
				sub.rayId,
				sub.nonce,
				sub.difficulty,
				sub.issuedAt,
				sub.expiresAt,
			);
			if (
				typeof sub.signature !== 'string' ||
				!constantTimeEqual(sub.signature, expectedSig)
			) {
				return { ok: false, rayId, reason: 'invalid challenge signature' };
			}
			if (!recordNonce(sub.nonce)) {
				return { ok: false, rayId, reason: 'challenge replay detected' };
			}
			if (sub.trusted === false) {
				return { ok: false, rayId, reason: 'untrusted interaction' };
			}
			if (
				sub.verdict === 'bot' ||
				typeof sub.score !== 'number' ||
				sub.score > maxScore
			) {
				return { ok: false, rayId, reason: 'bot detection threshold exceeded' };
			}
			if (!verifyPow(sub.rayId, sub.nonce, sub.counter, sub.difficulty)) {
				return { ok: false, rayId, reason: 'invalid proof of work' };
			}

			const exp = now + cookieMaxAge * 1000;
			const uaHash = uaDigest(userAgent);
			const mac = await signClearance(sub.rayId, exp, uaHash);
			const token = `${sub.rayId}.${exp}.${uaHash}.${mac}`;
			const attrs = [
				`${cookieName}=${token}`,
				'Path=/',
				`Max-Age=${cookieMaxAge}`,
				'HttpOnly',
				'SameSite=Lax',
			];
			if (secureCookie) attrs.push('Secure');

			return {
				ok: true,
				rayId: sub.rayId,
				token,
				setCookie: attrs.join('; '),
			};
		},

		async hasClearance(
			cookieHeader: string | null | undefined,
			userAgent?: string,
		): Promise<boolean> {
			const raw = parseCookie(cookieHeader, cookieName);
			if (!raw) return false;
			const parts = raw.split('.');
			if (parts.length !== 4) return false;
			const [rayId, expStr, uaHash, mac] = parts;
			if (!isValidRayId(rayId)) return false;
			const exp = Number(expStr);
			if (!Number.isFinite(exp) || exp < Date.now()) return false;
			if (!constantTimeEqual(uaHash, uaDigest(userAgent))) return false;
			const expected = await signClearance(rayId, exp, uaHash);
			return constantTimeEqual(mac, expected);
		},

		async renderInterstitialHtml(opts?: RenderInterstitialOptions) {
			const challenge = await this.issueChallenge();
			const theme = opts?.theme ?? defaultTheme;
			const mode = opts?.mode ?? defaultMode;
			const siteName = opts?.siteName ?? config.siteName ?? 'this site';
			const brandName = opts?.brandName ?? config.brandName ?? 'Estrogen';
			const body = renderInterstitialMarkup({
				siteName,
				siteIconUrl: opts?.siteIconUrl,
				heading: opts?.heading,
				message: opts?.message,
				brandName,
				theme,
				rayId: challenge.rayId,
				status: mode === 'managed' ? 'verifying' : 'idle',
				privacyUrl: opts?.privacyUrl ?? config.privacyUrl,
				helpUrl: opts?.helpUrl ?? config.helpUrl,
			});
			const script = buildInlineClientScript(
				challenge,
				opts?.verifyPath ?? verifyPath,
				mode,
			);
			const html =
				`<!doctype html><html lang="en-US"><head>` +
				`<title>Just a moment...</title>` +
				`<meta http-equiv="Content-Type" content="text/html; charset=UTF-8" />` +
				`<meta http-equiv="X-UA-Compatible" content="IE=Edge" />` +
				`<meta name="robots" content="noindex,nofollow" />` +
				`<meta name="viewport" content="width=device-width,initial-scale=1" />` +
				`<meta http-equiv="refresh" content="360" />` +
				`<style>${FIREWALL_WIDGET_CSS}\n${FIREWALL_PAGE_CSS}</style>` +
				`</head><body>${body}<script>${script}</script></body></html>`;
			return { html, rayId: challenge.rayId, challenge };
		},
	};
}
