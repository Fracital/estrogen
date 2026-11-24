//! The compiled program and its on-disk shape.
//!
//! A program is `{ layout, consts, functions, mainIndex }`, compatible with
//! abulxt's shield runtime (its `ShieldProgram`, minus the module descriptor
//! estrogen does not emit). A function may have an optional `e` map from
//! iterator opcode offsets to source labels for native-style TypeErrors.
//! estrogen serializes it, then
//! wraps the JSON in its own ChaCha20 pool so the bytecode and the string
//! constants never ship in the clear. The runtime decodes the pool, JSON-parses
//! the program, and runs it. See [`super`] and docs/SHIELD-VM.md.

use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{Map, Value};

use super::layout::Layout;

/// Encode a flat code array as a base64 string of unsigned LEB128 varints. Every
/// code value is non-negative (opcode bytes and operands: const indices, packed
/// slot addresses, absolute jump targets, and counts), so unsigned LEB128 is
/// exact. This is far smaller than a JSON number array, which pays a comma and
/// several digits per value; the runtime unpacks it once when the program loads.
fn encode_code(code: &[i64]) -> String {
    let mut bytes = Vec::with_capacity(code.len());
    for &n in code {
        debug_assert!(
            n >= 0,
            "VM code value must be non-negative for unsigned LEB128, got {n}"
        );
        let mut v = n as u64;
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            bytes.push(byte);
            if v == 0 {
                break;
            }
        }
    }
    STANDARD.encode(&bytes)
}

/// One compiled function: a flat code array, plus the metadata the runtime uses
/// to build a closure. The slice emits one function (the module main), but the
/// shape carries the rest so it matches the runtime verbatim.
pub struct FunctionDef {
    /// Opcode bytes and their inline operands, in execution order.
    pub code: Vec<i64>,
    /// Call, construct and iterator opcode offsets, each with a constant-pool
    /// label index times 8 plus the runtime's message tail index. The runtime
    /// reads one only when that opcode throws, to build V8's TypeError text.
    /// Opcode IDs and arities stay identical to the shield runtime.
    pub error_sites: Vec<(usize, usize)>,
    /// The function name, or `None` for the anonymous main.
    pub name: Option<String>,
    /// Whether the function body is async (top-level await). Always false in the
    /// slice.
    pub is_async: bool,
    /// Whether it is an arrow. Always false in the slice.
    pub is_arrow: bool,
    /// Whether it is a generator. Calling it returns a generator object the
    /// runtime drives: the body runs to each `yield` and resumes on `next`.
    pub is_generator: bool,
    /// Declared parameter count. Zero for the main.
    pub num_params: usize,
    /// Whether the function runs in sloppy mode. A plain call then binds `this`
    /// to the global object instead of undefined. False (strict) for a module.
    pub is_sloppy: bool,
    /// Whether it is a concise method or accessor. Like an async function or a
    /// generator, it is not a constructor and has no `prototype` of its own.
    pub is_method: bool,
    /// The function's own source text, kept only when the chunk turns the
    /// function into a string. The runtime returns it from `toString`.
    pub source: Option<String>,
}

impl FunctionDef {
    /// Serialize with single-character keys and no default fields, so a
    /// function costs the fewest bytes in the encrypted program. The runtime
    /// defaults every omitted field: `c`=code, `n`=name, `a`=isAsync,
    /// `r`=isArrow, `g`=isGenerator, `p`=numParams, `s`=isSloppy,
    /// `e`=errorSites, `t`=source, `m`=isMethod. A false flag, a zero param count, and an
    /// absent optional map or name are left out.
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("c".to_string(), Value::from(encode_code(&self.code)));
        if !self.error_sites.is_empty() {
            let mut names = Map::new();
            for &(pc, constant) in &self.error_sites {
                names.insert(pc.to_string(), Value::from(constant as u64));
            }
            obj.insert("e".to_string(), Value::Object(names));
        }
        if let Some(name) = &self.name {
            obj.insert("n".to_string(), Value::from(name.clone()));
        }
        if self.is_async {
            obj.insert("a".to_string(), Value::from(1u8));
        }
        if self.is_arrow {
            obj.insert("r".to_string(), Value::from(1u8));
        }
        if self.is_generator {
            obj.insert("g".to_string(), Value::from(1u8));
        }
        if self.num_params > 0 {
            obj.insert("p".to_string(), Value::from(self.num_params as u64));
        }
        if self.is_sloppy {
            obj.insert("s".to_string(), Value::from(1u8));
        }
        if self.is_method {
            obj.insert("m".to_string(), Value::from(1u8));
        }
        if let Some(source) = &self.source {
            obj.insert("t".to_string(), Value::from(source.clone()));
        }
        Value::Object(obj)
    }
}

