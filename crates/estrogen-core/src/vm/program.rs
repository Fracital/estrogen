//! The compiled program and its on-disk shape.
//!
//! A program is `{ layout, consts, functions, mainIndex }`, compatible with
//! abulxt's shield runtime (its `ShieldProgram`, minus the module descriptor
//! estrogen does not emit). A function may have an optional `e` string that
//! says, for each call, construct and iterator opcode in code order, where
//! the label of its native-style TypeError comes from: derived from the
//! bytecode when the site throws (see derive.rs), the typed
//! fallback, or a label stored in the program's `L` table. The program's `N`
//! string holds the slot names the derived labels print. estrogen serializes
//! it, then
//! wraps the JSON in its own ChaCha20 pool so the bytecode and the string
//! constants never ship in the clear. The runtime decodes the pool, JSON-parses
//! the program, and runs it. See [`super`] and docs/SHIELD-VM.md.

use std::collections::{HashMap, HashSet};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{Map, Value};

use super::derive::{self, Ship};
use super::layout::Layout;

/// Encode a flat code array as a base64 string of unsigned LEB128 varints. Every
/// code value is non-negative (opcode bytes and operands: const indices, packed
/// slot addresses, absolute jump targets, and counts), so unsigned LEB128 is
/// exact. This is far smaller than a JSON number array, which pays a comma and
/// several digits per value; the runtime unpacks it once when the program loads.
fn encode_code(code: &[i64], mask: u8, arity: &[usize; 256]) -> String {
    let mut bytes = Vec::with_capacity(code.len());
    if mask == 0 {
        // No operand masking: the flat array, exactly as before.
        for &n in code {
            debug_assert!(
                n >= 0,
                "VM code value must be non-negative for unsigned LEB128, got {n}"
            );
            push_varint(&mut bytes, n as u64);
        }
    } else {
        // --vm-harden: XOR each operand's low 6 bits with the per-build mask,
        // walking the code by arity so only operands are touched. The mask is
        // at most 63, so it flips no bit above bit 5 and never changes a
        // varint's length; the opcode byte is left as the layout placed it. The
        // runtime reverses this once at load with the shipped mask `o`.
        let mut p = 0;
        while p < code.len() {
            let op = (code[p] as usize) & 0xff;
            debug_assert!(code[p] >= 0);
            push_varint(&mut bytes, code[p] as u64);
            if arity[op] == 1 {
                let operand = code[p + 1];
                debug_assert!(operand >= 0);
                push_varint(&mut bytes, (operand as u64) ^ u64::from(mask));
                p += 2;
            } else {
                p += 1;
            }
        }
    }
    STANDARD.encode(&bytes)
}

/// The per-build operand mask (`--vm-harden`): six bits drawn from the hashed
/// seed, forced nonzero so masking is a real change. Six bits keeps every
/// masked operand the same varint length. 0 means no masking.
fn operand_mask(harden: bool, seed_hash: u32) -> u8 {
    if !harden {
        return 0;
    }
    (((seed_hash >> 8) & 0x3f) | 1) as u8
}

