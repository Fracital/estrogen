//! The canary scan: find every canary in a file's bytes, in every form a
//! shipped file can carry it.
//!
//! One [`CanaryScanner`] is built per run from the canary list and reused for
//! every file. It matches all canaries in one Aho-Corasick pass per form, not
//! one substring search per canary, so a 255-entry list costs about one scan
//! of each file instead of 255.
//!
//! The forms:
//! - the bytes as written, optionally ignoring ASCII case;
//! - percent-decoded text, when the file has a `%` (`%5F%5Fname` in an href);
//! - base64, standard and URL-safe, at each of the 3 byte alignments, for a
//!   canary long enough that its encoded form cannot turn up by chance;
//! - the unpacked contents of a gzip file (`.gz`, or any file that starts with
//!   the gzip magic), scanned in all the forms above.
//!
//! A canary shorter than [`SHORT`] bytes made only of base64 alphabet
//! characters (`wisp`, `bare`) matches by chance inside VM bytecode and other
//! encoded blobs. A plain match of one inside a run of at least [`BLOB_RUN`]
//! base64 alphabet characters is ignored; outside such a run (`wispURL`,
//! `"wisp"`) it still fails the build.
//!
//! A canary with `word` set is not substring-scanned, including its encoded
//! forms. It is only a constraint on names estrogen generates, so a short word
//! does not false-positive inside VM bytecode.

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine as _;

use crate::options::Canary;

/// A canary shorter than this, made only of base64 alphabet characters, is
/// ignored inside a long base64 run, where it turns up by chance.
pub const SHORT: usize = 8;

/// How long a run of base64 alphabet characters must be to count as an
/// encoded blob for [`SHORT`] canaries.
pub const BLOB_RUN: usize = 64;

/// The fewest encoded characters a base64 form must have to be matched. Fewer
/// would turn up by chance in a large build.
const MIN_ENCODED: usize = 8;

/// The most bytes a gzip file may unpack to before the scan gives up on it and
/// fails closed. A served `.gz` this large is not something to ship unchecked.
const MAX_GUNZIP: u64 = 256 * 1024 * 1024;

/// The form a canary was found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The bytes as written.
    Plain,
    /// After percent-decoding.
    PercentDecoded,
    /// Standard base64.
    Base64,
    /// URL-safe base64.
    Base64Url,
}

impl Form {
    /// A short label for messages and reports.
    pub fn label(self) -> &'static str {
        match self {
            Form::Plain => "plain",
            Form::PercentDecoded => "percent-encoded",
            Form::Base64 => "base64",
            Form::Base64Url => "base64url",
        }
    }
}

/// One canary found in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// The canary's value, as listed.
    pub value: String,
    /// The form it was found in.
    pub form: Form,
    /// Whether it was found inside the file's unpacked gzip contents.
    pub gzip: bool,
}

impl Hit {
    /// The form for a message: `plain`, `base64`, `base64 in gzip`.
    pub fn describe(&self) -> String {
        if self.gzip {
            format!("{} in gzip", self.form.label())
        } else {
            self.form.label().to_string()
        }
    }
}

/// Finds every canary in a file's bytes. Build it once per run.
pub struct CanaryScanner {
    values: Vec<String>,
    /// Whether the canary at the same index is short and base64-alphabet only.
    short: Vec<bool>,
    /// Plain needles, one per canary, case-insensitive when asked.
    plain: Option<AhoCorasick>,
    /// Encoded needles, always case-sensitive, and which canary and form each
    /// one is for.
    encoded: Option<AhoCorasick>,
    encoded_owner: Vec<(usize, Form)>,
}

