//! Per-file key material and canary-free sampling.
//!
//! Every file estrogen encrypts gets its own ChaCha20 key, a fresh nonce per pool
//! entry, and a decoder name. [`FileKeys`] is that source of randomness. In a
//! production run it seeds from the OS; under [`crate::options::Options::seed`]
//! it seeds deterministically from the file's bytes, so a run on one input gives
//! the same output twice and the parity harness can diff it.
//!
//! Random output must never spell a canary by chance. The pool ships as base64
//! of random ciphertext, so a short canary made of base64-alphabet letters turns
//! up on some seeds with nothing to do with the source. Every base64 string estrogen
//! ships (the key and each pool entry) is rejection-sampled against the canaries,
//! case-insensitively, so a build is clean whatever its seed. This mirrors
//! `canaryFreeBase64` in `obfuscate-build.mjs`.
//!
//! A decoder name is rejection-sampled the same way. It stays `$` plus four
//! identifier digits, and it is redrawn until none of its parts equals a canary
//! (ASCII case-insensitive). Each miss consumes the next keystream bytes, so a
//! seed still yields one name. A `word` canary is only this constraint: the
//! substring scan does not look for it.
//!
//! The key ships in the file. This raises the cost of reading a build; it is not
//! secrecy. Nothing here is secret.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::chacha::Keystream;
use crate::error::{Error, Result};
use crate::options::Options;

/// How many redraws a base64 sample gets before estrogen gives up. The canary list
/// is short and the alphabet is 64 wide, so a clean sample lands in the first
/// few tries; this bound only catches a pathological list, matching the
/// reference's own cap.
const MAX_SAMPLE_ATTEMPTS: usize = 1000;

/// Per-file random source behind the key, the nonces, and the decoder name.
pub struct FileKeys {
    stream: Keystream,
    /// Canaries, lowercased, that can occur in the base64 alphabet. Only these
    /// can appear in random base64, so only these are worth checking, and the
    /// rejection loop always terminates quickly.
    b64_canaries: Vec<String>,
    /// Every non-empty canary, lowercased, and the identifier words inside
    /// each one. A generated identifier is redrawn when one of its parts
    /// equals one of these. Empty values are left out.
    name_canaries: Vec<String>,
}

impl FileKeys {
    /// Build the key source for one file.
    ///
    /// `seed_material` is the file's bytes. With [`Options::seed`] set, the
    /// per-file seed is `sha256(global_seed || 0x1f || seed_material)`, so the
    /// stream is reproducible and independent of where the file lives. Without a
    /// seed, the stream starts from 32 bytes of OS entropy and the material is
    /// ignored.
    pub fn new(options: &Options, seed_material: &[u8]) -> Result<Self> {
        let seed = match &options.seed {
            Some(global) => {
                let mut h = Sha256::new();
                h.update(global);
                h.update([0x1f]);
                h.update(seed_material);
                let digest = h.finalize();
                let mut s = [0u8; 32];
                s.copy_from_slice(&digest);
                s
            }
            None => {
                let mut s = [0u8; 32];
                getrandom::getrandom(&mut s).map_err(|e| Error::Config {
                    path: std::path::PathBuf::from("<entropy>"),
                    message: format!("could not read OS randomness: {e}"),
                })?;
                s
            }
        };
        let b64_canaries = options
            .canaries
            .iter()
            .map(|c| c.value.to_ascii_lowercase())
            .filter(|c| !c.is_empty() && c.bytes().all(is_base64_alpha))
            .collect();
        let mut name_canaries: Vec<String> = Vec::new();
        for canary in options.canaries.iter().filter(|c| !c.value.is_empty()) {
            let whole = canary.value.to_ascii_lowercase();
            // A canary that is no identifier itself, such as `__uv` or
            // `/uv/`, still has identifier words in it, and a leak gate that
            // splits names finds them in a generated name: `$uvCL` reads as
            // `uv` and `cl`. Each such word is a constraint too.
            for part in identifier_parts(&canary.value)
                .iter()
                .flat_map(|part| part.split(|c: char| !c.is_ascii_alphanumeric()))
                .filter(|part| !part.is_empty() && *part != whole)
            {
                if !name_canaries.iter().any(|c| c == part) {
                    name_canaries.push(part.to_string());
                }
            }
            if !name_canaries.contains(&whole) {
                name_canaries.push(whole);
            }
        }
        Ok(FileKeys {
            stream: Keystream::new(&seed),
            b64_canaries,
            name_canaries,
        })
    }

    /// Whether a base64 string contains a canary, case-insensitively. Only
    /// canaries expressible in the alphabet are checked.
    pub fn spells_b64_canary(&self, text: &str) -> bool {
        if self.b64_canaries.is_empty() {
            return false;
        }
        let lower = text.to_ascii_lowercase();
        self.b64_canaries.iter().any(|c| lower.contains(c))
    }