fn push_varint(bytes: &mut Vec<u8>, mut v: u64) {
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

/// The opcodes that can throw a labeled TypeError, in the runtime's
/// `SITE_OPS` order. A function's `e` string holds one entry for each of
/// these in code order, so it carries no code offsets.
pub const SITE_OPS: &[&str] = &[
    "CALL",
    "CALL_METHOD",
    "CALL_APPLY",
    "CALL_METHOD_APPLY",
    "NEW",
    "NEW_APPLY",
    "GET_ITERATOR",
    "GET_ASYNC_ITERATOR",
    "YIELD_STAR",
    "ARR_SPREAD",
    "SUPER_CALL_APPLY",
];

/// A program with a generator function needs the runtime's generator driver.
pub const GENERATOR: &str = "GENERATOR";
/// A program with an async function or arrow, or a top-level await, needs the
/// async driver. A body with no `await` still returns a promise through it.
pub const ASYNC_FUNCTION: &str = "ASYNC_FUNCTION";
/// A program with an async generator function needs its driver.
pub const ASYNC_GENERATOR: &str = "ASYNC_GENERATOR";
/// A program with a function that ships error site entries (`e`) needs
/// their decoder.
pub const SITES: &str = "SITES";
/// A program with a site whose label the runtime rebuilds from the code
/// needs the label walk (`makeDeriver` and `EFFECTS`).
pub const DERIVE: &str = "DERIVE";
/// A classic script's chunk passes the runtime its accessor table (`env`).
pub const CLASSIC: &str = "CLASSIC";
/// A module chunk with imported bindings passes the runtime their getters.
pub const IMPORTS: &str = "IMPORTS";
/// A module chunk with exports passes the runtime the object they go to.
pub const EXPORTS: &str = "EXPORTS";
/// A program whose constant pool is non-empty ships it as one inner blob `kz`,
/// the `k` array compressed then ChaCha20'd under a per-build key `K`, so
/// decrypting the outer pool still turns up no readable string. The runtime
/// keeps the small decryptor that rebuilds `k` before `decodeConst`.
pub const CONST_ENC: &str = "CONST_ENC";
/// Each tagged constant kind decodeConst reads, by its `$` tag, with the
/// name of the runtime part that decodes it. A program whose pool holds no
/// constant of a kind ships no decoder for it.
const CONST_TAGS: &[(&str, &str)] = &[
    ("n", "CONST_N"),
    ("re", "CONST_RE"),
    ("bi", "CONST_BI"),
    ("keys", "CONST_KEYS"),
    ("utf16", "CONST_UTF16"),
    ("tpl", "CONST_TPL"),
];
/// The names runtime.js's `// Pruned with` markers use beside opcode names,
/// for the parts a program reaches by what it contains rather than by one
/// opcode. None is an opcode name.
#[cfg(test)]
pub const FEATURES: &[&str] = &[
    GENERATOR,
    ASYNC_FUNCTION,
    ASYNC_GENERATOR,
    SITES,
    DERIVE,
    CLASSIC,
    IMPORTS,
    EXPORTS,
    CONST_ENC,
    "CONST_N",
    "CONST_RE",
    "CONST_BI",
    "CONST_KEYS",
    "CONST_UTF16",
    "CONST_TPL",
];

/// Add the [`CONST_TAGS`] name of a tagged constant, and of each tagged
/// cooked string inside a template, which decodeConst decodes in turn.
fn add_const_features(entry: &Value, features: &mut HashSet<&'static str>) {
    let Some(object) = entry.as_object() else {
        return;
    };
    let Some(tag) = object.get("$").and_then(Value::as_str) else {
        return;
    };
    if let Some((_, name)) = CONST_TAGS.iter().find(|(t, _)| *t == tag) {
        features.insert(name);
    }
    if tag == "tpl" {
        for cooked in object
            .get("c")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            add_const_features(cooked, features);
        }
    }
}

/// How a program encodes its error sites: which per-build bytes are site
/// opcodes, every byte's operand count, how each site ships (see
/// [`derive::plan`]), and each stored label's rank in the `L` table, most
/// used first.
struct SiteCodec {
    site_byte: [bool; 256],
    arity: [usize; 256],
    ships: HashMap<(usize, usize), Ship>,
    rank: Vec<u64>,
}