impl CanaryScanner {
    /// Build the scanner. Empty values are dropped, and so is a `word` canary:
    /// that value is not a substring to find, in any form. `ignore_case` makes
    /// the plain and percent-decoded forms match without regard to ASCII case;
    /// the base64 forms are always exact.
    pub fn new(canaries: &[Canary], ignore_case: bool) -> Self {
        let values: Vec<String> = canaries
            .iter()
            .filter(|c| !c.word)
            .map(|c| c.value.clone())
            .filter(|v| !v.is_empty())
            .collect();
        let short = values
            .iter()
            .map(|v| v.len() < SHORT && v.bytes().all(is_base64_byte))
            .collect();

        let mut encoded = Vec::new();
        let mut encoded_owner = Vec::new();
        for (i, value) in values.iter().enumerate() {
            let standard = base64_forms(value.as_bytes(), false);
            for needle in base64_forms(value.as_bytes(), true) {
                // A form with no `+` or `/` reads the same in both alphabets;
                // it is one needle, reported as base64, so one occurrence is
                // one hit.
                if !standard.contains(&needle) {
                    encoded.push(needle);
                    encoded_owner.push((i, Form::Base64Url));
                }
            }
            for needle in standard {
                encoded.push(needle);
                encoded_owner.push((i, Form::Base64));
            }
        }

        let build = |needles: &[Vec<u8>], case: bool| -> Option<AhoCorasick> {
            if needles.is_empty() {
                return None;
            }
            AhoCorasickBuilder::new()
                .ascii_case_insensitive(case)
                .match_kind(MatchKind::Standard)
                .build(needles)
                .ok()
        };
        let plain_needles: Vec<Vec<u8>> = values.iter().map(|v| v.as_bytes().to_vec()).collect();
        CanaryScanner {
            plain: build(&plain_needles, ignore_case),
            encoded: build(&encoded, false),
            values,
            short,
            encoded_owner,
        }
    }

    /// Whether the list is empty, so a caller can skip reading a file.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Every canary found in `bytes`, at most one hit per canary and form, in
    /// list order. A gzip file is unpacked and its contents scanned too.
    ///
    /// Returns `Err` with a message when a gzip file cannot be unpacked or
    /// unpacks to more than 256 MB: a file the scan cannot read is not passed.
    pub fn scan(&self, bytes: &[u8]) -> std::result::Result<Vec<Hit>, String> {
        let mut hits = Vec::new();
        if self.is_empty() {
            return Ok(hits);
        }
        self.scan_text(bytes, false, &mut hits);
        if is_gzip(bytes) {
            let inner = gunzip(bytes)?;
            self.scan_text(&inner, true, &mut hits);
        }
        Ok(hits)
    }

    fn scan_text(&self, bytes: &[u8], gzip: bool, hits: &mut Vec<Hit>) {
        self.scan_plain(bytes, Form::Plain, gzip, None, hits);
        if bytes.contains(&b'%') {
            let (decoded, escapes) = percent_decode(bytes);
            if decoded.len() != bytes.len() {
                self.scan_plain(&decoded, Form::PercentDecoded, gzip, Some(&escapes), hits);
            }
        }
        if let Some(ac) = &self.encoded {
            for m in ac.find_overlapping_iter(bytes) {
                let (i, form) = self.encoded_owner[m.pattern().as_usize()];
                push_hit(hits, &self.values[i], form, gzip);
            }
        }
    }

    /// Scan `bytes` with the plain needles. With `escapes`, the prefix count of
    /// decoded `%XX` escapes from [`percent_decode`], a match counts only when
    /// its span decoded at least one escape; a span with none is the plain text,
    /// which the plain scan already reported.
    fn scan_plain(
        &self,
        bytes: &[u8],
        form: Form,
        gzip: bool,
        escapes: Option<&[u32]>,
        hits: &mut Vec<Hit>,
    ) {
        let Some(ac) = &self.plain else { return };
        for m in ac.find_overlapping_iter(bytes) {
            let i = m.pattern().as_usize();
            if self.short[i] && in_blob(bytes, m.start(), m.end()) {
                continue;
            }
            if escapes.is_some_and(|e| e[m.end()] == e[m.start()]) {
                continue;
            }
            push_hit(hits, &self.values[i], form, gzip);
        }
    }
}

fn push_hit(hits: &mut Vec<Hit>, value: &str, form: Form, gzip: bool) {
    if !hits
        .iter()
        .any(|h| h.value == value && h.form == form && h.gzip == gzip)
    {
        hits.push(Hit {
            value: value.to_string(),
            form,
            gzip,
        });
    }
}

fn is_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'=')
}

