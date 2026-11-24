//! Proxy name engine: the per-build renaming the proxy vendor path uses.
//!
//! The proxy transport code is not string-encrypted wholesale, because a decode
//! on every literal of a multi-megabyte transport bundle buys no secrecy and
//! costs the hot path. Instead the proxy names are renamed by a deterministic,
//! same-length substitution applied identically to identifiers, whitespace-free
//! strings and the embedded wasm, so every reference inside the proxy set still
//! agrees and the wasm section sizes stay valid. Strings that carry a proxy name
//! and cannot be renamed (app-shared, legal notices, prose) are encrypted
//! instead, so the name never ships in plaintext.
//!
//! The substitution is keyed by a per-build 32-byte key, so it is not
//! reproducible outside the build. This raises the cost of reading a build; it
//! is not secrecy. Nothing here is secret.
//!
//! Spec: `obfuscate-build.mjs` (`proxyReplacement`, `mapProxyText`,
//! `mapSharedProtected`, `mapStoreName`, `mapProxyRegex`, `unlistedStoreOpen`,
//! `isProxyVendor`, `hasProxyName`, `mapProxyMarkup`, `mapWasmBytes`). The
//! Fracital-specific vocabulary lives in [`crate::options::ProxyConfig`]; this
//! engine compiles it once per run.
//!
//! The relay protocol's name follows the spec's `RELAY_NAME_RE_G` rule, which
//! is `wasm_names = ["wisp"]` here and the default. `wisp` is not a proxy
//! name, because an app hands the engines its relay URL under keys named
//! after it (`{ wisp: url }`), so it keeps its letters in JS text. Two places
//! rename it, in any case and keeping the case of each letter: a wasm-bindgen
//! glue name (`__wbg_get_epoxyclientoptions_wisp_v2`) wherever it appears,
//! which `mapProxyText` renames after the proxy names (`BINDGEN_NAME_RE_G`),
//! and a wasm module's data and custom sections, which `mapWasmBytes` maps
//! with `mapProxyText` and then renames every `wisp` in. A wasm import or
//! export name takes `mapProxyText` alone, as `wasmNameRanges` tags it
//! `"interface"`, so it stays the name its JS glue defines or calls. Markup
//! takes the proxy names alone, as `mapProxyMarkup` replaces `PROXY_RE_G`.
//!
//! Three additions sit on top of the spec. `has_proxy_name` also counts a
//! `wasm_names` token in a `__wbg_` name, so the JS glue renames a glue name
//! that carries no other proxy name (`__wbg_wisp_close`) the same as its wasm
//! does, where the spec's identifier check would leave it and break the link.
//! With `scope = "build"` the one map renames every file in the run where the
//! vendor scope renames the `vendor` globs alone, so an app chunk that the VM
//! compiles reads the same substitute the runtime defines. And a `keep` span is
//! never renamed, so a relay host or a protocol name checked outside the build
//! keeps its letters. With `keep` and `keep_keys` empty, `map_proxy_text`,
//! `map_markup` and `map_wasm` are the spec's, byte for byte.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use globset::{Glob, GlobSet, GlobSetBuilder};
use hmac::{Hmac, Mac};
use regex::{Regex, RegexBuilder};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::options::{Canary, ProxyConfig, ProxyScope};

type HmacSha256 = Hmac<Sha256>;

/// How many redraws a same-length rename gets before estrogen gives up. Each redraw
/// changes every letter, so a canary-free result lands at once in practice.
const MAX_RENAME_ATTEMPTS: usize = 1000;

/// A byte that may appear in a JS identifier, `[A-Za-z0-9_$]`.
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// The compiled proxy renaming for one run. Built once and shared by every
/// proxy-path file and by the embedded wasm mapping.
pub struct ProxyEngine {
    proxy_re: Regex,
    shared_names: BTreeMap<String, Vec<String>>,
    shared_strings: HashSet<String>,
    store_tokens: BTreeMap<String, String>,
    store_names: HashSet<String>,
    vendor: GlobSet,
    /// The `keep_files` globs: text files the build-scope check leaves alone.
    keep_files: GlobSet,
    legal_re: Regex,
    key: [u8; 32],
    letter_canaries: Vec<String>,
    scope: ProxyScope,
    keep: Vec<String>,
    /// Whole tokens that are never renamed, from `keep_keys`.
    keep_keys: HashSet<String>,
    script_re: Regex,
    comment_re: Regex,
    /// The `wasm_names` alternation, or `None` when the list is empty.
    wasm_re: Option<Regex>,
    /// A wasm-bindgen glue name, `__wbg_` and its identifier tail.
    bindgen_re: Regex,
    /// False when `names` is empty: nothing is renamed and no file takes the
    /// proxy path.
    enabled: bool,
}