impl SiteCodec {
    fn new(
        layout: &Layout,
        functions: &[FunctionDef],
        consts: &[Value],
        labels: &[String],
    ) -> (Self, Vec<usize>, String) {
        use super::opcodes::{arity, OP_NAMES};
        let (ships, names) = derive::plan(layout, functions, consts, labels);
        let mut codec = SiteCodec {
            site_byte: [false; 256],
            arity: [0; 256],
            ships,
            rank: vec![0; labels.len()],
        };
        for name in OP_NAMES {
            codec.arity[layout.byte_of(name) as usize] = arity(name);
        }
        for name in SITE_OPS {
            codec.site_byte[layout.byte_of(name) as usize] = true;
        }
        let mut uses = vec![0usize; labels.len()];
        for ship in codec.ships.values() {
            if let Ship::Stored(label, _) = ship {
                uses[*label] += 1;
            }
        }
        let mut order: Vec<usize> = (0..labels.len()).filter(|&l| uses[l] > 0).collect();
        order.sort_by(|a, b| uses[*b].cmp(&uses[*a]).then(a.cmp(b)));
        for (rank, &label) in order.iter().enumerate() {
            codec.rank[label] = rank as u64;
        }
        (codec, order, names)
    }

    /// The `e` string of function `index`: 5-bit digit varints, one per site
    /// opcode in code order. 0 is a site whose label the runtime derives from
    /// the code (or that has none to derive), 1 a site that takes the typed
    /// fallback, and otherwise 2 plus the stored label's rank times 2, plus 1
    /// when a nonzero message tail follows as its own varint. Trailing zero
    /// entries are left out.
    fn encode(&self, index: usize, function: &FunctionDef) -> Option<String> {
        let mut bytes = String::new();
        let mut kept = 0;
        let mut pos = 0;
        while pos < function.code.len() {
            let byte = (function.code[pos] as usize) & 0xff;
            if self.site_byte[byte] {
                match self.ships.get(&(index, pos)) {
                    Some(Ship::Stored(label, tail)) => {
                        let tail = *tail as u64;
                        push_site_digits(
                            &mut bytes,
                            2 + self.rank[*label] * 2 + u64::from(tail != 0),
                        );
                        if tail != 0 {
                            push_site_digits(&mut bytes, tail);
                        }
                        kept = bytes.len();
                    }
                    Some(Ship::Fallback) => {
                        push_site_digits(&mut bytes, 1);
                        kept = bytes.len();
                    }
                    Some(Ship::Derive) | None => push_site_digits(&mut bytes, 0),
                }
            } else {
                debug_assert!(
                    !function.error_sites.iter().any(|&(pc, _)| pc == pos),
                    "estrogen vm: an error site sits on an opcode outside SITE_OPS"
                );
            }
            pos += 1 + self.arity[byte];
        }
        bytes.truncate(kept);
        (!bytes.is_empty()).then_some(bytes)
    }
}

/// Append `v` to an `e` string as little-endian 5-bit digits, one character
/// each, with bit 5 set on every digit but the last. A digit `d` is the
/// character `35 + d`, skipping the backslash, so the string needs no JSON
/// escape, and each value starts on a character of its own, which keeps a
/// repeated value a repeated substring for the compressor.
fn push_site_digits(out: &mut String, mut v: u64) {
    loop {
        let mut digit = (v & 31) as u8;
        v >>= 5;
        if v != 0 {
            digit |= 32;
        }
        let c = digit + 35;
        out.push(char::from(c + u8::from(c >= b'\\')));
        if v == 0 {
            break;
        }
    }
}

/// One error site for [`Program::error_site_labels`]: its function, its
/// code offset, its expected label and message tail, and how it ships.
pub type ErrorSiteLabel = (usize, usize, Option<(String, usize)>, char);

