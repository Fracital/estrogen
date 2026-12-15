//! The bytecode VM pass: compile an app chunk to encrypted stack bytecode.
//!
//! This is the default transform for a non-vendor app chunk, the heavier
//! sibling of the literal-pool pass. Instead of editing literals in place, it
//! compiles the chunk to a flat opcode array plus a constant pool (the shield
//! bytecode shape, [`program`]), encrypts the serialized program with estrogen's
//! own ChaCha20 pool so no bytecode or string ships in the clear, and replaces
//! the whole chunk with a small runtime that decodes and runs it.
//!
//! It raises the cost of reading a build. It is not secrecy. The pool key ships
//! in the output next to the decoder and the VM runs in the page, so anyone with
//! devtools can run the code back. See docs/SHIELD-VM.md.
//!
//! # Falling back
//!
//! The compiler handles a sound subset and returns [`compiler::Unsupported`] for
//! anything else (classes, async, locally declared exports, exception handling,
//! and the rest). [`try_compile_chunk`] turns that into `Ok(None)`, and the
//! obfuscator falls back to the literal-pool and name passes for that chunk,
//! the same way abulxt's shield degrades a chunk to `@no-vm`. Nothing breaks; a
//! chunk the VM cannot compile is still protected by the other passes.

mod call_site;
mod compiler;
mod compress;
mod derive;
mod layout;
pub mod opcodes;
mod program;
pub mod stringified;

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    ImportDeclarationSpecifier, ImportOrExportKind, Program as AstProgram, Statement,
};
use oxc_codegen::{Codegen, CodegenOptions};
use oxc_diagnostics::Severity;
use oxc_mangler::{MangleOptions, Mangler, ManglerReturn};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType};
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::format::{PoolBuilder, MARKER};
use crate::keys::FileKeys;
use crate::options::Options;

pub use compiler::Unsupported;
use program::{
    ClassicGlobals, GLOBAL_DEFINE, GLOBAL_READ, GLOBAL_STRICT_WRITE, GLOBAL_TYPEOF, GLOBAL_WRITE,
};
pub use stringified::StringifiedFunction;

/// How a compiled chunk runs, for the run report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChunkShape {
    /// A classic script: the chunk declares the script's globals natively
    /// around the VM call.
    pub classic_shell: bool,
    /// The chunk imports the runtime from the shared module instead of
    /// carrying its own copy.
    pub shared_runtime: bool,
}

/// What [`try_compile_chunk_reporting`] did with a chunk.
#[derive(Debug, Clone)]
pub enum VmOutcome {
    /// The chunk compiled. `code` is its full replacement and `stringified`
    /// lists the functions it turns into strings.
    Compiled {
        /// The replacement source.
        code: String,
        /// The functions the chunk turns into strings.
        stringified: Vec<StringifiedFunction>,
        /// How the replacement runs.
        shape: ChunkShape,
        /// The names the native code around the VM spells because other
        /// scripts link to them: a classic script's global declarations and a
        /// module's export names, in source order. Renaming one needs every
        /// file that uses it renamed too (`[proxy] scope = "build"`).
        plain_names: Vec<String>,
    },
    /// The VM declined the chunk, with the reason. The caller falls back to
    /// the literal pool.
    Declined(String),
}

impl VmOutcome {
    /// The replacement source, or `None` when the chunk was declined.
    pub fn code(self) -> Option<String> {
        match self {
            VmOutcome::Compiled { code, .. } => Some(code),
            VmOutcome::Declined(_) => None,
        }
    }
}

/// One detected loop backedge in canonical VM bytecode, emitted into `ESTG` v1
/// metadata for Tier 2 JIT loop-header prioritization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BytecodeLoopHint {
    pub function_index: usize,
    pub header_pc: usize,
    pub backedge_pc: usize,
    pub loop_depth: u32,
}

/// Compile `source` into an unencrypted canonical VM program JSON (fixed
/// opcode indices via [`layout::Layout::canonical`], zero operand masking),
/// applying in-place peephole bytecode folding and collecting backward-jump
/// loop hints before serialization.
///
/// Returns `(program_json, peephole_rewrites, loop_hints)`.
pub(crate) fn compile_canonical_optimized(
    source: &str,
    module: bool,
) -> (Option<serde_json::Value>, usize, Vec<BytecodeLoopHint>) {
    let allocator = Allocator::default();
    let source_type = if module {
        SourceType::mjs()
    } else {
        SourceType::cjs()
    };
    let ret = Parser::new(&allocator, source, source_type).parse();
    if ret
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return (None, 0, Vec::new());
    }
    let found = stringified::scan(&ret.program, source, true);
    let Ok(module_names) = compiler::module_binding_names(&ret.program, source) else {
        return (None, 0, Vec::new());
    };
    let Ok(mut program) = compiler::compile_program_with_layout(
        &ret.program,
        layout::Layout::canonical(),
        module,
        module_names,
        found.sources,
        false,
    ) else {
        return (None, 0, Vec::new());
    };

    let peephole_rewrites = peephole_optimize_program(&mut program);
    let loop_hints = collect_bytecode_loop_hints(&program);
    (Some(program.into_json()), peephole_rewrites, loop_hints)
}

/// Collect all jump target PCs in `code` so peephole folding never collapses
/// across a branch target boundary.
fn collect_jump_targets(code: &[i64], layout: &layout::Layout) -> HashSet<usize> {
    let mut targets = HashSet::new();
    let jmp_ops = [
        layout.byte_of("JMP") as i64,
        layout.byte_of("JMP_IF_FALSE") as i64,
        layout.byte_of("JMP_IF_TRUE") as i64,
        layout.byte_of("JMP_IF_FALSY_KEEP") as i64,
        layout.byte_of("JMP_IF_TRUTHY_KEEP") as i64,
        layout.byte_of("JMP_IF_NOT_NULLISH_KEEP") as i64,
        layout.byte_of("OPT_SHORT") as i64,
        layout.byte_of("OPT_SHORT_CALL") as i64,
    ];
    let mut arity_by_byte = [0usize; 256];
    for name in opcodes::OP_NAMES {
        arity_by_byte[layout.byte_of(name) as usize] = opcodes::arity(name);
    }
    let mut pc = 0usize;
    while pc < code.len() {
        let op = code[pc];
        let arity = arity_by_byte[(op as usize) & 0xff];
        if arity == 1 && pc + 1 < code.len() && jmp_ops.contains(&op) {
            if let Ok(target) = usize::try_from(code[pc + 1]) {
                targets.insert(target);
            }
        }
        pc += 1 + arity;
    }
    targets
}

/// Length-preserving peephole optimizations over canonical VM bytecode.
/// Rewrites redundant instruction sequences in place (padding freed slots with
/// `NOP`) so jump targets, exception handlers, and error site PCs remain exact.
fn peephole_optimize_program(program: &mut program::Program) -> usize {
    let nop = program.layout.byte_of("NOP") as i64;
    let pop = program.layout.byte_of("POP") as i64;
    let not = program.layout.byte_of("NOT") as i64;
    let push_const = program.layout.byte_of("PUSH_CONST") as i64;
    let push_true = program.layout.byte_of("PUSH_TRUE") as i64;
    let push_false = program.layout.byte_of("PUSH_FALSE") as i64;
    let push_undef = program.layout.byte_of("PUSH_UNDEF") as i64;
    let push_null = program.layout.byte_of("PUSH_NULL") as i64;
    let jmp = program.layout.byte_of("JMP") as i64;
    let jmp_if_false = program.layout.byte_of("JMP_IF_FALSE") as i64;
    let jmp_if_true = program.layout.byte_of("JMP_IF_TRUE") as i64;

    let mut arity_by_byte = [0usize; 256];
    for name in opcodes::OP_NAMES {
        arity_by_byte[program.layout.byte_of(name) as usize] = opcodes::arity(name);
    }

    let mut rewrites = 0usize;
    for func in &mut program.functions {
        let targets = collect_jump_targets(&func.code, &program.layout);
        let mut pc = 0usize;
        while pc < func.code.len() {
            let op = func.code[pc];
            let arity = arity_by_byte[(op as usize) & 0xff];
            let next_pc = pc + 1 + arity;

            // 1. `JMP next_pc` -> `NOP; NOP` (redundant fallthrough jump).
            if op == jmp && pc + 1 < func.code.len() && func.code[pc + 1] == next_pc as i64 {
                func.code[pc] = nop;
                func.code[pc + 1] = nop;
                rewrites += 1;
                pc = next_pc;
                continue;
            }

            // 2. `NOT; JMP_IF_FALSE target` -> `NOP; JMP_IF_TRUE target` (and vice versa).
            if op == not && next_pc + 1 < func.code.len() && !targets.contains(&next_pc) {
                let next_op = func.code[next_pc];
                if next_op == jmp_if_false {
                    func.code[pc] = nop;
                    func.code[next_pc] = jmp_if_true;
                    rewrites += 1;
                    pc = next_pc + 2;
                    continue;
                } else if next_op == jmp_if_true {
                    func.code[pc] = nop;
                    func.code[next_pc] = jmp_if_false;
                    rewrites += 1;
                    pc = next_pc + 2;
                    continue;
                }
            }

            // 3. `PUSH_TRUE; NOT` -> `PUSH_FALSE; NOP` (and `PUSH_FALSE; NOT` -> `PUSH_TRUE; NOP`).
            if (op == push_true || op == push_false)
                && next_pc < func.code.len()
                && !targets.contains(&next_pc)
                && func.code[next_pc] == not
            {
                func.code[pc] = if op == push_true {
                    push_false
                } else {
                    push_true
                };
                func.code[next_pc] = nop;
                rewrites += 1;
                pc = next_pc + 1;
                continue;
            }

            // 4. Pure constant push immediately discarded by `POP` -> `NOP`s.
            if (op == push_const
                || op == push_true
                || op == push_false
                || op == push_undef
                || op == push_null)
                && next_pc < func.code.len()
                && !targets.contains(&next_pc)
                && func.code[next_pc] == pop
            {
                for slot in &mut func.code[pc..=next_pc] {
                    *slot = nop;
                }
                rewrites += 1;
                pc = next_pc + 1;
                continue;
            }

            pc = next_pc;
        }
    }
    rewrites
}

