//! Canonical unencrypted IR / AOT bytecode export for Phase 4 native offline
//! Stomp execution (`stomp-dom` + `holyWisp`).
//!
//! Unlike estrogen's obfuscation output (which encrypts the constant pool with
//! ChaCha20 and permutes opcodes per build), [`compile_to_ir`] produces a
//! deterministic, unencrypted [`StompIrModule`] with fixed canonical opcode
//! indices (`0..OP_NAMES.len()`), extracted `imports`/`exports`/`free_globals`,
//! pre-lowered JavaScript fallback, and a zero-copy `ESTG` binary framing
//! suitable for `mmap` and shared memory.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::realm::{prelower_for_realm, RealmLowerOptions};
use crate::vm::opcodes::OP_NAMES;

/// 4-byte magic prefix for [`StompIrModule::to_binary`].
pub const IR_MAGIC: [u8; 4] = *b"ESTG";

/// Current binary IR schema version.
pub const IR_VERSION: u32 = 1;

/// Flag bit indicating canonical VM bytecode is present in `program`.
pub const IR_FLAG_HAS_BYTECODE: u32 = 1 << 0;

/// Flag bit indicating the source was compiled as an ES module.
pub const IR_FLAG_IS_MODULE: u32 = 1 << 1;

/// Canonical unencrypted IR module emitted by [`compile_to_ir`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StompIrModule {
    /// IR schema version (currently `1`).
    pub version: u32,
    /// Lowercase hex SHA-256 of the input JavaScript source.
    pub sha256: String,
    /// True when compiled as an ES module.
    pub module: bool,
    /// Static ESM import specifiers (in source order).
    pub imports: Vec<String>,
    /// Exported binding names (in source order).
    pub exports: Vec<String>,
    /// Unresolved global identifiers referenced by the script/module.
    pub free_globals: Vec<String>,
    /// Fixed canonical opcode table (`opcodes[i]` corresponds to opcode byte `i`).
    pub opcodes: Vec<String>,
    /// Canonical unencrypted VM program JSON (when the chunk fits the VM subset),
    /// or `None` when the host should execute `lowered_code`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<Value>,
    /// Pre-lowered JavaScript from [`prelower_for_realm`] (always present).
    pub lowered_code: String,
}

impl StompIrModule {
    /// Serialize into the deterministic `ESTG` binary framing:
    /// - bytes `0..4`: `b"ESTG"` magic
    /// - bytes `4..8`: `IR_VERSION` (`u32` little-endian)
    /// - bytes `8..12`: flags (`u32` little-endian)
    /// - bytes `12..16`: payload length (`u32` little-endian)
    /// - bytes `16..`: UTF-8 canonical JSON payload
    pub fn to_binary(&self) -> Result<Vec<u8>> {
        let payload = serde_json::to_vec(self).map_err(|e| Error::Config {
            path: PathBuf::from("<ir>"),
            message: format!("could not serialize IR module: {e}"),
        })?;
        let len = u32::try_from(payload.len()).map_err(|_| Error::Config {
            path: PathBuf::from("<ir>"),
            message: "IR payload exceeds 4 GiB".to_string(),
        })?;
        let mut flags = 0u32;
        if self.program.is_some() {
            flags |= IR_FLAG_HAS_BYTECODE;
        }
        if self.module {
            flags |= IR_FLAG_IS_MODULE;
        }
        let mut out = Vec::with_capacity(16 + payload.len());
        out.extend_from_slice(&IR_MAGIC);
        out.extend_from_slice(&IR_VERSION.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Parse a [`StompIrModule`] from `ESTG` binary bytes.
    pub fn from_binary(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 16 || bytes[0..4] != IR_MAGIC {
            return Err(Error::Config {
                path: PathBuf::from("<ir>"),
                message: "invalid ESTG IR magic header".to_string(),
            });
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != IR_VERSION {
            return Err(Error::Config {
                path: PathBuf::from("<ir>"),
                message: format!("unsupported ESTG IR version {version}"),
            });
        }
        let payload_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if bytes.len() != 16 + payload_len {
            return Err(Error::Config {
                path: PathBuf::from("<ir>"),
                message: format!(
                    "ESTG IR payload length mismatch: header={payload_len}, actual={}",
                    bytes.len().saturating_sub(16)
                ),
            });
        }
        serde_json::from_slice(&bytes[16..]).map_err(|e| Error::Config {
            path: PathBuf::from("<ir>"),
            message: format!("could not decode ESTG IR payload: {e}"),
        })
    }
}

/// Compile `source` into a canonical unencrypted [`StompIrModule`].
pub fn compile_to_ir(source: &str, module: bool) -> Result<StompIrModule> {
    let lowered = prelower_for_realm(
        source,
        &RealmLowerOptions {
            module,
            ..RealmLowerOptions::default()
        },
    )?;
    let program = crate::vm::compile_canonical_json(&lowered.code, false);
    Ok(StompIrModule {
        version: IR_VERSION,
        sha256: lowered.sha256,
        module,
        imports: lowered.imports,
        exports: lowered.exports,
        free_globals: lowered.free_globals,
        opcodes: OP_NAMES.iter().map(|s| (*s).to_string()).collect(),
        program,
        lowered_code: lowered.code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_script_to_canonical_ir_and_round_trips_binary() {
        let src = "function add(a, b) { return a + b; } add(2, 3);";
        let ir = compile_to_ir(src, false).unwrap();
        assert_eq!(ir.version, IR_VERSION);
        assert_eq!(ir.sha256.len(), 64);
        assert!(
            ir.program.is_some(),
            "pure function should emit canonical VM bytecode"
        );
        assert_eq!(ir.opcodes.len(), OP_NAMES.len());

        let bin = ir.to_binary().unwrap();
        assert_eq!(&bin[0..4], b"ESTG");
        let flags = u32::from_le_bytes(bin[8..12].try_into().unwrap());
        assert_ne!(flags & IR_FLAG_HAS_BYTECODE, 0);

        let decoded = StompIrModule::from_binary(&bin).unwrap();
        assert_eq!(decoded, ir);
    }

    #[test]
    fn compiles_esm_module_with_imports_and_exports_to_ir() {
        let src = r#"import { x } from "./mod.js"; export const y = x + 1;"#;
        let ir = compile_to_ir(src, true).unwrap();
        assert!(ir.module);
        assert_eq!(ir.imports, vec!["./mod.js"]);
        assert_eq!(ir.exports, vec!["y"]);
        let bin = ir.to_binary().unwrap();
        let flags = u32::from_le_bytes(bin[8..12].try_into().unwrap());
        assert_ne!(flags & IR_FLAG_IS_MODULE, 0);
        let decoded = StompIrModule::from_binary(&bin).unwrap();
        assert_eq!(decoded.imports, ir.imports);
        assert_eq!(decoded.exports, ir.exports);
    }
}
