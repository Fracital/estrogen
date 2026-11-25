//! Error labels rebuilt from the bytecode, so most call sites ship none.
//!
//! A call or construct of a value that is not callable throws V8's TypeError,
//! which names the callee as V8's `CallPrinter` prints it ("a.b(...).c is not
//! a function", see [`super::call_site`]). The compiler renders that label for
//! every site, but most labels only spell what the bytecode already holds:
//! global names and property keys sit in the constant pool, `this` is an
//! opcode, and a nested call is the instruction that made the callee. The
//! runtime's `makeDeriver` (runtime.js) walks back from the failing
//! instruction over the code that pushed the callee and prints it again. This
//! module is the same walk, run at build time on every site: a site whose
//! derived label equals the compiler's ships no label at all, and any other
//! site keeps its label in the program's `L` table.
//!
//! Local bindings live in slots and have no names in the program. The walk
//! resolves a slot read to the binding it reads (the declaring function, the
//! block scope by its `ENTER_SCOPE` order, and the slot), and the program
//! ships a name only for the bindings derived labels print, in the `N`
//! string. A binding that a function declaration, or a function or class
//! stored straight into it, initializes takes that function's or class's name
//! when it matches, so it ships nothing either.
//!
//! The two walks must agree on every site: a site that ships no label is
//! labeled by the runtime's walk alone. Both read the stack effects from the
//! same `EFFECTS` string in runtime.js. The tests in
//! `vm_error_message_parity.rs` (the parity corpus, names dropped and kept)
//! and `vm_error_label_derivation.rs` (real bundles) load compiled programs
//! into the runtime and check the label it finds at every site against the
//! one the compiler rendered.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use super::layout::Layout;
use super::opcodes::{arity, OP_NAMES};
use super::program::FunctionDef;

/// What V8 prints for a construct that is part of a larger label.
const INTERMEDIATE: &str = "(intermediate value)";

/// A binding: the declaring function, its scope (0 for the function scope,
/// else the block's `ENTER_SCOPE` order from 1), and the slot.
pub(super) type Key = (usize, usize, usize);

/// One piece of a derived label: literal text, or the name of a binding.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Part {
    Text(String),
    Name(Key),
}

/// Why a walk found no label. `Certain` means the runtime's walk ends the same
/// way; `Unsure` means it may print something this side cannot follow, so the
/// site must not leave the label to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Miss {
    Certain,
    Unsure,
}

type Walk<T> = Result<T, Miss>;

/// The `EFFECTS` string of runtime.js: one letter per opcode in `OP_NAMES`
/// order. A letter `a + pops * 3 + pushes` is a fixed effect, `p` pops the
/// operand plus one (CALL, NEW), `q` the operand plus two (CALL_METHOD), `r`
/// the key count of an OBJ_LITERAL; any other character, or an opcode past
/// the end, stops the walk.
fn effects() -> &'static [u8] {
    static EFFECTS: OnceLock<&'static [u8]> = OnceLock::new();
    EFFECTS.get_or_init(|| {
        let runtime = include_str!("runtime.js");
        let start = runtime
            .find("const EFFECTS =")
            .expect("runtime.js defines EFFECTS");
        let rest = &runtime[start..];
        let open = rest.find('\'').expect("EFFECTS is a quoted string") + 1;
        let close = rest[open..].find('\'').expect("EFFECTS ends") + open;
        &rest.as_bytes()[open..close]
    })
}

/// A constant as the runtime's walk sees it after `decodeConst`.
enum Const<'a> {
    Str(&'a str),
    Num(f64),
    /// A UTF-16 string: a string at run time, which this side does not print.
    Unsure,
    Other,
}

fn constant(value: Option<&Value>) -> Const<'_> {
    match value {
        Some(Value::String(s)) => Const::Str(s),
        Some(Value::Number(n)) => n.as_f64().map_or(Const::Other, Const::Num),
        Some(Value::Object(o)) => match (o.get("$").and_then(Value::as_str), o.get("v")) {
            (Some("n"), Some(Value::String(v))) => match v.as_str() {
                "NaN" => Const::Num(f64::NAN),
                "Inf" => Const::Num(f64::INFINITY),
                "-Inf" => Const::Num(f64::NEG_INFINITY),
                "-0" => Const::Num(-0.0),
                _ => Const::Other,
            },
            (Some("utf16"), _) => Const::Unsure,
            _ => Const::Other,
        },
        _ => Const::Other,
    }
}