/// Detect backward jumps (`target_pc < instr_pc`) in each function's bytecode
/// to produce loop-header hints and nesting depth for Tier 2 JIT.
fn collect_bytecode_loop_hints(program: &program::Program) -> Vec<BytecodeLoopHint> {
    let jmp_ops = [
        program.layout.byte_of("JMP") as i64,
        program.layout.byte_of("JMP_IF_FALSE") as i64,
        program.layout.byte_of("JMP_IF_TRUE") as i64,
    ];
    let mut arity_by_byte = [0usize; 256];
    for name in opcodes::OP_NAMES {
        arity_by_byte[program.layout.byte_of(name) as usize] = opcodes::arity(name);
    }

    let mut out = Vec::new();
    for (function_index, func) in program.functions.iter().enumerate() {
        let mut edges: Vec<(usize, usize)> = Vec::new();
        let mut pc = 0usize;
        while pc < func.code.len() {
            let op = func.code[pc];
            let arity = arity_by_byte[(op as usize) & 0xff];
            if arity == 1 && pc + 1 < func.code.len() && jmp_ops.contains(&op) {
                if let Ok(target) = usize::try_from(func.code[pc + 1]) {
                    if target < pc {
                        edges.push((target, pc));
                    }
                }
            }
            pc += 1 + arity;
        }
        for &(header_pc, backedge_pc) in &edges {
            let depth = edges
                .iter()
                .filter(|&&(h, b)| h <= header_pc && b >= backedge_pc)
                .count() as u32;
            out.push(BytecodeLoopHint {
                function_index,
                header_pc,
                backedge_pc,
                loop_depth: depth.max(1),
            });
        }
    }
    out
}

/// The VM runtime execution core, vendored from abulxt's shield runtime. This is
/// the maintainable, Prettier-clean source; [`runtime_iife`] mangles and minifies
/// it before it ships, so the shipped runtime carries no readable names.
const RUNTIME_JS: &str = include_str!("runtime.js");

/// The VM decoder WebAssembly module (ChaCha20 + the LZSS inflate), built from
/// `vm-decoder/src/lib.rs` to wasm32-unknown-unknown. runtime.js embeds its
/// base64 in `decryptPool`; `runtime_embeds_the_decoder_wasm` checks the two do
/// not drift. Its work buffer is [`DECODER_WORK_CAP`]; a pool whose decode would
/// not fit ships unsealed. Only the drift test reads the bytes; the shipped
/// decoder is the base64 already in runtime.js.
#[cfg(test)]
const DECODER_WASM: &[u8] = include_bytes!("decoder.wasm");

/// The size of the decoder module's linear work buffer, matching `CAP` in
/// `vm-decoder/src/lib.rs`. The sealed blob and its inflated output both live
/// in it, so a pool is sealed only when 44 + blob + inflated fits.
const DECODER_WORK_CAP: usize = 2 * 1024 * 1024;

/// Every free identifier that the embedded runtime can read. A native import
/// is lexical across the whole module, including the VM helper emitted after
/// it. Importing a name the helper uses would silently capture that binding.
fn runtime_free_names() -> &'static HashSet<String> {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES.get_or_init(|| unresolved_names(RUNTIME_JS))
}

/// The free identifiers a JS source reads, the names it resolves outside
/// itself. A classic script's global declaration that shares one of these
/// names with the wrapper's helper code would be the binding the helper reads.
fn unresolved_names(source: &str) -> HashSet<String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    let built = SemanticBuilder::new().build(&parsed.program);
    built
        .semantic
        .scoping()
        .root_unresolved_references()
        .keys()
        .map(|name| name.as_str().to_string())
        .collect()
}

/// Compile `source` to a VM program and return the JSON the runtime runs, or
/// `None` if the chunk is already processed, does not parse, or uses a construct
/// outside the subset. Used by the end-to-end tests, which run the JSON through
/// the vendored runtime and compare to native `eval`.
pub fn compile_module_json(source: &str, seed: &str) -> Option<String> {
    compile_standalone(source, seed, false).map(program::Program::into_json_string)
}

/// Test support: the program JSON for `source` compiled with `--vm-harden` on,
/// so the corpus can run the hardened output against native and prove the
/// opaque-predicate guard changes nothing it observes.
#[doc(hidden)]
pub fn compile_module_json_harden(source: &str, seed: &str) -> Option<String> {
    compile_standalone(source, seed, true).map(program::Program::into_json_string)
}

/// Test support for runtime pruning: the opcode and feature names a chunk
/// compiled from `source` passes `prune_handlers`, sorted, for the program
/// [`compile_module_json`] compiles. The parts the wrapper adds for a classic
/// script, imports or exports are not among them.
#[doc(hidden)]
pub fn program_features(source: &str, seed: &str) -> Option<Vec<&'static str>> {
    let mut names: Vec<&'static str> = compile_standalone(source, seed, false)?
        .into_chunk_parts()
        .1
        .into_iter()
        .collect();
    names.sort_unstable();
    Some(names)
}

fn compile_standalone(source: &str, seed: &str, harden: bool) -> Option<program::Program> {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if ret
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return None;
    }
    // Standalone JSON has no native import declarations or live binding
    // getters. Import-bearing modules use try_compile_chunk instead.
    if ret.program.body.iter().any(|statement| {
        matches!(
            statement,
            Statement::ImportDeclaration(_)
                | Statement::ExportAllDeclaration(_)
                | Statement::ExportFromDeclaration(_)
                | Statement::ExportNamedDeclaration(_)
        )
    }) {
        return None;
    }
    let found = stringified::scan(&ret.program, source, true);
    let module_names = compiler::module_binding_names(&ret.program, source).ok()?;
    compiler::compile_program(
        &ret.program,
        seed,
        true,
        module_names,
        found.sources,
        harden,
    )
    .ok()
}

/// Test support for the error label derivation. Compile `source` as
/// [`compile_module_json`] does, with import and export declarations allowed,
/// and return a JS object literal for [`error_label_checker`]: the program
/// JSON and, for every call, construct and labeled error site, its function,
/// code offset, the label and tail call_site.rs rendered for it (`null` for
/// the typed fallback) and how it ships (see `Program::error_site_labels`).
#[doc(hidden)]
pub fn error_label_case(source: &str, seed: &str) -> Option<String> {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if ret
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return None;
    }
    let found = stringified::scan(&ret.program, source, true);
    let module_names = compiler::module_binding_names(&ret.program, source).ok()?;
    let program =
        compiler::compile_program(&ret.program, seed, true, module_names, found.sources, false)
            .ok()?;
    let sites: Vec<serde_json::Value> = program
        .error_site_labels()
        .into_iter()
        .map(|(f, pc, label, ship)| {
            let (label, tail) = label.map_or((serde_json::Value::Null, 0), |(l, t)| {
                (serde_json::Value::from(l), t)
            });
            serde_json::json!([f, pc, label, tail, ship.to_string()])
        })
        .collect();
    let sites = serde_json::Value::Array(sites);
    Some(format!(
        "{{ program: {}, sites: {sites} }}",
        program.into_json_string()
    ))
}

/// Test support for the error label derivation: a script prelude that binds
/// `check`, which loads an [`error_label_case`] program into the vendored
/// runtime without running it, asks the runtime for the label of each listed
/// site, and returns `count`, the sites by how they ship (`d` derived, `s`
/// stored, `f` an explicit typed fallback, `n` a typed fallback with no
/// entry), `wrong`, the number whose label differs from the expected one,
/// and `bad`, the first 20 of those.
#[doc(hidden)]
pub fn error_label_checker() -> String {
    format!(
        "const make = {runtime};\n\
         const check = ({{ program, sites }}) => {{\n\
         \tmake(program);\n\
         \tconst count = {{ d: 0, s: 0, f: 0, n: 0 }};\n\
         \tconst bad = [];\n\
         \tfor (const [f, pc, label, tail, ship] of sites) {{\n\
         \t\tcount[label === null && ship === 'd' ? 'n' : ship]++;\n\
         \t\tconst got = program.f[f].e(pc);\n\
         \t\tconst want = label === null ? undefined : [label, tail];\n\
         \t\tif (JSON.stringify(got) !== JSON.stringify(want))\n\
         \t\t\tbad.push({{ f, pc, ship, want, got }});\n\
         \t}}\n\
         \treturn {{ count, wrong: bad.length, bad: bad.slice(0, 20) }};\n\
         }};\n",
        runtime = runtime_iife(),
    )
}

