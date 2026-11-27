//! The VM chunk's decoder, compiled to a tiny WebAssembly module.
//!
//! estrogen's outer pool decoder and the inner constant-pool seal both run
//! ChaCha20 (RFC 8439) and the LZSS inflate of `emit_decompressor`. Shipped as
//! readable JS, those two routines are what a reader reimplements to peel a
//! build. This crate is the same two routines, compiled to wasm32 and embedded
//! in the chunk, so the cipher is not readable JavaScript. It is `no_std` with
//! no allocator: the JS loader writes inputs into the exported work buffer and
//! reads outputs back. Keep it byte-identical to `estrogen-core`'s
//! `crate::chacha` and `vm::compress`; the node parity tests prove they agree.
//!
//! Build (the checked-in `.wasm` is regenerated from this source):
//! `cargo build --manifest-path vm-decoder/Cargo.toml --target
//! wasm32-unknown-unknown --release`, then strip the custom sections.

#![no_std]

use core::panic::PanicInfo;
use core::slice;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // A malformed input traps rather than reads out of bounds. The chunk never
    // reaches here on estrogen's own output.
    loop {}
}

/// The shared work buffer. Zero-initialized, so it adds no bytes to the `.wasm`
/// file, only a linear-memory reservation. It holds the key, nonce, the
/// ciphertext and the inflated output for one decode, which the JS loader lays
/// out. Two megabytes covers every chunk estrogen emits; a larger program keeps
/// the readable-JS fallback.
const CAP: usize = 2 * 1024 * 1024;
static mut BUF: [u8; CAP] = [0u8; CAP];

/// The base of the work buffer in this module's linear memory.
#[no_mangle]
pub extern "C" fn base() -> *mut u8 {
    core::ptr::addr_of_mut!(BUF) as *mut u8
}

/// The capacity of the work buffer, so the loader can fall back when a decode
/// would not fit.
#[no_mangle]
pub extern "C" fn cap() -> usize {
    CAP
}

#[inline(always)]
fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

#[inline(always)]
fn load_le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// ChaCha20 (RFC 8439) in-place XOR of `len` bytes at `data`, keyed by the 32
/// bytes at `key` and the 12-byte nonce at `nonce`, block counter from 0.
/// Matches `estrogen-core`'s `chacha::chacha20_xor`.
///
/// # Safety
/// The three pointers must address `32`, `12` and `len` readable/writable bytes
/// in this module's linear memory; the JS loader guarantees it.
#[no_mangle]
pub unsafe extern "C" fn chacha(key: *const u8, nonce: *const u8, data: *mut u8, len: usize) {
    let key = slice::from_raw_parts(key, 32);
    let nonce = slice::from_raw_parts(nonce, 12);
    let data = slice::from_raw_parts_mut(data, len);
    let mut kw = [0u32; 8];
    let mut i = 0;
    while i < 8 {
        kw[i] = load_le(key, i * 4);
        i += 1;
    }
    let (n0, n1, n2) = (load_le(nonce, 0), load_le(nonce, 4), load_le(nonce, 8));
    let mut counter: u32 = 0;
    let mut off = 0;
    while off < len {
        let init: [u32; 16] = [
            0x6170_7865,
            0x3320_646e,
            0x7962_2d32,
            0x6b20_6574,
            kw[0],
            kw[1],
            kw[2],
            kw[3],
            kw[4],
            kw[5],
            kw[6],
            kw[7],
            counter,
            n0,
            n1,
            n2,
        ];
        let mut s = init;
        let mut r = 0;
        while r < 10 {
            quarter(&mut s, 0, 4, 8, 12);
            quarter(&mut s, 1, 5, 9, 13);
            quarter(&mut s, 2, 6, 10, 14);
            quarter(&mut s, 3, 7, 11, 15);
            quarter(&mut s, 0, 5, 10, 15);
            quarter(&mut s, 1, 6, 11, 12);
            quarter(&mut s, 2, 7, 8, 13);
            quarter(&mut s, 3, 4, 9, 14);
            r += 1;
        }
        let n = core::cmp::min(64, len - off);
        let mut i = 0;
        while i < n {
            let word = s[i / 4].wrapping_add(init[i / 4]);
            let byte = (word >> ((i % 4) * 8)) as u8;
            data[off + i] ^= byte;
            i += 1;
        }
        counter = counter.wrapping_add(1);
        off += 64;
    }
}

/// LZSS inflate matching `emit_decompressor`: a leading unsigned LEB128 length,
/// then one flag byte per eight tokens, each a literal byte or a two-byte back
/// reference. Writes the decompressed bytes to `dst` and returns their length.
///
/// # Safety
/// `src` must address `src_len` readable bytes and `dst` the decompressed
/// length of writable bytes, both in this module's linear memory.
#[no_mangle]
pub unsafe extern "C" fn inflate(src: *const u8, src_len: usize, dst: *mut u8) -> usize {
    let src = slice::from_raw_parts(src, src_len);
    let mut size = 0usize;
    let mut shift = 0u32;
    let mut pos = 0usize;
    loop {
        let b = src[pos];
        pos += 1;
        size |= ((b & 127) as usize) << shift;
        shift += 7;
        if b & 128 == 0 {
            break;
        }
    }
    let out = slice::from_raw_parts_mut(dst, size);
    let mut w = 0usize;
    while w < size {
        let flags = src[pos];
        pos += 1;
        let mut k = 0;
        while k < 8 && w < size {
            if flags & (1 << k) != 0 {
                out[w] = src[pos];
                pos += 1;
                w += 1;
            } else {
                let x = src[pos] as usize;
                let y = src[pos + 1] as usize;
                pos += 2;
                let dist = ((x << 4) | (y >> 4)) + 1;
                let len = (y & 15) + 3;
                let mut c = w - dist;
                let mut j = 0;
                while j < len {
                    out[w] = out[c];
                    w += 1;
                    c += 1;
                    j += 1;
                }
            }
            k += 1;
        }
    }
    size
}
