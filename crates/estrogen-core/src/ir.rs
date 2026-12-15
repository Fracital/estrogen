//! Canonical unencrypted IR / AOT bytecode export for Phase 4 native offline
//! Stomp execution (`stomp-dom` + `holyWisp`) and browser `cachedData` blobs.
//!
//! [`compile_to_ir`] runs AOT AST optimization passes (numeric/string/boolean
//! constant folding, algebraic simplification, and dead-code / unreachable-branch
//! elimination), lowers the script/module via [`prelower_for_realm`], compiles
//! to canonical unencrypted VM bytecode with peephole folding and loop-backedge
//! detection, and packages the result in `ESTG` v1 binary framing with an O(1)
//! `source_byte_len` + `source_sha256` header for `cachedDataRejected` checks.

use std::path::PathBuf;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BinaryExpression, BinaryOperator, BlockStatement, ConditionalExpression, Expression,
    ForStatement, IfStatement, LogicalExpression, LogicalOperator, Statement, UnaryExpression,
    UnaryOperator, VariableDeclarationKind, WhileStatement,
};
use oxc_ast_visit::{walk, Visit};
use oxc_diagnostics::Severity;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::edit::{Edit, EditSet};
use crate::error::{Error, Result};
use crate::realm::{prelower_for_realm, RealmLowerOptions};
use crate::tsx::{transform_tsx, TsxOptions};
use crate::vm::opcodes::OP_NAMES;

/// 4-byte magic prefix for [`StompIrModule::to_binary`].
pub const IR_MAGIC: [u8; 4] = *b"ESTG";

/// Current binary IR schema version.
pub const IR_VERSION: u32 = 1;

/// Flag bit indicating canonical VM bytecode is present in `program`.
pub const IR_FLAG_HAS_BYTECODE: u32 = 1 << 0;

/// Flag bit indicating the source was compiled as an ES module.
pub const IR_FLAG_IS_MODULE: u32 = 1 << 1;

/// Flag bit indicating the extended 56-byte O(1) validation header is present
/// (`source_byte_len` at bytes 16..24 and raw 32-byte `source_sha256` at bytes 24..56).
pub const IR_FLAG_HAS_AOT_HEADER: u32 = 1 << 2;

/// Extended `ESTG` v1 header size in bytes (16-byte base + 8-byte len + 32-byte sha256).
pub const IR_AOT_HEADER_LEN: usize = 56;

/// Counters recorded by the AOT optimization passes during [`compile_to_ir`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AotStats {
    /// Number of constant expressions folded at AOT time (numeric, string, boolean).
    pub folded_constants: usize,
    /// Number of algebraic simplifications applied.
    pub algebraic_simplifications: usize,
    /// Number of unreachable branches and dead statements eliminated.
    pub eliminated_dead_branches: usize,
    /// Number of bytecode peephole rewrites applied before serialization.
    pub peephole_rewrites: usize,
}

/// Loop hint emitted into `ESTG` v1 metadata for Tier 2 JIT prioritization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotLoopHint {
    /// Index of the owning function in `program.functions` (`0` for AST-only fallback).
    pub function_index: usize,
    /// Bytecode PC (or source byte offset for AST fallback) of the loop header.
    pub header_pc: usize,
    /// Bytecode PC (or source end offset for AST fallback) of the loop backedge.
    pub backedge_pc: usize,
    /// Nesting depth of the loop (`1` = outermost, `2` = nested, etc.).
    pub loop_depth: u32,
    /// Hint source (`"bytecode_backedge"` or `"ast_loop"`).
    pub kind: String,
}

/// Canonical unencrypted IR module emitted by [`compile_to_ir`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StompIrModule {
    /// IR schema version (currently `1`).
    pub version: u32,
    /// Lowercase hex SHA-256 of the raw input JavaScript source.
    pub sha256: String,
    /// Explicit alias of `sha256` for `Script({ cachedData })` validation.
    pub source_sha256: String,
    /// Byte length of the raw input JavaScript source for O(1) rejection checks.
    pub source_byte_len: u64,
    /// True when compiled as an ES module.
    pub module: bool,
    /// Static ESM import specifiers (in source order).
    pub imports: Vec<String>,
    /// Exported binding names (in source order).
    pub exports: Vec<String>,
    /// Unresolved global identifiers referenced by the script/module.
    pub free_globals: Vec<String>,
    /// AOT optimization pass counters.
    pub aot_stats: AotStats,
    /// Loop header / backedge hints for Tier 2 JIT tier-up.
    pub hot_loop_hints: Vec<HotLoopHint>,
    /// Fixed canonical opcode table (`opcodes[i]` corresponds to opcode byte `i`).
    pub opcodes: Vec<String>,
    /// Canonical unencrypted VM program JSON (when the chunk fits the VM subset),
    /// or `None` when the host should execute `lowered_code`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<Value>,
    /// AOT-optimized, pre-lowered JavaScript (always present).
    pub lowered_code: String,
}