    /// Draw the per-file key: 32 random bytes whose base64 is canary-free. Both
    /// the raw key (for encryption) and its base64 (for the shipped decoder) are
    /// returned.
    pub fn draw_key(&mut self) -> Result<([u8; 32], String)> {
        for _ in 0..MAX_SAMPLE_ATTEMPTS {
            let mut key = [0u8; 32];
            self.stream.fill(&mut key);
            let b64 = STANDARD.encode(key);
            if !self.spells_b64_canary(&b64) {
                return Ok((key, b64));
            }
        }
        Err(Error::Engine("canary-free key sampling did not converge"))
    }

    /// Draw one 12-byte nonce. The canary check is on the finished pool entry
    /// (nonce and ciphertext together), so the caller redraws the nonce and
    /// re-encrypts; this just supplies the bytes.
    pub fn draw_nonce(&mut self) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        self.stream.fill(&mut nonce);
        nonce
    }

    /// Seal one plaintext into a pool entry: `base64(nonce || ChaCha20(key,
    /// nonce, plaintext))`, redrawing the nonce until the entry is canary-free.
    /// This is the per-entry half of the reference's `canaryFreeBase64`.
    pub fn seal_entry(&mut self, key: &[u8; 32], plaintext: &[u8]) -> Result<String> {
        for _ in 0..MAX_SAMPLE_ATTEMPTS {
            let nonce = self.draw_nonce();
            let ct = crate::chacha::chacha20_xor(key, &nonce, plaintext);
            let mut buf = Vec::with_capacity(nonce.len() + ct.len());
            buf.extend_from_slice(&nonce);
            buf.extend_from_slice(&ct);
            let b64 = STANDARD.encode(&buf);
            if !self.spells_b64_canary(&b64) {
                return Ok(b64);
            }
        }
        Err(Error::Engine(
            "canary-free pool entry sampling did not converge",
        ))
    }

    /// Draw a decoder name: `$` plus four identifier digits.
    ///
    /// The name is redrawn until [`identifier_parts`] contains none of the
    /// configured canary values or the identifier words inside them, so the
    /// canary `__uv` keeps `$uvCL` out, compared ASCII-case-insensitively. Word
    /// canaries and ordinary canaries are both constraints here. An empty
    /// canary is not. Each miss reads the next three keystream bytes, in order,
    /// the same way key sampling does, so a seed still produces one name. After
    /// [`MAX_SAMPLE_ATTEMPTS`] misses this returns an [`Error::Engine`].
    pub fn decoder_name(&mut self) -> Result<String> {
        for _ in 0..MAX_SAMPLE_ATTEMPTS {
            let name = self.sample_decoder_name();
            let parts = identifier_parts(&name);
            let blocked = parts
                .iter()
                .any(|part| self.name_canaries.iter().any(|c| c == part));
            if !blocked {
                return Ok(name);
            }
        }
        Err(Error::Engine(
            "canary-free decoder name sampling did not converge",
        ))
    }

    /// Four identifier digits encode all 24 random bits of one draw. `$` is a
    /// valid first character even when the first digit is a number.
    fn sample_decoder_name(&mut self) -> String {
        let mut suffix = [0u8; 3];
        self.stream.fill(&mut suffix);
        const DIGITS: &[u8; 64] =
            b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789$_";
        let value = u32::from_be_bytes([0, suffix[0], suffix[1], suffix[2]]);
        let mut name = String::from("$");
        for shift in [18, 12, 6, 0] {
            name.push(char::from(DIGITS[((value >> shift) & 63) as usize]));
        }
        name
    }
}