/// One compiled function: a flat code array, plus the metadata the runtime uses
/// to build a closure. The slice emits one function (the module main), but the
/// shape carries the rest so it matches the runtime verbatim.
pub struct FunctionDef {
    /// Opcode bytes and their inline operands, in execution order.
    pub code: Vec<i64>,
    /// Call, construct and iterator opcode offsets, each with an index into
    /// [`Program::labels`] times 16 plus the runtime's message tail index. The
    /// runtime reads one only when that opcode throws, to build V8's TypeError
    /// text. Opcode IDs and arities stay identical to the shield runtime.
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
    /// How many leading parameters bind straight from the call arguments:
    /// parameter `i` lives in slot `i` and nothing runs before it binds. The
    /// runtime copies them when it builds the frame, so the code carries no
    /// BIND_PARAM for them.
    pub direct_params: usize,
    /// How many slots the function scope has. The runtime builds the frame's
    /// slot array at this size, so the first writes do not grow it.
    pub num_slots: usize,
    /// Whether the body never reads the call's argument list: no BIND_PARAM,
    /// `arguments` or rest parameter. A VM caller then pops the arguments
    /// straight into the direct parameters' slots and builds no array.
    pub args_unused: bool,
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
    /// `e`=errorSites, `t`=source, `m`=isMethod, `d`=directParams,
    /// `k`=numSlots, `q`=argsUnused. A false flag, a zero param count, and an
    /// absent optional map or name are left out.
    fn to_json(&self, index: usize, sites: &SiteCodec, mask: u8) -> Value {
        let mut obj = Map::new();
        obj.insert(
            "c".to_string(),
            Value::from(encode_code(&self.code, mask, &sites.arity)),
        );
        if let Some(packed) = sites.encode(index, self) {
            obj.insert("e".to_string(), Value::from(packed));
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
        if self.direct_params > 0 {
            obj.insert("d".to_string(), Value::from(self.direct_params as u64));
        }
        if self.num_slots > 0 {
            obj.insert("k".to_string(), Value::from(self.num_slots as u64));
        }
        if self.args_unused {
            obj.insert("q".to_string(), Value::from(1u8));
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
    /// The error labels the functions' sites name, interned. They ship as the
    /// `L` table, most used first.
    pub labels: Vec<String>,
    /// `--vm-harden`: mask operand low bits per build and ship the mask as `o`.
    pub harden: bool,
}

/// Read access to a free name: the accessor table needs `() => name`.
pub const GLOBAL_READ: u8 = 1;
/// A sloppy-mode write: the accessor table needs `v => name = v`.
pub const GLOBAL_WRITE: u8 = 2;
/// A `typeof name`: the accessor table needs `() => typeof name`.
pub const GLOBAL_TYPEOF: u8 = 4;
/// A strict-mode write: the accessor table needs a strict setter.
pub const GLOBAL_STRICT_WRITE: u8 = 8;
/// A top-level function declaration's store: the wrapper may add a fifth
/// accessor that defines the property as CreateGlobalFunctionBinding does.
pub const GLOBAL_DEFINE: u8 = 16;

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
    /// The names Annex B.3.2.2 also binds as a global `var` for a sloppy
    /// script's block-level function declarations, once each in source order.
    /// The wrapper declares each one with a block function it never evaluates,
    /// so the engine runs the same checks and leaves the property `undefined`
    /// until the VM evaluates the declaration and writes it.
    pub annex_b: Vec<String>,
    /// Each free name the code resolves through the global environment, with
    /// the `GLOBAL_*` access flags it needs.
    pub access: std::collections::BTreeMap<String, u8>,
}

impl Program {
    /// The program as its JSON value, the exact shape the runtime consumes.
    pub fn into_json(self) -> Value {
        self.into_json_parts().0
    }

    /// The program as a compact JSON string, with the names of the runtime
    /// parts it reaches: every opcode its bytecode dispatches, and the
    /// [`FEATURES`] it needs. The chunk's inlined runtime keeps only the parts
    /// these name (see `prune_handlers` in vm/mod.rs).
    pub fn into_chunk_parts(self) -> (String, HashSet<&'static str>) {
        let mut features = self.used_opcode_names();
        for function in &self.functions {
            features.insert(match (function.is_generator, function.is_async) {
                (true, true) => ASYNC_GENERATOR,
                (true, false) => GENERATOR,
                (false, true) => ASYNC_FUNCTION,
                (false, false) => continue,
            });
        }
        for entry in &self.consts.entries {
            add_const_features(entry, &mut features);
        }
        // emit_chunk seals every pool entry under the inner key `K` when the
        // pool is non-empty, so the chunk keeps the CONST_ENC decryptor.
        if !self.consts.entries.is_empty() {
            features.insert(CONST_ENC);
        }
        let (json, sites) = self.into_json_parts();
        features.extend(sites);
        (json.to_string(), features)
    }

    /// The JSON value, and the [`FEATURES`] its error sites need: [`SITES`]
    /// when a function ships site entries, [`DERIVE`] when a site leaves its
    /// label for the runtime to derive from the code.
    fn into_json_parts(self) -> (Value, Vec<&'static str>) {
        // Short keys, and the unused version tag, a zero main index and empty
        // name slots are left out: `l`=layout, `k`=consts, `f`=functions,
        // `m`=mainIndex, `g`=accessor table names, `x`=export names,
        // `i`=imported binding names, `L`=error labels.
        let (sites, order, names) = SiteCodec::new(
            &self.layout,
            &self.functions,
            &self.consts.entries,
            &self.labels,
        );
        let derives = sites
            .ships
            .values()
            .any(|ship| matches!(ship, Ship::Derive));
        let mask = operand_mask(self.harden, self.layout.seed_hash());
        let mut obj = Map::new();
        obj.insert("l".to_string(), self.layout.to_json());
        obj.insert("k".to_string(), Value::Array(self.consts.into_values()));
        let functions: Vec<Value> = self
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| f.to_json(i, &sites, mask))
            .collect();
        let entries = functions.iter().any(|f| f.get("e").is_some());
        obj.insert("f".to_string(), Value::Array(functions));
        if !names.is_empty() {
            obj.insert("N".to_string(), Value::from(names));
        }
        if !order.is_empty() {
            obj.insert(
                "L".to_string(),
                Value::Array(
                    order
                        .iter()
                        .map(|&l| Value::from(self.labels[l].clone()))
                        .collect(),
                ),
            );
        }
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
        // The per-build operand mask, so the runtime reverses the masking once
        // at load. Absent when masking is off, so a plain chunk is unchanged.
        if mask != 0 {
            obj.insert("o".to_string(), Value::from(mask));
        }
        let features = [(entries, SITES), (derives, DERIVE)]
            .into_iter()
            .filter_map(|(needed, name)| needed.then_some(name))
            .collect();
        (Value::Object(obj), features)
    }

    /// The program serialized to a compact JSON string.
    pub fn into_json_string(self) -> String {
        self.into_json().to_string()
    }

    /// Every call, construct and labeled error site, by function and code
    /// offset, with the label and message tail call_site.rs rendered for it
    /// (`None` for the typed fallback) and how it ships: `d` with no entry,
    /// so the runtime derives it, `f` with the typed fallback entry, `s` with
    /// its label stored. Test support: the runtime must find exactly that
    /// label at each one.
    pub fn error_site_labels(&self) -> Vec<ErrorSiteLabel> {
        let consts = &self.consts.entries;
        let (ships, _) = derive::plan(&self.layout, &self.functions, consts, &self.labels);
        let deriver = derive::Deriver::new(&self.layout, &self.functions, consts);
        let mut out = Vec::new();
        for (f, function) in self.functions.iter().enumerate() {
            let expected: HashMap<usize, usize> = function.error_sites.iter().copied().collect();
            let mut pcs = deriver.call_sites(f);
            pcs.extend(expected.keys());
            pcs.sort_unstable();
            pcs.dedup();
            for pc in pcs {
                let label = expected
                    .get(&pc)
                    .map(|&e| (self.labels[e >> 4].clone(), e & 15));
                let ship = match ships.get(&(f, pc)) {
                    Some(Ship::Stored(..)) => 's',
                    Some(Ship::Fallback) => 'f',
                    Some(Ship::Derive) | None => 'd',
                };
                out.push((f, pc, label, ship));
            }
        }
        out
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

    /// The runtime walks a function's code with its own SITE_OPS list to map
    /// the ordinal `e` entries back to code offsets, so the two lists must
    /// name the same opcodes.
    #[test]
    fn runtime_site_ops_match() {
        let runtime = include_str!("runtime.js");
        let start = runtime
            .find("const SITE_OPS = [")
            .expect("runtime.js defines SITE_OPS");
        let body = &runtime[start..];
        let body = &body[body.find('[').unwrap() + 1..body.find(']').unwrap()];
        let names: Vec<&str> = body
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.strip_prefix("OP_").expect("an OP_ name"))
            .collect();
        assert_eq!(names, SITE_OPS, "runtime.js SITE_OPS is out of sync");
    }

    /// Masking an operand's low 6 bits never changes its varint length, so a
    /// hardened `c` is the same size as the plain one. The mask is at most 63,
    /// so it flips no bit above bit 5, and the LEB128 length depends only on
    /// the highest set bit.
    #[test]
    fn operand_mask_preserves_varint_length() {
        fn varint_len(v: u64) -> usize {
            let mut bytes = Vec::new();
            push_varint(&mut bytes, v);
            bytes.len()
        }
        for mask in 1u8..=63 {
            for v in [
                0u64,
                1,
                5,
                63,
                64,
                100,
                127,
                128,
                200,
                1000,
                16383,
                16384,
                1 << 30,
            ] {
                assert_eq!(
                    varint_len(v),
                    varint_len(v ^ u64::from(mask)),
                    "mask {mask} changed the length of {v}"
                );
            }
        }
        // operand_mask is nonzero only when hardening, and six bits wide.
        assert_eq!(operand_mask(false, 0xdead_beef), 0);
        let m = operand_mask(true, 0xdead_beef);
        assert!(m != 0 && m <= 63, "mask {m} is not a nonzero six-bit value");
    }

    /// Masking only the operands leaves the opcode bytes alone and reverses
    /// exactly, so a round trip through encode and the same XOR restores the
    /// code. The arity map marks which positions are operands.
    #[test]
    fn operand_mask_round_trips_through_encode() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        // Two arity-1 opcodes (bytes 10 and 20) and one nullary (byte 30).
        let mut arity = [0usize; 256];
        arity[10] = 1;
        arity[20] = 1;
        let code: Vec<i64> = vec![10, 5, 30, 20, 1000, 30, 10, 0];
        let mask = 0x2b;
        let packed = encode_code(&code, mask, &arity);
        let plain = encode_code(&code, 0, &arity);
        assert_eq!(packed.len(), plain.len(), "masking changed the size");
        // Decode the masked bytes and un-XOR operands by arity, as the runtime
        // does, and confirm the original code comes back.
        let bytes = STANDARD.decode(&packed).unwrap();
        let mut values = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let (mut v, mut shift) = (0u64, 0u32);
            loop {
                let b = bytes[i];
                i += 1;
                v |= u64::from(b & 0x7f) << shift;
                shift += 7;
                if b & 0x80 == 0 {
                    break;
                }
            }
            values.push(v as i64);
        }
        let mut p = 0;
        while p < values.len() {
            let op = values[p] as usize & 0xff;
            if arity[op] == 1 {
                values[p + 1] ^= i64::from(mask);
                p += 2;
            } else {
                p += 1;
            }
        }
        assert_eq!(values, code);
    }

    /// The packed base64 form of a representative code array is smaller than the
    /// JSON number array it replaces, and the varints decode back to the input.
    #[test]
    fn packed_code_is_smaller_and_round_trips() {
        let code: Vec<i64> = vec![12, 5, 34, 0, 100, 200, 5, 65536, 131073, 42, 7];
        // mask 0: the flat form this test checks; operand masking is exercised
        // by the node parity corpus under --vm-harden.
        let packed = encode_code(&code, 0, &[0; 256]);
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