/// One function's instructions with the static scope of each.
struct Code {
    ops: Vec<&'static str>,
    effect: Vec<u8>,
    args: Vec<i64>,
    pcs: Vec<usize>,
    at: HashMap<usize, usize>,
    /// The innermost open scope at each instruction.
    scope: Vec<usize>,
    /// Each scope's enclosing scope; the function scope 0 is its own.
    up: Vec<usize>,
    /// Each forward jump: its instruction and target offset.
    forward: Vec<(usize, usize)>,
}

/// The static scope walk: ENTER_SCOPE opens a scope and EXIT_SCOPE closes the
/// innermost. A forward jump records the scope it leaves for its target, and
/// an instruction after an unconditional transfer takes the scope recorded
/// for it, since a `break` exits scopes on a path the code after it does not
/// run.
fn analyze(code: &[i64], by_byte: &[(&'static str, usize, u8); 256]) -> Code {
    let mut c = Code {
        ops: Vec::new(),
        effect: Vec::new(),
        args: Vec::new(),
        pcs: Vec::new(),
        at: HashMap::new(),
        scope: Vec::new(),
        up: vec![0],
        forward: Vec::new(),
    };
    let mut known: HashMap<usize, usize> = HashMap::new();
    let (mut cur, mut dead) = (0usize, false);
    let mut p = 0;
    while p < code.len() {
        let (op, n, effect) = by_byte[(code[p] as usize) & 0xff];
        let arg = if n > 0 { code[p + 1] } else { 0 };
        if dead {
            if let Some(&s) = known.get(&p) {
                cur = s;
            }
        }
        dead = matches!(
            op,
            "JMP" | "ABRUPT_JUMP" | "RETURN" | "RETURN_UNDEF" | "THROW" | "RETHROW" | "END_FINALLY"
        );
        c.at.insert(p, c.ops.len());
        c.ops.push(op);
        c.effect.push(effect);
        c.args.push(arg);
        c.pcs.push(p);
        c.scope.push(cur);
        match op {
            "ENTER_SCOPE" => {
                c.up.push(cur);
                cur = c.up.len() - 1;
            }
            "EXIT_SCOPE" => cur = c.up[cur],
            "JMP"
            | "JMP_IF_FALSE"
            | "JMP_IF_TRUE"
            | "JMP_IF_FALSY_KEEP"
            | "JMP_IF_TRUTHY_KEEP"
            | "JMP_IF_NOT_NULLISH_KEEP"
            | "FOR_ITER"
            | "PUSH_HANDLER"
            | "PUSH_FINALLY"
            | "END_FINALLY"
                if arg as usize > p =>
            {
                known.entry(arg as usize).or_insert(cur);
                c.forward.push((c.ops.len() - 1, arg as usize));
            }
            _ => {}
        }
        p += 1 + n;
    }
    c
}

/// The function indices a class descriptor builds: its constructor, methods
/// and field initializers, in that order.
fn class_functions(desc: &Value) -> Vec<usize> {
    let mut out = Vec::new();
    if let Some(f) = desc.get("ctor").and_then(Value::as_u64) {
        out.push(f as usize);
    }
    for list in ["methods", "fields"] {
        for entry in desc
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(f) = entry.get("fn").and_then(Value::as_u64) {
                out.push(f as usize);
            }
        }
    }
    out
}

/// The derivation walk over one program.
pub(super) struct Deriver<'a> {
    codes: Vec<Code>,
    /// The function and instruction that create each function's closure.
    parents: Vec<Option<(usize, usize)>>,
    /// The name a binding takes from the function or class stored into it.
    implied: HashMap<Key, String>,
    consts: &'a [Value],
}