/// Split an identifier the way the leak gate's `identifierParts` does.
///
/// A lowercase-to-uppercase boundary, then an acronym boundary (`XMLParser`
/// becomes `XML` and `Parser`), then a split on whitespace, `_`, `$` and
/// digits. Parts are ASCII-lowercased. `$Uv2Q` is `uv` and `q`. A longer run
/// such as `xuvy` stays one part, so it does not equal the canary `uv`.
fn identifier_parts(name: &str) -> Vec<String> {
    let spaced = split_acronyms(&split_camel_boundary(name));
    spaced
        .split(is_identifier_separator)
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn is_identifier_separator(c: char) -> bool {
    c.is_whitespace() || c == '_' || c == '$' || c.is_ascii_digit()
}

/// `([a-z])([A-Z])` to `"$1 $2"`, ASCII only, non-overlapping left to right.
fn split_camel_boundary(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i].is_ascii_lowercase() && chars[i + 1].is_ascii_uppercase()
        {
            out.push(chars[i]);
            out.push(' ');
            out.push(chars[i + 1]);
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `([A-Z]+)([A-Z][a-z])` to `"$1 $2"`, ASCII only, non-overlapping.
fn split_acronyms(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = acronym_end(&chars, i) {
            let boundary = end - 2;
            for c in &chars[i..boundary] {
                out.push(*c);
            }
            out.push(' ');
            for c in &chars[boundary..end] {
                out.push(*c);
            }
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// End index (exclusive) of an `[A-Z]+[A-Z][a-z]` match starting at `start`.
fn acronym_end(chars: &[char], start: usize) -> Option<usize> {
    if start >= chars.len() || !chars[start].is_ascii_uppercase() {
        return None;
    }
    let mut end_of_uppers = start;
    while end_of_uppers < chars.len() && chars[end_of_uppers].is_ascii_uppercase() {
        end_of_uppers += 1;
    }
    if end_of_uppers < chars.len()
        && chars[end_of_uppers].is_ascii_lowercase()
        && end_of_uppers >= start + 2
    {
        Some(end_of_uppers + 1)
    } else {
        None
    }
}

/// Whether a byte is in the standard base64 alphabet (lowercased input).
fn is_base64_alpha(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'+' || b == b'/'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::Canary;

    fn opts_with_canaries(seed: &[u8], canaries: &[&str], word: bool) -> Options {
        Options {
            seed: Some(seed.to_vec()),
            canaries: canaries
                .iter()
                .map(|v| Canary {
                    value: (*v).to_string(),
                    reason: String::new(),
                    word,
                })
                .collect(),
            ..Options::default()
        }
    }

    fn opts_with_seed(seed: &[u8], canaries: &[&str]) -> Options {
        opts_with_canaries(seed, canaries, false)
    }

    fn assert_decoder_shape(name: &str) {
        assert!(name.starts_with('$'), "{name}");
        assert_eq!(name.len(), 5, "{name}");
        assert!(
            name[1..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')),
            "{name}"
        );
    }

    #[test]
    fn seeded_keys_are_reproducible() {
        let opts = opts_with_seed(b"seed-1", &[]);
        let mut a = FileKeys::new(&opts, b"file body").unwrap();
        let mut b = FileKeys::new(&opts, b"file body").unwrap();
        assert_eq!(a.draw_key().unwrap(), b.draw_key().unwrap());
        assert_eq!(a.draw_nonce(), b.draw_nonce());
        assert_eq!(a.decoder_name().unwrap(), b.decoder_name().unwrap());
    }

    #[test]
    fn different_material_diverges() {
        let opts = opts_with_seed(b"seed-1", &[]);
        let mut a = FileKeys::new(&opts, b"file one").unwrap();
        let mut b = FileKeys::new(&opts, b"file two").unwrap();
        assert_ne!(a.draw_key().unwrap().0, b.draw_key().unwrap().0);
    }

    #[test]
    fn decoder_name_shape() {
        let opts = opts_with_seed(b"s", &[]);
        let name = FileKeys::new(&opts, b"x").unwrap().decoder_name().unwrap();
        assert_decoder_shape(&name);
    }

    #[test]
    fn only_base64_expressible_canaries_are_kept() {
        // "epoxy" is all base64 letters; "Fra$tal!" has non-alphabet chars.
        let opts = opts_with_seed(b"s", &["epoxy", "Fra$tal!", "ABC"]);
        let keys = FileKeys::new(&opts, b"x").unwrap();
        assert!(keys.spells_b64_canary("zzepoxyzz"));
        assert!(keys.spells_b64_canary("qqABCqq")); // case-insensitive
        assert!(!keys.spells_b64_canary("Fra")); // the non-alphabet one was dropped
    }

    #[test]
    fn drawn_key_base64_never_spells_a_kept_canary() {
        let opts = opts_with_seed(b"canary-seed", &["aaa"]);
        let mut keys = FileKeys::new(&opts, b"body").unwrap();
        let (_, b64) = keys.draw_key().unwrap();
        assert!(!b64.to_ascii_lowercase().contains("aaa"));
    }

    #[test]
    fn identifier_parts_match_the_leak_gate_splitter() {
        let cases = [
            ("$Uv2Q", &["uv", "q"][..]),
            ("$UV2q", &["uv", "q"][..]),
            ("$uv2Q", &["uv", "q"][..]),
            ("$uV2q", &["u", "v", "q"][..]),
            ("$xuvy", &["xuvy"][..]),
            ("$Xuvy", &["xuvy"][..]),
            ("$xuVy", &["xu", "vy"][..]),
            ("XMLParser", &["xml", "parser"][..]),
            ("simpleXMLParser", &["simple", "xml", "parser"][..]),
            ("HTTPResponse", &["http", "response"][..]),
            ("offlineWithWisp", &["offline", "with", "wisp"][..]),
            ("$aB", &["a", "b"][..]),
            ("foo_bar", &["foo", "bar"][..]),
            ("foo$bar", &["foo", "bar"][..]),
            ("foo2bar", &["foo", "bar"][..]),
            ("$2Uv2", &["uv"][..]),
            ("$A2UV", &["a", "uv"][..]),
            ("$UvAB", &["uv", "ab"][..]),
            ("$UvaB", &["uva", "b"][..]),
            ("aBCd", &["a", "b", "cd"][..]),
            ("ABCDef", &["abc", "def"][..]),
            ("$", &[][..]),
        ];
        for (name, parts) in cases {
            assert_eq!(identifier_parts(name), parts, "{name}");
        }
    }

    /// The unfiltered first draw, and the name kept once `uv` is a canary.
    fn redraw_uv(seed: &[u8], canary: &str, word: bool) -> (String, String) {
        let plain = opts_with_seed(seed, &[]);
        let mut open = FileKeys::new(&plain, b"chunk").unwrap();
        let first = open.decoder_name().unwrap();
        let second = open.decoder_name().unwrap();
        let guarded = opts_with_canaries(seed, &[canary], word);
        let name = FileKeys::new(&guarded, b"chunk")
            .unwrap()
            .decoder_name()
            .unwrap();
        assert_eq!(
            name, second,
            "a redraw consumes the keystream in order, canary {canary} word {word}"
        );
        assert_decoder_shape(&name);
        assert!(
            !identifier_parts(&name).iter().any(|part| part == "uv"),
            "{name}"
        );
        let again = FileKeys::new(&guarded, b"chunk")
            .unwrap()
            .decoder_name()
            .unwrap();
        assert_eq!(name, again, "a seeded redraw stays deterministic");
        (first, name)
    }

    #[test]
    fn a_name_whose_part_is_uv_is_redrawn() {
        // `$2Uv$` is the `Uv` spelling (`$Uv2Q` splits the same way). `$O9UV`
        // is the `UV` spelling. Both parts equal `uv`; the next draw does not.
        let title = redraw_uv(&12554u32.to_le_bytes(), "uv", true);
        assert_eq!(title.0, "$2Uv$");
        assert_eq!(identifier_parts(&title.0), ["uv"]);
        assert_eq!(title.1, "$k_Ts");
        let title_plain = redraw_uv(&12554u32.to_le_bytes(), "UV", false);
        assert_eq!(title_plain.1, "$k_Ts");

        let upper = redraw_uv(&13277u32.to_le_bytes(), "uv", false);
        assert_eq!(upper.0, "$O9UV");
        assert_eq!(identifier_parts(&upper.0), ["o", "uv"]);
        assert_eq!(upper.1, "$_2$w");
        let upper_word = redraw_uv(&13277u32.to_le_bytes(), "Uv", true);
        assert_eq!(upper_word.1, "$_2$w");
    }

    #[test]
    fn a_longer_part_containing_uv_is_kept() {
        // `$siuv` splits to one part, `siuv`. It contains `uv` and is not `uv`.
        let seed = &519u32.to_le_bytes();
        let first = FileKeys::new(&opts_with_seed(seed, &[]), b"chunk")
            .unwrap()
            .decoder_name()
            .unwrap();
        assert_eq!(first, "$siuv");
        assert_eq!(identifier_parts(&first), ["siuv"]);
        for word in [false, true] {
            let name = FileKeys::new(&opts_with_canaries(seed, &["uv"], word), b"chunk")
                .unwrap()
                .decoder_name()
                .unwrap();
            assert_eq!(name, "$siuv", "word={word}");
        }
    }

    #[test]
    fn the_words_inside_a_canary_keep_a_name_out() {
        // website2 passes `__uv` and `/uv/`, not `uv`, and its leak gate
        // fails on `$uvCL` all the same. The first draw for this seed has the
        // part `uv`; with either canary the next draw is kept.
        let seed = &12554u32.to_le_bytes();
        let first = FileKeys::new(&opts_with_seed(seed, &[]), b"chunk")
            .unwrap()
            .decoder_name()
            .unwrap();
        assert_eq!(identifier_parts(&first), ["uv"]);
        for canary in ["__uv", "/uv/", "getUV"] {
            for word in [false, true] {
                let name = FileKeys::new(&opts_with_canaries(seed, &[canary], word), b"chunk")
                    .unwrap()
                    .decoder_name()
                    .unwrap();
                assert_eq!(name, "$k_Ts", "{canary} word={word}");
            }
        }
    }

    #[test]
    fn an_empty_canary_does_not_reject_a_decoder_name() {
        let seed = b"s";
        let open = FileKeys::new(&opts_with_seed(seed, &[]), b"x")
            .unwrap()
            .decoder_name()
            .unwrap();
        let empty = FileKeys::new(&opts_with_seed(seed, &[""]), b"x")
            .unwrap()
            .decoder_name()
            .unwrap();
        assert_eq!(open, empty);
    }
}
