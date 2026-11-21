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

/// Longest Huffman code [`huffman_pack`] represents. The length table stores one
/// byte per symbol, and the decoder shifts a 32-bit accumulator, so 24 bits is a
/// safe ceiling that covers every LZSS output up to roughly 120 KB (a program
/// JSON of a few hundred KB). A rarer, larger skew that would need a longer code
/// makes the pack decline, and the chunk then ships LZSS only.
const HUFFMAN_MAX_BITS: usize = 24;

/// Canonical Huffman code lengths for `freq`, or `None` when fewer than two
/// symbols occur or an optimal code would exceed [`HUFFMAN_MAX_BITS`]. The
/// lengths follow the usual Huffman construction: repeatedly merge the two
/// least frequent nodes, then read each leaf's depth.
fn huffman_lengths(freq: &[u64; 256]) -> Option<[u8; 256]> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    if freq.iter().filter(|&&f| f > 0).count() < 2 {
        return None;
    }
    // Node freqs: leaves 0..256, internal nodes appended. `parent` grows with it.
    let mut node_freq: Vec<u64> = freq.to_vec();
    let mut parent: Vec<usize> = vec![usize::MAX; 256];
    let mut heap: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();
    for (i, &f) in freq.iter().enumerate() {
        if f > 0 {
            heap.push(Reverse((f, i)));
        }
    }
    while heap.len() > 1 {
        let Reverse((fa, a)) = heap.pop().expect("two nodes");
        let Reverse((fb, b)) = heap.pop().expect("two nodes");
        let id = node_freq.len();
        node_freq.push(fa + fb);
        parent.push(usize::MAX);
        parent[a] = id;
        parent[b] = id;
        heap.push(Reverse((fa + fb, id)));
    }
    let mut lengths = [0u8; 256];
    for (sym, len) in lengths.iter_mut().enumerate() {
        if freq[sym] == 0 {
            continue;
        }
        let mut depth = 0usize;
        let mut node = sym;
        while parent[node] != usize::MAX {
            node = parent[node];
            depth += 1;
        }
        if depth > HUFFMAN_MAX_BITS {
            return None;
        }
        *len = depth as u8;
    }
    Some(lengths)
}