/// An interned constant pool. A repeat of the same value returns the first
/// index, so the pool holds one entry per distinct constant, matching the
/// shield compiler's `addConst`.
#[derive(Default)]
pub struct ConstPool {
    entries: Vec<Value>,
    index: HashMap<String, usize>,
}

/// The cooked text of one tagged-template quasi. JavaScript strings can hold
/// lone UTF-16 surrogates, which JSON strings and Rust UTF-8 cannot represent.
pub enum TemplateCooked {
    Utf8(String),
    Utf16(Vec<u16>),
}

impl ConstPool {
    /// Store a class descriptor among the VM constants. It contains function
    /// indices and plain property names, and is consumed only by BUILD_CLASS.
    pub fn add_class(&mut self, descriptor: Value) -> usize {
        let key = format!("class:{descriptor}");
        self.intern(key, || descriptor)
    }

    /// Store an OBJ_LITERAL key list, in source order with repeats kept.
    pub fn add_keys(&mut self, keys: &[String]) -> usize {
        let list = Value::Array(keys.iter().cloned().map(Value::from).collect());
        self.intern(format!("keys:{list}"), || {
            let mut obj = Map::new();
            obj.insert("$".to_string(), Value::from("keys"));
            obj.insert("k".to_string(), list.clone());
            Value::Object(obj)
        })
    }

    /// Intern a string constant and return its pool index.
    pub fn add_str(&mut self, s: &str) -> usize {
        self.intern(format!("s:{s}"), || Value::from(s.to_string()))
    }

    /// Keep UTF-16 code units verbatim for a template containing lone
    /// surrogates. The VM constructs the JS string from those units at load.
    pub fn add_utf16(&mut self, units: &[u16]) -> usize {
        self.intern(format!("u16:{units:?}"), || {
            let mut obj = Map::new();
            obj.insert("$".to_string(), Value::from("utf16"));
            obj.insert(
                "u".to_string(),
                Value::Array(units.iter().copied().map(Value::from).collect()),
            );
            Value::Object(obj)
        })
    }

    /// Store an abrupt-jump record `{ t: target, s: stop, d: dropped }` that
    /// ABRUPT_JUMP reads to route a break or continue through the handler
    /// stack. `d` counts the finally bodies the jump leaves, whose pending
    /// completions it drops first; it is left out when zero. Each record is a
    /// distinct code position, so it is not interned.
    pub fn add_jump_record(&mut self, target: i64, stop: i64, dropped: i64) -> usize {
        let mut obj = Map::new();
        obj.insert("t".to_string(), Value::from(target));
        obj.insert("s".to_string(), Value::from(stop));
        if dropped > 0 {
            obj.insert("d".to_string(), Value::from(dropped));
        }
        let index = self.entries.len();
        self.entries.push(Value::Object(obj));
        index
    }

    /// Intern a finite number constant and return its pool index. NaN and the
    /// infinities are stored as tagged objects the runtime's `decodeConst`
    /// reverses, because JSON cannot carry them.
    pub fn add_num(&mut self, n: f64) -> usize {
        let encoded = encode_num(n);
        let key = format!("j:{encoded}");
        self.intern(key, || encoded.clone())
    }

    /// Intern a BigInt constant (its base-10 digit string) and return its index.
    pub fn add_bigint(&mut self, digits: &str) -> usize {
        let key = format!("bi:{digits}");
        self.intern(key, || {
            let mut obj = Map::new();
            obj.insert("$".to_string(), Value::from("bi"));
            obj.insert("v".to_string(), Value::from(digits.to_string()));
            Value::Object(obj)
        })
    }

    /// Intern a regexp's pattern and flags. The runtime constructs a fresh
    /// RegExp on each PUSH_CONST, matching literal evaluation semantics.
    pub fn add_regexp(&mut self, pattern: &str, flags: &str) -> usize {
        self.intern(format!("re:{pattern}/{flags}"), || {
            let mut obj = Map::new();
            obj.insert("$".to_string(), Value::from("re"));
            obj.insert("s".to_string(), Value::from(pattern.to_string()));
            obj.insert("f".to_string(), Value::from(flags.to_string()));
            Value::Object(obj)
        })
    }