/// Try to compile a JS chunk to an encrypted VM chunk.
///
/// Returns `Ok(Some(replacement))` with the full replacement source when the
/// chunk compiles, `Ok(None)` when it is already processed, does not parse, or
/// uses a construct outside the subset (the caller then falls back), and `Err`
/// only on an internal failure drawing the pool key.
pub fn try_compile_chunk(source: &str, options: &Options) -> Result<Option<String>> {
    Ok(compile_chunk(source, options, None, false)?.code())
}

/// Like [`try_compile_chunk`], but an eligible ES-module chunk imports the VM
/// from the shared runtime module at `shared_import` (a module specifier such as
/// `../a1b2.js`) instead of inlining its own copy. A chunk with no `import` or
/// `export` syntax is not a module, so it ignores `shared_import` and inlines the
/// runtime as usual. `None` is exactly [`try_compile_chunk`].
pub fn try_compile_chunk_shared(
    source: &str,
    options: &Options,
    shared_import: Option<&str>,
) -> Result<Option<String>> {
    Ok(compile_chunk(source, options, shared_import, false)?.code())
}

/// Compile a directory-walk script with an explicit verified ES module kind.
/// The caller must only pass `known_module = true` for files served as module
/// scripts or imported as ESM, never for classic scripts with global vars.
pub fn try_compile_chunk_with_kind(
    source: &str,
    options: &Options,
    shared_import: Option<&str>,
    known_module: bool,
) -> Result<Option<String>> {
    Ok(compile_chunk(source, options, shared_import, known_module)?.code())
}

/// Like [`try_compile_chunk_with_kind`], and also returns the functions the
/// chunk turns into strings (see [`stringified`]), so the caller can warn that
/// their source is kept, or that they read as `[native code]`, the shape of the
/// replacement, and, when the VM declines, why.
pub fn try_compile_chunk_reporting(
    source: &str,
    options: &Options,
    shared_import: Option<&str>,
    known_module: bool,
) -> Result<VmOutcome> {
    compile_chunk(source, options, shared_import, known_module)
}

fn compile_chunk(
    source: &str,
    options: &Options,
    shared_import: Option<&str>,
    known_module: bool,
) -> Result<VmOutcome> {
    if crate::watermark::marked_js(source) {
        return Ok(VmOutcome::Declined("already obfuscated".to_string()));
    }
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if ret
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        // Let the literal-pool path report the parse error (fail closed) rather
        // than deciding here; the VM just declines the chunk.
        return Ok(VmOutcome::Declined(
            "does not parse as a module".to_string(),
        ));
    }
    let module_names = match compiler::module_binding_names(&ret.program, source) {
        Ok(names) => names,
        Err(reason) => return Ok(VmOutcome::Declined(reason.0.to_string())),
    };
    let Some(imports) = NativeImports::collect(&ret.program, source, &module_names) else {
        #[cfg(not(target_arch = "wasm32"))]
        if std::env::var_os("ESTROGEN_VM_TRACE").is_some() {
            eprintln!(
                "estrogen VM fallback ({} bytes): native import/export wrapper declined",
                source.len()
            );
        }
        return Ok(VmOutcome::Declined(
            "an import or export form the wrapper does not handle".to_string(),
        ));
    };
    let seed = layout_seed(options, source);
    let found = stringified::scan(&ret.program, source, options.function_source);
    let mut program = match compiler::compile_program(
        &ret.program,
        &seed,
        known_module,
        module_names,
        found.sources,
        options.vm_harden,
    ) {
        Ok(p) => p,
        Err(_reason) => {
            #[cfg(not(target_arch = "wasm32"))]
            if std::env::var_os("ESTROGEN_VM_TRACE").is_some() {
                eprintln!(
                    "estrogen VM fallback ({} bytes): {}",
                    source.len(),
                    _reason.0
                );
            }
            return Ok(VmOutcome::Declined(_reason.0.to_string()));
        }
    };
    let module = ModuleContext {
        needs_meta: program.uses_import_meta,
        needs_import: program.uses_dynamic_import,
        exports: program.exports.clone(),
        // A top-level await makes the main async, so the module evaluates to a
        // promise the wrapper must await before it is considered evaluated.
        main_is_async: program.functions[program.main_index].is_async,
        classic: program.classic.take(),
    };
    let mut plain_names: Vec<String> = Vec::new();
    let declared = module.classic.iter().flat_map(|c| {
        c.var_scoped
            .iter()
            .chain(&c.lexicals)
            .map(|(name, _)| name)
            .chain(&c.annex_b)
    });
    for name in declared.chain(module.exports.iter().filter(|n| *n != "default")) {
        // With top-level renaming on, the classic shell spells a private name
        // instead, so the original declaration is not plain text in the output.
        if options.top_level_names && module.classic.is_some() {
            continue;
        }
        if !plain_names.contains(name) {
            plain_names.push(name.clone());
        }
    }
    // The accessor table and the exports object are indexed by position, so
    // the wrapper never writes a global or export name as a plain key; the
    // program, which ships encrypted, maps each position to its name.
    if let Some(classic) = &module.classic {
        program.env_consts = classic
            .access
            .keys()
            .map(|name| program.consts.add_str(name))
            .collect();
    }
    program.export_consts = module
        .exports
        .iter()
        .map(|name| program.consts.add_str(name))
        .collect();
    program.import_consts = imports
        .bindings
        .iter()
        .map(|name| program.consts.add_str(name))
        .collect();
    // Which runtime parts this chunk reaches, its opcode handlers and the
    // drivers and helpers its functions need, so the emitted runtime drops
    // the rest.
    let (json, mut used) = program.into_chunk_parts();
    // The parts the wrapper reaches through the options it passes, under the
    // same conditions emit_chunk and emit_classic_shell pass them.
    if module.classic.is_some() {
        used.insert(program::CLASSIC);
    }
    if !imports.bindings.is_empty() {
        used.insert(program::IMPORTS);
    }
    if !module.exports.is_empty() {
        used.insert(program::EXPORTS);
    }
    let code = emit_chunk(
        &json,
        source,
        options,
        &imports,
        &module,
        &used,
        shared_import,
    )?;
    Ok(match code {
        Ok((code, shape)) => VmOutcome::Compiled {
            code,
            stringified: found.functions,
            shape,
            plain_names,
        },
        Err(reason) => VmOutcome::Declined(reason),
    })
}

/// What the emitted wrapper must pass to the runtime beyond imported bindings:
/// `import.meta`, native dynamic import, and the names to re-export.
struct ModuleContext {
    needs_meta: bool,
    needs_import: bool,
    exports: Vec<String>,
    main_is_async: bool,
    /// A classic script's global declarations and free-name accessors, which
    /// the wrapper writes as a native shell around the VM call.
    classic: Option<ClassicGlobals>,
}

#[derive(Default)]
struct NativeImports {
    statements: String,
    bindings: Vec<String>,
}

impl NativeImports {
    fn collect(
        program: &AstProgram<'_>,
        source: &str,
        module_names: &HashMap<String, String>,
    ) -> Option<Self> {
        let mut out = Self::default();
        for statement in &program.body {
            let mut edits: Vec<(usize, usize, String)> = Vec::new();
            let span = match statement {
                Statement::ImportDeclaration(decl) => {
                    if decl.phase.is_some() || decl.import_kind != ImportOrExportKind::Value {
                        return None;
                    }
                    for specifier in decl.specifiers.iter().flatten() {
                        let local = match specifier {
                            ImportDeclarationSpecifier::ImportSpecifier(spec) => {
                                if spec.import_kind != ImportOrExportKind::Value {
                                    return None;
                                }
                                &spec.local
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => &spec.local,
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                                &spec.local
                            }
                        };
                        let name = local.name.as_str();
                        let renamed = module_names.get(name)?;
                        // The native import local is now private. A shorthand
                        // import must gain an alias so its imported, public name
                        // does not change with the local binding.
                        let replacement = match specifier {
                            ImportDeclarationSpecifier::ImportSpecifier(spec)
                                if spec.imported.span() == local.span =>
                            {
                                format!(
                                    "{} as {}",
                                    source
                                        .get(local.span.start as usize..local.span.end as usize)?,
                                    renamed
                                )
                            }
                            _ => renamed.clone(),
                        };
                        // The wrapper and the runtime use these builtins, so
                        // imported bindings must not shadow their names.
                        if runtime_free_names().contains(name)
                            || runtime_free_names().contains(renamed)
                            || matches!(
                                name,
                                "Object"
                                    | "Proxy"
                                    | "globalThis"
                                    | "JSON"
                                    | "RegExp"
                                    | "Reflect"
                                    | "TypeError"
                                    | "Uint8Array"
                                    | "Uint32Array"
                                    | "TextDecoder"
                                    | "atob"
                                    | "Math"
                            )
                        {
                            return None;
                        }
                        edits.push((
                            local.span.start as usize,
                            local.span.end as usize,
                            replacement,
                        ));
                        out.bindings.push(renamed.clone());
                    }
                    decl.span
                }
                Statement::ExportAllDeclaration(decl)
                    if decl.export_kind == ImportOrExportKind::Value =>
                {
                    decl.span
                }
                Statement::ExportFromDeclaration(decl)
                    if decl.export_kind == ImportOrExportKind::Value
                        && decl
                            .specifiers
                            .iter()
                            .all(|spec| spec.export_kind == ImportOrExportKind::Value) =>
                {
                    decl.span
                }
                _ => continue,
            };
            let start = span.start as usize;
            let end = span.end as usize;
            let mut cursor = start;
            let mut text = String::new();
            for (edit_start, edit_end, replacement) in edits {
                text.push_str(source.get(cursor..edit_start)?);
                text.push_str(&replacement);
                cursor = edit_end;
            }
            text.push_str(source.get(cursor..end)?);
            out.statements.push_str(&text);
            out.statements.push('\n');
        }
        Some(out)
    }
}

