//! C11 FFI bindings for `estrogen-core`: OXC JS/ESM pre-lowering, canonical
//! `ESTG` AOT IR compilation, and LightningCSS optimization.
//!
//! Designed for in-process linking with `holyWisp` (C11) and Phase 4 native
//! offline Stomp (`stomp-dom`) with zero Node/subprocess overhead. See
//! `include/estrogen_aot.h` for the C11 header.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

use std::ptr;
use std::slice;

use estrogen_core::{
    compile_to_ir, compile_tsx_to_ir, prelower_for_realm, transform_tsx, CssConfig, JsxRuntimeMode,
    RealmLowerOptions, TsxOptions,
};

/// Heap-allocated output buffer matching `EstrogenBuffer` in `estrogen_aot.h`.
#[repr(C)]
pub struct EstrogenBuffer {
    /// Pointer to heap-allocated output bytes (or null if `len == 0`).
    pub data: *mut u8,
    /// Number of valid bytes at `data`.
    pub len: usize,
    /// `0` on success; nonzero on error (`data` carries UTF-8 error text).
    pub status: i32,
}

fn ok_buffer(bytes: Vec<u8>) -> EstrogenBuffer {
    let mut boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let data = if len == 0 {
        ptr::null_mut()
    } else {
        let ptr = boxed.as_mut_ptr();
        std::mem::forget(boxed);
        ptr
    };
    EstrogenBuffer {
        data,
        len,
        status: 0,
    }
}

fn err_buffer(status: i32, msg: impl Into<String>) -> EstrogenBuffer {
    let bytes = msg.into().into_bytes();
    let mut buf = ok_buffer(bytes);
    buf.status = status;
    buf
}

/// Read a UTF-8 string slice from raw C `(ptr, len)` arguments.
///
/// # Safety
/// Caller must ensure `ptr` is valid for `len` bytes when `len > 0`.
unsafe fn read_utf8<'a>(ptr: *const u8, len: usize) -> Result<&'a str, EstrogenBuffer> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(err_buffer(1, "null source pointer with non-zero length"));
    }
    // SAFETY: Caller guarantees `ptr` points to `len` readable bytes.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|e| err_buffer(2, format!("invalid UTF-8 input: {e}")))
}