impl ProxyEngine {
    /// Build the engine from the proxy config, the canary list, and the run
    /// seed. With a seed the per-build key is deterministic (for parity); without
    /// one it is 32 bytes of OS entropy.
    pub fn new(config: &ProxyConfig, canaries: &[Canary], seed: Option<&[u8]>) -> Result<Self> {
        // An empty `names` list turns the rename off: `\b\B` never matches.
        let proxy_re = if config.names.is_empty() {
            Regex::new(r"\b\B").expect("static never-matching regex")
        } else {
            names_regex(&config.names.join("|"), "names")?
        };
        let wasm_re = if config.wasm_names.is_empty() {
            None
        } else {
            Some(names_regex(&config.wasm_names.join("|"), "wasm_names")?)
        };

        for (name, pieces) in &config.shared_names {
            if pieces.concat() != *name {
                return Err(config_err(format!(
                    "proxy shared_names: pieces for {name:?} join to {:?}",
                    pieces.concat()
                )));
            }
        }

        let mut vendor = GlobSetBuilder::new();
        for g in &config.vendor {
            vendor.add(
                Glob::new(g).map_err(|e| config_err(format!("proxy vendor glob {g:?}: {e}")))?,
            );
        }
        let vendor = vendor
            .build()
            .map_err(|e| config_err(format!("proxy vendor globs: {e}")))?;

        let mut keep_files = GlobSetBuilder::new();
        for g in &config.keep_files {
            keep_files.add(
                Glob::new(g)
                    .map_err(|e| config_err(format!("proxy keep_files glob {g:?}: {e}")))?,
            );
        }
        let keep_files = keep_files
            .build()
            .map_err(|e| config_err(format!("proxy keep_files globs: {e}")))?;

        let key = match seed {
            Some(s) => {
                let mut h = Sha256::new();
                h.update(s);
                h.update([0x50]);
                h.update(b"proxy-key");
                let d = h.finalize();
                let mut k = [0u8; 32];
                k.copy_from_slice(&d);
                k
            }
            None => {
                let mut k = [0u8; 32];
                getrandom::getrandom(&mut k)
                    .map_err(|e| config_err(format!("OS randomness: {e}")))?;
                k
            }
        };

        let letter_canaries = canaries
            .iter()
            .map(|c| c.value.to_ascii_lowercase())
            .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_lowercase()))
            .collect();

        Ok(ProxyEngine {
            proxy_re,
            shared_names: config.shared_names.clone(),
            shared_strings: config.shared_strings.iter().cloned().collect(),
            store_tokens: config.store_tokens.clone(),
            store_names: config.store_names.iter().cloned().collect(),
            vendor,
            keep_files,
            legal_re: Regex::new("(?i)@license|@preserve|licen[sc]|copyright|^!")
                .expect("static legal regex"),
            key,
            letter_canaries,
            scope: config.scope,
            keep: config
                .keep
                .iter()
                .filter(|k| !k.is_empty())
                .cloned()
                .collect(),
            keep_keys: config
                .keep_keys
                .iter()
                .filter(|k| !k.is_empty())
                .cloned()
                .collect(),
            script_re: Regex::new(r"(?is)<script\b[^>]*>.*?</script>")
                .expect("static script regex"),
            comment_re: Regex::new(r"(?s)<!--.*?-->").expect("static comment regex"),
            wasm_re,
            bindgen_re: Regex::new(r"__wbg_[A-Za-z0-9_$]*").expect("static bindgen regex"),
            enabled: !config.names.is_empty(),
        })
    }

    /// Whether the rename covers every file in the run (`scope = "build"`).
    pub fn build_scope(&self) -> bool {
        self.enabled && self.scope == ProxyScope::Build
    }

    /// Whether the file at `path`, relative to the dist root, is renamed: every
    /// file in the build scope, the `vendor` globs in the vendor scope.
    pub fn renames(&self, path: &Path) -> bool {
        self.build_scope() || self.is_vendor(path)
    }

    /// Whether the rename is on: `names` is not empty.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The byte ranges of `s` that a `keep` entry covers, every occurrence.
    fn kept_spans(&self, s: &str) -> Vec<(usize, usize)> {
        let mut spans = Vec::new();
        for k in &self.keep {
            let mut from = 0;
            while let Some(at) = s[from..].find(k.as_str()) {
                spans.push((from + at, from + at + k.len()));
                from += at + 1;
            }
        }
        spans
    }

    /// Whether `s` holds a `keep` span.
    pub fn has_kept(&self, s: &str) -> bool {
        self.keep.iter().any(|k| s.contains(k.as_str()))
    }

    /// Whether `s` is spelled exactly as a `keep_keys` entry. Such a token
    /// (an object key, a member or binding name, a whole string) is not
    /// renamed, though the same letters inside a longer token are.
    pub fn is_kept_key(&self, s: &str) -> bool {
        self.keep_keys.contains(s)
    }

    /// Whether the byte range `start..end` overlaps a kept span.
    fn overlaps(spans: &[(usize, usize)], start: usize, end: usize) -> bool {
        spans.iter().any(|&(a, b)| start < b && a < end)
    }

    /// Whether a JS file at `path`, relative to the dist root, takes the proxy
    /// path instead of full literal encryption.
    pub fn is_vendor(&self, path: &Path) -> bool {
        if !self.enabled {
            return false;
        }
        // Match against the forward-slash form so the globs are portable.
        let s = path.to_string_lossy().replace('\\', "/");
        self.vendor.is_match(&s)
    }

    /// Whether a file at `path`, relative to the dist root, matches a
    /// `keep_files` glob, so the build-scope text check leaves it alone.
    pub fn keeps_file(&self, path: &Path) -> bool {
        let s = path.to_string_lossy().replace('\\', "/");
        self.keep_files.is_match(&s)
    }

    /// The spans of `s` that `re` matches, leaving out each one that overlaps
    /// a kept span.
    fn spans_outside(re: &Regex, s: &str, kept: &[(usize, usize)]) -> Vec<(usize, usize)> {
        re.find_iter(s)
            .map(|m| (m.start(), m.end()))
            .filter(|&(a, b)| !Self::overlaps(kept, a, b))
            .collect()
    }

    /// The spec's first step, `s.replace(PROXY_RE_G, proxyReplacement)`:
    /// every proxy name outside a kept span. `kept` is [`Self::kept_spans`]
    /// of `s`.
    fn rename_names(&self, s: &str, kept: &[(usize, usize)]) -> Result<String> {
        self.replace_spans(s, &Self::spans_outside(&self.proxy_re, s, kept))
    }

    /// The spec's second step, run on the text the first step wrote: each
    /// `wasm_names` token inside a wasm-bindgen glue name
    /// (`__wbg_get_epoxyclientoptions_wisp_v2`), which only a wasm module's
    /// interface and its JS glue share. The renames are same length, so the
    /// glue names and `kept` (taken from the text before the first step) sit
    /// where they did.
    fn rename_in_bindgen(&self, s: &str, kept: &[(usize, usize)]) -> Result<String> {
        let Some(wasm_re) = &self.wasm_re else {
            return Ok(s.to_string());
        };
        let mut spans = Vec::new();
        for glue in self.bindgen_re.find_iter(s) {
            for m in wasm_re.find_iter(glue.as_str()) {
                let (a, b) = (glue.start() + m.start(), glue.start() + m.end());
                if !Self::overlaps(kept, a, b) {
                    spans.push((a, b));
                }
            }
        }
        self.replace_spans(s, &spans)
    }

    /// Replace each span of `s` by its [`Self::proxy_replacement`].
    fn replace_spans(&self, s: &str, spans: &[(usize, usize)]) -> Result<String> {
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for &(a, b) in spans {
            out.push_str(&s[last..a]);
            out.push_str(&self.proxy_replacement(&s[a..b])?);
            last = b;
        }
        out.push_str(&s[last..]);
        Ok(out)
    }

    /// The first proxy name in `s` that the rename would change (one outside
    /// every `keep` span), with a little context around it, for an error.
    pub fn first_renamed(&self, s: &str) -> Option<String> {
        let mapped = self.map_proxy_text(s).ok()?;
        let start = s.bytes().zip(mapped.bytes()).position(|(x, y)| x != y)?;
        let end = start + 1;
        let mut a = start.saturating_sub(20);
        while !s.is_char_boundary(a) {
            a -= 1;
        }
        let mut b = (end + 20).min(s.len());
        while !s.is_char_boundary(b) {
            b += 1;
        }
        Some(s[a..b].to_string())
    }

    /// Whether a string carries any proxy name, or a `wasm_names` token in a
    /// wasm-bindgen glue name. A `keep_keys` token carries none.
    pub fn has_proxy_name(&self, s: &str) -> bool {
        if self.is_kept_key(s) {
            return false;
        }
        self.proxy_re.is_match(s)
            || self
                .wasm_re
                .as_ref()
                .is_some_and(|w| self.bindgen_re.find_iter(s).any(|g| w.is_match(g.as_str())))
    }

    /// Whether a string is a legal or preserve notice (kept verbatim).
    pub fn is_legal(&self, s: &str) -> bool {
        self.legal_re.is_match(s)
    }

    /// Whether a string value is app-shared (kept verbatim, encrypted).
    pub fn is_app_shared(&self, s: &str) -> bool {
        self.shared_strings.contains(s)
    }

    /// Whether a string is a listed persistent store name.
    pub fn is_store_name(&self, s: &str) -> bool {
        self.store_names.contains(s)
    }

    /// The rebuild pieces for an app-shared global, if it is one.
    pub fn shared_pieces(&self, name: &str) -> Option<&[String]> {
        self.shared_names.get(name).map(|v| v.as_slice())
    }

    /// Whether a value would spell a lower-case canary.
    fn spells_letter_canary(&self, text: &str) -> bool {
        if self.letter_canaries.is_empty() {
            return false;
        }
        let lower = text.to_ascii_lowercase();
        self.letter_canaries.iter().any(|c| lower.contains(c))
    }

    /// Same-length substitution for one proxy token. The letters depend only on
    /// the per-build key and the lower-cased token, keep the case of each
    /// position, and are redrawn while they would spell a canary.
    pub fn proxy_replacement(&self, token: &str) -> Result<String> {
        let lower = token.to_ascii_lowercase();
        for attempt in 0..MAX_RENAME_ATTEMPTS {
            let msg = if attempt == 0 {
                lower.clone()
            } else {
                format!("{lower}:{attempt}")
            };
            let mut mac = HmacSha256::new_from_slice(&self.key).expect("hmac key length");
            mac.update(msg.as_bytes());
            let digest = mac.finalize().into_bytes();
            if token.len() > digest.len() {
                return Err(config_err(format!(
                    "proxy token {token:?} is longer than the 32-byte digest"
                )));
            }
            let out: String = token
                .bytes()
                .enumerate()
                .map(|(i, src)| {
                    let letter = (b'a' + digest[i] % 26) as char;
                    if src.is_ascii_uppercase() {
                        letter.to_ascii_uppercase()
                    } else {
                        letter
                    }
                })
                .collect();
            if !self.spells_letter_canary(&out) {
                return Ok(out);
            }
        }
        Err(config_err(format!(
            "proxy rename for {token:?} did not converge to a canary-free value"
        )))
    }

    /// The spec's `mapProxyText`: rename every proxy token in a string by
    /// [`proxy_replacement`], then each `wasm_names` token inside a
    /// wasm-bindgen glue name, except a token inside a `keep` span. A string
    /// spelled exactly as a `keep_keys` entry is left as it is. The result is
    /// the same length as the input.
    pub fn map_proxy_text(&self, s: &str) -> Result<String> {
        if self.is_kept_key(s) {
            return Ok(s.to_string());
        }
        let kept = self.kept_spans(s);
        let named = self.rename_names(s, &kept)?;
        self.rename_in_bindgen(&named, &kept)
    }

    /// The spec's `mapProxyMarkup` for an HTML or SVG document: outside the
    /// `<script>` elements, a comment that names a proxy is removed unless it is
    /// a legal notice, and every proxy name is renamed. Markup takes the first
    /// step of [`Self::map_proxy_text`] alone, as the spec's `PROXY_RE_G`
    /// replace does, so a `wasm_names` token in a `__wbg_` name keeps its
    /// letters there. Script bodies are left to the script transform.
    pub fn map_markup(&self, html: &str) -> Result<String> {
        let mut out = String::with_capacity(html.len());
        let mut last = 0;
        for m in self.script_re.find_iter(html) {
            out.push_str(&self.map_markup_part(&html[last..m.start()])?);
            out.push_str(m.as_str());
            last = m.end();
        }
        out.push_str(&self.map_markup_part(&html[last..])?);
        Ok(out)
    }

    /// One stretch of markup between scripts, for [`Self::map_markup`].
    fn map_markup_part(&self, part: &str) -> Result<String> {
        let mut stripped = String::with_capacity(part.len());
        let mut last = 0;
        for c in self.comment_re.find_iter(part) {
            stripped.push_str(&part[last..c.start()]);
            // The spec's `hasProxyName`: a proxy name, not a glue name.
            if !self.proxy_re.is_match(c.as_str()) || self.is_legal(c.as_str()) {
                stripped.push_str(c.as_str());
            }
            last = c.end();
        }
        stripped.push_str(&part[last..]);
        self.rename_names(&stripped, &self.kept_spans(&stripped))
    }

    /// One name or data range of a wasm module, as the spec's `mapWasmBytes`
    /// maps it. An import or export name (`interface`) takes
    /// [`Self::map_proxy_text`], so a `wasm_names` token in it is renamed only
    /// inside a `__wbg_` name, the same as in the JS glue that links to it.
    /// Data, the `name` section and other custom sections take
    /// [`Self::map_proxy_text`] and then every `wasm_names` token outside a
    /// kept span, since nothing outside the module reads them there.
    pub fn map_wasm_range(&self, s: &str, interface: bool) -> Result<String> {
        let mapped = self.map_proxy_text(s)?;
        match (&self.wasm_re, interface) {
            (Some(wasm_re), false) => {
                let kept = self.kept_spans(s);
                self.replace_spans(&mapped, &Self::spans_outside(wasm_re, &mapped, &kept))
            }
            _ => Ok(mapped),
        }
    }

    /// The spec's `mapWasmBytes`: map every name and data range of a wasm
    /// module by [`Self::map_wasm_range`] at the same length, so every section
    /// size stays valid and every other byte is the input's.
    pub fn map_wasm(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let failure = std::cell::RefCell::new(None);
        let out = crate::wasm::map_wasm_bytes_tagged(bytes, &|s: &str, interface: bool| match self
            .map_wasm_range(s, interface)
        {
            Ok(m) => m,
            Err(e) => {
                failure.borrow_mut().get_or_insert(e.to_string());
                s.to_string()
            }
        });
        match failure.into_inner() {
            Some(message) => Err(Error::Proxy { message }),
            None => out,
        }
    }

    /// The earliest app-shared-name match in `s`: a shared name followed by a
    /// non-identifier byte or the end. Ties break to the longest name, so
    /// `$scramjetController` wins over `$scramjet`.
    fn shared_match(&self, s: &str) -> Option<(usize, usize)> {
        let bytes = s.as_bytes();
        let mut best: Option<(usize, usize)> = None;
        for name in self.shared_names.keys() {
            let nb = name.as_bytes();
            let mut from = 0;
            while let Some(rel) = find_sub(&bytes[from..], nb) {
                let at = from + rel;
                let after = at + nb.len();
                let boundary = after >= bytes.len() || !is_ident_byte(bytes[after]);
                if boundary {
                    let cand = (at, nb.len());
                    best = Some(match best {
                        Some((bs, bl)) if bs < at || (bs == at && bl >= nb.len()) => (bs, bl),
                        _ => cand,
                    });
                    break;
                }
                from = at + 1;
            }
        }
        best
    }

    /// Whether a string contains an app-shared name at an identifier boundary.
    pub fn contains_shared_name(&self, s: &str) -> bool {
        self.shared_match(s).is_some()
    }

    /// Rename only the non-shared proxy tokens in a string, leaving every
    /// app-shared name real. The earliest of the next proxy match and the next
    /// shared match wins, so a shared name passes through untouched while the
    /// proxy tokens around it are renamed.
    pub fn map_shared_protected(&self, s: &str) -> Result<String> {
        let kept = self.kept_spans(s);
        let mut result = String::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            let rest = &s[i..];
            let pm = self
                .proxy_re
                .find(rest)
                .map(|m| (m.start(), m.end(), m.as_str()));
            let sm = self.shared_match(rest);
            // The earliest of the next proxy match and the next shared name wins;
            // on a tie the shared name wins so it stays real.
            let shared_wins = match (&pm, &sm) {
                (_, Some((s_at, _))) => pm.as_ref().is_none_or(|(p_at, _, _)| s_at <= p_at),
                (_, None) => false,
            };
            if pm.is_none() && sm.is_none() {
                result.push_str(rest);
                break;
            }
            if shared_wins {
                let (s_at, s_len) = sm.expect("shared match present when it wins");
                result.push_str(&rest[..s_at + s_len]);
                i += s_at + s_len;
            } else {
                let (p_at, p_end, p_text) =
                    pm.expect("proxy match present when shared does not win");
                result.push_str(&rest[..p_at]);
                if Self::overlaps(&kept, i + p_at, i + p_end) {
                    result.push_str(p_text);
                } else {
                    result.push_str(&self.proxy_replacement(p_text)?);
                }
                i += p_end;
            }
        }
        Ok(result)
    }

    /// Same-length substitution for a persistent store name, using the fixed
    /// `store_tokens` so the name is identical every build. A matched token with
    /// no fixed substitution fails the build. A token inside a `keep` span is
    /// left as it is.
    pub fn map_store_name(&self, s: &str) -> Result<String> {
        let kept = self.kept_spans(s);
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for m in self.proxy_re.find_iter(s) {
            // A kept span keeps its letters here too, so a site can keep the
            // name a store already has in its users' browsers.
            if Self::overlaps(&kept, m.start(), m.end()) {
                continue;
            }
            out.push_str(&s[last..m.start()]);
            let token = m.as_str();
            let letters = self
                .store_tokens
                .get(&token.to_ascii_lowercase())
                .ok_or_else(|| Error::Proxy {
                    message: format!(
                        "no fixed store substitution for {token:?} in store name {s:?}; \
                         add {lower:?} to [proxy.store_tokens], or list the store name in \
                         [proxy] keep to keep its letters",
                        lower = token.to_ascii_lowercase()
                    ),
                })?;
            out.push_str(&apply_case(token, letters));
            last = m.end();
        }
        out.push_str(&s[last..]);
        Ok(out)
    }

    /// Rename proxy names inside a regular expression pattern, but only where the
    /// name stands for itself (not inside a class, a group name, or across an
    /// escape). A name that falls across such a boundary is a hard failure, as
    /// is a pattern that names an app-shared global.
    pub fn map_proxy_regex(&self, pattern: &str, flags: &str) -> Result<String> {
        if !self.has_proxy_name(pattern) {
            return Ok(pattern.to_string());
        }
        if self.contains_shared_name(pattern) {
            return Err(regex_err(pattern, flags, "names an app-shared global"));
        }
        let b = pattern.as_bytes();
        let mut plain = vec![false; b.len()];
        let unicode_sets = flags.contains('v');
        let mut depth = 0i32;
        let mut i = 0usize;
        while i < b.len() {
            let ch = b[i];
            if ch == b'\\' {
                let next = b.get(i + 1).copied();
                if next == Some(b'k') && b.get(i + 2) == Some(&b'<') {
                    i = index_of(b, b'>', i)
                        .ok_or_else(|| regex_err(pattern, flags, "unreadable"))?;
                } else if matches!(next, Some(b'p') | Some(b'P') | Some(b'u'))
                    && b.get(i + 2) == Some(&b'{')
                {
                    i = index_of(b, b'}', i)
                        .ok_or_else(|| regex_err(pattern, flags, "unreadable"))?;
                } else {
                    i += 1;
                }
                i += 1;
                continue;
            }
            if depth > 0 {
                if ch == b']' {
                    depth -= 1;
                } else if ch == b'[' && unicode_sets {
                    depth += 1;
                }
                i += 1;
                continue;
            }
            if ch == b'[' {
                depth += 1;
                i += 1;
                continue;
            }
            if ch == b'('
                && b.get(i + 1) == Some(&b'?')
                && b.get(i + 2) == Some(&b'<')
                && !matches!(b.get(i + 3), Some(&b'=') | Some(&b'!'))
            {
                i = index_of(b, b'>', i).ok_or_else(|| regex_err(pattern, flags, "unreadable"))?;
                i += 1;
                continue;
            }
            plain[i] = true;
            i += 1;
        }
        let kept = self.kept_spans(pattern);
        let mut out = String::with_capacity(pattern.len());
        let mut last = 0;
        for m in self.proxy_re.find_iter(pattern) {
            if Self::overlaps(&kept, m.start(), m.end()) {
                continue;
            }
            if plain[m.start()..m.end()].iter().any(|&p| !p) {
                return Err(regex_err(
                    pattern,
                    flags,
                    "spells a proxy name across an escape, a class or a group name; rename it by hand",
                ));
            }
            out.push_str(&pattern[last..m.start()]);
            out.push_str(&self.proxy_replacement(m.as_str())?);
            last = m.end();
        }
        out.push_str(&pattern[last..]);
        Ok(out)
    }
}