    /// Store a different frozen strings object for every syntactic call site.
    /// The same site reuses its array, but separate sites with identical text
    /// have different identities. A missing cooked value denotes an invalid
    /// tagged escape, while a UTF-16 cooked value preserves lone surrogates.
    pub fn add_template(&mut self, cooked: &[Option<TemplateCooked>], raw: &[String]) -> usize {
        let mut obj = Map::new();
        obj.insert("$".to_string(), Value::from("tpl"));
        obj.insert(
            "c".to_string(),
            Value::Array(
                cooked
                    .iter()
                    .map(|c| match c {
                        None => Value::Null,
                        Some(TemplateCooked::Utf8(s)) => Value::from(s.clone()),
                        Some(TemplateCooked::Utf16(units)) => {
                            let mut encoded = Map::new();
                            encoded.insert("$".to_string(), Value::from("utf16"));
                            encoded.insert(
                                "u".to_string(),
                                Value::Array(units.iter().copied().map(Value::from).collect()),
                            );
                            Value::Object(encoded)
                        }
                    })
                    .collect(),
            ),
        );
        obj.insert(
            "r".to_string(),
            Value::Array(raw.iter().map(|s| Value::from(s.clone())).collect()),
        );
        let index = self.entries.len();
        self.entries.push(Value::Object(obj));
        index
    }

    fn intern(&mut self, key: String, make: impl FnOnce() -> Value) -> usize {
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        let i = self.entries.len();
        self.entries.push(make());
        self.index.insert(key, i);
        i
    }

    fn into_values(self) -> Vec<Value> {
        self.entries
    }
}

/// Encode a number the way the shield's `encodeConst` does: a tagged object for
/// the values JSON cannot represent, else the number itself.
fn encode_num(n: f64) -> Value {
    fn tag(v: &str) -> Value {
        let mut obj = Map::new();
        obj.insert("$".to_string(), Value::from("n"));
        obj.insert("v".to_string(), Value::from(v));
        Value::Object(obj)
    }
    if n.is_nan() {
        return tag("NaN");
    }
    if n == f64::INFINITY {
        return tag("Inf");
    }
    if n == f64::NEG_INFINITY {
        return tag("-Inf");
    }
    if n == 0.0 && n.is_sign_negative() {
        return tag("-0");
    }
    Value::from(n)
}

/// A whole compiled program, ready to serialize.
pub struct Program {
    /// The per-build opcode layout.
    pub layout: Layout,
    /// The constant pool.
    pub consts: ConstPool,
    /// The functions; `main_index` names the entry.
    pub functions: Vec<FunctionDef>,
    /// Index of the module main in `functions`.
    pub main_index: usize,
    /// The chunk reads `import.meta`, so the wrapper passes the module's meta.
    /// Not serialized; it drives the emitted wrapper only.
    pub uses_import_meta: bool,
    /// The chunk uses dynamic `import()`, so the wrapper passes native import.
    pub uses_dynamic_import: bool,
    /// Names the chunk exports from its own bindings, in declaration order. The
    /// wrapper re-exports each from the module exports object the VM fills.
    pub exports: Vec<String>,
    /// The global declarations and free-name accessors of a classic script, or
    /// `None` for a module. Not serialized; it drives the native shell the
    /// wrapper writes around the VM call.
    pub classic: Option<ClassicGlobals>,
    /// The constant index of each free name in a classic script's accessor
    /// table, in table order (`g`). The wrapper writes the table as an array,
    /// so a name is never a plain key in the chunk; the runtime keys it here.
    pub env_consts: Vec<usize>,
    /// The constant index of each export name, in [`Program::exports`] order
    /// (`x`). The runtime writes export `i` to slot `i` of the exports object,
    /// so the wrapper reads `e[i]`, not `e["name"]`.
    pub export_consts: Vec<usize>,
    /// The constant index of each imported binding's local name, in the order
    /// the wrapper passes their getters (`i`).
    pub import_consts: Vec<usize>,
}

/// Read access to a free name: the accessor table needs `() => name`.
pub const GLOBAL_READ: u8 = 1;
/// A sloppy-mode write: the accessor table needs `v => name = v`.
pub const GLOBAL_WRITE: u8 = 2;
/// A `typeof name`: the accessor table needs `() => typeof name`.
pub const GLOBAL_TYPEOF: u8 = 4;
/// A strict-mode write: the accessor table needs a strict setter.
pub const GLOBAL_STRICT_WRITE: u8 = 8;