/// Whether `start..end` sits inside a run of at least [`BLOB_RUN`] base64
/// alphabet bytes.
fn in_blob(bytes: &[u8], start: usize, end: usize) -> bool {
    let mut lo = start;
    while lo > 0 && is_base64_byte(bytes[lo - 1]) {
        lo -= 1;
        if end - lo >= BLOB_RUN {
            return true;
        }
    }
    let mut hi = end;
    while hi < bytes.len() && is_base64_byte(bytes[hi]) {
        hi += 1;
        if hi - lo >= BLOB_RUN {
            return true;
        }
    }
    hi - lo >= BLOB_RUN
}

/// The base64 text a value always encodes to, at each of the 3 byte
/// alignments: the characters whose 6 bits all come from the value, so they do
/// not depend on the bytes around it. Forms shorter than [`MIN_ENCODED`] are
/// left out.
fn base64_forms(value: &[u8], url_safe: bool) -> Vec<Vec<u8>> {
    let mut forms = Vec::new();
    for k in 0..3usize {
        let mut input = vec![0u8; k];
        input.extend_from_slice(value);
        let text = if url_safe {
            URL_SAFE_NO_PAD.encode(&input)
        } else {
            STANDARD_NO_PAD.encode(&input)
        };
        let start = (8 * k).div_ceil(6);
        let end = (8 * (k + value.len())) / 6;
        if end > start && end - start >= MIN_ENCODED {
            let form = text.as_bytes()[start..end].to_vec();
            if !forms.contains(&form) {
                forms.push(form);
            }
        }
    }
    forms
}

/// Decode `%XX` escapes; anything else, including a malformed escape, is kept.
/// Also returns, for each offset into the decoded bytes and one past the end,
/// how many decoded bytes before it came from an escape.
fn percent_decode(bytes: &[u8]) -> (Vec<u8>, Vec<u32>) {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut escapes = Vec::with_capacity(bytes.len() + 1);
    let mut count = 0u32;
    escapes.push(count);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                count += 1;
                escapes.push(count);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        escapes.push(count);
        i += 1;
    }
    (out, escapes)
}

fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() > 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

