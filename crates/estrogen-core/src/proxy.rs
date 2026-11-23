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
//! Two additions sit on top of the spec. With `scope = "build"` the one map
//! renames every file in the run where the vendor scope renames the `vendor`
//! globs alone, so an app chunk
//! that the VM compiles reads the same substitute the runtime defines. And a
//! `keep` span is never renamed, so a relay host or a protocol name checked
//! outside the build keeps its letters. With `keep` empty every mapping here is
//! the spec's, byte for byte.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use globset::{Glob, GlobSet, GlobSetBuilder};
use hmac::{Hmac, Mac};
use regex::Regex;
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
        let pattern = if config.names.is_empty() {
            r"\b\B".to_string()
        } else {
            format!("(?i){}", config.names.join("|"))
        };
        let proxy_re =
            Regex::new(&pattern).map_err(|e| config_err(format!("proxy names regex: {e}")))?;
        let wasm_re = if config.wasm_names.is_empty() {
            None
        } else {
            Some(
                Regex::new(&format!("(?i){}", config.wasm_names.join("|")))
                    .map_err(|e| config_err(format!("proxy wasm_names regex: {e}")))?,
            )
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

    /// Every byte range of `s` the rename changes, in order: each proxy name
    /// outside a kept span, and each `wasm_names` token inside a wasm-bindgen
    /// glue name (`__wbg_get_options_wisp_v2`), which only a wasm module's
    /// exports and its JS glue share. The spec renames the relay name there.
    fn renamed_spans(&self, s: &str) -> Vec<(usize, usize)> {
        if self.is_kept_key(s) {
            return Vec::new();
        }
        let kept = self.kept_spans(s);
        let mut spans: Vec<(usize, usize)> = self
            .proxy_re
            .find_iter(s)
            .map(|m| (m.start(), m.end()))
            .filter(|&(a, b)| !Self::overlaps(&kept, a, b))
            .collect();
        if let Some(wasm_re) = &self.wasm_re {
            let mut extra = Vec::new();
            for glue in self.bindgen_re.find_iter(s) {
                for m in wasm_re.find_iter(glue.as_str()) {
                    let (a, b) = (glue.start() + m.start(), glue.start() + m.end());
                    if !Self::overlaps(&kept, a, b) && !Self::overlaps(&spans, a, b) {
                        extra.push((a, b));
                    }
                }
            }
            if !extra.is_empty() {
                spans.extend(extra);
                spans.sort_unstable();
            }
        }
        spans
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
        let &(start, end) = self.renamed_spans(s).first()?;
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

    /// Rename every proxy token in a string by [`proxy_replacement`], except one
    /// inside a `keep` span. The result is the same length as the input.
    pub fn map_proxy_text(&self, s: &str) -> Result<String> {
        self.replace_spans(s, &self.renamed_spans(s))
    }

    /// The spec's `mapProxyMarkup` for an HTML or SVG document: outside the
    /// `<script>` elements, a comment that names a proxy is removed unless it is
    /// a legal notice, and every proxy name is renamed as in the scripts. Script
    /// bodies are left to the script transform.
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
            if !self.has_proxy_name(c.as_str()) || self.is_legal(c.as_str()) {
                stripped.push_str(c.as_str());
            }
            last = c.end();
        }
        stripped.push_str(&part[last..]);
        self.map_proxy_text(&stripped)
    }

    /// The spec's `mapWasmBytes`: rename the proxy names in a wasm module's
    /// import and export names, its `name` section and its data, at the same
    /// length, so every section size stays valid. Inside the module (its data,
    /// its `name` section and other custom sections) the `wasm_names` tokens
    /// are renamed too, since nothing outside the module reads them there.
    pub fn map_wasm(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let failure = std::cell::RefCell::new(None);
        let map = |s: &str, interface: bool| -> Result<String> {
            let mut spans = self.renamed_spans(s);
            if let (false, Some(wasm_re)) = (interface, &self.wasm_re) {
                let kept = self.kept_spans(s);
                let extra: Vec<_> = wasm_re
                    .find_iter(s)
                    .map(|m| (m.start(), m.end()))
                    .filter(|&(a, b)| !Self::overlaps(&kept, a, b) && !Self::overlaps(&spans, a, b))
                    .collect();
                if !extra.is_empty() {
                    spans.extend(extra);
                    spans.sort_unstable();
                }
            }
            self.replace_spans(s, &spans)
        };
        let out = crate::wasm::map_wasm_bytes_tagged(bytes, &|s: &str, interface: bool| match map(
            s, interface,
        ) {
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

    /// A module importing `env.__wbg_stomp_open` and
    /// `env.__wbg_get_epoxyclientoptions_wisp_v2`, exporting `epoxyclient_new`
    /// and `wisp_frame`, with the data text `Stomp: epoxy link down, wisp gone`.
    fn reference_wasm() -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        wasm.extend([1, 4, 1, 0x60, 0, 0]);
        let mut import = vec![2];
        for field in [
            &b"__wbg_stomp_open"[..],
            b"__wbg_get_epoxyclientoptions_wisp_v2",
        ] {
            import.push(3);
            import.extend(b"env");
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
        wasm
    }

    const REFERENCE_HTML: &str = "<html><head><title>Scramjet Stomp</title><!-- built by epoxy --><!-- @license libcurl MIT --><meta name=\"stomp-allowed-origins\" content=\"*\"></head><body><script>const Stomp = \"epoxy\";</script><p class=\"bare-mux\">Ultraviolet and __uv</p><SCRIPT type=module>x()</SCRIPT><i>stomp</i></body></html>";

    const REFERENCE_TEXTS: &[&str] = &[
        "new EpoxyClient({ wisp: url })",
        "wasm.__wbg_get_epoxyclientoptions_wisp_v2(ptr)",
        "__wbg_wisp_close",
        "scramjet.wisp",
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
    fn wasm_names_match_the_reference_relay_name_rule() {
        // Fracital's newer script renames the relay name `wisp` only inside
        // `__wbg_*` glue names and in a wasm module's data and custom sections.
        // That is `wasm_names = ["wisp"]` here. It lives on a branch for now,
        // so look for any checkout of the script that has the rule.
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let fracital = home.join("src/Fracital");
        let mut candidates = vec![fracital.join("scripts/obfuscate-build.mjs")];
        if let Ok(dirs) = std::fs::read_dir(fracital.join(".claude/worktrees")) {
            for d in dirs.flatten() {
                candidates.push(d.path().join("scripts/obfuscate-build.mjs"));
            }
        }
        let Some(script) = candidates
            .into_iter()
            .find(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains("BINDGEN_NAME_RE_G")))
        else {
            eprintln!(
                "SKIP: no reference script with the relay name rule, cannot cross-check wasm_names"
            );
            return;
        };
        let config = ProxyConfig {
            wasm_names: vec!["wisp".to_string()],
            ..ProxyConfig::default()
        };
        let e = ProxyEngine::new(&config, &[], Some(b"proxy-seed")).unwrap();
        assert_matches_reference(&script, &e);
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