/// Seal the whole constant pool under the inner key, so decrypting the outer
/// pool still turns up no readable constant. The `k` array is serialized,
/// LZSS-compressed (so the pool keeps most of the size the compressor saves),
/// ChaCha20'd with `inner_key` at a zero nonce, and shipped base64 as `kz` with
/// `k` removed; the key rides in `K` under the outer seal. An empty pool (no
/// `k`, or `k` empty) is returned unchanged, matching the runtime's `program.kz`
/// guard. The runtime's CONST_ENC block reverses this into `program.k` before
/// `decodeConst`.
fn encrypt_pool(program_json: &str, inner_key: &[u8; 32], inner_key_b64: &str) -> Result<String> {
    use base64::Engine as _;
    let base64 = base64::engine::general_purpose::STANDARD;
    let mut program: serde_json::Value = serde_json::from_str(program_json).map_err(|_| {
        crate::error::Error::Engine("vm program JSON did not parse for pool sealing")
    })?;
    let Some(entries) = program.get("k").and_then(serde_json::Value::as_array) else {
        return Ok(program_json.to_string());
    };
    if entries.is_empty() {
        return Ok(program_json.to_string());
    }
    let pool_json = serde_json::to_vec(entries)
        .map_err(|_| crate::error::Error::Engine("vm pool did not serialize for sealing"))?;
    let compressed = compress::compress(&pool_json);
    // The runtime decodes the blob in the wasm module's fixed work buffer: the
    // ciphertext decrypts in place and inflates just past it. A pool whose
    // decode would overflow that buffer ships unsealed (its runtime keeps the
    // unused decryptor). Web chunks are far smaller than this.
    if 44 + compressed.len() + pool_json.len() > DECODER_WORK_CAP {
        return Ok(program_json.to_string());
    }
    let ciphertext = crate::chacha::chacha20_xor(inner_key, &[0u8; 12], &compressed);
    let obj = program
        .as_object_mut()
        .expect("vm program is a JSON object");
    obj.remove("k");
    obj.insert(
        "kz".to_string(),
        serde_json::Value::from(base64.encode(&ciphertext)),
    );
    obj.insert("K".to_string(), serde_json::Value::from(inner_key_b64));
    serde_json::to_string(&program)
        .map_err(|_| crate::error::Error::Engine("sealed vm program did not serialize"))
}

/// Assemble the replacement chunk: the marker, the runtime, the encrypted
/// program as an estrogen ChaCha20 pool of one entry, and the call that decodes
/// and runs it, with its shape. `Err` declines a classic script whose global
/// declarations would shadow a name the wrapper's own code reads, with the
/// reason.
fn emit_chunk(
    program_json: &str,
    source: &str,
    options: &Options,
    imports: &NativeImports,
    module: &ModuleContext,
    features: &HashSet<&'static str>,
    shared_import: Option<&str>,
) -> Result<std::result::Result<(String, ChunkShape), String>> {
    let mut keys = FileKeys::new(options, source.as_bytes())?;
    // The short generated name the chunk binds the runtime to, drawn from the
    // same key material and in the same `$XXXX` shape as the pool decoder name
    // (mirroring [`FileKeys::decoder_name`]). The chunk is a full replacement, so
    // the only other top-level name is the pool decoder; draw the helper name
    // first, then the pool, and guard against the astronomically unlikely clash.
    let mut vm_name = keys.decoder_name()?;
    // The inner key seals every constant-pool entry (CONST_ENC). It is drawn
    // before the outer pool key and rides in the program's `K` under the outer
    // seal, so the file carries no second cleartext key beside the pool.
    let (inner_key, inner_key_b64) = keys.draw_key()?;
    let mut pool = PoolBuilder::new(keys)?;
    let mut pool_name = pool.name().to_string();
    while source.contains(&vm_name) || vm_name == pool_name {
        vm_name.push('_');
    }
    while source.contains(&pool_name) || vm_name == pool_name {
        pool_name.push('_');
    }
    let fresh = |base: &str, source: &str, pool_name: &str| {
        let mut name = base.to_string();
        while source.contains(&name) || name == pool_name {
            name.push('_');
        }
        name
    };
    // The program is one encrypted pool entry. Encryption makes those bytes
    // incompressible to a transport gzip, so compressing before the pool
    // encrypts them reclaims the size the server cannot. It costs a decoder, so
    // compress only when the saved base64 beats that decoder, and never on a
    // program too small to save it back. The decision is per chunk: a chunk that
    // does not compress emits exactly today's wrapper and no decompressor.
    // Two schemes can shrink the program: LZSS alone (a small decoder), or LZSS
    // then a canonical Huffman pass (a second decoder, but fewer bytes). Each
    // costs the base64 of its pooled bytes plus the JS it adds to this chunk.
    // Pick whichever final size is smallest, falling back to the plain pooled
    // string. A program below the floor never compresses; the saved bytes could
    // not beat even the smaller decoder.
    // Seal the pool entries under the inner key before any compression, so a
    // decrypt of the outer pool still yields ciphertext for every constant.
    let sealed = encrypt_pool(program_json, &inner_key, &inner_key_b64)?;
    let program_json: &str = &sealed;
    let json_bytes = program_json.as_bytes();
    let lzss = compress::compress(json_bytes);
    let huff = compress::huffman_pack(&lzss);
    let d_name = fresh(&format!("{vm_name}_d"), source, &pool_name);
    let h_name = fresh(&format!("{vm_name}_h"), source, &pool_name);
    let td_name = fresh(&format!("{vm_name}_t"), source, &pool_name);
    let lzss_dec = emit_decompressor(&d_name);
    let huff_dec = emit_huffman_decoder(&h_name);
    let td_decl = format!("const {td_name}=new TextDecoder();");
    let plain_arg = format!("{pool_name}(0)");
    let lzss_arg = format!("{td_name}.decode({d_name}({pool_name}(0)))");
    let huff_arg = format!("{td_name}.decode({d_name}({h_name}({pool_name}(0))))");
    // A third scheme: a self-contained DEFLATE-class codec (LZ77 with a larger
    // window and two Huffman trees over the token stream). One decoder, a bigger
    // one, but a smaller payload than the LZSS plus order-0 Huffman pair.
    let g_name = fresh(&format!("{vm_name}_z"), source, &pool_name);
    let deflate = compress::deflate_compress(json_bytes);
    let deflate_dec = compress::emit_deflate_decoder(&g_name);
    let deflate_arg = format!("{td_name}.decode({g_name}({pool_name}(0)))");
    let big_enough = json_bytes.len() >= COMPRESS_MIN_JSON;
    let lzss_cost = (big_enough && lzss.len() < json_bytes.len()).then(|| {
        b64_len(NONCE_LEN + lzss.len()) + lzss_dec.len() + td_decl.len() + lzss_arg.len()
            - plain_arg.len()
    });
    let huff_cost = huff.as_ref().and_then(|h| {
        (big_enough && h.len() < json_bytes.len()).then(|| {
            b64_len(NONCE_LEN + h.len())
                + huff_dec.len()
                + lzss_dec.len()
                + td_decl.len()
                + huff_arg.len()
                - plain_arg.len()
        })
    });
    let deflate_cost = (big_enough && deflate.len() < json_bytes.len()).then(|| {
        b64_len(NONCE_LEN + deflate.len()) + deflate_dec.len() + td_decl.len() + deflate_arg.len()
            - plain_arg.len()
    });
    enum Scheme {
        None,
        Lzss,
        Huffman,
        Deflate,
    }
    let mut scheme = Scheme::None;
    let mut best = b64_len(NONCE_LEN + json_bytes.len());
    if let Some(cost) = lzss_cost {
        if cost < best {
            best = cost;
            scheme = Scheme::Lzss;
        }
    }
    if let Some(cost) = huff_cost {
        if cost < best {
            best = cost;
            scheme = Scheme::Huffman;
        }
    }
    if let Some(cost) = deflate_cost {
        if cost < best {
            scheme = Scheme::Deflate;
        }
    }
    // Push the chosen bytes and emit the matching decoder chain. A decompressor
    // ships only in the chunk that uses it, so a non-winning chunk is byte for
    // byte what it was before this pass existed.
    let (decoder, decompress_prologue, program_arg) = match scheme {
        Scheme::None => {
            pool.push(program_json)?;
            let decoder = pool.into_pool().emit_decoder(&pool_name);
            (decoder, String::new(), plain_arg)
        }
        Scheme::Lzss => {
            pool.push_bytes(&lzss)?;
            let decoder = pool.into_pool().emit_decoder_bytes(&pool_name);
            (decoder, format!("{lzss_dec}{td_decl}"), lzss_arg)
        }
        Scheme::Huffman => {
            pool.push_bytes(huff.as_ref().expect("huffman bytes"))?;
            let decoder = pool.into_pool().emit_decoder_bytes(&pool_name);
            (decoder, format!("{huff_dec}{lzss_dec}{td_decl}"), huff_arg)
        }
        Scheme::Deflate => {
            pool.push_bytes(&deflate)?;
            let decoder = pool.into_pool().emit_decoder_bytes(&pool_name);
            (decoder, format!("{deflate_dec}{td_decl}"), deflate_arg)
        }
    };
    let mut setup = String::new();
    // The fields of the runtime options object the chunk passes after the
    // program. Each is added only when the chunk uses that part of the module
    // context, so a plain chunk keeps the bare `vm(program)()` call.
    let mut opts: Vec<String> = Vec::new();
    if !imports.bindings.is_empty() {
        // One getter per imported binding, in `imports.bindings` order; the
        // program's `i` names each, and the runtime overlays them on the global
        // object as read-only bindings. A local name is spelled only in its
        // import statement and its getter, not again as a property key.
        let getters: Vec<String> = imports
            .bindings
            .iter()
            .map(|local| format!("()=>{local}"))
            .collect();
        opts.push(format!("imports:[{}]", getters.join(",")));
    }
    if module.needs_meta {
        opts.push("meta:import.meta".to_string());
    }
    if module.needs_import {
        opts.push("import:$=>import($)".to_string());
    }
    let mut export_tail = String::new();
    if !module.exports.is_empty() {
        let exports_name = fresh(&format!("{vm_name}_e"), source, &pool_name);
        setup.push_str(&format!("const {exports_name}=Object.create(null);"));
        opts.push(format!("exports:{exports_name}"));
        // The VM wrote each export's final value into the exports object during
        // the run above. Re-export each through a fresh native local so the
        // module's public name stays stable while its internal binding is
        // private. `default` uses the default-export form.
        let mut spec_decls = Vec::new();
        let mut spec_exports = Vec::new();
        let mut default_slot = None;
        // Export `i` is in slot `i` (the program's `x` maps each name to its
        // slot), so the public name appears once, where the module interface
        // needs it, and not again as a property key.
        for (i, name) in module.exports.iter().enumerate() {
            if name == "default" {
                default_slot = Some(i);
            } else {
                let tmp = fresh(&format!("{exports_name}x{i}"), source, &pool_name);
                spec_decls.push(format!("{tmp}={exports_name}[{i}]"));
                spec_exports.push(format!("{tmp} as {}", export_name_token(name)));
            }
        }
        if !spec_decls.is_empty() {
            export_tail.push_str(&format!(
                "const {};export{{{}}};",
                spec_decls.join(","),
                spec_exports.join(",")
            ));
        }
        if let Some(i) = default_slot {
            export_tail.push_str(&format!("export default {exports_name}[{i}];"));
        }
    }
    let argument = if opts.is_empty() {
        String::new()
    } else {
        format!(",{{{}}}", opts.join(","))
    };
    // The runtime IIFE evaluates to the factory; calling it with the decoded
    // program returns the entry function, which the trailing `()` runs. No part
    // of this spells the runtime's purpose: the names are generated and the
    // runtime body is mangled.
    // A top-level await in the chunk makes the main async; await the run so the
    // module is not considered evaluated until it settles. The wrapper is an ES
    // module whenever this is reached, so a top-level await is valid.
    let await_kw = if module.main_is_async { "await " } else { "" };
    // An ES-module chunk (it already has import or export syntax, so the browser
    // loads it as a module) can import the runtime from the one shared file
    // instead of inlining its own pruned copy. The module graph guarantees the
    // shared file evaluates first. A chunk with neither import nor export may be a
    // classic script, where adding an `import` would change how it loads, so it
    // keeps the inline runtime.
    let is_module = !imports.statements.is_empty() || !module.exports.is_empty();
    let (runtime_import, runtime_binding) = match shared_import.filter(|_| is_module) {
        Some(spec) => {
            let literal = serde_json::to_string(spec).expect("specifier JSON");
            (
                format!("import{{{SHARED_EXPORT} as {vm_name}}}from{literal};"),
                String::new(),
            )
        }
        None => (
            String::new(),
            format!("const {vm_name}={};", runtime_iife_pruned(features)),
        ),
    };
    let shape = ChunkShape {
        classic_shell: module.classic.is_some(),
        shared_runtime: !runtime_import.is_empty(),
    };
    if let Some(classic) = &module.classic {
        return Ok(emit_classic_shell(
            classic,
            source,
            &pool_name,
            &vm_name,
            &format!("{runtime_binding}{decoder}{decompress_prologue}{setup}"),
            &program_arg,
            &opts,
            options.top_level_names,
        )
        .map(|code| (code, shape)));
    }
    Ok(Ok((
        format!(
            "/* {MARKER} */{runtime_import}{imports}{runtime_binding}{decoder}{decompress_prologue}{setup}{await_kw}{vm_name}(JSON.parse({program_arg}){argument})();{export_tail}",
            imports = imports.statements,
        ),
        shape,
    )))
}