/// Apply the case of each position in `token` to `letters` (same length).
fn apply_case(token: &str, letters: &str) -> String {
    token
        .bytes()
        .zip(letters.bytes())
        .map(|(t, l)| {
            if t.is_ascii_uppercase() {
                (l as char).to_ascii_uppercase()
            } else {
                l as char
            }
        })
        .collect()
}

/// First index of `needle` in `haystack`, by byte.
fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Index of byte `target` in `b` at or after `from`.
fn index_of(b: &[u8], target: u8, from: usize) -> Option<usize> {
    b[from..]
        .iter()
        .position(|&x| x == target)
        .map(|p| from + p)
}

/// Compile a case-insensitive alternation of name fragments the way the spec's
/// JS `/.../gi` reads it. A JS regex without the `u` flag folds case without
/// crossing between ASCII and the rest, so `/wisp/i` does not match `wiſp`,
/// while a Unicode `(?i)` would. Folding in ASCII mode gives the spec's matches
/// for every ASCII fragment, which every default is. A fragment that ASCII
/// mode cannot compile (one that could match a partial UTF-8 sequence, such
/// as `.`) falls back to Unicode mode.
fn names_regex(alternation: &str, field: &str) -> Result<Regex> {
    RegexBuilder::new(alternation)
        .case_insensitive(true)
        .unicode(false)
        .build()
        .or_else(|_| {
            RegexBuilder::new(alternation)
                .case_insensitive(true)
                .build()
        })
        .map_err(|e| config_err(format!("proxy {field} regex: {e}")))
}