impl StompIrModule {
    /// Serialize into the deterministic `ESTG` v1 binary framing:
    /// - bytes `0..4`: `b"ESTG"` magic
    /// - bytes `4..8`: `IR_VERSION` (`u32` little-endian)
    /// - bytes `8..12`: flags (`u32` little-endian, includes [`IR_FLAG_HAS_AOT_HEADER`])
    /// - bytes `12..16`: payload length (`u32` little-endian)
    /// - bytes `16..24`: `source_byte_len` (`u64` little-endian)
    /// - bytes `24..56`: raw 32-byte `source_sha256` digest
    /// - bytes `56..`: UTF-8 canonical JSON payload
    pub fn to_binary(&self) -> Result<Vec<u8>> {
        let payload = serde_json::to_vec(self).map_err(|e| Error::Config {
            path: PathBuf::from("<ir>"),
            message: format!("could not serialize IR module: {e}"),
        })?;
        let len = u32::try_from(payload.len()).map_err(|_| Error::Config {
            path: PathBuf::from("<ir>"),
            message: "IR payload exceeds 4 GiB".to_string(),
        })?;
        let mut flags = IR_FLAG_HAS_AOT_HEADER;
        if self.program.is_some() {
            flags |= IR_FLAG_HAS_BYTECODE;
        }
        if self.module {
            flags |= IR_FLAG_IS_MODULE;
        }
        let sha_raw = hex_to_32_bytes(&self.source_sha256);
        let mut out = Vec::with_capacity(IR_AOT_HEADER_LEN + payload.len());
        out.extend_from_slice(&IR_MAGIC);
        out.extend_from_slice(&IR_VERSION.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&self.source_byte_len.to_le_bytes());
        out.extend_from_slice(&sha_raw);
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// O(1) `cachedData` validation without parsing the JSON payload.
    ///
    /// Checks `ESTG` magic, version, `source_byte_len`, and the raw 32-byte
    /// `source_sha256` in the 56-byte binary header. Returns `false` whenever
    /// Stomp should set `cachedDataRejected = true`.
    pub fn validate_cached_data(bytes: &[u8], source: &str) -> bool {
        if bytes.len() < IR_AOT_HEADER_LEN || bytes[0..4] != IR_MAGIC {
            return false;
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != IR_VERSION {
            return false;
        }
        let flags = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        if (flags & IR_FLAG_HAS_AOT_HEADER) == 0 {
            return false;
        }
        let payload_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if bytes.len() != IR_AOT_HEADER_LEN + payload_len {
            return false;
        }
        let expected_len = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        if expected_len != source.len() as u64 {
            return false;
        }
        let digest = Sha256::digest(source.as_bytes());
        bytes[24..56] == digest[..]
    }

    /// Parse a [`StompIrModule`] from `ESTG` v1 binary bytes (supports both the
    /// 56-byte AOT header and the legacy 16-byte header).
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
        let flags = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let payload_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let header_len = if (flags & IR_FLAG_HAS_AOT_HEADER) != 0 {
            IR_AOT_HEADER_LEN
        } else {
            16
        };
        if bytes.len() != header_len + payload_len {
            return Err(Error::Config {
                path: PathBuf::from("<ir>"),
                message: format!(
                    "ESTG IR payload length mismatch: header={payload_len}, actual={}",
                    bytes.len().saturating_sub(header_len)
                ),
            });
        }
        serde_json::from_slice(&bytes[header_len..]).map_err(|e| Error::Config {
            path: PathBuf::from("<ir>"),
            message: format!("could not decode ESTG IR payload: {e}"),
        })
    }
}

/// Compile TypeScript / JSX / TSX / React 18/19 source into an AOT-optimized
/// `ESTG` v1 [`StompIrModule`], preserving `source_sha256` and `source_byte_len`
/// from the raw TSX input so [`StompIrModule::validate_cached_data`] works in O(1).
pub fn compile_tsx_to_ir(source: &str, tsx_opts: &TsxOptions) -> Result<StompIrModule> {
    let source_sha256 = sha256_hex(source.as_bytes());
    let source_byte_len = source.len() as u64;
    let js = transform_tsx(source, tsx_opts)?.code;
    let mut ir = compile_to_ir(&js, true)?;
    ir.sha256 = source_sha256.clone();
    ir.source_sha256 = source_sha256;
    ir.source_byte_len = source_byte_len;
    Ok(ir)
}

/// Compile `source` through AOT AST optimization, realm pre-lowering, canonical
/// VM bytecode compilation, and peephole bytecode folding into a [`StompIrModule`].
pub fn compile_to_ir(source: &str, module: bool) -> Result<StompIrModule> {
    let source_sha256 = sha256_hex(source.as_bytes());
    let source_byte_len = source.len() as u64;

    // 1. Run AOT AST optimization fixpoint (constant folding, algebraic
    // simplification, dead-code & unreachable-branch elimination).
    let (aot_source, mut aot_stats) = aot_optimize_ast(source, module)?;

    // 2. Lower ESM imports/exports and free globals on the optimized AST.
    let lowered = prelower_for_realm(
        &aot_source,
        &RealmLowerOptions {
            module,
            ..RealmLowerOptions::default()
        },
    )?;

    // 3. Compile canonical unencrypted VM bytecode + peephole pass + backedge loop hints.
    let (program, peephole_rewrites, bc_loops) =
        crate::vm::compile_canonical_optimized(&lowered.code, false);
    aot_stats.peephole_rewrites = peephole_rewrites;

    let hot_loop_hints = if !bc_loops.is_empty() {
        bc_loops
            .into_iter()
            .map(|h| HotLoopHint {
                function_index: h.function_index,
                header_pc: h.header_pc,
                backedge_pc: h.backedge_pc,
                loop_depth: h.loop_depth,
                kind: "bytecode_backedge".to_string(),
            })
            .collect()
    } else {
        collect_ast_loop_hints(&lowered.code, false)
    };

    Ok(StompIrModule {
        version: IR_VERSION,
        sha256: source_sha256.clone(),
        source_sha256,
        source_byte_len,
        module,
        imports: lowered.imports,
        exports: lowered.exports,
        free_globals: lowered.free_globals,
        aot_stats,
        hot_loop_hints,
        opcodes: OP_NAMES.iter().map(|s| (*s).to_string()).collect(),
        program,
        lowered_code: lowered.code,
    })
}

/// Run up to 4 rounds of semantics-preserving AOT AST optimizations until
/// reaching a fixpoint.
fn aot_optimize_ast(source: &str, module: bool) -> Result<(String, AotStats)> {
    let mut current = source.to_string();
    let mut stats = AotStats::default();
    let source_type = if module {
        SourceType::mjs()
    } else {
        SourceType::cjs()
    };

    for _round in 0..4 {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &current, source_type).parse();
        if let Some(err) = parsed
            .diagnostics
            .iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(Error::Parse {
                path: PathBuf::from("<ir>"),
                message: err.to_string(),
            });
        }