/// Write a classic script's chunk: a native shell that makes the engine run
/// GlobalDeclarationInstantiation (ECMA-262 16.1.7) for the original
/// declarations, around the helper code and the VM call.
///
/// - Each top-level `var` and function name is declared natively, `var a;`
///   and a stub `function f(){}`, in source order. The engine performs the redeclaration checks
///   before any of the script runs and creates the non-configurable global
///   object properties; a `var` keeps an existing global's value. The VM main
///   stores each real function over its stub before its first statement.
/// - Every free name the VM reaches goes through an accessor written here at
///   the top level, `()=>a`, `$=>a=$`, `()=>typeof a`, and a strict setter.
///   It resolves through the real global environment: a global `let` from any
///   script wins over a global object property, a TDZ read throws, a `const`
///   rejects a write, and a sloppy write to an undeclared name creates a
///   global, each natively.
/// - Each top-level `let`, `const` or `class` binding is a native declaration,
///   `let x=S();`, in the order the main initializes them. The VM runs in
///   steps: `S()` runs the main up to the next binding and returns its value,
///   and the last `S()` runs it to the end. A throw leaves every later binding
///   in its TDZ for good, as it does natively.
/// - The helper code runs inside an arrow function, so it declares no global.
///   A script with no global lexical binding can run twice, as natively.
/// - A declared name the helper code also reads (such as `JSON`, `Object` or
///   `Promise`) is a parameter of that arrow, passed the global object's
///   property before any of the script runs, so the helpers keep the builtin
///   while the script's own code reaches its binding through the accessors,
///   which sit outside the arrow. Such a function declaration is a `var` stub,
///   so the builtin is still there to read, and a fifth accessor defines the
///   function as CreateGlobalFunctionBinding does when the VM stores it.
///
/// Returns `Err` with the reason when a declared name cannot be a parameter
/// (`eval`, `arguments`), or with renaming on is `undefined`, `NaN` or
/// `Infinity`, whose declarations the private names would not reproduce.
#[allow(clippy::too_many_arguments)]
fn emit_classic_shell(
    classic: &ClassicGlobals,
    source: &str,
    pool_name: &str,
    vm_name: &str,
    helpers: &str,
    program_arg: &str,
    opts: &[String],
    rename_declared: bool,
) -> std::result::Result<String, String> {
    let mut reserved = unresolved_names(helpers);
    reserved.extend(runtime_free_names().iter().cloned());
    reserved.insert("JSON".to_string());
    let declared = classic
        .var_scoped
        .iter()
        .chain(&classic.lexicals)
        .map(|(name, _)| name)
        .chain(&classic.annex_b);
    // The names the helpers read that the script declares. With renaming on,
    // the declarations use private names and nothing shadows the helpers.
    // `undefined`, `NaN` and `Infinity` cannot change, so their native
    // declarations stay as written, and throw where the source would.
    let mut captured: Vec<String> = Vec::new();
    for name in declared {
        if !reserved.contains(name) || captured.contains(name) {
            continue;
        }
        let fixed = matches!(name.as_str(), "undefined" | "NaN" | "Infinity");
        if matches!(name.as_str(), "eval" | "arguments") || (fixed && rename_declared) {
            #[cfg(not(target_arch = "wasm32"))]
            if std::env::var_os("ESTROGEN_VM_TRACE").is_some() {
                eprintln!(
                    "estrogen VM fallback ({} bytes): classic global `{name}` shadows a wrapper name",
                    source.len()
                );
            }
            return Err(format!("classic global `{name}` shadows a wrapper name"));
        }
        if !fixed && !rename_declared {
            captured.push(name.clone());
        }
    }
    let fresh = |base: &str| {
        let mut name = base.to_string();
        while source.contains(&name) || name == pool_name {
            name.push('_');
        }
        name
    };
    let env_name = fresh(&format!("{vm_name}_n"));
    let step_name = fresh(&format!("{vm_name}_s"));
    let param = fresh(&format!("{vm_name}_v"));
    let define_name = fresh(&format!("{vm_name}_d"));
    // A self-contained classic script opts into private declaration names. Free
    // globals such as `console` stay, and the encrypted program still keys the
    // accessor table by the original name.
    let mut renamed: HashMap<String, String> = HashMap::new();
    if rename_declared {
        let mut used = reserved.clone();
        used.insert(pool_name.to_string());
        used.insert(vm_name.to_string());
        used.insert(env_name.clone());
        used.insert(step_name.clone());
        used.insert(param.clone());
        let mut n = 0u32;
        let declared = classic
            .var_scoped
            .iter()
            .chain(&classic.lexicals)
            .map(|(name, _)| name)
            .chain(&classic.annex_b);
        for name in declared {
            if renamed.contains_key(name) {
                continue;
            }
            loop {
                let candidate = format!("$t{n}");
                n += 1;
                if used.contains(&candidate) || source.contains(&candidate) {
                    continue;
                }
                used.insert(candidate.clone());
                renamed.insert(name.clone(), candidate);
                break;
            }
        }
    }
    let binding = |name: &str| -> String {
        renamed
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    };
    let mut out = format!("/* {MARKER} */");
    if classic.strict {
        out.push_str("\"use strict\";");
    }
    // The declarations in source order, since engines create the global
    // properties in that order.
    // A captured function name keeps the builtin until the VM defines the
    // function over it.
    let defined: Vec<&String> = classic
        .var_scoped
        .iter()
        .filter(|(name, is_function)| *is_function && captured.contains(name))
        .map(|(name, _)| name)
        .collect();
    for (name, is_function) in &classic.var_scoped {
        let name = binding(name);
        if *is_function && !captured.contains(&name) {
            out.push_str(&format!("function {name}(){{}}"));
        } else {
            out.push_str(&format!("var {name};"));
        }
    }
    // A sloppy script's block-level function binds a global `var` too (Annex
    // B.3.2.2). A block function that never runs declares the same binding.
    for name in &classic.annex_b {
        out.push_str(&format!("if(0){{function {}(){{}}}}", binding(name)));
    }
    // An array in `classic.access` order; the program's `g` names each entry,
    // so a free name is spelled only inside its own accessors.
    let mut entries = Vec::with_capacity(classic.access.len());
    for (name, flags) in &classic.access {
        let name = binding(name);
        let slot = |flag: u8, text: String| {
            if flags & flag != 0 {
                text
            } else {
                String::new()
            }
        };
        let strict_setter = if classic.strict {
            format!("{param}=>{name}={param}")
        } else {
            format!("function({param}){{\"use strict\";{name}={param}}}")
        };
        let define = if flags & GLOBAL_DEFINE != 0 && defined.contains(&&name) {
            let key = serde_json::to_string(&name).expect("a name serializes");
            format!(",{param}=>{define_name}({key},{param})")
        } else {
            String::new()
        };
        entries.push(format!(
            "[{},{},{},{}{define}]",
            slot(GLOBAL_READ, format!("()=>{name}")),
            slot(GLOBAL_WRITE, format!("{param}=>{name}={param}")),
            slot(GLOBAL_TYPEOF, format!("()=>typeof {name}")),
            slot(GLOBAL_STRICT_WRITE, strict_setter),
        ));
    }
    let env = format!("const {env_name}=[{}];", entries.join(","));
    let mut fields = vec![format!("env:{env_name}"), "self:this".to_string()];
    fields.extend(opts.iter().cloned());
    if !classic.lexicals.is_empty() {
        fields.push("step:1".to_string());
    }
    // The helpers run inside an arrow function, so the runtime, the pool
    // decoder and the accessor table add no global binding or property; the
    // arrow keeps the script's `this`. Only the step function of a script with
    // global lexical bindings is a top-level name, since each native
    // declaration calls it.
    let run = if captured.is_empty() {
        format!(
            "(()=>{{{helpers}{env}return {vm_name}(JSON.parse({program_arg}),{{{}}})()}})()",
            fields.join(",")
        )
    } else {
        // The accessor table is built outside the arrow whose parameters hold
        // the builtins, so each accessor still reaches the script's binding.
        // The define helper reads `Object` from the global object now, before
        // any declaration of the script can replace it.
        let args: Vec<String> = captured.iter().map(|name| format!("this.{name}")).collect();
        let inner = format!(
            "(({})=>{{{helpers}return {vm_name}(JSON.parse({program_arg}),{{{}}})()}})({})",
            captured.join(","),
            fields.join(","),
            args.join(",")
        );
        let with_env = format!("(({env_name})=>{inner})([{}])", entries.join(","));
        if defined.is_empty() {
            with_env
        } else {
            format!(
                "(({define_name})=>{with_env})(((g,o)=>(n,v)=>{{const d=o.getOwnPropertyDescriptor(g,n);o.defineProperty(g,n,!d||d.configurable?{{value:v,writable:!0,enumerable:!0,configurable:!1}}:{{value:v}})}})(this,this.Object))"
            )
        }
    };
    if classic.lexicals.is_empty() {
        out.push_str(&format!("{run};"));
    } else {
        out.push_str(&format!("const {step_name}={run};"));
        for (name, is_const) in &classic.lexicals {
            let name = binding(name);
            let kind = if *is_const { "const" } else { "let" };
            out.push_str(&format!("{kind} {name}={step_name}();"));
        }
        out.push_str(&format!("{step_name}();"));
    }
    Ok(out)
}