fn gunzip(bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes)
        .take(MAX_GUNZIP + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("gzip contents could not be read for the canary scan: {e}"))?;
    if out.len() as u64 > MAX_GUNZIP {
        return Err("gzip contents are over 256 MB, too large for the canary scan".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn scanner(values: &[&str], ignore_case: bool) -> CanaryScanner {
        let list: Vec<Canary> = values
            .iter()
            .map(|v| Canary {
                value: v.to_string(),
                reason: String::new(),
                word: false,
            })
            .collect();
        CanaryScanner::new(&list, ignore_case)
    }

    fn found(s: &CanaryScanner, bytes: &[u8]) -> Vec<(String, &'static str, bool)> {
        s.scan(bytes)
            .unwrap()
            .into_iter()
            .map(|h| (h.value, h.form.label(), h.gzip))
            .collect()
    }

    #[test]
    fn a_word_canary_is_not_scanned_inside_text_that_contains_it() {
        let text = b"vm bytecode uv xuvy still has the letters";
        let word = Canary {
            value: "uv".to_string(),
            reason: "short word".to_string(),
            word: true,
        };
        let plain = Canary {
            value: "uv".to_string(),
            reason: String::new(),
            word: false,
        };
        assert!(CanaryScanner::new(std::slice::from_ref(&word), false)
            .scan(text)
            .unwrap()
            .is_empty());
        let hits = found(&CanaryScanner::new(&[plain], false), text);
        assert_eq!(hits, [("uv".to_string(), "plain", false)]);
        let other = Canary {
            value: "plaincanary".to_string(),
            reason: String::new(),
            word: false,
        };
        let mixed = found(
            &CanaryScanner::new(&[word, other], false),
            b"uv sits beside plaincanary",
        );
        assert_eq!(mixed, [("plaincanary".to_string(), "plain", false)]);
    }

    #[test]
    fn every_canary_in_a_file_is_found_not_only_the_first() {
        let s = scanner(&["alphacanary", "betacanary"], false);
        let hits = found(&s, br#".x{content:"alphacanary"}.y{content:"betacanary"}"#);
        assert_eq!(
            hits,
            [
                ("alphacanary".into(), "plain", false),
                ("betacanary".into(), "plain", false)
            ]
        );
    }

    #[test]
    fn case_is_exact_unless_asked() {
        let text = br#".x{content:"SCRAMJET"}"#;
        assert!(found(&scanner(&["scramjet"], false), text).is_empty());
        assert_eq!(found(&scanner(&["scramjet"], true), text).len(), 1);
    }

    #[test]
    fn a_percent_encoded_canary_is_found() {
        let s = scanner(&["__plant_canary_url__"], false);
        let html = b"<a href=\"/q?x=%5F%5Fplant%5Fcanary%5Furl%5F%5F\">x</a>";
        assert_eq!(
            found(&s, html),
            [("__plant_canary_url__".into(), "percent-encoded", false)]
        );
    }

    #[test]
    fn a_plain_hit_is_not_reported_again_as_percent_encoded() {
        // Bug 36: a file with a `%XX` escape elsewhere and the canary only in
        // plain text reported it twice, once as "percent-encoded".
        let s = scanner(&["bare"], false);
        let text = b"::bare_event %41%42 ::bare_event";
        assert_eq!(found(&s, text), [("bare".into(), "plain", false)]);
        let both = b"::bare_event %62%61re";
        assert_eq!(
            found(&s, both),
            [
                ("bare".into(), "plain", false),
                ("bare".into(), "percent-encoded", false)
            ]
        );
    }

    #[test]
    fn a_base64_canary_is_found_at_every_alignment_and_alphabet() {
        let value = "wss://holywisp.fracit.al/";
        let s = scanner(&[value], false);
        for prefix in ["", "x", "xx"] {
            for url_safe in [false, true] {
                let input = format!("{prefix}{value}??>>");
                let text = if url_safe {
                    URL_SAFE_NO_PAD.encode(&input)
                } else {
                    STANDARD_NO_PAD.encode(&input)
                };
                let hits = found(&s, format!("data:;base64,{text}").as_bytes());
                assert!(!hits.is_empty(), "missed {prefix:?} url_safe={url_safe}");
            }
        }
    }

    #[test]
    fn a_canary_inside_gzip_is_found() {
        // Repeat the text so deflate compresses it and the raw bytes no longer
        // spell the canary; only the unpacked contents do.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        for _ in 0..64 {
            gz.write_all(b"hello img.stomp-plant-canary.example ")
                .unwrap();
        }
        let bytes = gz.finish().unwrap();
        let s = scanner(&["stomp-plant-canary"], false);
        assert!(!bytes.windows(18).any(|w| w == b"stomp-plant-canary"));
        assert_eq!(
            found(&s, &bytes),
            [("stomp-plant-canary".into(), "plain", true)]
        );
    }

    #[test]
    fn a_wasm_name_is_found_in_binary_bytes() {
        let mut wasm = b"\0asm\x01\0\0\0\x07\x1a".to_vec();
        wasm.extend_from_slice(b"__wbg_epoxyclient_free\0\0");
        let s = scanner(&["__wbg_epoxyclient_free"], false);
        assert_eq!(found(&s, &wasm).len(), 1);
    }

    #[test]
    fn a_short_canary_inside_vm_bytecode_is_chance_not_a_leak() {
        // The run website2 hit: VM bytecode that happens to spell `wisp`.
        let blob = b"\"...Uwcc3lQK8VYbvp+rLmicxxYfEYKF0TSEcwispsZ/CVT0aGVsbG8gd29ybGQgdGhpcyBpcyBsb25n...\"";
        let s = scanner(&["wisp"], false);
        assert!(found(&s, blob).is_empty());
        // The same word as a name or a string still fails.
        assert_eq!(found(&s, b"const wispURL = 1;").len(), 1);
        assert_eq!(found(&s, b"x={\"wisp\":u}").len(), 1);
    }

    #[test]
    fn short_canaries_get_no_base64_form() {
        assert!(base64_forms(b"wisp", false).is_empty());
        assert_eq!(base64_forms(b"__wbg_epoxyclient_free", false).len(), 3);
    }

    #[test]
    fn an_empty_list_finds_nothing() {
        assert!(scanner(&[], false).scan(b"anything").unwrap().is_empty());
    }

    #[test]
    fn a_broken_gzip_fails_closed() {
        let s = scanner(&["x-canary-x"], false);
        assert!(s.scan(&[0x1f, 0x8b, 8, 0, 1, 2, 3]).is_err());
    }
}