/// Pre-lower JavaScript or ES module source for `StompRealm`/`StompVM`.
///
/// Returns JSON `{"code":...,"sha256":...,"imports":[...],"exports":[...],
/// "free_globals":[...],"module_lowered":...}` in `data` when `status == 0`.
///
/// # Safety
/// `src_ptr` must be valid for `src_len` bytes when `src_len > 0`.
#[no_mangle]
pub unsafe extern "C" fn estrogen_prelower_js(
    src_ptr: *const u8,
    src_len: usize,
    is_module: i32,
    lower_globals: i32,
) -> EstrogenBuffer {
    let src = match unsafe { read_utf8(src_ptr, src_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    let opts = RealmLowerOptions {
        module: is_module != 0,
        lower_globals: lower_globals != 0,
        ..RealmLowerOptions::default()
    };
    match prelower_for_realm(src, &opts) {
        Ok(lowered) => match serde_json::to_vec(&lowered) {
            Ok(json) => ok_buffer(json),
            Err(e) => err_buffer(4, e.to_string()),
        },
        Err(e) => err_buffer(3, e.to_string()),
    }
}

/// Compile JavaScript or ES module source into canonical unencrypted `ESTG`
/// binary IR.
///
/// # Safety
/// `src_ptr` must be valid for `src_len` bytes when `src_len > 0`.
#[no_mangle]
pub unsafe extern "C" fn estrogen_compile_ir(
    src_ptr: *const u8,
    src_len: usize,
    is_module: i32,
) -> EstrogenBuffer {
    let src = match unsafe { read_utf8(src_ptr, src_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    match compile_to_ir(src, is_module != 0) {
        Ok(ir) => match ir.to_binary() {
            Ok(bin) => ok_buffer(bin),
            Err(e) => err_buffer(4, e.to_string()),
        },
        Err(e) => err_buffer(3, e.to_string()),
    }
}

/// Optimize CSS in-process with LightningCSS using default modern targets
/// (including Safari / iOS Safari 15.4).
///
/// # Safety
/// `src_ptr` must be valid for `src_len` bytes when `src_len > 0`.
#[no_mangle]
pub unsafe extern "C" fn estrogen_optimize_css(
    src_ptr: *const u8,
    src_len: usize,
) -> EstrogenBuffer {
    let src = match unsafe { read_utf8(src_ptr, src_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        match estrogen_core::pass::css::optimize_css(src, &CssConfig::default()) {
            Some(out) => ok_buffer(out.into_bytes()),
            None => ok_buffer(src.as_bytes().to_vec()),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        ok_buffer(src.as_bytes().to_vec())
    }
}

const TSX_FLAG_DEV: u32 = 1 << 0;
const TSX_FLAG_REFRESH: u32 = 1 << 1;
const TSX_FLAG_CLASSIC_JSX: u32 = 1 << 2;

fn tsx_options_from_ffi(filename: &str, flags: u32) -> TsxOptions {
    TsxOptions {
        filename: if filename.is_empty() {
            "index.tsx".to_string()
        } else {
            filename.to_string()
        },
        jsx_runtime: if (flags & TSX_FLAG_CLASSIC_JSX) != 0 {
            JsxRuntimeMode::Classic
        } else {
            JsxRuntimeMode::Automatic
        },
        development: (flags & TSX_FLAG_DEV) != 0,
        refresh: (flags & TSX_FLAG_REFRESH) != 0,
        ..TsxOptions::default()
    }
}

/// Transform TypeScript / JSX / TSX / React 18/19 source into clean JavaScript
/// JSON (`TsxOutput`).
///
/// # Safety
/// `src_ptr` and `filename_ptr` must be valid for their respective byte lengths.
#[no_mangle]
pub unsafe extern "C" fn estrogen_transform_tsx(
    src_ptr: *const u8,
    src_len: usize,
    filename_ptr: *const u8,
    filename_len: usize,
    flags: u32,
) -> EstrogenBuffer {
    let src = match unsafe { read_utf8(src_ptr, src_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    let filename = match unsafe { read_utf8(filename_ptr, filename_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    let opts = tsx_options_from_ffi(filename, flags);
    match transform_tsx(src, &opts) {
        Ok(out) => match serde_json::to_vec(&out) {
            Ok(json) => ok_buffer(json),
            Err(e) => err_buffer(4, e.to_string()),
        },
        Err(e) => err_buffer(3, e.to_string()),
    }
}

/// Transform TypeScript / JSX / TSX / React 18/19 source and compile directly
/// into an AOT-optimized `ESTG` v1 binary IR blob.
///
/// # Safety
/// `src_ptr` and `filename_ptr` must be valid for their respective byte lengths.
#[no_mangle]
pub unsafe extern "C" fn estrogen_compile_tsx_ir(
    src_ptr: *const u8,
    src_len: usize,
    filename_ptr: *const u8,
    filename_len: usize,
    flags: u32,
) -> EstrogenBuffer {
    let src = match unsafe { read_utf8(src_ptr, src_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    let filename = match unsafe { read_utf8(filename_ptr, filename_len) } {
        Ok(s) => s,
        Err(buf) => return buf,
    };
    let opts = tsx_options_from_ffi(filename, flags);
    match compile_tsx_to_ir(src, &opts) {
        Ok(ir) => match ir.to_binary() {
            Ok(bin) => ok_buffer(bin),
            Err(e) => err_buffer(4, e.to_string()),
        },
        Err(e) => err_buffer(3, e.to_string()),
    }
}

/// Free an [`EstrogenBuffer`] allocated by this library.
///
/// # Safety
/// `buf` must have been returned by an `estrogen_*` function in this library
/// and must not be freed more than once.
#[no_mangle]
pub unsafe extern "C" fn estrogen_free_buffer(buf: EstrogenBuffer) {
    if !buf.data.is_null() && buf.len > 0 {
        // SAFETY: `buf.data` was allocated by `Box<[u8]>` of length `buf.len`.
        let slice_ptr = ptr::slice_from_raw_parts_mut(buf.data, buf.len);
        let _ = unsafe { Box::from_raw(slice_ptr) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use estrogen_core::StompIrModule;

    #[test]
    fn ffi_prelower_ir_and_css_round_trip() {
        let js = b"export function greet() { return fetch('/api'); }";
        let buf = unsafe { estrogen_prelower_js(js.as_ptr(), js.len(), 1, 1) };
        assert_eq!(buf.status, 0);
        let json = unsafe { slice::from_raw_parts(buf.data, buf.len) };
        let v: serde_json::Value = serde_json::from_slice(json).unwrap();
        assert_eq!(v["module_lowered"], true);
        assert_eq!(v["exports"], serde_json::json!(["greet"]));
        assert!(v["code"].as_str().unwrap().contains("__stomp_env__.fetch"));
        unsafe { estrogen_free_buffer(buf) };

        let ir_buf = unsafe { estrogen_compile_ir(js.as_ptr(), js.len(), 1) };
        assert_eq!(ir_buf.status, 0);
        let ir_bytes = unsafe { slice::from_raw_parts(ir_buf.data, ir_buf.len) };
        assert_eq!(&ir_bytes[0..4], b"ESTG");
        let ir = StompIrModule::from_binary(ir_bytes).unwrap();
        assert_eq!(ir.exports, vec!["greet"]);
        unsafe { estrogen_free_buffer(ir_buf) };

        let css = b".card { color: #ffffff; & .t { user-select: none; } }";
        let css_buf = unsafe { estrogen_optimize_css(css.as_ptr(), css.len()) };
        assert_eq!(css_buf.status, 0);
        let css_out =
            std::str::from_utf8(unsafe { slice::from_raw_parts(css_buf.data, css_buf.len) })
                .unwrap();
        assert!(css_out.contains(".card .t"));
        assert!(css_out.contains("-webkit-user-select:none"));
        unsafe { estrogen_free_buffer(css_buf) };

        let tsx = br#"'use client';
export const Badge = <T,>(p: { v: T }) => <><span>{String(p.v)}</span></>;
"#;
        let fname = b"Badge.tsx";
        let tsx_buf = unsafe {
            estrogen_transform_tsx(
                tsx.as_ptr(),
                tsx.len(),
                fname.as_ptr(),
                fname.len(),
                TSX_FLAG_DEV | TSX_FLAG_REFRESH,
            )
        };
        assert_eq!(tsx_buf.status, 0);
        let tsx_json: serde_json::Value =
            serde_json::from_slice(unsafe { slice::from_raw_parts(tsx_buf.data, tsx_buf.len) })
                .unwrap();
        assert_eq!(tsx_json["directives"], serde_json::json!(["use client"]));
        assert!(tsx_json["code"]
            .as_str()
            .unwrap()
            .contains("react/jsx-dev-runtime"));
        assert!(tsx_json["code"].as_str().unwrap().contains("$RefreshReg$"));
        unsafe { estrogen_free_buffer(tsx_buf) };

        let tsx_ir_buf = unsafe {
            estrogen_compile_tsx_ir(tsx.as_ptr(), tsx.len(), fname.as_ptr(), fname.len(), 0)
        };
        assert_eq!(tsx_ir_buf.status, 0);
        let tsx_ir_bytes = unsafe { slice::from_raw_parts(tsx_ir_buf.data, tsx_ir_buf.len) };
        assert!(StompIrModule::validate_cached_data(
            tsx_ir_bytes,
            std::str::from_utf8(tsx).unwrap()
        ));
        let tsx_ir = StompIrModule::from_binary(tsx_ir_bytes).unwrap();
        assert_eq!(tsx_ir.exports, vec!["Badge"]);
        unsafe { estrogen_free_buffer(tsx_ir_buf) };
    }

    #[test]
    fn ffi_handles_null_pointers_invalid_utf8_and_syntax_errors_safely() {
        // Null pointer with non-zero length returns status != 0.
        let null_err = unsafe { estrogen_prelower_js(ptr::null(), 5, 0, 1) };
        assert_ne!(null_err.status, 0);
        unsafe { estrogen_free_buffer(null_err) };

        // Invalid UTF-8 returns status != 0.
        let bad_utf8 = [0xffu8, 0xfe, 0xfd];
        let utf8_err = unsafe { estrogen_compile_ir(bad_utf8.as_ptr(), bad_utf8.len(), 0) };
        assert_ne!(utf8_err.status, 0);
        unsafe { estrogen_free_buffer(utf8_err) };

        // Syntax error returns status != 0 with diagnostic text.
        let bad_js = b"function (";
        let syn_err = unsafe { estrogen_prelower_js(bad_js.as_ptr(), bad_js.len(), 0, 1) };
        assert_ne!(syn_err.status, 0);
        assert!(syn_err.len > 0);
        unsafe { estrogen_free_buffer(syn_err) };

        // Malformed CSS fails closed (returns original bytes, status 0).
        let bad_css = b"a[ { color: red }";
        let css_buf = unsafe { estrogen_optimize_css(bad_css.as_ptr(), bad_css.len()) };
        assert_eq!(css_buf.status, 0);
        let out = unsafe { slice::from_raw_parts(css_buf.data, css_buf.len) };
        assert_eq!(out, bad_css);
        unsafe { estrogen_free_buffer(css_buf) };

        // Freeing an empty/null buffer is a safe no-op.
        unsafe {
            estrogen_free_buffer(EstrogenBuffer {
                data: ptr::null_mut(),
                len: 0,
                status: 0,
            })
        };
    }
}