/// The export name the shared runtime module provides and each importing chunk
/// binds under its own generated runtime name.
const SHARED_EXPORT: &str = "V";

/// The file name of the shared runtime module, written at the dist root when
/// `shared_runtime` is on: the 64-bit FNV-1a hash of the module's bytes. Every
/// chunk of a build imports the same file, and a release that changes the
/// runtime changes the name, so a cache that keeps the file for good never
/// serves an old runtime to new bytecode. The runtime is the same public
/// interpreter for every build, so the name need not be secret.
pub fn shared_runtime_filename() -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in shared_runtime_module().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}.js")
}

/// The shared runtime module written at the dist root. It defines the full
/// runtime once and exports it under [`SHARED_EXPORT`]; each eligible VM chunk
/// imports it rather than inlining a copy. The marker keeps a re-run from
/// processing it again.
pub fn shared_runtime_module() -> String {
    format!(
        "/* {MARKER} */export const {SHARED_EXPORT}={};",
        runtime_iife()
    )
}

/// A program smaller than this many bytes never compresses: the decompressor
/// would cost more than the few bytes it could save.
const COMPRESS_MIN_JSON: usize = 1024;

/// The ChaCha20 nonce that prefixes every pool entry before base64. A pool entry
/// is `base64(nonce || ciphertext)`, so its size is the base64 of this plus the
/// plaintext length.
const NONCE_LEN: usize = 12;

/// The length of the base64 of `n` bytes, with padding. The pool entry a chunk
/// carries is this many characters, so the compression gate compares it for the
/// compressed and uncompressed program.
fn b64_len(n: usize) -> usize {
    n.div_ceil(3) * 4
}

/// The LZSS decompressor, emitted into a chunk only when its program is
/// compressed. It takes the decrypted `Uint8Array` and returns the program
/// bytes, mirroring [`compress::compress`]: a leading unsigned LEB128 length,
/// then token groups of a flag byte and up to eight literals or two-byte back
/// references.
fn emit_decompressor(name: &str) -> String {
    format!(
        "const {name}=a=>{{var s=0,h=0,n=0,b;do{{b=a[n++];s|=(b&127)<<h;h+=7}}while(b&128);\
var o=new Uint8Array(s),p=0;while(p<s){{var f=a[n++],k=0;for(;k<8&&p<s;k++)if(f&1<<k)\
o[p++]=a[n++];else{{var x=a[n++],y=a[n++],d=(x<<4|y>>4)+1,l=(y&15)+3,c=p-d;\
while(l--)o[p++]=o[c++]}}}}return o}};"
    )
}

/// The canonical Huffman decompressor, emitted before [`emit_decompressor`]'s
/// output in a chunk whose program the Huffman pass shrank. It takes the
/// decrypted `Uint8Array` and returns the LZSS bytes the other decoder reverses,
/// mirroring [`compress::huffman_pack`]: an unsigned LEB128 byte count, 128 bytes
/// of nibble-packed code lengths, then codes packed most significant bit first.
/// It rebuilds the canonical codes from the per-length counts and decodes bit by
/// bit.
fn emit_huffman_decoder(name: &str) -> String {
    format!(
        "const {name}=a=>{{var s=0,h=0,n=0,b;do{{b=a[n++];s|=(b&127)<<h;h+=7}}while(b&128);\
var L=new Uint8Array(256),i;for(i=0;i<256;i++)L[i]=a[n++];\
var C=new Uint16Array(25),F=new Uint16Array(25),S=new Uint16Array(256);\
for(i=0;i<256;i++)C[L[i]]++;C[0]=0;for(i=2;i<25;i++)F[i]=F[i-1]+C[i-1];\
for(i=0;i<256;i++)if(L[i])S[F[L[i]]++]=i;\
var o=new Uint8Array(s),p=0,q=0;while(p<s){{var e=0,g=0,j=0,l;for(l=1;l<25;l++){{\
e|=a[n+(q>>3)]>>(7-(q&7))&1;q++;var m=C[l];if(e-m<g){{o[p++]=S[j+e-g];break}}\
j+=m;g+=m;g<<=1;e<<=1}}}}return o}};"
    )
}

/// The exported-name token in an `export { local as <token> }` specifier. A
/// plain identifier is written bare, which keeps a reserved word such as
/// `default` valid in this position; any other name becomes a string-literal
/// export name.
fn export_name_token(name: &str) -> String {
    if is_plain_identifier_name(name) {
        name.to_string()
    } else {
        serde_json::to_string(name).expect("export name JSON")
    }
}