/// Canonical codes for the given lengths: within each length, symbols take codes
/// in increasing symbol order; a longer length starts where the previous one
/// ends, shifted left. The JS decoder rebuilds the same assignment from the
/// per-length counts, so the two stay one contract.
fn canonical_codes(lengths: &[u8; 256]) -> [(u32, u8); 256] {
    let mut count = [0u32; HUFFMAN_MAX_BITS + 1];
    for &l in lengths.iter() {
        if l > 0 {
            count[l as usize] += 1;
        }
    }
    let mut next = [0u32; HUFFMAN_MAX_BITS + 1];
    let mut code = 0u32;
    for bits in 1..=HUFFMAN_MAX_BITS {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    let mut codes = [(0u32, 0u8); 256];
    for (sym, &l) in lengths.iter().enumerate() {
        if l > 0 {
            codes[sym] = (next[l as usize], l);
            next[l as usize] += 1;
        }
    }
    codes
}

/// Entropy-code already-LZSS'd `data` with a canonical Huffman table. Returns
/// `None` when it would not apply (fewer than two distinct bytes, or an optimal
/// code longer than [`HUFFMAN_MAX_BITS`]); the caller then ships LZSS alone. The
/// layout is: the byte count as unsigned LEB128, 256 bytes of code lengths (one
/// per symbol, 0 for an absent symbol), then the codes packed most significant
/// bit first.
pub(crate) fn huffman_pack(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let mut freq = [0u64; 256];
    for &b in data {
        freq[b as usize] += 1;
    }
    let lengths = huffman_lengths(&freq)?;
    let codes = canonical_codes(&lengths);

    let mut out = Vec::with_capacity(data.len() / 2 + 160);
    let mut len = data.len() as u64;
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
    out.extend_from_slice(&lengths);
    let mut acc = 0u32;
    let mut nbits = 0u32;
    for &b in data {
        let (code, l) = codes[b as usize];
        for shift in (0..l).rev() {
            acc = (acc << 1) | ((code >> shift) & 1);
            nbits += 1;
            if nbits == 8 {
                out.push(acc as u8);
                acc = 0;
                nbits = 0;
            }
        }
    }
    if nbits > 0 {
        out.push((acc << (8 - nbits)) as u8);
    }
    Some(out)
}

/// Window of the DEFLATE-class codec, the furthest back a match reaches.
const DEFLATE_WINDOW: usize = 32768;
/// Longest match the DEFLATE-class codec encodes.
const DEFLATE_MAX_MATCH: usize = 258;
/// Hash chain depth the DEFLATE-class match finder walks per position.
const DEFLATE_CHAIN: usize = 1024;
/// Longest Huffman code in the DEFLATE-class codec; a length is one nibble.
const DEFLATE_MAX_BITS: usize = 15;
/// Literal and length alphabet: 256 literals, then 16 length buckets.
const DEFLATE_LITLEN: usize = 256 + 16;
/// Distance alphabet: 30 distance buckets.
const DEFLATE_DIST: usize = 30;
/// A length-3 match farther back than this costs more than three literals.
const DEFLATE_FAR3: usize = 4096;

/// One token of the LZ77 parse.
#[derive(Clone, Copy)]
enum Token {
    Literal(u8),
    /// A match: length (3..=258) and distance (1..=32768).
    Match(usize, usize),
}

/// Bucket a non-negative value `v` as `(symbol, extra bit count, extra value)`.
/// Values 0..=3 are their own symbol; above that each power-of-two range splits
/// in two, and the low bits ride along as extra bits. Lengths use `len - 3` and
/// distances use `dist - 1`, so both alphabets share one decoder routine.
fn bucket(v: usize) -> (usize, u32, usize) {
    if v < 4 {
        return (v, 0, 0);
    }
    let e = (usize::BITS - 1 - v.leading_zeros()) - 1;
    let b = (v >> e) & 1;
    (2 * (e as usize + 1) + b, e, v & ((1 << e) - 1))
}

/// Longest match for position `i` as `(length, distance)`, `(0, 0)` when none.
fn deflate_find(input: &[u8], head: &[usize], prev: &[usize], i: usize) -> (usize, usize) {
    let n = input.len();
    if i + MIN_MATCH > n {
        return (0, 0);
    }
    let start = i.saturating_sub(DEFLATE_WINDOW);
    let max_here = (n - i).min(DEFLATE_MAX_MATCH);
    let mut best = (0, 0);
    let mut j = head[hash3(input, i)];
    let mut chain = DEFLATE_CHAIN;
    while j != usize::MAX && j >= start && chain > 0 {
        chain -= 1;
        let mut l = 0;
        while l < max_here && input[j + l] == input[i + l] {
            l += 1;
        }
        if l > best.0 {
            best = (l, i - j);
            if l == max_here {
                break;
            }
        }
        j = prev[j];
    }
    if best.0 == MIN_MATCH && best.1 > DEFLATE_FAR3 {
        return (0, 0);
    }
    best
}

/// Greedy-with-one-step-lazy LZ77 parse of `input` into tokens.
fn deflate_parse(input: &[u8]) -> Vec<Token> {
    let n = input.len();
    let mut head = vec![usize::MAX; HASH_SIZE];
    let mut prev = vec![usize::MAX; n];
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < n {
        let (len, dist) = deflate_find(input, &head, &prev, i);
        if len >= MIN_MATCH {
            // Lazy step: a longer match one byte later beats this one.
            insert(input, &mut head, &mut prev, i, 1);
            let (len2, _) = if len < DEFLATE_MAX_MATCH {
                deflate_find(input, &head, &prev, i + 1)
            } else {
                (0, 0)
            };
            if len2 > len {
                tokens.push(Token::Literal(input[i]));
                i += 1;
                continue;
            }
            tokens.push(Token::Match(len, dist));
            insert(input, &mut head, &mut prev, i + 1, len - 1);
            i += len;
        } else {
            tokens.push(Token::Literal(input[i]));
            insert(input, &mut head, &mut prev, i, 1);
            i += 1;
        }
    }
    tokens
}

/// Length-limited Huffman code lengths for `freq`, each at most
/// [`DEFLATE_MAX_BITS`]. One used symbol gets length 1; none used gives all
/// zeros. When the optimal code is too deep the frequencies are flattened and
/// the build repeats, which always ends since equal weights give a balanced tree.
fn limited_lengths(freq: &[u64]) -> Vec<u8> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let used = freq.iter().filter(|&&f| f > 0).count();
    let mut lengths = vec![0u8; freq.len()];
    if used == 0 {
        return lengths;
    }
    if used == 1 {
        let at = freq.iter().position(|&f| f > 0).expect("one used");
        lengths[at] = 1;
        return lengths;
    }
    let mut f: Vec<u64> = freq.to_vec();
    loop {
        let mut node_freq = f.clone();
        let mut parent = vec![usize::MAX; f.len()];
        let mut heap = BinaryHeap::new();
        for (i, &w) in f.iter().enumerate() {
            if w > 0 {
                heap.push(Reverse((w, i)));
            }
        }
        while heap.len() > 1 {
            let Reverse((fa, a)) = heap.pop().expect("two nodes");
            let Reverse((fb, b)) = heap.pop().expect("two nodes");
            let id = node_freq.len();
            node_freq.push(fa + fb);
            parent.push(usize::MAX);
            parent[a] = id;
            parent[b] = id;
            heap.push(Reverse((fa + fb, id)));
        }
        let mut deepest = 0;
        for (sym, len) in lengths.iter_mut().enumerate() {
            if f[sym] == 0 {
                continue;
            }
            let mut depth = 0;
            let mut node = sym;
            while parent[node] != usize::MAX {
                node = parent[node];
                depth += 1;
            }
            *len = depth as u8;
            deepest = deepest.max(depth);
        }
        if deepest <= DEFLATE_MAX_BITS {
            return lengths;
        }
        for w in f.iter_mut() {
            if *w > 0 {
                *w = (*w).div_ceil(2);
            }
        }
    }
}