impl<'a> Deriver<'a> {
    pub(super) fn new(layout: &Layout, functions: &[FunctionDef], consts: &'a [Value]) -> Self {
        let table = effects();
        let mut by_byte: [(&'static str, usize, u8); 256] = [("HALT", 0, b'_'); 256];
        for (index, name) in OP_NAMES.iter().enumerate() {
            let effect = table.get(index).copied().unwrap_or(b'_');
            by_byte[layout.byte_of(name) as usize] = (name, arity(name), effect);
        }
        let codes: Vec<Code> = functions
            .iter()
            .map(|f| analyze(&f.code, &by_byte))
            .collect();
        let mut parents = vec![None; functions.len()];
        let mut implied = HashMap::new();
        let fn_name = |k: i64| {
            functions
                .get(k as usize)
                .and_then(|f| f.name.clone())
                .filter(|n| !n.is_empty())
        };
        for (f, c) in codes.iter().enumerate() {
            for i in 0..c.ops.len() {
                let arg = c.args[i];
                let mut made = Vec::new();
                match c.ops[i] {
                    "MAKE_FUNC" => made.push(arg as usize),
                    "MAKE_METHOD" => made.push((arg as usize) >> 1),
                    "BUILD_CLASS" | "BUILD_CLASS_DYN" => {
                        if let Some(desc) = consts.get(arg as usize) {
                            made = class_functions(desc);
                        }
                    }
                    _ => {}
                }
                for k in made {
                    if let Some(slot) = parents.get_mut(k) {
                        if slot.is_none() {
                            *slot = Some((f, i));
                        }
                    }
                }
                if i == 0 {
                    continue;
                }
                let (prev, prev_arg) = (c.ops[i - 1], c.args[i - 1]);
                let target = match c.ops[i] {
                    "DEF_FUNC_SLOT" => Some((c.scope[i], arg as usize)),
                    "INIT_SLOT" | "STORE_SLOT" => {
                        let mut s = c.scope[i];
                        let mut ok = true;
                        for _ in 0..(arg >> 16) {
                            if s == 0 {
                                ok = false;
                                break;
                            }
                            s = c.up[s];
                        }
                        ok.then_some((s, (arg & 0xffff) as usize))
                    }
                    _ => None,
                };
                let Some((scope, slot)) = target else {
                    continue;
                };
                let name = match prev {
                    "MAKE_FUNC" => fn_name(prev_arg),
                    "BUILD_CLASS" | "BUILD_CLASS_DYN" if c.ops[i] != "DEF_FUNC_SLOT" => consts
                        .get(prev_arg as usize)
                        .and_then(|d| d.get("name"))
                        .and_then(Value::as_str)
                        .filter(|n| !n.is_empty())
                        .map(str::to_string),
                    _ => None,
                };
                if let Some(name) = name {
                    implied.entry((f, scope, slot)).or_insert(name);
                }
            }
        }
        Deriver {
            codes,
            parents,
            implied,
            consts,
        }
    }

    /// The name a binding takes when the program ships none for it.
    pub(super) fn implied(&self, key: &Key) -> Option<&str> {
        self.implied.get(key).map(String::as_str)
    }

    /// The label of the site at code offset `pc` of function `f`, with the
    /// message tail the runtime uses for it, or `None` when the opcode is not
    /// a call or construct.
    pub(super) fn site(&self, f: usize, pc: usize) -> Option<(Walk<Vec<Part>>, usize)> {
        let c = &self.codes[f];
        let i = *c.at.get(&pc)?;
        let (count, tail) = match c.ops[i] {
            "CALL" | "CALL_METHOD" => (c.args[i], 0),
            "CALL_APPLY" | "CALL_METHOD_APPLY" => (1, 0),
            "NEW" => (c.args[i], 1),
            "NEW_APPLY" => (1, 1),
            _ => return None,
        };
        let mut out = Vec::new();
        let walk = self
            .start(f, i as isize - 1, count)
            .and_then(|s| self.render(f, s - 1, 0, &mut out))
            .map(|()| out);
        Some((walk, tail))
    }

    /// The code offset of every call and construct in function `f`.
    pub(super) fn call_sites(&self, f: usize) -> Vec<usize> {
        self.codes[f]
            .pcs
            .iter()
            .copied()
            .filter(|&pc| self.site(f, pc).is_some())
            .collect()
    }

    fn string(&self, index: i64) -> Walk<&str> {
        match constant(self.consts.get(index as usize)) {
            Const::Str(s) => Ok(s),
            Const::Unsure => Err(Miss::Unsure),
            _ => Err(Miss::Certain),
        }
    }

    /// The first instruction of the `n` values that instruction `k` and the
    /// ones before it leave on the stack.
    fn start(&self, f: usize, k: isize, n: i64) -> Walk<isize> {
        if n == 0 {
            return Ok(k + 1);
        }
        let c = &self.codes[f];
        let mut count = 0i64;
        let mut open = 0i64;
        let mut t = k;
        while t >= 0 {
            let i = t as usize;
            let delta = match c.effect[i] {
                e @ b'a'..=b'o' => {
                    let v = i64::from(e - b'a');
                    v % 3 - v / 3
                }
                b'p' => -c.args[i],
                b'q' => -c.args[i] - 1,
                b'r' => match self.consts.get(c.args[i] as usize).and_then(|v| v.get("k")) {
                    Some(Value::Array(keys)) => 1 - keys.len() as i64,
                    _ => return Err(Miss::Certain),
                },
                _ => return Err(Miss::Certain),
            };
            count += delta;
            match c.ops[i] {
                "EXIT_SCOPE" => open += 1,
                "ENTER_SCOPE" => open -= 1,
                _ => {}
            }
            if open < 0 {
                return Err(Miss::Certain);
            }
            // A value starts here unless a scope opened before it is still
            // open, a POP before it ends a comma or `void` operand of the
            // same value, or a jump from before lands inside the values, as
            // the else branch of a conditional does.
            let (from, to) = (c.pcs[i], c.pcs[k as usize + 1]);
            if count == n
                && open == 0
                && !(i > 0 && c.ops[i - 1] == "POP")
                && !c
                    .forward
                    .iter()
                    .any(|&(source, target)| source < i && (from..=to).contains(&target))
            {
                return Ok(t);
            }
            if count > n {
                return Err(Miss::Certain);
            }
            t -= 1;
        }
        Err(Miss::Certain)
    }

    /// Print the value instruction `i` leaves on top of the stack.
    fn render(&self, f: usize, i: isize, depth: u32, out: &mut Vec<Part>) -> Walk<()> {
        if i < 0 || depth > 200 {
            return Err(Miss::Certain);
        }
        let c = &self.codes[f];
        let (op, arg) = (c.ops[i as usize], c.args[i as usize]);
        let text = |out: &mut Vec<Part>, s: &str| out.push(Part::Text(s.to_string()));
        match op {
            "LOAD_GLOBAL" | "LOAD_MODULE_GLOBAL" => text(out, self.string(arg)?),
            "LOAD_SLOT" => out.push(Part::Name(self.binding(f, i as usize, arg)?)),
            "PUSH_THIS" => text(out, "this"),
            "PUSH_NULL" => text(out, "null"),
            "PUSH_TRUE" => text(out, "true"),
            "PUSH_FALSE" => text(out, "false"),
            "PUSH_CONST" => match constant(self.consts.get(arg as usize)) {
                Const::Str(s) => text(out, &format!("\"{s}\"")),
                Const::Num(v) => text(out, &super::call_site::js_number(v)),
                Const::Unsure => return Err(Miss::Unsure),
                Const::Other => return Err(Miss::Certain),
            },
            "DUP" => self.render(f, i - 1, depth + 1, out)?,
            "GET_PROP" => {
                self.render(f, i - 1, depth + 1, out)?;
                text(out, &format!(".{}", self.string(arg)?));
            }
            "GET_PRIVATE" => {
                self.render(f, i - 1, depth + 1, out)?;
                text(out, &format!("[{}]", self.string(arg)?));
            }
            "GET_PROP_DYN" => {
                let k = i - 1;
                let s = self.start(f, k, 1)?;
                self.render(f, s - 1, depth + 1, out)?;
                let key = (s == k && k >= 0 && c.ops[k as usize] == "PUSH_CONST")
                    .then(|| constant(self.consts.get(c.args[k as usize] as usize)));
                match key {
                    Some(Const::Str(name)) => text(out, &format!(".{name}")),
                    _ => {
                        text(out, "[");
                        self.render(f, k, depth + 1, out)?;
                        text(out, "]");
                    }
                }
            }
            "CALL" | "CALL_METHOD" | "CALL_APPLY" | "CALL_METHOD_APPLY" => {
                let count = if op.ends_with("APPLY") { 1 } else { arg };
                let s = self.start(f, i - 1, count)?;
                self.render(f, s - 1, depth + 1, out)?;
                text(out, "(...)");
            }
            "ARR_EMPTY" => text(out, "[]"),
            // An element goes before the closing bracket of the array so far.
            "ARR_APPEND" => {
                let s = self.start(f, i - 1, 1)?;
                let mut array = Vec::new();
                self.render(f, s - 1, depth + 1, &mut array)?;
                let Some(Part::Text(last)) = array.pop() else {
                    return Err(Miss::Certain);
                };
                let Some(head) = last.strip_suffix(']') else {
                    return Err(Miss::Certain);
                };
                let empty = array.is_empty() && last == "[]";
                if !head.is_empty() {
                    array.push(Part::Text(head.to_string()));
                }
                if !empty {
                    array.push(Part::Text(",".to_string()));
                }
                out.extend(array);
                self.render(f, i - 1, depth + 1, out)?;
                text(out, "]");
            }
            // A construct, and a function or class literal, print nothing of
            // their own.
            "NEW" | "NEW_APPLY" | "MAKE_FUNC" | "BUILD_CLASS" | "BUILD_CLASS_DYN" => {
                text(out, INTERMEDIATE)
            }
            _ => return Err(Miss::Certain),
        }
        Ok(())
    }

    /// The binding a slot read at instruction `i` of function `f` reads: hop
    /// `depth` scopes up the static chain, from a function scope to the scope
    /// that created its closure.
    fn binding(&self, mut f: usize, mut i: usize, addr: i64) -> Walk<Key> {
        let mut scope = self.codes[f].scope[i];
        for _ in 0..(addr >> 16) {
            if scope == 0 {
                (f, i) = self.parents[f].ok_or(Miss::Certain)?;
                scope = self.codes[f].scope[i];
            } else {
                scope = self.codes[f].up[scope];
            }
        }
        Ok((f, scope, (addr & 0xffff) as usize))
    }
}

/// Match a derived label against the label the compiler expects, and return
/// the name each binding in it must print, or `None` when they differ.
pub(super) fn bind(parts: &[Part], label: &str) -> Option<Vec<(Key, String)>> {
    let mut rest = label;
    let mut names = Vec::new();
    for part in parts {
        match part {
            Part::Text(text) => rest = rest.strip_prefix(text.as_str())?,
            Part::Name(key) => {
                let end = rest
                    .char_indices()
                    .find(|&(_, ch)| {
                        !(ch.is_alphanumeric() || ch == '_' || ch == '$' || !ch.is_ascii())
                    })
                    .map_or(rest.len(), |(at, _)| at);
                if end == 0 || rest[..end].contains([',', ';', '|']) {
                    return None;
                }
                names.push((*key, rest[..end].to_string()));
                rest = &rest[end..];
            }
        }
    }
    rest.is_empty().then_some(names)
}

/// How one site ships: no entry (the runtime derives it), the typed fallback,
/// or a stored label and tail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Ship {
    Derive,
    Fallback,
    Stored(usize, usize),
}

/// Decide how every error site ships, and the `N` string of the binding names
/// the derived ones need. `labels` is the program's label table and each
/// function's `error_sites` index it times 16 plus the tail. A site missing
/// from the map ships as [`Ship::Derive`].
pub(super) fn plan(
    layout: &Layout,
    functions: &[FunctionDef],
    consts: &[Value],
    labels: &[String],
) -> (HashMap<(usize, usize), Ship>, String) {
    let deriver = Deriver::new(layout, functions, consts);
    let mut ships = HashMap::new();
    let mut matched = Vec::new();
    let mut unlabeled = Vec::new();
    for (f, function) in functions.iter().enumerate() {
        let expected: HashMap<usize, usize> = function.error_sites.iter().copied().collect();
        for &pc in &deriver.codes[f].pcs {
            match (expected.get(&pc), deriver.site(f, pc)) {
                (Some(&e), site) => {
                    ships.insert((f, pc), Ship::Stored(e >> 4, e & 15));
                    if let Some((Ok(parts), tail)) = site {
                        if let Some(bound) =
                            bind(&parts, &labels[e >> 4]).filter(|_| e & 15 == tail)
                        {
                            matched.push(((f, pc), bound));
                        }
                    }
                }
                (None, Some((Ok(parts), _))) => unlabeled.push(((f, pc), parts)),
                (None, Some((Err(Miss::Unsure), _))) => {
                    ships.insert((f, pc), Ship::Fallback);
                }
                (None, _) => {}
            }
        }
    }
    // A labeled site whose walk matches ships no label. Each binding takes
    // the name its first site prints; a site that needs another name keeps
    // its label. Every name comes from a label the compiler ships, so a
    // callable name the program drops, which no shipped label spells, never
    // reaches `N`.
    let mut names: HashMap<Key, String> = HashMap::new();
    for (site, bound) in matched {
        let fits = bound
            .iter()
            .all(|(key, name)| names.get(key).is_none_or(|n| n == name));
        if fits {
            for (key, name) in bound {
                names.entry(key).or_insert(name);
            }
            ships.insert(site, Ship::Derive);
        }
    }
    // A site without a label takes the typed fallback. It needs an entry
    // saying so only when the runtime's walk would find a label, which it
    // does when every binding it prints has a name.
    for (site, parts) in unlabeled {
        let resolves = parts.iter().all(|part| match part {
            Part::Name(key) => names.contains_key(key) || deriver.implied(key).is_some(),
            Part::Text(_) => true,
        });
        if resolves {
            ships.insert(site, Ship::Fallback);
        }
    }
    (ships, encode_names(&names, &deriver))
}

/// The `N` string: per function in index order, separated by `|`, its scopes
/// in order separated by `;`, and in each scope its named slots separated by
/// `,`. A number skips that many slots. Trailing empty parts are left out,
/// and so is a name the binding already implies.
fn encode_names(names: &HashMap<Key, String>, deriver: &Deriver<'_>) -> String {
    // Per function, per scope, the named slots.
    type Slots<'n> = std::collections::BTreeMap<usize, Vec<(usize, &'n str)>>;
    let mut by_fn: std::collections::BTreeMap<usize, Slots<'_>> = Default::default();
    for (key, name) in names {
        if deriver.implied(key) == Some(name.as_str()) {
            continue;
        }
        by_fn
            .entry(key.0)
            .or_default()
            .entry(key.1)
            .or_default()
            .push((key.2, name));
    }
    let mut out = String::new();
    let mut next_fn = 0;
    for (f, scopes) in by_fn {
        out.extend(std::iter::repeat_n('|', f - next_fn));
        next_fn = f;
        let mut next_scope = 0;
        for (scope, mut slots) in scopes {
            out.extend(std::iter::repeat_n(';', scope - next_scope));
            next_scope = scope;
            slots.sort();
            let mut next_slot = 0;
            for (i, (slot, name)) in slots.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if slot > next_slot {
                    out.push_str(&(slot - next_slot).to_string());
                    out.push(',');
                }
                out.push_str(name);
                next_slot = slot + 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::effects;
    use crate::vm::opcodes::OP_NAMES;

    /// An opcode past the end of `EFFECTS` stops the walk, so a new opcode
    /// without a letter quietly turns its sites back into stored labels.
    #[test]
    fn effects_has_one_letter_per_opcode() {
        assert_eq!(effects().len(), OP_NAMES.len());
    }
}