/// Whether `name` is a plain ASCII identifier the wrapper can write bare. A
/// name with any other character (a hyphen, a dot, a unicode letter) takes the
/// string-literal export form instead.
fn is_plain_identifier_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c == '_' || c == '$' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c == '$' || c.is_ascii_alphanumeric())
}

/// The runtime execution core as an inlinable expression that evaluates to the
/// factory the chunk calls. The vendored source is one IIFE expression statement;
/// this mangles every binding in it and prints it minified (see [`mangle_minify`]),
/// then strips the statement's trailing semicolon so the result is a bare
/// expression. Computed once and cached, because every VM chunk inlines it.
pub fn runtime_iife() -> String {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let printed = mangle_minify(&inline_opcodes(RUNTIME_JS));
            // `runtime.js` is a single expression statement; drop the trailing
            // `;` (and any surrounding whitespace) so the chunk can bind the
            // expression directly.
            printed.trim().trim_end_matches(';').trim_end().to_string()
        })
        .clone()
}

/// The runtime for one chunk, with the parts it never reaches removed before
/// mangling. `features` holds the opcode names the program dispatches and the
/// [`program::FEATURES`] names it needs, such as a function kind's driver. The
/// full runtime defines a handler for every opcode, but a chunk uses only a
/// fraction, so each unused `HANDLERS[...]` assignment is pure weight in the
/// prefix every VM chunk inlines. Removing them is safe: the dispatch table
/// fills a byte only when its handler is defined (`if (handler)
/// handlers[byte] = handler`), so a removed handler leaves a trap slot, and a
/// trap byte never appears in a code this program runs. Not cached, because
/// the kept set differs per chunk; the full `runtime_iife` stays for the tests
/// that run every program through one runtime.
fn runtime_iife_pruned(features: &HashSet<&'static str>) -> String {
    let pruned = prune_handlers(RUNTIME_JS, features);
    let printed = mangle_minify(&inline_opcodes(&pruned));
    printed.trim().trim_end_matches(';').trim_end().to_string()
}

/// Remove each `HANDLERS[OP_X] = ...` statement whose opcode the chunk does not
/// use, and each statement marked `// Pruned with <names>` when none of the
/// names is in `features`. The handlers are top-level statements in the
/// runtime IIFE at a single tab of indentation, and nothing else in the
/// runtime starts with `\tHANDLERS[OP_`. A marker can sit at any depth: it
/// names the helpers, `case` clauses, branches and drivers that only some
/// opcodes or function kinds reach. A name joined with `+`, as in
/// `LT+JMP_IF_FALSE`, counts only when every part is used.
fn prune_handlers(src: &str, features: &HashSet<&'static str>) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let body = line.trim_start_matches('\t');
        let depth = line.len() - body.len();
        if let Some(names) = body.strip_prefix("// Pruned with ") {
            let kept = names
                .split(' ')
                .any(|name| name.split('+').all(|part| features.contains(part)));
            if !kept {
                i = statement_end(&lines, i + 1, depth);
                continue;
            }
        }
        match handler_opcode(line) {
            Some(name) if !features.contains(name) => i = statement_end(&lines, i, 1),
            _ => {
                out.push(line);
                i += 1;
            }
        }
    }
    out.join("\n")
}

/// The index just past the statement or `case` clause that starts at
/// `lines[start]`, indented `depth` tabs. Prettier writes the runtime, so a
/// statement is its first line plus every line indented deeper (or blank),
/// plus each line back at `depth` that closes a bracket the statement opened
/// (`};`, `) => {`, `} else {`), and the deeper lines after such a line when
/// it opens another. A clause or statement after it starts at `depth` with
/// something other than a closing bracket, and an enclosing block closes at
/// a smaller depth, so neither is taken.
fn statement_end(lines: &[&str], start: usize, depth: usize) -> usize {
    let deeper = |line: &str| {
        line.trim().is_empty() || line.len() - line.trim_start_matches('\t').len() > depth
    };
    let mut i = start + 1;
    loop {
        while i < lines.len() && deeper(lines[i]) {
            i += 1;
        }
        let Some(line) = lines.get(i) else {
            return i;
        };
        let body = &line[depth.min(line.len())..];
        if line.len() - line.trim_start_matches('\t').len() == depth
            && body.starts_with(['}', ')', ']'])
        {
            i += 1;
            if body.ends_with(['{', '(', '[']) {
                continue;
            }
        }
        return i;
    }
}

/// The opcode name of a `\tHANDLERS[OP_<name>] = ...` assignment line, without
/// the `OP_` prefix (so it matches `opcodes::OP_NAMES`), or `None` for any other
/// line.
fn handler_opcode(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("\tHANDLERS[OP_")?;
    let end = rest.find(']')?;
    if rest[end..].starts_with("] =") {
        Some(&rest[..end])
    } else {
        None
    }
}

