//! LZSS compression for a VM chunk's serialized program.
//!
//! A VM chunk ships its program as one encrypted pool entry. The encryption
//! makes those bytes incompressible to a web server's transport gzip, so a large
//! program pays its full size on the wire. This compresses the program bytes
//! before they are encrypted; the runtime decompresses them after it decrypts,
//! which the transport cannot do for it. A chunk compresses only when the saved
//! bytes beat the decoder's own cost, so a small chunk never pays for it (see
//! [`super::emit_chunk`]).
//!
//! The codec is byte-aligned LZSS: a 4096-byte window, matches of 3 to 18 bytes,
//! and one flag bit per token that marks a literal byte or a two-byte back
//! reference. The stream starts with the original length as an unsigned LEB128
//! header. The emitted JS decoder is a few hundred bytes and mirrors this format
//! byte for byte.

/// Back-reference window. An offset reaches at most this many bytes back.
const WINDOW: usize = 4096;
/// Shortest match worth encoding. A match costs two bytes, so three is the
/// smallest length that beats three literals.
const MIN_MATCH: usize = 3;
/// Longest match one token encodes (the 4-bit length field plus `MIN_MATCH`).
const MAX_MATCH: usize = 18;
/// Hash table size for the match finder, one slot per 3-byte prefix hash.
const HASH_SIZE: usize = 1 << 16;
/// How far down a hash chain the finder looks before taking its best match.
const MAX_CHAIN: usize = 128;

/// Hash the 3-byte prefix at `i` into a table slot. The caller guarantees
/// `i + MIN_MATCH <= input.len()`, so the three reads are in bounds.
fn hash3(input: &[u8], i: usize) -> usize {
    (((input[i] as usize) << 8) ^ ((input[i + 1] as usize) << 4) ^ (input[i + 2] as usize))
        & (HASH_SIZE - 1)
}

/// Record `count` positions starting at `i` in the hash chains, so later matches
/// can find them. A position within `MIN_MATCH` of the end hashes nothing.
fn insert(input: &[u8], head: &mut [usize], prev: &mut [usize], i: usize, count: usize) {
    let n = input.len();
    for k in 0..count {
        let p = i + k;
        if p + MIN_MATCH <= n {
            let h = hash3(input, p);
            prev[p] = head[h];
            head[h] = p;
        }
    }
}

/// Compress `input` into the LZSS stream the emitted decoder reverses.
pub(crate) fn compress(input: &[u8]) -> Vec<u8> {
    let n = input.len();
    let mut out = Vec::with_capacity(n / 2 + 16);
    // Header: the original length, unsigned LEB128.
    let mut len = n as u64;
    loop {
        let mut byte = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    if n == 0 {
        return out;
    }

    let mut head = vec![usize::MAX; HASH_SIZE];
    let mut prev = vec![usize::MAX; n];
    let mut i = 0;
    while i < n {
        let flag_pos = out.len();
        out.push(0);
        let mut flag = 0u8;
        let mut bit = 0u8;
        while bit < 8 && i < n {
            let mut best_len = 0usize;
            let mut best_off = 0usize;
            if i + MIN_MATCH <= n {
                let start = i.saturating_sub(WINDOW);
                let max_here = (n - i).min(MAX_MATCH);
                let mut j = head[hash3(input, i)];
                let mut chain = MAX_CHAIN;
                while j != usize::MAX && j >= start && chain > 0 {
                    chain -= 1;
                    let mut l = 0;
                    while l < max_here && input[j + l] == input[i + l] {
                        l += 1;
                    }
                    if l > best_len {
                        best_len = l;
                        best_off = i - j;
                        if l == max_here {
                            break;
                        }
                    }
                    j = prev[j];
                }
            }
            if best_len >= MIN_MATCH {
                let off = best_off - 1; // 0..=4095, fits 12 bits
                out.push((off >> 4) as u8);
                out.push((((off & 0xf) << 4) as u8) | ((best_len - MIN_MATCH) as u8));
                insert(input, &mut head, &mut prev, i, best_len);
                i += best_len;
            } else {
                flag |= 1 << bit;
                out.push(input[i]);
                insert(input, &mut head, &mut prev, i, 1);
                i += 1;
            }
            bit += 1;
        }
        out[flag_pos] = flag;
    }
    out
}

#[cfg(test)]
/// The Rust mirror of the shipped JS decoder, used to prove a round trip without
/// a JS engine. The emitted decoder follows the same steps.
fn decompress(c: &[u8]) -> Vec<u8> {
    let mut pos = 0usize;
    let mut out_len = 0u64;
    let mut shift = 0;
    loop {
        let b = c[pos];
        pos += 1;
        out_len |= ((b & 0x7f) as u64) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    let out_len = out_len as usize;
    let mut out = Vec::with_capacity(out_len);
    while out.len() < out_len {
        let flag = c[pos];
        pos += 1;
        let mut bit = 0;
        while bit < 8 && out.len() < out_len {
            if flag & (1 << bit) != 0 {
                out.push(c[pos]);
                pos += 1;
            } else {
                let b0 = c[pos] as usize;
                let b1 = c[pos + 1] as usize;
                pos += 2;
                let off = ((b0 << 4) | (b1 >> 4)) + 1;
                let len = (b1 & 0xf) + MIN_MATCH;
                let src = out.len() - off;
                for k in 0..len {
                    let byte = out[src + k];
                    out.push(byte);
                }
            }
            bit += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(input: &[u8]) {
        let c = compress(input);
        assert_eq!(
            decompress(&c),
            input,
            "round trip failed for {} bytes",
            input.len()
        );
    }

    #[test]
    fn round_trips_edge_sizes() {
        round_trip(b"");
        round_trip(b"a");
        round_trip(b"ab");
        round_trip(b"abc");
        round_trip(b"abcd");
    }

    #[test]
    fn round_trips_highly_repetitive() {
        round_trip(&vec![0u8; 10_000]);
        round_trip("ab".repeat(5000).as_bytes());
        round_trip("the quick brown fox ".repeat(1000).as_bytes());
        // A run longer than one match forces many back references in a row.
        let mut v = vec![7u8; 5000];
        v.extend_from_slice(&vec![9u8; 5000]);
        round_trip(&v);
    }

    #[test]
    fn round_trips_json_like() {
        let mut s = String::new();
        for i in 0..500 {
            s.push_str(&format!("{{\"c\":\"AQIDBAUG\",\"n\":\"f{i}\",\"p\":2}},"));
        }
        round_trip(s.as_bytes());
        assert!(
            compress(s.as_bytes()).len() < s.len() / 2,
            "repetitive json should compress well"
        );
    }

    #[test]
    fn round_trips_pseudorandom() {
        // A deterministic LCG, so the test needs no rng dependency. Random bytes
        // barely compress but must still round trip exactly.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut v = Vec::new();
        for _ in 0..20_000 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            v.push((state >> 33) as u8);
        }
        round_trip(&v);
    }

    #[test]
    fn round_trips_match_at_window_edge() {
        // A match exactly WINDOW back, the furthest an offset encodes.
        let mut v = vec![0u8; WINDOW];
        v[0] = 1;
        v[1] = 2;
        v[2] = 3;
        v.push(1);
        v.push(2);
        v.push(3);
        v.push(4);
        round_trip(&v);
    }
}