        let mut collector = AotCollector {
            source: &current,
            edits: EditSet::new(),
            claimed: Vec::new(),
            stats: AotStats::default(),
        };
        collector.visit_program(&parsed.program);

        if collector.edits.is_empty() {
            break;
        }
        stats.folded_constants += collector.stats.folded_constants;
        stats.algebraic_simplifications += collector.stats.algebraic_simplifications;
        stats.eliminated_dead_branches += collector.stats.eliminated_dead_branches;
        current = collector.edits.apply(&current)?;
    }

    Ok((current, stats))
}

#[derive(Debug, Clone, PartialEq)]
enum ConstVal {
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Undef,
}

impl ConstVal {
    fn truthy(&self) -> bool {
        match self {
            ConstVal::Num(n) => *n != 0.0 && !n.is_nan(),
            ConstVal::Str(s) => !s.is_empty(),
            ConstVal::Bool(b) => *b,
            ConstVal::Null | ConstVal::Undef => false,
        }
    }

    fn to_js_literal(&self) -> Option<String> {
        match self {
            ConstVal::Num(n) => {
                if !n.is_finite() {
                    return None;
                }
                if *n == 0.0 {
                    return Some(if n.is_sign_negative() {
                        "(-0)".to_string()
                    } else {
                        "0".to_string()
                    });
                }
                let s = if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    format!("{}", *n as i64)
                } else {
                    format!("{n}")
                };
                if *n < 0.0 {
                    Some(format!("({s})"))
                } else {
                    Some(s)
                }
            }
            ConstVal::Str(s) => serde_json::to_string(s).ok(),
            ConstVal::Bool(b) => Some(if *b { "true" } else { "false" }.to_string()),
            ConstVal::Null => Some("null".to_string()),
            ConstVal::Undef => Some("(void 0)".to_string()),
        }
    }
}

fn eval_const_expr(expr: &Expression<'_>) -> Option<ConstVal> {
    match expr {
        Expression::ParenthesizedExpression(p) => eval_const_expr(&p.expression),
        Expression::NumericLiteral(n) => Some(ConstVal::Num(n.value)),
        Expression::StringLiteral(s) => Some(ConstVal::Str(s.value.as_str()?.to_string())),
        Expression::BooleanLiteral(b) => Some(ConstVal::Bool(b.value)),
        Expression::NullLiteral(_) => Some(ConstVal::Null),
        Expression::UnaryExpression(u) => eval_unary_const(u),
        Expression::BinaryExpression(b) => eval_binary_const(b),
        Expression::LogicalExpression(l) => eval_logical_const(l),
        _ => None,
    }
}

fn eval_unary_const(u: &UnaryExpression<'_>) -> Option<ConstVal> {
    let v = eval_const_expr(&u.argument)?;
    match u.operator {
        UnaryOperator::LogicalNot => Some(ConstVal::Bool(!v.truthy())),
        UnaryOperator::UnaryNegation => match v {
            ConstVal::Num(n) => Some(ConstVal::Num(-n)),
            ConstVal::Bool(b) => Some(ConstVal::Num(if b { -1.0 } else { -0.0 })),
            _ => None,
        },
        UnaryOperator::UnaryPlus => match v {
            ConstVal::Num(n) => Some(ConstVal::Num(n)),
            ConstVal::Bool(b) => Some(ConstVal::Num(if b { 1.0 } else { 0.0 })),
            _ => None,
        },
        UnaryOperator::BitwiseNot => match v {
            ConstVal::Num(n) if n.is_finite() => Some(ConstVal::Num((!(n as i32)) as f64)),
            _ => None,
        },
        UnaryOperator::Void => Some(ConstVal::Undef),
        _ => None,
    }
}