/// Canonical codes for `lengths`: shorter codes first, ties by symbol index.
fn deflate_codes(lengths: &[u8]) -> Vec<u32> {
    let mut count = [0u32; DEFLATE_MAX_BITS + 1];
    for &l in lengths {
        if l > 0 {
            count[l as usize] += 1;
        }
    }
    let mut next = [0u32; DEFLATE_MAX_BITS + 1];
    let mut code = 0u32;
    for bits in 1..=DEFLATE_MAX_BITS {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    let mut codes = vec![0u32; lengths.len()];
    for (sym, &l) in lengths.iter().enumerate() {
        if l > 0 {
            codes[sym] = next[l as usize];
            next[l as usize] += 1;
        }
    }
    codes
}

/// LSB-first bit writer.
struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    /// Append the low `count` bits of `value`, lowest bit first.
    fn bits(&mut self, value: u64, count: u32) {
        self.acc |= value << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// Append a Huffman code, most significant bit first.
    fn code(&mut self, code: u32, len: u8) {
        for shift in (0..len).rev() {
            self.bits(((code >> shift) & 1) as u64, 1);
        }
    }
}

/// Compress `input` with the DEFLATE-class codec. The stream is the original
/// length as unsigned LEB128, then a bit stream (least significant bit first):
/// the 272 literal/length and 30 distance code lengths as one sequence (a
/// nonzero length is 4 bits; a zero is 4 zero bits then 4 bits of run length
/// minus one), then the tokens. A literal/length symbol below 256 is a literal
/// byte; `256 + s` is a length bucket `s` followed by its extra bits and a
/// distance bucket symbol with its extra bits. See [`bucket`]. Matches reach 32
/// KB back and run 3 to 258 bytes. There is no end symbol, the length header
/// stops the decoder.
#[allow(dead_code)] // integrated into chunk emission separately
pub(crate) fn deflate_compress(input: &[u8]) -> Vec<u8> {
    let mut w = BitWriter {
        out: Vec::new(),
        acc: 0,
        n: 0,
    };
    let mut len = input.len() as u64;
    let mut header = Vec::new();
    loop {
        let mut byte = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        header.push(byte);
        if len == 0 {
            break;
        }
    }
    if input.is_empty() {
        return header;
    }
    let tokens = deflate_parse(input);
    let mut lf = vec![0u64; DEFLATE_LITLEN];
    let mut df = vec![0u64; DEFLATE_DIST];
    for t in &tokens {
        match *t {
            Token::Literal(b) => lf[b as usize] += 1,
            Token::Match(l, d) => {
                lf[256 + bucket(l - MIN_MATCH).0] += 1;
                df[bucket(d - 1).0] += 1;
            }
        }
    }
    let ll = limited_lengths(&lf);
    let dl = limited_lengths(&df);
    let lc = deflate_codes(&ll);
    let dc = deflate_codes(&dl);
    let all: Vec<u8> = ll.iter().chain(dl.iter()).copied().collect();
    let mut k = 0;
    while k < all.len() {
        if all[k] > 0 {
            w.bits(all[k] as u64, 4);
            k += 1;
        } else {
            let mut run = 0;
            while k + run < all.len() && all[k + run] == 0 && run < 16 {
                run += 1;
            }
            w.bits(0, 4);
            w.bits((run - 1) as u64, 4);
            k += run;
        }
    }
    for t in &tokens {
        match *t {
            Token::Literal(b) => w.code(lc[b as usize], ll[b as usize]),
            Token::Match(l, d) => {
                let (ls, lb, lx) = bucket(l - MIN_MATCH);
                w.code(lc[256 + ls], ll[256 + ls]);
                w.bits(lx as u64, lb);
                let (ds, db, dx) = bucket(d - 1);
                w.code(dc[ds], dl[ds]);
                w.bits(dx as u64, db);
            }
        }
    }
    if w.n > 0 {
        w.out.push(w.acc as u8);
    }
    header.extend_from_slice(&w.out);
    header
}

/// The JS decoder for [`deflate_compress`], as an arrow-function expression over
/// the `Uint8Array` of compressed bytes that returns the original bytes. The
/// integrator binds it with [`emit_deflate_decoder`].
#[allow(dead_code)] // integrated into chunk emission separately
pub(crate) const DEFLATE_DECODER_JS: &str =
    "a=>{var s=0,h=0,n=0,b,p=0,k=0,t,l,D,L=new Uint8Array(302),\
o,q,g,m,d,x,A,B;do{b=a[n++];s|=(b&127)<<h;h+=7}while(b&128);q=n*8;\
g=c=>{for(var v=0,j=0;j<c;j++,q++)v|=(a[q>>3]>>(q&7)&1)<<j;return v};\
while(k<302)(t=g(4))?L[k++]=t:k+=g(4)+1;\
m=(f,e)=>{var C=new Uint16Array(16),i=f;for(;i<e;)C[L[i++]]++;\
return[C,[...Array(e-f).keys()].filter(i=>L[f+i]).sort((x,y)=>L[f+x]-L[f+y])]};\
d=([C,S])=>{var e=0,f=0,j=0,l=0,u;while(++l<16){e|=g(1);u=C[l];\
if(e-u<f)return S[j+e-f];j+=u;f+=u;f<<=1;e<<=1}};\
x=u=>u<4?u:g((u>>1)-1)|(2|u&1)<<(u>>1)-1;\
A=m(0,272);B=m(272,302);o=new Uint8Array(s);\
while(p<s)if((t=d(A))<256)o[p++]=t;else{l=x(t-256)+3;D=x(d(B))+1;for(;l--;p++)o[p]=o[p-D]}\
return o}";

/// `const <name>=<decoder>;`, the form a chunk emits.
#[allow(dead_code)] // integrated into chunk emission separately
pub(crate) fn emit_deflate_decoder(name: &str) -> String {
    format!("const {name}={DEFLATE_DECODER_JS};")
}

#[cfg(test)]
/// The Rust mirror of [`DEFLATE_DECODER_JS`], step for step.
fn deflate_decompress(c: &[u8]) -> Vec<u8> {
    let mut pos = 0usize;
    let mut s = 0u64;
    let mut shift = 0;
    loop {
        let b = c[pos];
        pos += 1;
        s |= ((b & 0x7f) as u64) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    let s = s as usize;
    if s == 0 {
        return Vec::new();
    }
    let mut q = pos * 8;
    let mut g = |count: u32| -> usize {
        let mut v = 0;
        for j in 0..count {
            v |= (((c[q >> 3] >> (q & 7)) & 1) as usize) << j;
            q += 1;
        }
        v
    };
    let mut lens = [0u8; DEFLATE_LITLEN + DEFLATE_DIST];
    let mut k = 0;
    while k < lens.len() {
        let t = g(4);
        if t > 0 {
            lens[k] = t as u8;
            k += 1;
        } else {
            k += g(4) + 1;
        }
    }
    let build = |from: usize, to: usize| {
        let mut count = [0usize; 16];
        let mut syms: Vec<usize> = (0..to - from).filter(|&i| lens[from + i] > 0).collect();
        for &i in &syms {
            count[lens[from + i] as usize] += 1;
        }
        syms.sort_by_key(|&i| lens[from + i]);
        (count, syms)
    };
    let a = build(0, DEFLATE_LITLEN);
    let b = build(DEFLATE_LITLEN, DEFLATE_LITLEN + DEFLATE_DIST);
    let mut out: Vec<u8> = Vec::with_capacity(s);
    let sym = |g: &mut dyn FnMut(u32) -> usize, t: &([usize; 16], Vec<usize>)| -> usize {
        let (mut e, mut f, mut j) = (0i64, 0i64, 0i64);
        for l in 1..16 {
            e |= g(1) as i64;
            let u = t.0[l] as i64;
            if e - u < f {
                return t.1[(j + e - f) as usize];
            }
            j += u;
            f += u;
            f <<= 1;
            e <<= 1;
        }
        panic!("bad code");
    };
    let extra = |g: &mut dyn FnMut(u32) -> usize, u: usize| -> usize {
        if u < 4 {
            u
        } else {
            g((u >> 1) as u32 - 1) | ((2 | (u & 1)) << ((u >> 1) - 1))
        }
    };
    while out.len() < s {
        let t = sym(&mut g, &a);
        if t < 256 {
            out.push(t as u8);
        } else {
            let l = extra(&mut g, t - 256) + 3;
            let ds = sym(&mut g, &b);
            let d = extra(&mut g, ds) + 1;
            for _ in 0..l {
                let byte = out[out.len() - d];
                out.push(byte);
            }
        }
    }
    out
}

#[cfg(test)]
/// The Rust mirror of the shipped JS Huffman decoder, used to prove a round trip
/// without a JS engine.
fn huffman_unpack(c: &[u8]) -> Vec<u8> {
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
    let mut lengths = [0u8; 256];
    lengths.copy_from_slice(&c[pos..pos + 256]);
    pos += 256;
    let mut count = [0u16; HUFFMAN_MAX_BITS + 1];
    for &l in lengths.iter() {
        if l > 0 {
            count[l as usize] += 1;
        }
    }
    let mut offset = [0u16; HUFFMAN_MAX_BITS + 1];
    for bits in 2..=HUFFMAN_MAX_BITS {
        offset[bits] = offset[bits - 1] + count[bits - 1];
    }
    let mut symbols = [0u16; 256];
    for (sym, &l) in lengths.iter().enumerate() {
        if l > 0 {
            symbols[offset[l as usize] as usize] = sym as u16;
            offset[l as usize] += 1;
        }
    }
    let mut out = Vec::with_capacity(out_len);
    let mut bit = 0usize;
    while out.len() < out_len {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        // `l` is the current code length, not just an index: the canonical decode
        // walks lengths while `code`/`first`/`index` evolve per length.
        #[allow(clippy::needless_range_loop)]
        for l in 1..=HUFFMAN_MAX_BITS {
            let b = (c[pos + (bit >> 3)] >> (7 - (bit & 7))) & 1;
            bit += 1;
            code |= b as i32;
            let cnt = count[l] as i32;
            if code - cnt < first {
                out.push(symbols[(index + code - first) as usize] as u8);
                break;
            }
            index += cnt;
            first += cnt;
            first <<= 1;
            code <<= 1;
        }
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
        // The entropy stage, when it applies, reverses exactly too: LZSS then
        // Huffman on the way in, Huffman then LZSS on the way out.
        if let Some(packed) = huffman_pack(&c) {
            assert_eq!(
                huffman_unpack(&packed),
                c,
                "huffman round trip failed for {} lzss bytes",
                c.len()
            );
            assert_eq!(
                decompress(&huffman_unpack(&packed)),
                input,
                "lzss+huffman round trip failed for {} bytes",
                input.len()
            );
        }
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
    fn huffman_declines_or_round_trips_edge_alphabets() {
        // Fewer than two distinct bytes: the pack declines.
        assert!(huffman_pack(b"").is_none());
        assert!(huffman_pack(&vec![42u8; 1000]).is_none());
        // Exactly two symbols: a valid one-bit-each code.
        let two: Vec<u8> = (0..1000)
            .map(|i| if i % 3 == 0 { 0u8 } else { 255u8 })
            .collect();
        let packed = huffman_pack(&two).expect("two symbols pack");
        assert_eq!(huffman_unpack(&packed), two);
        // A skewed 256-symbol alphabet still round trips when it packs.
        let mut skew = Vec::new();
        for s in 0..256u16 {
            skew.extend(std::iter::repeat_n(s as u8, (s as usize) + 1));
        }
        if let Some(p) = huffman_pack(&skew) {
            assert_eq!(huffman_unpack(&p), skew);
        }
    }

    #[test]
    fn huffman_beats_plain_lzss_on_json() {
        // The entropy stage must actually shrink repetitive json's LZSS output.
        let mut s = String::new();
        for i in 0..2000 {
            s.push_str(&format!(
                "{{\"c\":\"AQIDBAUGBwgJCgsM\",\"n\":\"fn{i}\",\"p\":3}},"
            ));
        }
        let lzss = compress(s.as_bytes());
        let packed = huffman_pack(&lzss).expect("json lzss packs");
        assert_eq!(huffman_unpack(&packed), lzss);
        assert!(
            packed.len() < lzss.len(),
            "huffman {} should beat lzss {}",
            packed.len(),
            lzss.len()
        );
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

    fn lcg_bytes(seed: u64, n: usize, modulus: u64) -> Vec<u8> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((state >> 33) % modulus) as u8
            })
            .collect()
    }

    fn json_like(n: usize) -> Vec<u8> {
        let mut s = String::new();
        for i in 0..n {
            s.push_str(&format!(
                "{{\"c\":\"AQIDBAUGBwgJCgsM\",\"n\":\"fn{i}\",\"p\":{}}},",
                i % 7
            ));
        }
        s.into_bytes()
    }

    /// Every input the deflate tests round trip, including a fuzz sweep.
    fn deflate_corpus() -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = vec![
            vec![],
            b"a".to_vec(),
            b"ab".to_vec(),
            b"abc".to_vec(),
            b"abcabcabcabc".to_vec(),
            vec![0u8; 100_000],
            "ab".repeat(5000).into_bytes(),
            "the quick brown fox ".repeat(1000).into_bytes(),
            json_like(500),
            json_like(3000),
            lcg_bytes(1, 20_000, 256),
        ];
        // A match exactly at the 32 KB window edge, and one just past it.
        for gap in [DEFLATE_WINDOW, DEFLATE_WINDOW + 1] {
            let mut w = lcg_bytes(9, gap, 256);
            w[..4].copy_from_slice(b"WXYZ");
            w.extend_from_slice(b"WXYZ!");
            v.push(w);
        }
        for seed in 0..120u64 {
            let n = (seed as usize * 37) % 3000 + 1;
            let modulus = [2, 3, 4, 16, 64, 256][seed as usize % 6];
            v.push(lcg_bytes(seed + 100, n, modulus));
        }
        // Skewed frequencies force the length limit to flatten.
        let mut skew = Vec::new();
        for s in 0..256usize {
            skew.extend(std::iter::repeat_n(s as u8, 1 << (s % 17).min(15)));
        }
        v.push(skew);
        v
    }

    #[test]
    fn deflate_round_trips_corpus() {
        for input in deflate_corpus() {
            let c = deflate_compress(&input);
            assert_eq!(
                deflate_decompress(&c),
                input,
                "deflate round trip failed for {} bytes",
                input.len()
            );
        }
    }

    #[test]
    fn deflate_beats_lzss_huffman_on_json() {
        let json = json_like(2000);
        let lzss = compress(&json);
        let huff = huffman_pack(&lzss).expect("packs");
        let d = deflate_compress(&json);
        assert!(
            d.len() < huff.len(),
            "deflate {} vs huffman {}",
            d.len(),
            huff.len()
        );
    }

    /// The shipped JS decoder, run in node, reproduces what the Rust compressor
    /// wrote, byte for byte.
    #[test]
    fn deflate_js_decoder_matches_in_node() {
        use base64::Engine as _;
        use std::process::Command;
        if !matches!(Command::new("node").arg("--version").output(), Ok(o) if o.status.success()) {
            eprintln!("SKIP: node not found on PATH, cannot verify the deflate JS decoder");
            return;
        }
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut cases = String::from("[");
        for input in deflate_corpus() {
            let c = deflate_compress(&input);
            cases.push_str(&format!(
                "[\"{}\",\"{}\"],",
                b64.encode(&c),
                b64.encode(&input)
            ));
        }
        cases.push(']');
        let script = format!(
            "{}\nconst cases={cases};let bad=0;\
for(const [c,e] of cases){{const got=N(new Uint8Array(Buffer.from(c,'base64')));\
const want=Buffer.from(e,'base64');if(Buffer.compare(Buffer.from(got),want)!==0)bad++}}\
console.log(bad===0?'OK '+cases.length:'BAD '+bad)",
            emit_deflate_decoder("N")
        );
        let mut path = std::env::temp_dir();
        path.push(format!("estrogen-deflate-{}.js", std::process::id()));
        std::fs::write(&path, script).expect("write script");
        let out = Command::new("node").arg(&path).output().expect("run node");
        std::fs::remove_file(&path).ok();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "node failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.starts_with("OK"), "node decoder mismatch: {stdout}");
    }

    /// Measures all schemes on the real ruffle program JSON when it exists.
    /// Run with `--nocapture` to see the table.
    #[test]
    fn deflate_measures_on_ruffle_program() {
        let path = "/home/user/src/website2/dist/client/ruffle/core.ruffle.99037c3e46986c91597b.js";
        let Ok(src) = std::fs::read_to_string(path) else {
            eprintln!("SKIP: ruffle bundle not found");
            return;
        };
        let handle = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || crate::vm::compile_module_json(&src, "deflate-measure"))
            .expect("spawn");
        let Some(json) = handle.join().expect("join") else {
            eprintln!("SKIP: ruffle bundle did not compile standalone");
            return;
        };
        let json = json.into_bytes();
        let lzss = compress(&json);
        let huff = huffman_pack(&lzss).expect("packs");
        let d = deflate_compress(&json);
        assert_eq!(deflate_decompress(&d), json);
        let pct = |x: usize| 100.0 * x as f64 / json.len() as f64;
        eprintln!(
            "ruffle json {} bytes: lzss {} ({:.1}%), lzss+huffman {} ({:.1}%), deflate {} ({:.1}%), decoder {} bytes",
            json.len(), lzss.len(), pct(lzss.len()), huff.len(), pct(huff.len()),
            d.len(), pct(d.len()), DEFLATE_DECODER_JS.len()
        );
        for n in [2_000usize, 5_000, 10_000, 20_000, 50_000, 100_000] {
            let part = &json[..n];
            let h = huffman_pack(&compress(part)).expect("packs").len();
            let f = deflate_compress(part).len();
            eprintln!(
                "  prefix {n}: huffman {h}, deflate {f}, saves {}",
                h as i64 - f as i64
            );
        }
        if let Ok(dir) = std::env::var("ESTROGEN_DUMP_JSON") {
            std::fs::write(dir, &json).ok();
        }
    }
}