/// Replace each `OP_<name>` binding with its stable index, and drop the
/// declaration that counts them out. The mangler would keep every one of
/// those bindings, about 1.1 KB in each chunk, though a chunk reads only the
/// few its kept code names. The numbers are the ones the `_n++` counter
/// gives, in the declaration's own order, so the runtime behaves the same.
fn inline_opcodes(src: &str) -> String {
    let start = src
        .find("\tlet _n = 0;\n")
        .or_else(|| src.find("\tlet _n = 0;\r\n"))
        .expect("runtime.js declares the opcode counter");
    let end = src[start..]
        .find("_n++;\n")
        .map(|at| start + at + "_n++;\n".len())
        .or_else(|| {
            src[start..]
                .find("_n++;\r\n")
                .map(|at| start + at + "_n++;\r\n".len())
        })
        .expect("runtime.js ends the opcode declaration");
    let mut index: HashMap<&str, usize> = HashMap::new();
    for entry in src[start..end].split(',') {
        if let Some(at) = entry.find("OP_") {
            let name = entry[at..].split(' ').next().unwrap_or_default();
            let next = index.len();
            index.insert(name, next);
        }
    }
    let mut out = String::with_capacity(src.len());
    let rest = format!("{}{}", &src[..start], &src[end..]);
    let bytes = rest.as_bytes();
    let ident = |b: u8| b == b'_' || b == b'$' || b.is_ascii_alphanumeric();
    let mut i = 0;
    while i < rest.len() {
        if rest[i..].starts_with("OP_") && (i == 0 || !ident(bytes[i - 1])) {
            let len = rest[i..].bytes().take_while(|&b| ident(b)).count();
            if let Some(n) = index.get(&rest[i..i + len]) {
                out.push_str(&n.to_string());
                i += len;
                continue;
            }
        }
        let c = rest[i..].chars().next().expect("a char boundary");
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Mangle every binding in a self-contained JS source and print it minified,
/// using OXC's mangler and `oxc_codegen`. This reprints the AST, which the
/// edit-and-splice passes never do; it is allowed here because the runtime is
/// estrogen's own embedded asset, not a user chunk, so renaming and reformatting
/// it changes nothing a consumer depends on. The runtime is a closed IIFE, so
/// every name in it is internal and safe to rename. The shipped result is one
/// line of short names with no comments, no source formatting, and nothing that
/// spells an opcode name or the runtime's purpose.
fn mangle_minify(src: &str) -> String {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, src, SourceType::mjs()).parse();
    // `runtime.js` is estrogen's own asset and always parses; a parse error here
    // is a build bug, not a user input.
    debug_assert!(
        ret.diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "vm runtime.js failed to parse before mangling"
    );
    let ManglerReturn {
        scoping,
        class_private_mappings,
    } = Mangler::new()
        .with_options(MangleOptions {
            top_level: Some(true),
            ..MangleOptions::default()
        })
        .build(&ret.program);
    Codegen::new()
        .with_options(CodegenOptions::minify())
        .with_scoping(Some(scoping))
        .with_private_member_mappings(Some(class_private_mappings))
        .build(&ret.program)
        .code
}

/// Derive the opcode-layout seed for a file. Under a fixed `Options::seed` it is
/// deterministic and unique per file; otherwise it is random per run, so a build
/// gets a fresh polymorphic layout.
fn layout_seed(options: &Options, source: &str) -> String {
    let mut hasher = Sha256::new();
    match &options.seed {
        Some(seed) => {
            hasher.update(b"estrogen-vm-layout\0");
            hasher.update(seed);
            hasher.update(source.as_bytes());
        }
        None => {
            let mut rnd = [0u8; 32];
            // getrandom failing is not recoverable here; fall back to a fixed
            // label so a build still produces a (non-unique) layout.
            if getrandom::getrandom(&mut rnd).is_ok() {
                hasher.update(rnd);
            } else {
                hasher.update(b"estrogen-vm-layout-fallback");
            }
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in &digest[..16] {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inflate the LZSS the compressor wrote, mirroring the runtime's
    /// decryptPool and emit_decompressor: a leading unsigned LEB128 length,
    /// then one flag byte per eight tokens, each a literal byte or a two-byte
    /// back reference. Test support only.
    fn lzss_inflate(data: &[u8]) -> Vec<u8> {
        let (mut size, mut shift, mut pos) = (0usize, 0u32, 0usize);
        loop {
            let b = data[pos];
            pos += 1;
            size |= ((b & 127) as usize) << shift;
            shift += 7;
            if b & 128 == 0 {
                break;
            }
        }
        let mut out = vec![0u8; size];
        let mut w = 0usize;
        while w < size {
            let flags = data[pos];
            pos += 1;
            for k in 0..8 {
                if w >= size {
                    break;
                }
                if flags & (1 << k) != 0 {
                    out[w] = data[pos];
                    pos += 1;
                    w += 1;
                } else {
                    let (x, y) = (data[pos] as usize, data[pos + 1] as usize);
                    pos += 2;
                    let dist = ((x << 4) | (y >> 4)) + 1;
                    let len = (y & 15) + 3;
                    let copy = w - dist;
                    // Byte by byte, so an overlapping run (dist < len) reads the
                    // bytes it just wrote.
                    for i in 0..len {
                        out[w + i] = out[copy + i];
                    }
                    w += len;
                }
            }
        }
        out
    }

    /// encrypt_pool seals the whole pool so a decrypt of the outer pool turns
    /// up no readable constant: `k` is replaced by the ciphertext blob `kz`,
    /// the key rides in `K`, a distinctive plaintext string is gone from the
    /// sealed JSON, and decrypt then inflate reproduce the original `k` array.
    #[test]
    fn encrypt_pool_hides_constants_and_round_trips() {
        use base64::Engine as _;
        let base64 = base64::engine::general_purpose::STANDARD;
        let secret = "https://detect.example/finish?v=webdriver";
        let pool = serde_json::json!([secret, 7, { "$": "re", "s": "cdc_", "f": "g" }]);
        let plain = serde_json::json!({ "l": 1, "k": pool, "f": [{ "c": "AA" }] }).to_string();
        assert!(
            plain.contains(secret),
            "the plaintext program names the secret"
        );

        let key = [0x5au8; 32];
        let key_b64 = base64.encode(key);
        let sealed_json = encrypt_pool(&plain, &key, &key_b64).unwrap();
        assert!(
            !sealed_json.contains(secret),
            "the sealed program must not carry the plaintext constant"
        );

        let sealed: serde_json::Value = serde_json::from_str(&sealed_json).unwrap();
        assert_eq!(sealed["K"], serde_json::Value::from(key_b64.as_str()));
        assert!(sealed.get("k").is_none(), "the plaintext `k` is removed");

        // Reverse the blob exactly as the runtime does: decode, decrypt at a
        // zero nonce, inflate, parse. It reproduces the original pool array.
        let blob = base64.decode(sealed["kz"].as_str().unwrap()).unwrap();
        let compressed = crate::chacha::chacha20_xor(&key, &[0u8; 12], &blob);
        let recovered: serde_json::Value =
            serde_json::from_slice(&lzss_inflate(&compressed)).unwrap();
        assert_eq!(recovered, pool);
    }

    /// An empty pool has nothing to seal and ships no `kz` or `K`, matching the
    /// runtime's `program.kz` guard.
    #[test]
    fn encrypt_pool_leaves_an_empty_pool_untouched() {
        let plain = serde_json::json!({ "l": 1, "k": [], "f": [] }).to_string();
        let out = encrypt_pool(&plain, &[1u8; 32], "unused").unwrap();
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(value.get("K").is_none(), "an empty pool ships no inner key");
        assert!(value.get("kz").is_none(), "an empty pool ships no blob");
        assert_eq!(value["k"], serde_json::json!([]));
    }

    /// runtime.js's decryptPool embeds the decoder wasm as base64. It must match
    /// the checked-in decoder.wasm byte for byte, so a rebuilt vm-decoder that
    /// was not re-embedded is caught here rather than shipping a stale decoder.
    #[test]
    fn runtime_embeds_the_decoder_wasm() {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(DECODER_WASM);
        assert!(
            RUNTIME_JS.contains(&b64),
            "runtime.js decryptPool must embed the current decoder.wasm base64; \
             rebuild vm-decoder and re-embed its base64"
        );
    }

    /// Every name a `// Pruned with` marker uses, each part of a `+` name on
    /// its own, with the `+` names whole.
    fn marker_names() -> (HashSet<&'static str>, Vec<Vec<&'static str>>) {
        let mut names = HashSet::new();
        let mut joined = Vec::new();
        for line in RUNTIME_JS.lines() {
            let Some(list) = line.trim_start().strip_prefix("// Pruned with ") else {
                continue;
            };
            for name in list.split(' ') {
                let parts: Vec<&str> = name.split('+').collect();
                names.extend(parts.iter().copied());
                if parts.len() > 1 {
                    joined.push(parts);
                }
            }
        }
        (names, joined)
    }

    /// A marker names an opcode or a program feature. A misspelled name is
    /// never in a chunk's set, so it would prune its part from every chunk.
    #[test]
    fn every_marker_name_is_an_opcode_or_a_feature() {
        let (names, _) = marker_names();
        for name in names {
            assert!(
                opcodes::OP_NAMES.contains(&name) || program::FEATURES.contains(&name),
                "runtime.js prunes with unknown name {name}"
            );
        }
        for feature in program::FEATURES {
            assert!(
                !opcodes::OP_NAMES.contains(feature),
                "feature {feature} is also an opcode name"
            );
        }
    }

    /// No pruned runtime reads a name the full runtime does not, so no kept
    /// part refers to a helper that went with a part the chunk dropped.
    /// Whether a part is kept only grows with the set, so the empty set, each
    /// name alone and each `+` name's parts together reach every part's
    /// smallest set: a reference that resolves there resolves in any larger
    /// set too.
    #[test]
    fn no_pruned_runtime_reads_a_dropped_helper() {
        let full = unresolved_names(&inline_opcodes(RUNTIME_JS));
        let (_, joined) = marker_names();
        let mut sets: Vec<HashSet<&'static str>> = vec![HashSet::new()];
        for name in opcodes::OP_NAMES.iter().chain(program::FEATURES) {
            sets.push(HashSet::from([*name]));
        }
        for parts in joined {
            sets.push(parts.into_iter().collect());
        }
        let mut failures = Vec::new();
        for set in sets {
            let pruned = inline_opcodes(&prune_handlers(RUNTIME_JS, &set));
            let mut extra: Vec<String> = unresolved_names(&pruned)
                .into_iter()
                .filter(|name| !full.contains(name))
                .collect();
            extra.sort();
            if !extra.is_empty() {
                let mut set: Vec<&str> = set.into_iter().collect();
                set.sort();
                failures.push(format!("with {set:?} the pruned runtime reads {extra:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The marker removes the one statement or clause after it at its own
    /// depth, whatever its shape, and leaves the next one.
    #[test]
    fn a_marker_removes_exactly_its_statement() {
        let src = "\
\t// Pruned with ADD
\tconst one = 1;
\tconst two = 2;
\t// Pruned with ADD
\tconst f = (
\t\ta,
\t) => {
\t\treturn a;

\t\t// a blank line and a comment inside
\t};
\tconst three = 3;
\t\tswitch (x) {
\t\t\t// Pruned with SUB
\t\t\tcase 1:
\t\t\t\ty();
\t\t\t\tcontinue;
\t\t\t// Pruned with ADD+SUB
\t\t\tcase 2:
\t\t\t\tz();
\t\t\tcase 3:
\t\t\t\tw();
\t\t}
\t\t// Pruned with SUB
\t\tif (a) {
\t\t\tb();
\t\t} else {
\t\t\tc();
\t\t}
\t\tconst four = 4;
\tHANDLERS[OP_SUB] = (frame) => {
\t\tframe.x();
\t};
\tHANDLERS[OP_ADD] = (frame) => {};";
        let pruned = prune_handlers(src, &HashSet::from(["ADD"]));
        assert_eq!(
            pruned,
            "\
\t// Pruned with ADD
\tconst one = 1;
\tconst two = 2;
\t// Pruned with ADD
\tconst f = (
\t\ta,
\t) => {
\t\treturn a;

\t\t// a blank line and a comment inside
\t};
\tconst three = 3;
\t\tswitch (x) {
\t\t\tcase 3:
\t\t\t\tw();
\t\t}
\t\tconst four = 4;
\tHANDLERS[OP_ADD] = (frame) => {};"
        );
        let none = prune_handlers(src, &HashSet::new());
        assert_eq!(
            none,
            "\tconst two = 2;\n\tconst three = 3;\n\t\tswitch (x) {\n\t\t\tcase 3:\n\t\t\t\tw();\n\t\t}\n\t\tconst four = 4;"
        );
    }

    /// Inlining the opcode numbers gives each name the value its `_n++`
    /// counter does, which is its place in opcodes.rs OP_NAMES.
    #[test]
    fn inlined_opcodes_are_the_op_names_order() {
        let start = RUNTIME_JS.find("\tlet _n = 0;").unwrap();
        let block = &RUNTIME_JS[start..];
        let block = &block[..block.find("_n++;").unwrap()];
        let names: Vec<&str> = block
            .split(',')
            .filter_map(|entry| entry.find("OP_").map(|at| &entry[at + 3..]))
            .map(|rest| rest.split(' ').next().unwrap())
            .collect();
        assert_eq!(names, opcodes::OP_NAMES);
        let inlined = inline_opcodes("\tlet _n = 0;\n\tconst\n\t\tOP_HALT = _n++, OP_NOP = _n++;\nx(OP_NOP, OP_HALT, MY_OP_NOP, OP_NOPE);");
        assert_eq!(inlined, "x(1, 0, MY_OP_NOP, OP_NOPE);");
    }
}