fn eval_binary_const(b: &BinaryExpression<'_>) -> Option<ConstVal> {
    let l = eval_const_expr(&b.left)?;
    let r = eval_const_expr(&b.right)?;
    match (l, r) {
        (ConstVal::Num(a), ConstVal::Num(c)) => match b.operator {
            BinaryOperator::Addition => Some(ConstVal::Num(a + c)),
            BinaryOperator::Subtraction => Some(ConstVal::Num(a - c)),
            BinaryOperator::Multiplication => Some(ConstVal::Num(a * c)),
            BinaryOperator::Division if c != 0.0 => Some(ConstVal::Num(a / c)),
            BinaryOperator::Remainder if c != 0.0 => Some(ConstVal::Num(a % c)),
            BinaryOperator::Exponential => Some(ConstVal::Num(a.powf(c))),
            BinaryOperator::BitwiseOR => Some(ConstVal::Num(((a as i32) | (c as i32)) as f64)),
            BinaryOperator::BitwiseAnd => Some(ConstVal::Num(((a as i32) & (c as i32)) as f64)),
            BinaryOperator::BitwiseXOR => Some(ConstVal::Num(((a as i32) ^ (c as i32)) as f64)),
            BinaryOperator::ShiftLeft => Some(ConstVal::Num(
                ((a as i32).wrapping_shl((c as u32) & 0x1f)) as f64,
            )),
            BinaryOperator::ShiftRight => Some(ConstVal::Num(
                ((a as i32).wrapping_shr((c as u32) & 0x1f)) as f64,
            )),
            BinaryOperator::ShiftRightZeroFill => Some(ConstVal::Num(
                ((a as u32).wrapping_shr((c as u32) & 0x1f)) as f64,
            )),
            BinaryOperator::LessThan => Some(ConstVal::Bool(a < c)),
            BinaryOperator::LessEqualThan => Some(ConstVal::Bool(a <= c)),
            BinaryOperator::GreaterThan => Some(ConstVal::Bool(a > c)),
            BinaryOperator::GreaterEqualThan => Some(ConstVal::Bool(a >= c)),
            BinaryOperator::StrictEquality | BinaryOperator::Equality => {
                Some(ConstVal::Bool(a == c))
            }
            BinaryOperator::StrictInequality | BinaryOperator::Inequality => {
                Some(ConstVal::Bool(a != c))
            }
            _ => None,
        },
        (ConstVal::Str(a), ConstVal::Str(c)) => match b.operator {
            BinaryOperator::Addition => Some(ConstVal::Str(format!("{a}{c}"))),
            BinaryOperator::StrictEquality | BinaryOperator::Equality => {
                Some(ConstVal::Bool(a == c))
            }
            BinaryOperator::StrictInequality | BinaryOperator::Inequality => {
                Some(ConstVal::Bool(a != c))
            }
            _ => None,
        },
        (ConstVal::Bool(a), ConstVal::Bool(c)) => match b.operator {
            BinaryOperator::StrictEquality | BinaryOperator::Equality => {
                Some(ConstVal::Bool(a == c))
            }
            BinaryOperator::StrictInequality | BinaryOperator::Inequality => {
                Some(ConstVal::Bool(a != c))
            }
            _ => None,
        },
        _ => None,
    }
}

fn eval_logical_const(l: &LogicalExpression<'_>) -> Option<ConstVal> {
    let left = eval_const_expr(&l.left)?;
    match l.operator {
        LogicalOperator::And => {
            if left.truthy() {
                eval_const_expr(&l.right)
            } else {
                Some(left)
            }
        }
        LogicalOperator::Or => {
            if left.truthy() {
                Some(left)
            } else {
                eval_const_expr(&l.right)
            }
        }
        LogicalOperator::Coalesce => match left {
            ConstVal::Null | ConstVal::Undef => eval_const_expr(&l.right),
            other => Some(other),
        },
    }
}

fn is_pure_numeric_expr(expr: &Expression<'_>) -> bool {
    match expr {
        Expression::ParenthesizedExpression(p) => is_pure_numeric_expr(&p.expression),
        Expression::NumericLiteral(_) => true,
        Expression::BinaryExpression(b) => matches!(
            b.operator,
            BinaryOperator::Subtraction
                | BinaryOperator::Multiplication
                | BinaryOperator::Division
                | BinaryOperator::Remainder
                | BinaryOperator::BitwiseOR
                | BinaryOperator::BitwiseAnd
                | BinaryOperator::BitwiseXOR
                | BinaryOperator::ShiftLeft
                | BinaryOperator::ShiftRight
                | BinaryOperator::ShiftRightZeroFill
        ),
        _ => false,
    }
}

fn is_boolean_expr(expr: &Expression<'_>) -> bool {
    match expr {
        Expression::ParenthesizedExpression(p) => is_boolean_expr(&p.expression),
        Expression::BooleanLiteral(_) => true,
        Expression::UnaryExpression(u) => u.operator == UnaryOperator::LogicalNot,
        Expression::BinaryExpression(b) => matches!(
            b.operator,
            BinaryOperator::Equality
                | BinaryOperator::Inequality
                | BinaryOperator::StrictEquality
                | BinaryOperator::StrictInequality
                | BinaryOperator::LessThan
                | BinaryOperator::LessEqualThan
                | BinaryOperator::GreaterThan
                | BinaryOperator::GreaterEqualThan
                | BinaryOperator::In
                | BinaryOperator::Instanceof
        ),
        _ => false,
    }
}