fn config_err(message: String) -> Error {
    Error::Config {
        path: std::path::PathBuf::from("<proxy>"),
        message,
    }
}

fn regex_err(pattern: &str, flags: &str, why: &str) -> Error {
    Error::Proxy {
        message: format!("regular expression /{pattern}/{flags} {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> ProxyEngine {
        ProxyEngine::new(&ProxyConfig::default(), &[], Some(b"proxy-seed")).unwrap()
    }

    #[test]
    fn proxy_replacement_is_same_length_cased_and_deterministic() {
        let e = engine();
        let a = e.proxy_replacement("Scramjet").unwrap();
        assert_eq!(a.len(), "Scramjet".len());
        assert!(a.starts_with(|c: char| c.is_ascii_uppercase())); // keeps the S case
        assert!(a[1..].bytes().all(|b| b.is_ascii_lowercase()));
        // Deterministic across engines seeded the same.
        let b = engine().proxy_replacement("Scramjet").unwrap();
        assert_eq!(a, b);
        // A different token maps differently.
        assert_ne!(e.proxy_replacement("epoxy").unwrap(), "epoxy");
    }

    #[test]
    fn map_proxy_text_renames_every_token_consistently() {
        let e = engine();
        let one = e.map_proxy_text("scramjetClient uses epoxy").unwrap();
        assert!(!one.contains("scramjet"));
        assert!(!one.contains("epoxy"));
        // The same token renames to the same letters wherever it appears.
        let two = e.map_proxy_text("scramjet and scramjet").unwrap();
        let parts: Vec<&str> = two.split(" and ").collect();
        assert_eq!(parts[0], parts[1]);
    }

    #[test]
    fn shared_protected_keeps_the_global_real_but_renames_around_it() {
        let e = engine();
        let out = e
            .map_shared_protected("$scramjetController.load(scramjetPath)")
            .unwrap();
        // The published global stays exactly real.
        assert!(out.contains("$scramjetController"));
        // The config-key token "scramjet" inside scramjetPath is renamed.
        assert!(!out.contains("scramjetPath"));
    }

    #[test]
    fn store_name_uses_the_fixed_substitution() {
        let e = engine();
        assert_eq!(e.map_store_name("stompCookies").unwrap(), "gdosxCookies");
        assert_eq!(
            e.map_store_name("__scramjet_controller").unwrap(),
            "__ebshkqee_controller"
        );
    }

    #[test]
    fn is_vendor_matches_the_default_globs() {
        let e = engine();
        assert!(e.is_vendor(std::path::Path::new("dist/vendor/core.js")));
        assert!(e.is_vendor(std::path::Path::new("dist/sw.js")));
        assert!(!e.is_vendor(std::path::Path::new("dist/assets/app.js")));
    }

    #[test]
    fn regex_renames_a_plain_name_and_refuses_one_across_a_class() {
        let e = engine();
        assert_eq!(e.map_proxy_regex("ab", "").unwrap(), "ab"); // no proxy name
        let renamed = e.map_proxy_regex("scramjet", "g").unwrap();
        assert_ne!(renamed, "scramjet");
        assert_eq!(renamed.len(), "scramjet".len());
        // A proxy name sitting inside a character class cannot be renamed safely.
        assert!(e.map_proxy_regex("[scramjet]", "").is_err());
    }

    fn keeping(keep: &[&str]) -> ProxyEngine {
        let config = ProxyConfig {
            names: vec!["stomp".to_string(), "wisp".to_string()],
            keep: keep.iter().map(|k| k.to_string()).collect(),
            ..ProxyConfig::default()
        };
        ProxyEngine::new(&config, &[], Some(b"proxy-seed")).unwrap()
    }

    #[test]
    fn a_kept_span_keeps_its_letters_and_the_rest_is_renamed() {
        let e = keeping(&["wisp-v2", "holywisp.example"]);
        let wisp = e.proxy_replacement("wisp").unwrap();
        // The protocol name and the relay host keep their letters.
        assert_eq!(e.map_proxy_text("wisp-v2").unwrap(), "wisp-v2");
        assert_eq!(
            e.map_proxy_text("wss://holywisp.example/").unwrap(),
            "wss://holywisp.example/"
        );
        // A name outside the span is still renamed, the same as without keep.
        assert_eq!(
            e.map_proxy_text("wisp-v2 over wisp").unwrap(),
            format!("wisp-v2 over {wisp}")
        );
        assert!(e.has_kept("protocols: wisp-v2"));
        // The other mappers honour the span too.
        assert_eq!(e.map_shared_protected("wisp-v2").unwrap(), "wisp-v2");
        assert_eq!(e.map_proxy_regex("wisp-v2", "").unwrap(), "wisp-v2");
        assert_eq!(e.map_store_name("stomp-wisp-v2").unwrap(), "gdosx-wisp-v2");
        // With keep empty the mapping is the reference's.
        let plain = keeping(&[]);
        assert_eq!(
            plain.map_proxy_text("wisp-v2").unwrap(),
            format!("{wisp}-v2")
        );
    }

    #[test]
    fn markup_is_renamed_outside_scripts_and_proxy_comments_go() {
        let e = keeping(&[]);
        let stomp = e.proxy_replacement("Stomp").unwrap();
        let html = "<title>Stomp</title><!-- stomp build --><!-- @license stomp --><meta name=\"stomp-allowed-origins\"><script>const Stomp = 1;</script><p>stomp</p>";
        let out = e.map_markup(html).unwrap();
        assert_eq!(
            out,
            format!(
                "<title>{stomp}</title><!-- @license {s} --><meta name=\"{s}-allowed-origins\"><script>const Stomp = 1;</script><p>{s}</p>",
                s = stomp.to_ascii_lowercase()
            )
        );
    }

    #[test]
    fn wasm_names_and_data_are_renamed_at_the_same_length() {
        let e = keeping(&["wisp-v2"]);
        // A module exporting `stomp_open` with the data text "wisp-v2 wisp".
        let mut m = b"\0asm\x01\0\0\0".to_vec();
        m.extend([1, 4, 1, 0x60, 0, 0]); // type () -> ()
        m.extend([3, 2, 1, 0]); // one function of type 0
        m.extend([5, 3, 1, 0, 1]); // one memory page
        m.extend([7, 14, 1, 10]);
        m.extend(b"stomp_open");
        m.extend([0, 0]);
        m.extend([10, 4, 1, 2, 0, 0x0b]); // empty body
        m.extend([11, 18, 1, 0, 0x41, 0, 0x0b, 12]);
        m.extend(b"wisp-v2 wisp");
        let out = e.map_wasm(&m).unwrap();
        assert_eq!(out.len(), m.len());
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("stomp_open"), "export name kept: {text}");
        assert!(text.contains(&format!("{}_open", e.proxy_replacement("stomp").unwrap())));
        assert!(text.contains(&format!("wisp-v2 {}", e.proxy_replacement("wisp").unwrap())));
    }

    #[test]
    fn a_wasm_name_is_renamed_only_inside_bindgen_names_and_wasm_internals() {
        let config = ProxyConfig {
            names: vec!["epoxy".to_string()],
            wasm_names: vec!["wisp".to_string()],
            keep: vec!["wisp-v2".to_string()],
            ..ProxyConfig::default()
        };
        let e = ProxyEngine::new(&config, &[], Some(b"proxy-seed")).unwrap();
        let wisp = e.proxy_replacement("wisp").unwrap();
        let epoxy = e.proxy_replacement("epoxy").unwrap();
        // JS: the option key stays, the glue name is renamed whole.
        let js = "opts.wisp = url; wasm.__wbg_get_epoxyclientoptions_wisp_v2(p);";
        assert_eq!(
            e.map_proxy_text(js).unwrap(),
            format!("opts.wisp = url; wasm.__wbg_get_{epoxy}clientoptions_{wisp}_v2(p);")
        );
        // A glue name with no proxy name still counts as one to rename.
        assert!(e.has_proxy_name("__wbg_wisp_close"));
        assert!(!e.has_proxy_name("{ wisp: url }"));

        // Wasm: an export `__wbg_wisp_x` and a plain export `wisp_y` (the
        // interface: only the glue name is renamed), and data text "wisp-v2
        // wisp down" (internal: every token, but the kept span stays).
        let mut m = b"\0asm\x01\0\0\0".to_vec();
        m.extend([1, 4, 1, 0x60, 0, 0]);
        m.extend([3, 2, 1, 0]);
        m.extend([5, 3, 1, 0, 1]);
        let mut exports = vec![2u8];
        for name in [&b"__wbg_wisp_x"[..], &b"wisp_y"[..]] {
            exports.push(name.len() as u8);
            exports.extend_from_slice(name);
            exports.extend([0, 0]);
        }
        m.push(7);
        m.push(exports.len() as u8);
        m.extend(exports);
        m.extend([10, 4, 1, 2, 0, 0x0b]);
        let data = b"wisp-v2 wisp down";
        m.extend([
            11,
            6 + data.len() as u8,
            1,
            0,
            0x41,
            0,
            0x0b,
            data.len() as u8,
        ]);
        m.extend(data);
        let out = e.map_wasm(&m).unwrap();
        assert_eq!(out.len(), m.len());
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains(&format!("__wbg_{wisp}_x")), "{text}");
        assert!(
            text.contains("wisp_y"),
            "an interface name was renamed: {text}"
        );
        assert!(text.contains(&format!("wisp-v2 {wisp} down")), "{text}");
    }

    #[test]
    fn a_keep_key_is_kept_only_as_a_whole_token() {
        let config = ProxyConfig {
            names: vec!["wisp".to_string()],
            keep_keys: vec!["wisp".to_string()],
            ..ProxyConfig::default()
        };
        let e = ProxyEngine::new(&config, &[], Some(b"keep-keys")).unwrap();
        assert!(!e.has_proxy_name("wisp"));
        assert_eq!(e.map_proxy_text("wisp").unwrap(), "wisp");
        // The same letters inside a longer token, or in another case, are renamed.
        for s in ["wispURL", "Wisp", "{ wisp: url }", "__wbg_wisp_close"] {
            assert!(e.has_proxy_name(s), "{s}");
            assert_ne!(e.map_proxy_text(s).unwrap(), s);
        }
        // A wasm export spelled exactly the key keeps it; a longer one is renamed.
        let mut m = b"\0asm\x01\0\0\0".to_vec();
        let exports = [b"wisp".as_slice(), b"wisp_v2".as_slice()];
        let mut body = vec![exports.len() as u8];
        for name in exports {
            body.push(name.len() as u8);
            body.extend_from_slice(name);
            body.extend_from_slice(&[0, 0]);
        }
        m.push(7);
        m.push(body.len() as u8);
        m.extend_from_slice(&body);
        let out = e.map_wasm(&m).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("\u{4}wisp"), "{text:?}");
        assert!(!text.contains("wisp_v2"), "{text:?}");
    }

    #[test]
    fn an_empty_names_list_turns_the_rename_off() {
        let config = ProxyConfig {
            names: Vec::new(),
            scope: ProxyScope::Build,
            ..ProxyConfig::default()
        };
        let e = ProxyEngine::new(&config, &[], Some(b"proxy-seed")).unwrap();
        assert!(!e.enabled());
        assert!(!e.build_scope());
        assert!(!e.renames(Path::new("vendor/a.js")));
        assert!(!e.is_vendor(Path::new("vendor/a.js")));
        assert!(!e.has_proxy_name("scramjet stomp"));
        assert_eq!(
            e.map_proxy_text("scramjet stomp").unwrap(),
            "scramjet stomp"
        );
    }

    #[test]
    fn renames_follows_the_scope() {
        let vendor = engine();
        assert!(!vendor.build_scope());
        assert!(!vendor.renames(std::path::Path::new("assets/app.js")));
        assert!(vendor.renames(std::path::Path::new("vendor/core.js")));
        let config = ProxyConfig {
            scope: ProxyScope::Build,
            ..ProxyConfig::default()
        };
        let build = ProxyEngine::new(&config, &[], Some(b"proxy-seed")).unwrap();
        assert!(build.renames(std::path::Path::new("assets/app.js")));
        // The same seed gives the same substitute in either scope.
        assert_eq!(
            build.proxy_replacement("stomp").unwrap(),
            vendor.proxy_replacement("stomp").unwrap()
        );
    }

    /// Run the reference script in node with its per-build key pinned to
    /// `key` (node's `randomBytes` returns it for every 32-byte draw), and
    /// return its `mapProxyMarkup`, `mapWasmBytes` and `mapProxyText` of the
    /// inputs. `None` when node is absent.
    fn reference_mapping(
        script: &std::path::Path,
        key: &[u8; 32],
        html: &str,
        wasm: &[u8],
        texts: &[&str],
    ) -> Option<(String, Vec<u8>, Vec<String>)> {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("SKIP: node not found on PATH, cannot cross-check the mapping");
            return None;
        }
        let probe = format!(
            "import crypto from 'node:crypto';\n\
             import {{ syncBuiltinESMExports }} from 'node:module';\n\
             const key = Buffer.from({key:?}, 'base64');\n\
             const real = crypto.randomBytes;\n\
             crypto.randomBytes = (n, ...rest) => n === 32 ? Buffer.from(key) : real(n, ...rest);\n\
             syncBuiltinESMExports();\n\
             const m = await import({script:?});\n\
             const html = m.mapProxyMarkup({html:?});\n\
             const wasm = m.mapWasmBytes(Buffer.from({wasm:?}, 'base64'));\n\
             const texts = {texts}.map(m.mapProxyText);\n\
             process.stdout.write(JSON.stringify({{ html, wasm: Buffer.from(wasm).toString('base64'), texts }}));",
            key = base64_std(key),
            script = script.to_string_lossy(),
            wasm = base64_std(wasm),
            texts = serde_json::to_string(texts).unwrap(),
        );
        let out = std::process::Command::new("node")
            .arg("--input-type=module")
            .arg("-e")
            .arg(&probe)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "reference probe failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let reference: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        Some((
            reference["html"].as_str().unwrap().to_string(),
            base64_decode(reference["wasm"].as_str().unwrap()),
            reference["texts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap().to_string())
                .collect(),
        ))
    }

    /// A module importing `env.__wbg_stomp_open`,
    /// `env.__wbg_get_epoxyclientoptions_wisp_v2`, `env.__wbg_Wisp_WISP_x` and
    /// `wisp.wisp_open`, exporting `epoxyclient_new` and `wisp_frame`, with the
    /// data text `Stomp: epoxy link down, wisp gone`, a `name` section naming
    /// the module `WispMod`, and a custom section `Wisp WISP wIsP`.
    fn reference_wasm() -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        wasm.extend([1, 4, 1, 0x60, 0, 0]);
        let mut import = vec![4];
        for (module, field) in [
            (&b"env"[..], &b"__wbg_stomp_open"[..]),
            (b"env", b"__wbg_get_epoxyclientoptions_wisp_v2"),
            (b"env", b"__wbg_Wisp_WISP_x"),
            (b"wisp", b"wisp_open"),
        ] {
            import.push(module.len() as u8);
            import.extend(module);
            import.push(field.len() as u8);
            import.extend(field);
            import.extend([0, 0]);
        }
        wasm.extend([2, import.len() as u8]);
        wasm.extend(import);
        wasm.extend([3, 2, 1, 0]);
        wasm.extend([5, 3, 1, 0, 1]);
        let mut export = vec![2];
        for name in [&b"epoxyclient_new"[..], b"wisp_frame"] {
            export.push(name.len() as u8);
            export.extend(name);
            export.extend([0, 2]);
        }
        wasm.extend([7, export.len() as u8]);
        wasm.extend(export);
        wasm.extend([10, 4, 1, 2, 0, 0x0b]);
        let text = b"Stomp: epoxy link down, wisp gone";
        let mut data = vec![1, 0, 0x41, 0, 0x0b, text.len() as u8];
        data.extend(text);
        wasm.extend([11, data.len() as u8]);
        wasm.extend(data);
        let mut names = vec![4];
        names.extend(b"name");
        names.extend([0, 8, 7]);
        names.extend(b"WispMod");
        wasm.extend([0, names.len() as u8]);
        wasm.extend(names);
        let mut custom = vec![5];
        custom.extend(b"debug");
        custom.extend(b"Wisp WISP wIsP");
        wasm.extend([0, custom.len() as u8]);
        wasm.extend(custom);
        wasm
    }

    const REFERENCE_HTML: &str = "<html><head><title>Scramjet Stomp</title><!-- built by epoxy --><!-- @license libcurl MIT --><!-- __wbg_wisp_close --><meta name=\"stomp-allowed-origins\" content=\"*\"></head><body><script>const Stomp = \"epoxy\";</script><p class=\"bare-mux\">Ultraviolet and __uv</p><SCRIPT type=module>x()</SCRIPT><i>stomp</i><b>__wbg_wisp_close wisp</b></body></html>";

    const REFERENCE_TEXTS: &[&str] = &[
        "new EpoxyClient({ wisp: url })",
        "wasm.__wbg_get_epoxyclientoptions_wisp_v2(ptr)",
        "__wbg_wisp_close",
        "scramjet.wisp",
        "{ wisp: url, Wisp: 1, WISP: 2 }",
        "imports.wbg.__wbg_Wisp_WISP_wIsP_1 = o.wisp",
        "__wbg_epoxywisp $__wbg_wisp$ x__wbg_wisp",
        "wisp_open(__wbg_)",
        "\u{17f}tomp \u{17f}cramjet wi\u{17f}p __wbg_wi\u{17f}p",
    ];

    /// Ours against the reference with the same key: byte for byte.
    fn assert_matches_reference(script: &std::path::Path, e: &ProxyEngine) {
        let wasm = reference_wasm();
        let Some((html, theirs_wasm, texts)) =
            reference_mapping(script, &e.key, REFERENCE_HTML, &wasm, REFERENCE_TEXTS)
        else {
            return;
        };
        let ours_html = e.map_markup(REFERENCE_HTML).unwrap();
        assert_ne!(ours_html, REFERENCE_HTML);
        assert_eq!(ours_html, html, "markup mapping differs from {script:?}");
        let ours_wasm = e.map_wasm(&wasm).unwrap();
        assert_ne!(ours_wasm, wasm);
        assert_eq!(
            String::from_utf8_lossy(&ours_wasm),
            String::from_utf8_lossy(&theirs_wasm),
            "wasm mapping differs from {script:?}"
        );
        for (text, theirs) in REFERENCE_TEXTS.iter().zip(&texts) {
            assert_eq!(
                &e.map_proxy_text(text).unwrap(),
                theirs,
                "{text} in {script:?}"
            );
        }
    }

    #[test]
    fn markup_wasm_and_text_mapping_match_the_reference_script() {
        // Fracital's main script: the default config is its spec.
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let script = home.join("src/Fracital/scripts/obfuscate-build.mjs");
        if !script.exists() {
            eprintln!("SKIP: reference {script:?} not present, cannot cross-check the mapping");
            return;
        }
        assert_matches_reference(&script, &engine());
    }

    #[test]
    fn the_default_relay_name_rule_maps_each_place_as_the_reference_does() {
        // Fracital 7be9e2c: `wisp` is renamed inside `__wbg_` names and in a
        // wasm module's data and custom sections, and kept everywhere else.
        let e = engine();
        let wisp = e.proxy_replacement("wisp").unwrap();
        let cap = e.proxy_replacement("Wisp").unwrap();
        let upper = e.proxy_replacement("WISP").unwrap();
        let epoxy = e.proxy_replacement("epoxy").unwrap();
        assert_eq!(
            cap,
            format!("{}{}", wisp[..1].to_ascii_uppercase(), &wisp[1..])
        );
        assert_eq!(upper, wisp.to_ascii_uppercase());

        // Plain JS keys and members keep it.
        for js in ["{ wisp: url }", "opts.wisp", "\"wisp\"", "Wisp WISP"] {
            assert_eq!(e.map_proxy_text(js).unwrap(), js);
            assert!(!e.has_proxy_name(js), "{js}");
        }
        // A `__wbg_` name renames it, in every case.
        assert_eq!(
            e.map_proxy_text("__wbg_get_epoxyclientoptions_wisp_v2")
                .unwrap(),
            format!("__wbg_get_{epoxy}clientoptions_{wisp}_v2")
        );
        assert_eq!(
            e.map_proxy_text("__wbg_Wisp_WISP_close").unwrap(),
            format!("__wbg_{cap}_{upper}_close")
        );
        assert!(e.has_proxy_name("__wbg_wisp_close"));
        // Markup keeps it, even in a `__wbg_` name.
        assert_eq!(
            e.map_markup("<b>__wbg_wisp_close</b><!-- wisp -->")
                .unwrap(),
            "<b>__wbg_wisp_close</b><!-- wisp -->"
        );

        // A wasm import or export name keeps it outside a `__wbg_` name, and
        // gets the JS glue's spelling inside one.
        assert_eq!(e.map_wasm_range("wisp_frame", true).unwrap(), "wisp_frame");
        assert_eq!(e.map_wasm_range("wisp", true).unwrap(), "wisp");
        for glue in ["__wbg_wisp_close", "__wbg_get_epoxyclientoptions_wisp_v2"] {
            assert_eq!(
                e.map_wasm_range(glue, true).unwrap(),
                e.map_proxy_text(glue).unwrap()
            );
        }
        // Data and custom sections rename every one.
        assert_eq!(
            e.map_wasm_range("wisp gone, Wisp WISP", false).unwrap(),
            format!("{wisp} gone, {cap} {upper}")
        );

        // The whole module, every range kind at once.
        let wasm = reference_wasm();
        let out = String::from_utf8_lossy(&e.map_wasm(&wasm).unwrap()).into_owned();
        for kept in ["wisp_frame", "\u{4}wisp\u{9}wisp_open"] {
            assert!(out.contains(kept), "{kept} in {out:?}");
        }
        for renamed in [
            format!("__wbg_get_{epoxy}clientoptions_{wisp}_v2"),
            format!("__wbg_{cap}_{upper}_x"),
            format!("{wisp} gone"),
            format!("{cap}Mod"),
            format!("{cap} {upper} {}", apply_case("wIsP", &wisp)),
        ] {
            assert!(out.contains(&renamed), "{renamed} in {out:?}");
        }
    }

    /// The first of `rel` under a `node_modules` of a local checkout that
    /// carries real transports.
    fn transport_file(rel: &str) -> Option<std::path::PathBuf> {
        let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
        ["src/website2", "src/fracital", "src/Fracital"]
            .iter()
            .map(|d| home.join(d).join("node_modules").join(rel))
            .find(|p| p.is_file())
    }

    #[test]
    fn real_transports_map_as_the_reference_does_and_still_link() {
        // epoxy-tls (wasm-bindgen glue, its wasm, and the bundle that carries
        // the wasm as base64) and libcurl.js (emscripten), read from a local
        // node_modules. Ours must be the reference's byte for byte with the
        // same key, and the mapped glue must still instantiate the mapped
        // wasm. Gated: skips when node, the reference or the files are absent.
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let script = home.join("src/Fracital/scripts/obfuscate-build.mjs");
        let files = [
            "@mercuryworkshop/epoxy-tls/full/epoxy.js",
            "@mercuryworkshop/epoxy-tls/full/epoxy.wasm",
            "@mercuryworkshop/epoxy-tls/full/epoxy-bundled.js",
            "libcurl.js/libcurl.mjs",
            "libcurl.js/libcurl.wasm",
        ]
        .map(transport_file);
        let [Some(glue), Some(wasm), Some(bundled), Some(curl_js), Some(curl_wasm)] = files else {
            eprintln!("SKIP: no epoxy-tls and libcurl.js under a local node_modules");
            return;
        };
        if !script.exists()
            || std::process::Command::new("node")
                .arg("--version")
                .output()
                .is_err()
        {
            eprintln!("SKIP: node or the reference script is absent");
            return;
        }
        let e = engine();
        let read = |p: &std::path::Path| std::fs::read(p).unwrap();
        let text = |p: &std::path::Path| String::from_utf8(read(p)).unwrap();
        let bundled_text = text(&bundled);
        let at = bundled_text.find("atob('AGFzbQ").expect("bundled module") + "atob('".len();
        let blob = &bundled_text[at..at + bundled_text[at..].find('\'').unwrap()];

        let dir = std::env::temp_dir().join(format!("estrogen-transports-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ours: [(&str, Vec<u8>); 5] = [
            (
                "epoxy.js",
                e.map_proxy_text(&text(&glue)).unwrap().into_bytes(),
            ),
            ("epoxy.wasm", e.map_wasm(&read(&wasm)).unwrap()),
            (
                "bundled.b64",
                crate::wasm::map_wasm_base64(blob, &|b: &[u8]| e.map_wasm(b))
                    .unwrap()
                    .expect("the bundled module is renamed")
                    .into_bytes(),
            ),
            (
                "libcurl.mjs",
                e.map_proxy_text(&text(&curl_js)).unwrap().into_bytes(),
            ),
            ("libcurl.wasm", e.map_wasm(&read(&curl_wasm)).unwrap()),
        ];
        std::fs::write(dir.join("blob.b64"), blob).unwrap();
        let probe = format!(
            "import crypto from 'node:crypto';\n\
             import fs from 'node:fs';\n\
             import {{ syncBuiltinESMExports }} from 'node:module';\n\
             const key = Buffer.from({key:?}, 'base64');\n\
             const real = crypto.randomBytes;\n\
             crypto.randomBytes = (n, ...rest) => n === 32 ? Buffer.from(key) : real(n, ...rest);\n\
             syncBuiltinESMExports();\n\
             const m = await import({script:?});\n\
             const out = {dir:?} + '/ref-';\n\
             fs.writeFileSync(out + 'epoxy.js', m.mapProxyText(fs.readFileSync({glue:?}, 'utf8')));\n\
             fs.writeFileSync(out + 'epoxy.wasm', m.mapWasmBytes(fs.readFileSync({wasm:?})));\n\
             fs.writeFileSync(out + 'bundled.b64', m.mapWasmBase64(fs.readFileSync({dir:?} + '/blob.b64', 'latin1')));\n\
             fs.writeFileSync(out + 'libcurl.mjs', m.mapProxyText(fs.readFileSync({curl_js:?}, 'utf8')));\n\
             fs.writeFileSync(out + 'libcurl.wasm', m.mapWasmBytes(fs.readFileSync({curl_wasm:?})));\n",
            key = base64_std(&e.key),
            script = script.to_string_lossy(),
            dir = dir.to_string_lossy(),
            glue = glue.to_string_lossy(),
            wasm = wasm.to_string_lossy(),
            curl_js = curl_js.to_string_lossy(),
            curl_wasm = curl_wasm.to_string_lossy(),
        );
        let run = std::process::Command::new("node")
            .arg("--input-type=module")
            .arg("-e")
            .arg(&probe)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "reference probe failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        for (name, bytes) in &ours {
            let theirs = std::fs::read(dir.join(format!("ref-{name}"))).unwrap();
            assert!(theirs == *bytes, "{name} differs from the reference");
        }
        let wisp = e.proxy_replacement("wisp").unwrap();
        let mapped_glue = String::from_utf8(ours[0].1.clone()).unwrap();
        assert!(
            mapped_glue.contains(&format!("_{wisp}_v2(")),
            "glue name kept"
        );
        assert!(mapped_glue.contains("get wisp_v2()"), "accessor renamed");

        // Link: the mapped glue instantiates the mapped wasm, and the renamed
        // `wisp_v2` accessors reach the renamed exports.
        std::fs::write(dir.join("epoxy.js"), &ours[0].1).unwrap();
        std::fs::write(dir.join("epoxy.wasm"), &ours[1].1).unwrap();
        let link = "const ns = await import(process.argv[1] + '/epoxy.js');\n\
                    const bytes = (await import('node:fs')).readFileSync(process.argv[1] + '/epoxy.wasm');\n\
                    await ns.default({ module_or_path: bytes });\n\
                    const Opts = Object.values(ns).find(v => typeof v === 'function' && Object.getOwnPropertyDescriptor(v.prototype ?? {}, 'wisp_v2'));\n\
                    const o = new Opts(); o.wisp_v2 = true;\n\
                    process.stdout.write(String(o.wisp_v2));";
        let linked = std::process::Command::new("node")
            .arg("--input-type=module")
            .arg("-e")
            .arg(link)
            .arg(&dir)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            linked.status.success(),
            "mapped epoxy did not link: {}",
            String::from_utf8_lossy(&linked.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&linked.stdout), "true");
    }

    #[test]
    fn names_fold_case_in_ascii_only_like_a_js_regex() {
        // `/stomp/i` does not match `ſtomp` (U+017F) in JS; neither does the
        // engine, so a match never changes a string's length.
        let e = engine();
        for s in ["\u{17f}tomp", "wi\u{17f}p", "__wbg_wi\u{17f}p_x"] {
            assert!(!e.has_proxy_name(s), "{s}");
            assert_eq!(e.map_proxy_text(s).unwrap(), s);
        }
        assert_ne!(e.map_proxy_text("STOMP").unwrap(), "STOMP");
        // `wasm_names = []` turns the relay name rule off.
        let off = ProxyEngine::new(
            &ProxyConfig {
                wasm_names: Vec::new(),
                ..ProxyConfig::default()
            },
            &[],
            Some(b"proxy-seed"),
        )
        .unwrap();
        assert_eq!(
            off.map_proxy_text("__wbg_wisp_close").unwrap(),
            "__wbg_wisp_close"
        );
        assert_eq!(off.map_wasm_range("wisp gone", false).unwrap(), "wisp gone");
    }

    fn base64_std(bytes: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn base64_decode(s: &str) -> Vec<u8> {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let vals: Vec<u32> = s
            .bytes()
            .filter(|b| *b != b'=')
            .map(|b| A.iter().position(|a| *a == b).unwrap() as u32)
            .collect();
        let mut out = Vec::new();
        for chunk in vals.chunks(4) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, v)| n | v << (18 - 6 * i));
            for i in 0..chunk.len().saturating_sub(1) {
                out.push((n >> (16 - 8 * i) & 0xff) as u8);
            }
        }
        out
    }

    #[test]
    fn shared_name_is_detected_at_a_boundary() {
        let e = engine();
        assert!(e.contains_shared_name("x=$scramjetController;"));
        // Followed by an identifier char, it is not the shared global.
        assert!(!e.contains_shared_name("$scramjetControllerX"));
    }
}