/// What a classic script declares in the global environment, and how its code
/// reaches free names. The wrapper repeats each declaration natively so the
/// engine runs GlobalDeclarationInstantiation itself (ECMA-262 16.1.7): the
/// redeclaration checks, the non-configurable `var` and function properties,
/// and the global lexical bindings with their TDZ.
#[derive(Debug, Clone, Default)]
pub struct ClassicGlobals {
    /// The script has a top-level `"use strict"` directive.
    pub strict: bool,
    /// Every var-scoped declaration in source order: a `var` name declared
    /// outside any function (false) or a top-level function declaration
    /// (true). A name can repeat, as it can in the source.
    pub var_scoped: Vec<(String, bool)>,
    /// Top-level `let`, `const` and `class` bindings in the order the main
    /// initializes them, each with whether it is `const`. The main yields once
    /// per entry, in this order, with the binding's value.
    pub lexicals: Vec<(String, bool)>,
    /// Each free name the code resolves through the global environment, with
    /// the `GLOBAL_*` access flags it needs.
    pub access: std::collections::BTreeMap<String, u8>,
}

impl Program {
    /// The program as its JSON value, the exact shape the runtime consumes.
    pub fn into_json(self) -> Value {
        // Short keys, and the unused version tag, a zero main index and empty
        // name slots are left out: `l`=layout, `k`=consts, `f`=functions,
        // `m`=mainIndex, `g`=accessor table names, `x`=export names,
        // `i`=imported binding names.
        let mut obj = Map::new();
        obj.insert("l".to_string(), self.layout.to_json());
        obj.insert("k".to_string(), Value::Array(self.consts.into_values()));
        obj.insert(
            "f".to_string(),
            Value::Array(self.functions.iter().map(FunctionDef::to_json).collect()),
        );
        if self.main_index > 0 {
            obj.insert("m".to_string(), Value::from(self.main_index as u64));
        }
        for (key, slots) in [
            ("g", &self.env_consts),
            ("x", &self.export_consts),
            ("i", &self.import_consts),
        ] {
            if !slots.is_empty() {
                obj.insert(
                    key.to_string(),
                    Value::Array(slots.iter().map(|&i| Value::from(i as u64)).collect()),
                );
            }
        }
        Value::Object(obj)
    }

    /// The program serialized to a compact JSON string.
    pub fn into_json_string(self) -> String {
        self.into_json().to_string()
    }

    /// The set of opcode names the program's bytecode actually references. Walk
    /// every function's code, mapping each per-build byte back to its stable
    /// opcode through the layout and skipping its operands by arity. The runtime
    /// emitted for this chunk keeps only the handlers for these opcodes; every
    /// other byte stays a trap slot that the code never reaches.
    pub fn used_opcode_names(&self) -> std::collections::HashSet<&'static str> {
        use super::opcodes::{arity, OP_NAMES};
        // Per-build byte -> (stable opcode index, arity).
        let mut by_byte: [(usize, usize); 256] = [(0, 0); 256];
        for (index, name) in OP_NAMES.iter().enumerate() {
            by_byte[self.layout.byte_of(name) as usize] = (index, arity(name));
        }
        let mut used = std::collections::HashSet::new();
        for function in &self.functions {
            let mut pos = 0usize;
            while pos < function.code.len() {
                let byte = (function.code[pos] as usize) & 0xff;
                let (index, operands) = by_byte[byte];
                used.insert(OP_NAMES[index]);
                pos += 1 + operands;
            }
        }
        used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packed base64 form of a representative code array is smaller than the
    /// JSON number array it replaces, and the varints decode back to the input.
    #[test]
    fn packed_code_is_smaller_and_round_trips() {
        let code: Vec<i64> = vec![12, 5, 34, 0, 100, 200, 5, 65536, 131073, 42, 7];
        let packed = encode_code(&code);
        let array = serde_json::to_string(&code).unwrap();
        assert!(
            packed.len() < array.len(),
            "packed {packed:?} ({} B) should beat array {array:?} ({} B)",
            packed.len(),
            array.len(),
        );

        // Decode the base64 LEB128 the way the runtime does, and confirm it
        // reconstructs the input exactly.
        let bytes = STANDARD.decode(packed).unwrap();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let mut val: u64 = 0;
            let mut shift = 0;
            loop {
                let b = bytes[i];
                i += 1;
                val |= u64::from(b & 0x7f) << shift;
                shift += 7;
                if b & 0x80 == 0 {
                    break;
                }
            }
            out.push(val as i64);
        }
        assert_eq!(out, code);
    }
}