fn is_terminator(stmt: &Statement<'_>) -> bool {
    matches!(
        stmt,
        Statement::ReturnStatement(_)
            | Statement::ThrowStatement(_)
            | Statement::BreakStatement(_)
            | Statement::ContinueStatement(_)
    )
}

fn is_hoisted_declaration(stmt: &Statement<'_>) -> bool {
    match stmt {
        Statement::FunctionDeclaration(_) => true,
        Statement::VariableDeclaration(v) => v.kind == VariableDeclarationKind::Var,
        _ => false,
    }
}

struct AotCollector<'s> {
    source: &'s str,
    edits: EditSet,
    claimed: Vec<(usize, usize)>,
    stats: AotStats,
}

impl<'s> AotCollector<'s> {
    fn try_claim(&mut self, start: usize, end: usize) -> bool {
        if self.claimed.iter().any(|&(s, e)| start < e && end > s) {
            return false;
        }
        self.claimed.push((start, end));
        true
    }

    fn slice(&self, start: u32, end: u32) -> &'s str {
        &self.source[start as usize..end as usize]
    }

    fn eliminate_dead_after_terminator(&mut self, stmts: &[Statement<'_>]) {
        let mut terminated = false;
        for stmt in stmts {
            if terminated {
                if is_hoisted_declaration(stmt) {
                    continue;
                }
                let span = stmt.span();
                if self.try_claim(span.start as usize, span.end as usize) {
                    self.edits
                        .push(Edit::replace(span.start as usize, span.end as usize, ""));
                    self.stats.eliminated_dead_branches += 1;
                }
            } else if is_terminator(stmt) {
                terminated = true;
            }
        }
    }
}

impl<'a> Visit<'a> for AotCollector<'_> {
    fn visit_function_body(&mut self, body: &oxc_ast::ast::FunctionBody<'a>) {
        self.eliminate_dead_after_terminator(&body.statements);
        walk::walk_function_body(self, body);
    }

    fn visit_block_statement(&mut self, block: &BlockStatement<'a>) {
        self.eliminate_dead_after_terminator(&block.body);
        walk::walk_block_statement(self, block);
    }

    fn visit_if_statement(&mut self, stmt: &IfStatement<'a>) {
        if let Some(cond) = eval_const_expr(&stmt.test) {
            let span = stmt.span;
            if self.try_claim(span.start as usize, span.end as usize) {
                let replacement = if cond.truthy() {
                    let s = stmt.consequent.span();
                    self.slice(s.start, s.end).to_string()
                } else if let Some(alt) = &stmt.alternate {
                    let s = alt.span();
                    self.slice(s.start, s.end).to_string()
                } else {
                    // Use an empty statement `;` rather than `""` so braceless
                    // parent statements like `if (a) if (false) x();` stay valid JS.
                    ";".to_string()
                };
                self.edits.push(Edit::replace(
                    span.start as usize,
                    span.end as usize,
                    replacement,
                ));
                self.stats.eliminated_dead_branches += 1;
                return;
            }
        }
        walk::walk_if_statement(self, stmt);
    }

    fn visit_while_statement(&mut self, stmt: &WhileStatement<'a>) {
        if let Some(cond) = eval_const_expr(&stmt.test) {
            if !cond.truthy() {
                let span = stmt.span;
                if self.try_claim(span.start as usize, span.end as usize) {
                    self.edits
                        .push(Edit::replace(span.start as usize, span.end as usize, ";"));
                    self.stats.eliminated_dead_branches += 1;
                    return;
                }
            }
        }
        walk::walk_while_statement(self, stmt);
    }

    fn visit_for_statement(&mut self, stmt: &ForStatement<'a>) {
        if let Some(test) = &stmt.test {
            if let Some(cond) = eval_const_expr(test) {
                if !cond.truthy() {
                    let span = stmt.span;
                    if self.try_claim(span.start as usize, span.end as usize) {
                        let replacement = if let Some(init) = &stmt.init {
                            let s = init.span();
                            format!("{};", self.slice(s.start, s.end))
                        } else {
                            ";".to_string()
                        };
                        self.edits.push(Edit::replace(
                            span.start as usize,
                            span.end as usize,
                            replacement,
                        ));
                        self.stats.eliminated_dead_branches += 1;
                        return;
                    }
                }
            }
        }
        walk::walk_for_statement(self, stmt);
    }

    fn visit_conditional_expression(&mut self, expr: &ConditionalExpression<'a>) {
        if let Some(cond) = eval_const_expr(&expr.test) {
            let span = expr.span;
            if self.try_claim(span.start as usize, span.end as usize) {
                let branch = if cond.truthy() {
                    expr.consequent.span()
                } else {
                    expr.alternate.span()
                };
                self.edits.push(Edit::replace(
                    span.start as usize,
                    span.end as usize,
                    format!("({})", self.slice(branch.start, branch.end)),
                ));
                self.stats.eliminated_dead_branches += 1;
                return;
            }
        }
        walk::walk_conditional_expression(self, expr);
    }

    fn visit_logical_expression(&mut self, expr: &LogicalExpression<'a>) {
        if let Some(val) = eval_logical_const(expr) {
            if let Some(lit) = val.to_js_literal() {
                let span = expr.span;
                if self.try_claim(span.start as usize, span.end as usize) {
                    self.edits
                        .push(Edit::replace(span.start as usize, span.end as usize, lit));
                    self.stats.folded_constants += 1;
                    return;
                }
            }
        }
        if let Some(left) = eval_const_expr(&expr.left) {
            let span = expr.span;
            let simplified = match expr.operator {
                LogicalOperator::And => {
                    if left.truthy() {
                        let r = expr.right.span();
                        Some(format!("({})", self.slice(r.start, r.end)))
                    } else {
                        left.to_js_literal()
                    }
                }
                LogicalOperator::Or => {
                    if left.truthy() {
                        left.to_js_literal()
                    } else {
                        let r = expr.right.span();
                        Some(format!("({})", self.slice(r.start, r.end)))
                    }
                }
                LogicalOperator::Coalesce => match left {
                    ConstVal::Null | ConstVal::Undef => {
                        let r = expr.right.span();
                        Some(format!("({})", self.slice(r.start, r.end)))
                    }
                    other => other.to_js_literal(),
                },
            };
            if let Some(rep) = simplified {
                if self.try_claim(span.start as usize, span.end as usize) {
                    self.edits
                        .push(Edit::replace(span.start as usize, span.end as usize, rep));
                    self.stats.algebraic_simplifications += 1;
                    return;
                }
            }
        }
        walk::walk_logical_expression(self, expr);
    }

    fn visit_parenthesized_expression(&mut self, expr: &oxc_ast::ast::ParenthesizedExpression<'a>) {
        if let Some(val) = eval_const_expr(&expr.expression) {
            // Only fold parenthesized compound expressions (e.g. `(10 + 20)` -> `30`),
            // not bare literals wrapped for precedence like `(-1)`.
            if !matches!(
                expr.expression,
                Expression::NumericLiteral(_)
                    | Expression::StringLiteral(_)
                    | Expression::BooleanLiteral(_)
                    | Expression::NullLiteral(_)
                    | Expression::UnaryExpression(_)
            ) {
                if let Some(lit) = val.to_js_literal() {
                    let span = expr.span;
                    if self.try_claim(span.start as usize, span.end as usize) {
                        self.edits
                            .push(Edit::replace(span.start as usize, span.end as usize, lit));
                        self.stats.folded_constants += 1;
                        return;
                    }
                }
            }
        }
        walk::walk_parenthesized_expression(self, expr);
    }

    fn visit_binary_expression(&mut self, expr: &BinaryExpression<'a>) {
        if let Some(val) = eval_binary_const(expr) {
            if let Some(lit) = val.to_js_literal() {
                let span = expr.span;
                if self.try_claim(span.start as usize, span.end as usize) {
                    self.edits
                        .push(Edit::replace(span.start as usize, span.end as usize, lit));
                    self.stats.folded_constants += 1;
                    return;
                }
            }
        }
        // Sound algebraic simplifications on numeric expressions:
        // `(a * b) - 0` -> `(a * b)`, `(a + b) * 1` when numeric -> `(a + b)`, `(x | 0) | 0` -> `(x | 0)`.
        let span = expr.span;
        let simplified = match (expr.operator, eval_const_expr(&expr.right)) {
            (BinaryOperator::Subtraction, Some(ConstVal::Num(n)))
                if n == 0.0 && is_pure_numeric_expr(&expr.left) =>
            {
                let l = expr.left.span();
                Some(format!("({})", self.slice(l.start, l.end)))
            }
            (BinaryOperator::Multiplication | BinaryOperator::Division, Some(ConstVal::Num(n)))
                if n == 1.0 && is_pure_numeric_expr(&expr.left) =>
            {
                let l = expr.left.span();
                Some(format!("({})", self.slice(l.start, l.end)))
            }
            (BinaryOperator::BitwiseOR, Some(ConstVal::Num(0.0))) => {
                if let Expression::BinaryExpression(inner) = &expr.left {
                    if inner.operator == BinaryOperator::BitwiseOR
                        && eval_const_expr(&inner.right) == Some(ConstVal::Num(0.0))
                    {
                        let l = expr.left.span();
                        Some(format!("({})", self.slice(l.start, l.end)))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(rep) = simplified {
            if self.try_claim(span.start as usize, span.end as usize) {
                self.edits
                    .push(Edit::replace(span.start as usize, span.end as usize, rep));
                self.stats.algebraic_simplifications += 1;
                return;
            }
        }
        walk::walk_binary_expression(self, expr);
    }

    fn visit_unary_expression(&mut self, expr: &UnaryExpression<'a>) {
        // Skip bare negative numeric literals like `-5` to avoid churn.
        if !(expr.operator == UnaryOperator::UnaryNegation
            && matches!(expr.argument, Expression::NumericLiteral(_)))
        {
            if let Some(val) = eval_unary_const(expr) {
                if let Some(lit) = val.to_js_literal() {
                    let span = expr.span;
                    if self.try_claim(span.start as usize, span.end as usize) {
                        self.edits
                            .push(Edit::replace(span.start as usize, span.end as usize, lit));
                        self.stats.folded_constants += 1;
                        return;
                    }
                }
            }
        }
        // `!!boolExpr` -> `(boolExpr)` when inner expression is already boolean.
        if expr.operator == UnaryOperator::LogicalNot {
            if let Expression::UnaryExpression(inner) = &expr.argument {
                if inner.operator == UnaryOperator::LogicalNot && is_boolean_expr(&inner.argument) {
                    let span = expr.span;
                    if self.try_claim(span.start as usize, span.end as usize) {
                        let s = inner.argument.span();
                        self.edits.push(Edit::replace(
                            span.start as usize,
                            span.end as usize,
                            format!("({})", self.slice(s.start, s.end)),
                        ));
                        self.stats.algebraic_simplifications += 1;
                        return;
                    }
                }
            }
        }
        walk::walk_unary_expression(self, expr);
    }
}

/// Fallback AST loop scanner used when a chunk falls back to `lowered_code`.
fn collect_ast_loop_hints(source: &str, module: bool) -> Vec<HotLoopHint> {
    let allocator = Allocator::default();
    let st = if module {
        SourceType::mjs()
    } else {
        SourceType::cjs()
    };
    let parsed = Parser::new(&allocator, source, st).parse();
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return Vec::new();
    }

    struct LoopScanner {
        depth: u32,
        hints: Vec<HotLoopHint>,
    }

    impl<'a> Visit<'a> for LoopScanner {
        fn visit_for_statement(&mut self, stmt: &ForStatement<'a>) {
            self.depth += 1;
            self.hints.push(HotLoopHint {
                function_index: 0,
                header_pc: stmt.span.start as usize,
                backedge_pc: stmt.span.end as usize,
                loop_depth: self.depth,
                kind: "ast_loop".to_string(),
            });
            walk::walk_for_statement(self, stmt);
            self.depth -= 1;
        }
        fn visit_while_statement(&mut self, stmt: &WhileStatement<'a>) {
            self.depth += 1;
            self.hints.push(HotLoopHint {
                function_index: 0,
                header_pc: stmt.span.start as usize,
                backedge_pc: stmt.span.end as usize,
                loop_depth: self.depth,
                kind: "ast_loop".to_string(),
            });
            walk::walk_while_statement(self, stmt);
            self.depth -= 1;
        }
        fn visit_do_while_statement(&mut self, stmt: &oxc_ast::ast::DoWhileStatement<'a>) {
            self.depth += 1;
            self.hints.push(HotLoopHint {
                function_index: 0,
                header_pc: stmt.span.start as usize,
                backedge_pc: stmt.span.end as usize,
                loop_depth: self.depth,
                kind: "ast_loop".to_string(),
            });
            walk::walk_do_while_statement(self, stmt);
            self.depth -= 1;
        }
    }

    let mut scanner = LoopScanner {
        depth: 0,
        hints: Vec::new(),
    };
    scanner.visit_program(&parsed.program);
    scanner.hints
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_to_32_bytes(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        if i * 2 + 1 < bytes.len() {
            if let Ok(s) = std::str::from_utf8(&bytes[i * 2..i * 2 + 2]) {
                if let Ok(v) = u8::from_str_radix(s, 16) {
                    out[i] = v;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aot_folds_constants_eliminates_dead_branches_and_extracts_loop_hints() {
        let src = r#"
function bench(n) {
    const k = (2 + 3) * 4;
    const tag = "stomp" + "_" + "jit";
    let sum = 0;
    if (false) {
        return -999;
    }
    if (true && (n > 0)) {
        for (let i = 0; i < n; i++) {
            sum += k;
        }
    }
    return sum + tag.length;
    const unreachable = 42;
}
bench(100);
"#;
        let ir = compile_to_ir(src, false).unwrap();
        assert_eq!(ir.version, IR_VERSION);
        assert_eq!(ir.source_byte_len, src.len() as u64);
        assert_eq!(ir.source_sha256, ir.sha256);
        assert!(ir.aot_stats.folded_constants >= 2);
        assert!(ir.aot_stats.algebraic_simplifications >= 1);
        assert!(ir.aot_stats.eliminated_dead_branches >= 2);
        assert!(ir.lowered_code.contains("const k = 20;"));
        assert!(ir.lowered_code.contains("\"stomp_jit\""));
        assert!(!ir.lowered_code.contains("-999"));
        assert!(!ir.lowered_code.contains("unreachable"));
        assert!(ir.program.is_some());
        assert!(
            !ir.hot_loop_hints.is_empty(),
            "expected hot loop hints for for-loop"
        );
        assert_eq!(ir.hot_loop_hints[0].kind, "bytecode_backedge");
        assert_eq!(ir.hot_loop_hints[0].loop_depth, 1);

        let bin = ir.to_binary().unwrap();
        assert_eq!(&bin[0..4], b"ESTG");
        assert!(StompIrModule::validate_cached_data(&bin, src));
        assert!(!StompIrModule::validate_cached_data(&bin, "different code"));

        let decoded = StompIrModule::from_binary(&bin).unwrap();
        assert_eq!(decoded, ir);
    }

    #[test]
    fn peephole_folds_negated_branch_and_constant_pop() {
        let src = r#"
function check(a) {
    if (!a) {
        return 1;
    }
    42;
    return 0;
}
check(1);
"#;
        let ir = compile_to_ir(src, false).unwrap();
        assert!(ir.program.is_some());
        assert!(
            ir.aot_stats.peephole_rewrites >= 1,
            "expected peephole rewrite on `!a` branch or discarded constant, got {:?}",
            ir.aot_stats
        );
    }

    #[test]
    fn compiles_esm_module_with_imports_and_exports_to_ir() {
        let src = r#"import { x } from "./mod.js"; export const y = x + (10 + 20);"#;
        let ir = compile_to_ir(src, true).unwrap();
        assert!(ir.module);
        assert_eq!(ir.imports, vec!["./mod.js"]);
        assert_eq!(ir.exports, vec!["y"]);
        assert!(ir.lowered_code.contains("x + 30"));
        assert!(ir.aot_stats.folded_constants >= 1);
        let bin = ir.to_binary().unwrap();
        assert!(StompIrModule::validate_cached_data(&bin, src));
        let flags = u32::from_le_bytes(bin[8..12].try_into().unwrap());
        assert_ne!(flags & IR_FLAG_IS_MODULE, 0);
        assert_ne!(flags & IR_FLAG_HAS_AOT_HEADER, 0);
        let decoded = StompIrModule::from_binary(&bin).unwrap();
        assert_eq!(decoded.imports, ir.imports);
        assert_eq!(decoded.exports, ir.exports);
    }

    #[test]
    fn compiles_exotic_react_19_tsx_through_aot_to_estg_v1() {
        let tsx = r#"'use server';
import type { FC } from 'react';
import { Suspense, use, lazy } from 'react';
import { createPortal } from 'react-dom';
enum Kind { Primary = 'p', Ghost = 'g' }
const Remote = lazy(() => import('./Remote'));
export const Card = <T,>(props: { item: T; kind?: Kind }) => {
    const k = (2 + 2) * 5;
    const resolved = use(Promise.resolve(props.item));
    if (false) {
        return null;
    }
    return (
        <>
            <Suspense fallback={<div />}>
                <Remote<T> {...props} count={k} value={resolved} />
            </Suspense>
            <svg viewBox="0 0 16 16"><path d="M0 0h16v16H0z" /></svg>
            {createPortal(<span>{Kind.Primary}</span>, document.body)}
        </>
    );
};
"#;
        let ir = compile_tsx_to_ir(tsx, &TsxOptions::default()).unwrap();
        assert!(ir.module);
        assert_eq!(ir.exports, vec!["Card"]);
        assert!(ir.imports.contains(&"react/jsx-runtime".to_string()));
        assert!(ir.imports.contains(&"react".to_string()));
        assert!(ir.imports.contains(&"react-dom".to_string()));
        assert!(ir.aot_stats.folded_constants >= 1);
        assert!(ir.aot_stats.eliminated_dead_branches >= 1);
        assert!(ir.lowered_code.contains("const k = 20;"));
        let bin = ir.to_binary().unwrap();
        assert!(StompIrModule::validate_cached_data(&bin, tsx));
        let decoded = StompIrModule::from_binary(&bin).unwrap();
        assert_eq!(decoded.exports, vec!["Card"]);
    }

    #[test]
    fn braceless_dead_branches_remain_valid_js() {
        let src = "function f(a) { if (a) if (false) return 1; while (false) {} for (; false; ) {} return 2; }";
        let ir = compile_to_ir(src, false).unwrap();
        assert!(ir.aot_stats.eliminated_dead_branches >= 3);
        let alloc = Allocator::default();
        let reparsed = Parser::new(&alloc, &ir.lowered_code, SourceType::cjs()).parse();
        assert!(
            !reparsed
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error),
            "AOT output for braceless dead branches must reparse: {} ({:?})",
            ir.lowered_code,
            reparsed.diagnostics
        );
    }

    #[test]
    fn estg_v1_binary_fuzz_and_corruption_never_panics() {
        let src = "export const v = 1 + 2;";
        let ir = compile_to_ir(src, true).unwrap();
        let valid = ir.to_binary().unwrap();
        assert!(StompIrModule::validate_cached_data(&valid, src));

        // Truncated prefixes of every length up to header size.
        for len in 0..=IR_AOT_HEADER_LEN {
            let slice = &valid[..len.min(valid.len())];
            assert!(!StompIrModule::validate_cached_data(slice, src));
            assert!(StompIrModule::from_binary(slice).is_err());
        }

        // Bad magic, unsupported version, corrupt payload length, flipped SHA-256 bit.
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(!StompIrModule::validate_cached_data(&bad_magic, src));
        assert!(StompIrModule::from_binary(&bad_magic).is_err());

        let mut bad_ver = valid.clone();
        bad_ver[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(!StompIrModule::validate_cached_data(&bad_ver, src));
        assert!(StompIrModule::from_binary(&bad_ver).is_err());

        let mut bad_len = valid.clone();
        bad_len[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!StompIrModule::validate_cached_data(&bad_len, src));
        assert!(StompIrModule::from_binary(&bad_len).is_err());

        let mut bad_sha = valid.clone();
        bad_sha[30] ^= 0x01;
        assert!(!StompIrModule::validate_cached_data(&bad_sha, src));

        // Corrupt JSON body with valid header lengths fails cleanly without panic.
        let mut bad_json = valid.clone();
        if let Some(last) = bad_json.last_mut() {
            *last = 0xff;
        }
        assert!(StompIrModule::from_binary(&bad_json).is_err());
    }
}
