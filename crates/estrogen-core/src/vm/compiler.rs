//! OXC AST to stack bytecode, for the subset estrogen's VM can compile today.
//!
//! The compiler walks an OXC `Program` and emits the flat opcode array the
//! runtime runs. It does not reprint source: it produces a program object that
//! replaces the whole chunk (see [`super`]). The one exception is a function
//! the chunk turns into a string, whose text [`super::stringified`] finds and
//! the program keeps when `function_source` is on. A construct outside the subset
//! returns [`Unsupported`], and the caller falls back to the literal-pool and
//! name passes, the same way abulxt's shield degrades a chunk to `@no-vm`.
//!
//! The subset now includes functions, closures, classes and private fields,
//! destructuring, modules with native import/export linking, synchronous and
//! asynchronous generators, await, yield*, `for await`, `try`/`catch`/`finally`,
//! and the ordinary expression and control-flow forms covered by the Node
//! parity corpus. Async-generator yield* delegates through the native async
//! iterator protocol, while the surrounding function still runs in bytecode.
//!
//! The compiler declines constructs for which its model cannot guarantee
//! native behavior. Direct eval (lexical scope), `with` and decorators remain
//! on the literal-pool fallback. Every `break`, `continue` and `return`
//! compiles, including one that crosses finally blocks and open iterators or
//! leaves a finally body: the runtime unwinds its handler stack in order.
//! A classic script's top-level declarations are page globals: the compiler
//! records them for the native wrapper to declare (see [`ClassicGlobals`]) and
//! reaches them, like every free name, through native accessors. A sloppy
//! block-level function, which Annex B also binds as a `var` of its function
//! or as a global, copies its block binding there when it evaluates.
//! Module-root declarations use their own scope.
//!
//! Locals are slot-based exactly as the runtime expects. A frame has one base
//! scope (its parameters and body-level lexicals); a lexical block pushes a
//! child scope (`ENTER_SCOPE`/`EXIT_SCOPE`). A name resolves to a packed
//! `(depth, index)` slot address, where `depth` counts scope hops up the runtime
//! chain, which spans the closure boundary because a closure's base scope points
//! at the defining frame's scope. A free name compiles to a `*_GLOBAL` op.

use oxc_ast::ast::{
    Argument, ArrayExpressionElement, ArrowFunctionBody, AssignmentExpression, AssignmentOperator,
    AssignmentTarget, AssignmentTargetMaybeDefault, AssignmentTargetProperty, BinaryOperator,
    BindingPattern, ChainElement, ChainExpression, Class, ClassElement, ComputedMemberExpression,
    Declaration, ExportDefaultDeclarationKind, Expression, ForStatement, ForStatementInit,
    ForStatementLeft, FormalParameters, Function, FunctionBody, IfStatement, ImportOrExportKind,
    LabeledStatement, LogicalOperator, MemberExpression, MethodDefinitionKind, ModuleExportName,
    ObjectExpression, ObjectPropertyKind, Program, PropertyKey, PropertyKind,
    SimpleAssignmentTarget, Statement, StaticMemberExpression, SwitchStatement, TryStatement,
    UnaryOperator, UpdateOperator, VariableDeclarationKind,
};
use std::collections::HashMap;

use oxc_ast_visit::Visit;
use oxc_span::GetSpan;

use super::call_site;
use super::layout::Layout;
use super::program::{
    ClassicGlobals, ConstPool, FunctionDef, Program as VmProgram, TemplateCooked, GLOBAL_DEFINE,
    GLOBAL_READ, GLOBAL_STRICT_WRITE, GLOBAL_TYPEOF, GLOBAL_WRITE,
};
use serde_json::json;

/// A construct estrogen's VM cannot compile yet. The caller treats it as a signal
/// to fall back, not as a build failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

type R<T> = Result<T, Unsupported>;

/// The body of a function being compiled: a statement list (declaration,
/// function expression, or block-body arrow) or a single expression (an arrow
/// with an expression body).
enum FnBody<'a> {
    Block(&'a FunctionBody<'a>),
    Expr(&'a Expression<'a>),
}

/// Give every ES-module root binding a private spelling. The wrapper uses the
/// same map for native import locals. A candidate already present anywhere in
/// the source is skipped, which also keeps the generated names apart from every
/// original binding and free name.
pub(super) fn module_binding_names(
    program: &Program<'_>,
    source: &str,
) -> R<HashMap<String, String>> {
    let mut names = Vec::new();
    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration(decl) => {
                for specifier in decl.specifiers.iter().flatten() {
                    let id = match specifier {
                        oxc_ast::ast::ImportDeclarationSpecifier::ImportSpecifier(spec) => {
                            &spec.local
                        }
                        oxc_ast::ast::ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
                            &spec.local
                        }
                        oxc_ast::ast::ImportDeclarationSpecifier::ImportNamespaceSpecifier(
                            spec,
                        ) => &spec.local,
                    };
                    names.push(id.name.as_str().to_string());
                }
            }
            Statement::VariableDeclaration(decl) => {
                for declarator in &decl.declarations {
                    collect_pattern_names(&declarator.id, &mut names)?;
                }
            }
            Statement::FunctionDeclaration(func) => {
                if let Some(id) = &func.id {
                    names.push(id.name.as_str().to_string());
                }
            }
            Statement::ClassDeclaration(class) => {
                if let Some(id) = &class.id {
                    names.push(id.name.as_str().to_string());
                }
            }
            Statement::ExportDeclaration(export) => match &export.declaration {
                Declaration::VariableDeclaration(decl) => {
                    for declarator in &decl.declarations {
                        collect_pattern_names(&declarator.id, &mut names)?;
                    }
                }
                Declaration::FunctionDeclaration(func) => {
                    if let Some(id) = &func.id {
                        names.push(id.name.as_str().to_string());
                    }
                }
                Declaration::ClassDeclaration(class) => {
                    if let Some(id) = &class.id {
                        names.push(id.name.as_str().to_string());
                    }
                }
                _ => {}
            },
            Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                    if let Some(id) = &func.id {
                        names.push(id.name.as_str().to_string());
                    }
                }
                ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                    if let Some(id) = &class.id {
                        names.push(id.name.as_str().to_string());
                    }
                }
                _ => {}
            },
            other => collect_function_var_stmt(other, &mut names)?,
        }
    }

    let mut renamed = HashMap::new();
    for name in names {
        if renamed.contains_key(&name) {
            continue;
        }
        let mut index = renamed.len();
        let mut candidate = format!("$m{index}");
        while source.contains(&candidate) || renamed.values().any(|name| name == &candidate) {
            index += 1;
            candidate = format!("$m{index}");
        }
        renamed.insert(name, candidate);
    }
    Ok(renamed)
}

/// Compile a parsed module into a VM program, or report the first construct
/// outside the subset. `seed` keys the opcode layout.
pub fn compile_program(
    program: &Program<'_>,
    seed: &str,
    known_module: bool,
    module_names: HashMap<String, String>,
    sources: HashMap<u32, String>,
    harden: bool,
) -> R<VmProgram> {
    compile_program_with_layout(
        program,
        Layout::build(seed),
        known_module,
        module_names,
        sources,
        harden,
    )
}

/// Compile a parsed module into a VM program using an explicit [`Layout`]
/// (permuted via [`Layout::build`] or canonical via [`Layout::canonical`]).
pub fn compile_program_with_layout(
    program: &Program<'_>,
    layout: Layout,
    known_module: bool,
    module_names: HashMap<String, String>,
    sources: HashMap<u32, String>,
    harden: bool,
) -> R<VmProgram> {
    let mut c = Compiler {
        harden,
        harden_counter: 0,
        layout,
        consts: ConstPool::default(),
        functions: Vec::new(),
        scopes: Vec::new(),
        fns: Vec::new(),
        uses_import_meta: false,
        uses_dynamic_import: false,
        exports: Vec::new(),
        export_writes: Vec::new(),
        module_names,
        keep_names: names_observable(program),
        callable_references: callable_references(program),
        strict: false,
        classic: None,
        sources,
        call_site: None,
        labels: Vec::new(),
        label_index: HashMap::new(),
        annex_b: std::collections::HashSet::new(),
        derived_ctor: None,
        hidden_callables: if names_observable(program) {
            Default::default()
        } else {
            callable_binding_names(program)
        },
    };
    let main_index = c.compile_main(program, known_module)?;
    Ok(VmProgram {
        layout: c.layout,
        consts: c.consts,
        functions: c.functions,
        main_index,
        uses_import_meta: c.uses_import_meta,
        uses_dynamic_import: c.uses_dynamic_import,
        exports: c.exports,
        classic: c.classic,
        env_consts: Vec::new(),
        export_consts: Vec::new(),
        import_consts: Vec::new(),
        labels: c.labels,
        harden: c.harden,
    })
}

/// A lexical scope: its slot names, indexed by slot number. One scope maps to one
/// runtime scope object.
#[derive(Default)]
struct Scope {
    names: Vec<String>,
    /// The lexical cells declared here, by slot, while the compiler tracks
    /// whether a read can reach them before they initialize.
    tdz: HashMap<usize, Tdz>,
}

/// A lexical cell's TDZ state at the point the compiler has reached. The
/// code runs in compile order within one scope instance, except a `switch`
/// case, which resets it, and a hoisted function, which compiles before any
/// statement of its scope. A read with `init` unset can run before the
/// declaration does, so the cell's name ships in its DECLARE_SLOT operand
/// for V8's "Cannot access 'x' before initialization".
struct Tdz {
    /// The `fns` depth and code index of the DECLARE_SLOT operand.
    at: (usize, usize),
    init: bool,
    named: bool,
}

/// Per-function emission state. A function has its own code array and its own
/// loop stack, so `break`/`continue` and jump targets never cross a function
/// boundary.
/// How a destructuring leaf stores its value: a lexical `let`/`const` binding
/// initializes its TDZ cell, a `var` binding stores into its hoisted slot.
#[derive(Clone, Copy)]
enum BindMode {
    Lexical,
    Var,
    /// A classic script's top-level `let` (false) or `const` (true): the main
    /// yields the value to the native declaration that initializes it.
    GlobalLexical(bool),
}

struct FnState {
    code: Vec<i64>,
    error_sites: Vec<(usize, usize)>,
    loops: Vec<LoopState>,
    is_module_main: bool,
    base_scope_index: usize,
    var_slots: Vec<(String, usize)>,
    /// The frame runs as an async function: the runtime wraps it in the async
    /// driver and returns a promise. Set from the source `async` keyword, and
    /// also raised by a top-level `await` in a module main so top-level await
    /// drives the module as a promise.
    is_async: bool,
    /// The frame is a generator body, the only place `yield` compiles. Its
    /// handlers stay live across a yield, and the drivers unwind them on a
    /// consumer `throw` or `return`.
    is_generator: bool,
    /// The live runtime handler stack (catch, finally, iterator), mirrored at
    /// compile time so an escaping `break`/`continue` knows what it crosses.
    handlers: Vec<HandlerKind>,
    /// The loop-stack length at the start of each finally body being compiled. A
    /// `break`/`continue` inside a finally that targets a loop below this escapes
    /// the finally and replaces its pending completion, so the jump drops that
    /// record from the runtime completion stack (see `emit_loop_jump`).
    finally_floors: Vec<usize>,
    /// Labels of a `a: b: for (...)` chain waiting for the loop or block they
    /// name. The next `push_loop` in this frame takes them, so a jump to any
    /// label in the chain targets the same construct.
    pending_labels: Vec<String>,
    /// The frame emitted an opcode that reads the call's argument list
    /// (BIND_PARAM, LOAD_ARG, LOAD_ARGS_FROM, LOAD_ARGUMENTS, MAP_ARGUMENTS).
    /// A function with none takes its direct parameters straight from the
    /// caller's stack, and the runtime builds no argument array for it.
    reads_args: bool,
}

/// One open loop or `switch`. Collects the jump operand indices to patch once the
/// exit and continue targets are known, and records the scope depth each lands
/// at so a `break`/`continue` can unwind the block scopes it leaves.
struct LoopState {
    break_sites: Vec<usize>,
    continue_sites: Vec<usize>,
    break_depth: usize,
    continue_depth: usize,
    is_switch: bool,
    iterator: Option<IteratorLoop>,
    // The source labels on the construct, written `label: for (...)` or as a
    // chain `a: b: for (...)`. `break label`/`continue label` resolve to the
    // matching entry; `is_switch` (true for a `switch` and for a labeled
    // non-loop block) marks an entry that `continue` cannot target.
    labels: Vec<String>,
    // The handler-stack depth when the loop body starts (a for-of sets it after
    // its own iterator handler). A jump out of the loop crosses the handlers
    // above this.
    handler_base: usize,
}

#[derive(Clone, Copy)]
struct IteratorLoop {
    slot: usize,
    head_scope_index: usize,
    handler_active: bool,
}

/// One live runtime handler, mirroring `frame.handlers` at compile time so a
/// `break`/`continue` that escapes a `try` knows what it crosses. A catch is
/// popped on the way out; a finally must run, so the jump routes through it;
/// a for-of iterator handler means the simple unwind does not apply.
#[derive(Clone, Copy)]
enum HandlerKind {
    Catch,
    /// The scope depth (`self.scopes.len()`) at the finally's `try`, so a jump
    /// that lands past the finally chain can exit the scopes left over.
    Finally {
        scope_depth: usize,
    },
    Iterator,
}

/// Whether an escaping jump out of a loop is a `break` or a `continue`. It
/// decides how the loop's own for-of iterator is handled when the jump routes
/// through a finally: a break closes it, a continue leaves it open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum JumpKind {
    Break,
    Continue,
}

struct Compiler {
    /// While names are dropped, the names of the chunk's class and
    /// function-valued `let`/`const` bindings, which a TDZ message must not
    /// spell.
    hidden_callables: std::collections::HashSet<String>,
    /// The `fns` depth of the derived class constructor being compiled, so a
    /// `super(...)` directly in it, and not in an arrow inside it, compiles
    /// V8's search for a non-default constructor.
    derived_ctor: Option<usize>,
    /// Insert an opaque-predicate dead branch at each scope body entry, a
    /// flag-gated anti-devirtualization measure (`--vm-harden`). Off by default.
    harden: bool,
    /// Counts the opaque guards emitted, so each one draws a different form
    /// from the seed. The guards are then polymorphic within and across builds,
    /// so one devirtualizer signature does not match them all.
    harden_counter: u32,
    layout: Layout,
    consts: ConstPool,
    /// Completed function definitions. `main_index` names the entry.
    functions: Vec<FunctionDef>,
    /// The scope chain, mirroring the runtime scope chain (across closures).
    scopes: Vec<Scope>,
    /// The function emission stack; the last entry is the one being compiled.
    fns: Vec<FnState>,
    /// Set when the module reads `import.meta` or uses dynamic `import()`, and
    /// the names the module exports from its own bindings (const/function/class),
    /// in declaration order. The wrapper uses these to pass the module context.
    uses_import_meta: bool,
    uses_dynamic_import: bool,
    /// The public names the module exports, in the order discovered. The wrapper
    /// re-exports each from the exports object the VM fills. A `default` entry is
    /// re-exported with `export default` instead of a const binding.
    exports: Vec<String>,
    /// Each deferred export writeback as `(local binding, public name)`. The main
    /// loads the local binding and stores it under the public name at the end of
    /// the run. An aliased `export { a as b }` loads `a` and exports `b`; a plain
    /// `export const a` or `export { a }` has the two the same. An anonymous
    /// `export default` is written inline at its statement, so it is not in this
    /// list. A named default declaration has a root binding and is written back
    /// here too.
    export_writes: Vec<(String, String)>,
    /// Private spellings for an ES module's root bindings. Imports resolve
    /// through the wrapper's renamed native locals; all other root declarations
    /// use these names in their slots. Classic scripts clear this map.
    module_names: HashMap<String, String>,
    /// Whether the chunk observes a callable's name. When false, every function
    /// and class name is dropped from the emitted program, so a decoded program
    /// carries no original identifier and `fn.name`/`constructor.name` read as
    /// the empty string, which nothing observes. When true, names are kept so
    /// reflection keeps working.
    keep_names: bool,
    /// The source offsets of the identifier references that read one of the
    /// chunk's function or class bindings. While `keep_names` is false, an
    /// error label that prints one of them is left out, so the program carries
    /// no callable name through its labels either. A binding of another kind
    /// that shares the name keeps its labels.
    callable_references: std::collections::HashSet<u32>,
    /// Whether the chunk runs in strict mode: a module is always strict, and a
    /// classic script with a top-level `"use strict"` is too. In a sloppy chunk a
    /// plain function call binds `this` to the global object, not undefined, so
    /// every function the chunk emits carries this as its sloppy flag.
    strict: bool,
    /// The global environment state of a classic script, `None` for a module.
    /// When set, every free name compiles to an accessor the native wrapper
    /// writes, the top-level `var` and function names are global object
    /// properties rather than slots, and each top-level `let`, `const` or
    /// `class` binding is initialized by a native declaration the main yields
    /// its value to.
    classic: Option<ClassicGlobals>,
    /// The source text of each function the chunk turns into a string, keyed
    /// by the start of its body. A function found here keeps that text as its
    /// `toString` result, so code that rebuilds it from its text still works.
    sources: HashMap<u32, String>,
    /// The error label for the call or construct about to compile, when its
    /// value feeds an iteration that changes V8's message (see
    /// [`Compiler::compile_iterated_operand`]). Taken by the first call site.
    call_site: Option<CallLabel>,
    /// The error labels the sites name, each once, and their indices.
    labels: Vec<String>,
    label_index: HashMap<String, usize>,
    /// The span start of each sloppy block-level function declaration that
    /// Annex B.3.3 also binds as a `var` of its function or script: evaluating
    /// it copies the block binding to that `var` (see [`annex_b_functions`]).
    annex_b: std::collections::HashSet<u32>,
}

/// How the next call or construct names itself in its TypeError: the label
/// (`None` prints the callee) and the runtime message tail.
#[derive(Clone)]
struct CallLabel {
    label: Option<String>,
    tail: u8,
}

// Indices into the runtime's ERROR_TAILS. A site records its label index
// times 16 plus one of these.
const TAIL_CALL: u8 = 0;
const TAIL_NEW: u8 = 1;
const TAIL_ITER: u8 = 2;
const TAIL_CALL_ITER: u8 = 3;
const TAIL_NO_LOAD: u8 = 4;
const TAIL_ASYNC: u8 = 5;
const TAIL_CALL_ASYNC: u8 = 6;
/// An array pattern under an object pattern property: a destructure message
/// for null and undefined, else the no-load message.
const TAIL_PROPERTY_ITER: u8 = 7;
/// The lone spread in the last argument of a call or construct.
const TAIL_SPREAD_CALL: u8 = 8;

/// The label V8 gives the value of a `for...of` declaration head.
const FOR_LABEL: &str = ".for";
/// The hidden slot that holds a scope's `using` resource list. No source name
/// can contain the NUL, so it never collides with a binding.
const USING_LIST: &str = "\0using";
/// The label of a formal parameter with a default, which V8 desugars to a
/// conditional.
const PARAM_DEFAULT_LABEL: &str = "(intermediate value)(intermediate value)(intermediate value)";

/// How V8 names the value an object pattern destructures, which decides its
/// TypeError for null and undefined.
#[derive(Clone)]
enum ObjectSource {
    /// A source label: `const { a } = x` reports "of 'x'".
    Label(String),
    /// A formal parameter: V8 names the value by its type ("object null").
    Typed,
    /// A pattern V8 does not trace, which reports the failed property read.
    Plain,
    /// A property value of a traced object pattern: the outer key (`None` when
    /// computed) and the outer pattern's source, which must not be `Plain`.
    Property(Option<String>, Box<ObjectSource>),
}

/// Where a destructuring pattern's value comes from, for its TypeErrors.
#[derive(Clone)]
struct PatternSource {
    object: ObjectSource,
    /// The GET_ITERATOR label and tail for an array pattern, or `None` for
    /// V8's typed fallback.
    array: Option<(String, u8)>,
}

impl PatternSource {
    fn plain() -> Self {
        PatternSource {
            object: ObjectSource::Plain,
            array: None,
        }
    }

    /// A pattern V8 names with an internal variable: `.for` or `.catch`.
    fn internal(label: &str, array: bool) -> Self {
        PatternSource {
            object: ObjectSource::Label(label.to_string()),
            array: array.then(|| (label.to_string(), TAIL_ITER)),
        }
    }

    /// The value of an assignment `pattern = value`. A declaration also names
    /// its array source; an assignment expression reports the typed fallback.
    fn assigned(value: &Expression<'_>, declaration: bool) -> Self {
        PatternSource {
            object: call_site::render(value).map_or(ObjectSource::Plain, ObjectSource::Label),
            array: if declaration {
                declaration_array_label(value)
            } else {
                None
            },
        }
    }

    /// A formal parameter, with its default value if it has one.
    fn parameter(default: Option<&Expression<'_>>) -> Self {
        match default {
            None => PatternSource {
                object: ObjectSource::Typed,
                array: None,
            },
            Some(default) => PatternSource {
                object: ObjectSource::Label(PARAM_DEFAULT_LABEL.to_string()),
                array: match strip_parens(default) {
                    Expression::CallExpression(call) if !call.optional => {
                        call_site::render(&call.callee).map(|l| (l, TAIL_NO_LOAD))
                    }
                    Expression::NewExpression(new) => {
                        call_site::render(&new.callee).map(|l| (l, TAIL_NO_LOAD))
                    }
                    _ => None,
                },
            },
        }
    }

    /// The source of a pattern that is a property value of this object pattern,
    /// under `key` (`None` when computed). Only a pattern V8 traces passes its
    /// source on.
    fn property(&self, key: Option<String>) -> Self {
        match &self.object {
            ObjectSource::Label(label) => PatternSource {
                object: ObjectSource::Property(key, Box::new(self.object.clone())),
                array: Some((label.clone(), TAIL_PROPERTY_ITER)),
            },
            ObjectSource::Typed => PatternSource {
                object: ObjectSource::Property(key, Box::new(ObjectSource::Typed)),
                array: Some((String::new(), TAIL_PROPERTY_ITER)),
            },
            ObjectSource::Plain | ObjectSource::Property(..) => PatternSource::plain(),
        }
    }

    /// The source of a nested pattern that has a default value. V8 traces an
    /// object pattern to the default expression.
    fn defaulted(default: &Expression<'_>) -> Self {
        PatternSource::assigned(default, false)
    }
}

/// How an object pattern's first property makes V8 word its TypeError.
enum FirstProperty {
    /// A static key read into a binding or a nested pattern: "property 'a'".
    Named(String),
    /// A static key with a default or a member target: V8 reports the read.
    Read,
    /// No property, or a computed first key.
    Bare,
    /// A rest element first.
    Rest,
}

impl Compiler {
    // ---- function compilation ----

    /// Set up a classic script's global environment state before its main
    /// compiles. A classic script's top-level declarations are page globals:
    /// one script defines `Grid`, the next reads it. The wrapper declares each
    /// one natively (see [`ClassicGlobals`]) and the VM reaches them, and every
    /// other free name, through native accessors.
    fn begin_classic(&mut self, program: &Program<'_>) -> R<()> {
        // Annex B.3.2.2 gives a sloppy script's block-level function a global
        // `var` binding as well as its block binding. The wrapper declares the
        // binding and the declaration's evaluation writes it.
        let mut annex_b = Vec::new();
        if !self.strict {
            let mut blocked = Vec::new();
            for statement in &program.body {
                collect_lexical_names(statement, &mut blocked)?;
            }
            for (start, name) in annex_b_functions(&program.body, blocked)? {
                self.annex_b.insert(start);
                if !annex_b.contains(&name) {
                    annex_b.push(name);
                }
            }
        }
        // Every var-scoped declaration in source order, as the wrapper repeats
        // it: engines create the global properties in declaration order.
        let mut var_scoped = Vec::new();
        let mut declares_global = false;
        for statement in &program.body {
            if let Some(func) = labeled_function(statement) {
                let id = func
                    .id
                    .as_ref()
                    .ok_or(Unsupported("function declaration without a name"))?;
                var_scoped.push((id.name.as_str().to_string(), true));
                continue;
            }
            match statement {
                Statement::ClassDeclaration(_) => declares_global = true,
                Statement::VariableDeclaration(decl)
                    if decl.kind != VariableDeclarationKind::Var =>
                {
                    declares_global = true;
                }
                other => {
                    let mut names = Vec::new();
                    collect_function_var_stmt(other, &mut names)?;
                    var_scoped.extend(names.into_iter().map(|name| (name, false)));
                }
            }
        }
        // A global binding is reachable from every other script on the page,
        // which can read the `name` of the function or class it holds: a
        // declaration's own name, or the name `var Stats = function () {}`
        // gives an anonymous function. Its name is already spelled in the
        // native wrapper, so keep callable names in this chunk. A bare
        // assignment `name = function () {}` names the function too.
        if declares_global
            || !var_scoped.is_empty()
            || !annex_b.is_empty()
            || assigns_anonymous_callable(program)
        {
            self.keep_names = true;
        }
        self.classic = Some(ClassicGlobals {
            strict: self.strict,
            var_scoped,
            annex_b,
            ..ClassicGlobals::default()
        });
        Ok(())
    }

    fn compile_main(&mut self, program: &Program<'_>, known_module: bool) -> R<usize> {
        // Static import/reexport syntax and import.meta prove a native ESM
        // environment. Scan import.meta before compiling declarations: a root
        // `var` can precede the expression in the source, and rejecting it
        // before reaching import.meta would mistake a module for a classic
        // script. A real classic script cannot parse import.meta. Only a
        // module can await at its top level either, so a chunk that does runs
        // as one, its top-level declarations bound in module scope and its
        // code strict.
        let allow_module_var = known_module
            || contains_import_meta(program)
            || has_top_level_await(program)
            || program.body.iter().any(|statement| {
                matches!(
                    statement,
                    Statement::ImportDeclaration(_)
                    | Statement::ExportAllDeclaration(_)
                    | Statement::ExportFromDeclaration(_)
                    | Statement::ExportNamedDeclaration(_)
                    | Statement::ExportDefaultDeclaration(_)
                    // A declaration-form export (`export const`, `export
                    // function`, `export class`) is this distinct variant, not
                    // ExportNamedDeclaration. It is module syntax too, so a chunk
                    // that carries only this form is still a module, where no
                    // top-level binding is a page global.
                    | Statement::ExportDeclaration(_)
                )
            });
        // A module is always strict; a classic script is strict only with a
        // top-level `"use strict"`. In a sloppy chunk a plain call binds `this` to
        // the global object, so every function the chunk emits records this.
        self.strict = known_module
            || allow_module_var
            || program
                .directives
                .iter()
                .any(|d| d.directive == "use strict");
        if !allow_module_var {
            self.module_names.clear();
            self.begin_classic(program)?;
        }
        self.fns.push(FnState {
            code: Vec::new(),
            error_sites: Vec::new(),
            loops: Vec::new(),
            is_module_main: true,
            base_scope_index: self.scopes.len(),
            var_slots: Vec::new(),
            is_async: false,
            is_generator: false,
            handlers: Vec::new(),
            finally_floors: Vec::new(),
            pending_labels: Vec::new(),

            reads_args: false,
        });
        self.scopes.push(Scope::default());
        if allow_module_var {
            self.predeclare_vars(&program.body)?;
        }
        self.compile_scope_body(&program.body, true)?;
        // A classic script cannot await at the top level, and its main must
        // run synchronously so the native declarations can step it.
        if self.classic.is_some() && self.fns.last().expect("main frame").is_async {
            return Err(Unsupported("top-level await in a classic script"));
        }
        // After the body runs, write each exported binding's final value to the
        // module exports object the wrapper re-exports. A `const`/`let`/`function`
        // binding has settled by here; a `let` reassigned later is exported as its
        // final value, which the snapshot model approximates. An anonymous
        // `export default` is not in this list; it was written inline at its own
        // statement.
        for (local, public) in self.export_writes.clone() {
            self.emit_load_name(&local)?;
            let idx = self.consts.add_str(&public);
            self.emit1("EXPORT_BINDING", idx as i64);
        }
        self.emit0("HALT");
        let num_slots = self.scopes.last().expect("function scope").names.len();
        self.scopes.pop();
        let st = self.fns.pop().expect("main frame");
        Ok(self.add_function(FunctionDef {
            code: st.code,
            error_sites: st.error_sites,
            name: None,
            is_async: st.is_async,
            is_arrow: false,
            is_generator: false,
            num_params: 0,
            direct_params: 0,
            num_slots,
            args_unused: false,
            is_sloppy: false,
            is_method: false,
            source: None,
        }))
    }

    /// Compile a function body into a fresh `FunctionDef` and return its index.
    fn compile_function(
        &mut self,
        params: &FormalParameters<'_>,
        body: FnBody<'_>,
        name: Option<String>,
        is_arrow: bool,
        is_async: bool,
        is_generator: bool,
    ) -> R<usize> {
        self.fns.push(FnState {
            code: Vec::new(),
            error_sites: Vec::new(),
            loops: Vec::new(),
            is_module_main: false,
            base_scope_index: self.scopes.len(),
            var_slots: Vec::new(),
            is_async,
            is_generator,
            handlers: Vec::new(),
            finally_floors: Vec::new(),
            pending_labels: Vec::new(),

            reads_args: false,
        });
        self.scopes.push(Scope::default());
        // Strictness propagates: a function is strict if its enclosing scope is,
        // or it carries its own `"use strict"` directive. The flag drives `this`
        // binding, so it must be set before `add_function` reads it below. It is
        // restored on the success path so a sibling function sees the enclosing
        // strictness; an error aborts the whole compile, so no restore is needed.
        let saved_strict = self.strict;
        if let FnBody::Block(fb) = &body {
            if fb.directives.iter().any(|d| d.directive == "use strict") {
                self.strict = true;
            }
        }
        let scan = ParamScan::of(params);
        // A non-arrow function that references `arguments`, in its body or its
        // parameters, binds an arguments object from the call args before its
        // parameters, so a default can read it. Arrows inherit it through the
        // scope chain, so they never bind their own.
        let mut arguments_slot = None;
        if !is_arrow {
            if let FnBody::Block(fb) = &body {
                if (scan.arguments || references_arguments(&fb.statements))
                    && !params_bind_arguments(params)
                {
                    if body_binds_arguments(&fb.statements) {
                        return Err(Unsupported("arguments shadowed by a local binding"));
                    }
                    let slot = self.add_local("arguments");
                    self.emit1("DECLARE_SLOT", (slot as i64) << 2);
                    arguments_slot = Some(slot);
                }
            }
        }
        // Only a sloppy function with simple parameters maps `arguments[i]` to
        // its parameters; every other arguments object is unmapped.
        let mapped = arguments_slot.is_some() && !self.strict && scan.simple;
        if let Some(slot) = arguments_slot.filter(|_| !mapped) {
            self.emit0("LOAD_ARGUMENTS");
            self.emit1("INIT_SLOT", pack_addr(0, slot));
        }
        let (num_params, direct_params) = self.compile_params(params, &scan)?;
        if let Some(slot) = arguments_slot.filter(|_| mapped) {
            let mut names: Vec<&str> = params
                .items
                .iter()
                .filter_map(|p| {
                    binding_identifier(&p.pattern)
                        .ok()
                        .map(|id| id.name.as_str())
                })
                .collect();
            let count = names.len();
            names.sort_unstable();
            names.dedup();
            if count > MAPPED_PARAMS || names.len() != count {
                return Err(Unsupported("mapped arguments with this parameter list"));
            }
            if let FnBody::Block(fb) = &body {
                if fb.statements.iter().any(|s| {
                    matches!(s, Statement::FunctionDeclaration(f)
                        if f.id.as_ref().is_some_and(|id| names.contains(&id.name.as_str())))
                }) {
                    return Err(Unsupported("function declaration over a mapped parameter"));
                }
            }
            self.emit1("MAP_ARGUMENTS", (((slot + 1) << 8) | count) as i64);
            self.emit1("INIT_SLOT", pack_addr(0, slot));
        }
        // With parameter expressions the body's `var`s live in their own
        // scope (FunctionDeclarationInstantiation step 28), which only shows
        // when a body `var` or function shares a parameter's name: the body's
        // binding starts from the parameter's value, and a closure in a
        // default keeps reading the parameter.
        let mut var_scope = false;
        if let FnBody::Block(fb) = &body {
            if scan.expressions {
                let mut body_names = Vec::new();
                collect_function_vars(&fb.statements, &mut body_names)?;
                for s in fb.statements.iter() {
                    if let Statement::FunctionDeclaration(f) = s {
                        if let Some(id) = &f.id {
                            body_names.push(id.name.to_string());
                        }
                    }
                }
                var_scope = body_names.iter().any(|n| scan.bound.contains(n));
            }
            if var_scope {
                self.open_scope();
                let base = self.scopes.len() - 1;
                self.fns.last_mut().expect("frame").base_scope_index = base;
            }
            self.predeclare_vars(&fb.statements)?;
            if var_scope {
                let vars = self.fns.last().expect("frame").var_slots.clone();
                for (name, slot) in vars {
                    if !scan.bound.contains(&name) {
                        continue;
                    }
                    if let Some(param) = self.scopes[self.scopes.len() - 2]
                        .names
                        .iter()
                        .position(|n| *n == name)
                    {
                        self.emit1("LOAD_SLOT", pack_addr(1, param));
                        self.emit1("INIT_SLOT", pack_addr(0, slot));
                    }
                }
            }
            if !self.strict {
                self.predeclare_annex_b(params, &fb.statements, is_arrow)?;
            }
        }
        let body_start = match &body {
            FnBody::Block(fb) => fb.span.start,
            FnBody::Expr(e) => e.span().start,
        };
        // A generator binds its parameters when it is called and runs its
        // body from the first next(), so a default or pattern throws at the
        // call. The driver runs the frame to this yield as it creates the
        // generator object, and the first resume pushes nothing.
        if is_generator {
            self.emit0("YIELD");
        }
        match body {
            FnBody::Block(fb) => {
                self.compile_scope_body(&fb.statements, false)?;
                self.emit0("RETURN_UNDEF");
            }
            FnBody::Expr(e) => {
                self.compile_expr(e)?;
                self.emit0("RETURN");
            }
        }
        if var_scope {
            self.scopes.pop();
        }
        let num_slots = self.scopes.last().expect("function scope").names.len();
        self.scopes.pop();
        let st = self.fns.pop().expect("function frame");
        let idx = self.add_function(FunctionDef {
            code: st.code,
            error_sites: st.error_sites,
            name,
            is_async: st.is_async,
            is_arrow,
            is_generator: st.is_generator,
            num_params,
            direct_params,
            num_slots,
            args_unused: !st.reads_args,
            is_sloppy: false,
            is_method: false,
            source: self.sources.get(&body_start).cloned(),
        });
        self.strict = saved_strict;
        Ok(idx)
    }

    /// Bind the formal parameters into the fresh function scope and return the
    /// function's `length` (the count of leading plain parameters, stopping at
    /// the first default or rest, matching native `Function.prototype.length`).
    /// From the first parameter with an expression on, every parameter name an
    /// expression reads is declared first and stays in its TDZ until its own
    /// parameter binds, so `function f(a = b, b)` throws as V8 does.
    ///
    /// The second count is the leading run of plain parameters the runtime
    /// binds as it builds the frame. A parameter joins the run when the
    /// function has emitted nothing yet, it lands in slot `i`, and every
    /// parameter before it joined; those get no BIND_PARAM. The prologue of a
    /// small function was most of its instructions: Emscripten glue ran about
    /// 14 BIND_PARAM per import call.
    fn compile_params(
        &mut self,
        params: &FormalParameters<'_>,
        scan: &ParamScan,
    ) -> R<(usize, usize)> {
        if params.items.len() > 0xff {
            return Err(Unsupported("too many parameters"));
        }
        let mut length = 0usize;
        let mut counting = true;
        let mut early: HashMap<String, usize> = HashMap::new();
        let mut direct = 0usize;
        let mut direct_run = self.fns.last().expect("function frame").code.is_empty();
        let rest_pattern = params.rest.as_ref().map(|r| &r.rest.argument);
        for (i, item) in params.items.iter().enumerate() {
            if !matches!(
                (&item.pattern, &item.initializer),
                (BindingPattern::BindingIdentifier(_), None)
            ) || scan.first_expression == Some(i)
            {
                direct_run = false;
            }
            if scan.first_expression == Some(i) {
                let later = params.items[i..]
                    .iter()
                    .map(|p| &p.pattern)
                    .chain(rest_pattern);
                self.declare_early(later, scan, &mut early)?;
            }
            match (&item.pattern, &item.initializer) {
                // Plain identifier, no default: bind the slot straight from the
                // argument. This counts toward Function.length.
                (BindingPattern::BindingIdentifier(id), None) => {
                    if counting {
                        length += 1;
                    }
                    let slot = match early.get(id.name.as_str()) {
                        Some(&slot) => slot,
                        None => self.add_local(id.name.as_str()),
                    };
                    if direct_run && slot == i && !early.contains_key(id.name.as_str()) {
                        direct += 1;
                        continue;
                    }
                    direct_run = false;
                    self.emit1("BIND_PARAM", ((slot as i64) << 8) | (i as i64));
                }
                // Identifier with a default: a default and everything after it
                // stops the length count.
                (BindingPattern::BindingIdentifier(id), Some(init)) => {
                    counting = false;
                    let slot = match early.get(id.name.as_str()) {
                        Some(&slot) => slot,
                        None => {
                            let slot = self.add_local(id.name.as_str());
                            self.emit1("DECLARE_SLOT", (slot as i64) << 2);
                            slot
                        }
                    };
                    self.emit1("LOAD_ARG", i as i64);
                    self.apply_default(init, Some(id.name.as_str()))?;
                    self.emit1("INIT_SLOT", pack_addr(0, slot));
                }
                // Destructured parameter. A destructured param without a default
                // still counts toward Function.length; with one it stops the count.
                (pattern, initializer) => {
                    if initializer.is_some() {
                        counting = false;
                    } else if counting {
                        length += 1;
                    }
                    self.declare_param_pattern(pattern, &early)?;
                    self.emit1("LOAD_ARG", i as i64);
                    if let Some(init) = initializer {
                        self.apply_default(init, None)?;
                    }
                    let source = PatternSource::parameter(initializer.as_deref());
                    self.destructure_binding(pattern, BindMode::Lexical, &source)?;
                }
            }
        }
        if let Some(rest) = &params.rest {
            if scan.first_expression == Some(params.items.len()) {
                self.declare_early(rest_pattern.into_iter(), scan, &mut early)?;
            }
            // A rest parameter binds the arguments past the plain ones. The rest
            // target can itself be a pattern, so destructure the gathered array.
            let from = params.items.len() as i64;
            match &rest.rest.argument {
                BindingPattern::BindingIdentifier(id) => {
                    let slot = match early.get(id.name.as_str()) {
                        Some(&slot) => slot,
                        None => {
                            let slot = self.add_local(id.name.as_str());
                            self.emit1("DECLARE_SLOT", (slot as i64) << 2);
                            slot
                        }
                    };
                    self.emit1("LOAD_ARGS_FROM", from);
                    self.emit1("INIT_SLOT", pack_addr(0, slot));
                }
                pattern => {
                    self.declare_param_pattern(pattern, &early)?;
                    self.emit1("LOAD_ARGS_FROM", from);
                    self.destructure_binding(pattern, BindMode::Lexical, &PatternSource::plain())?;
                }
            }
        }
        Ok((length, direct))
    }

    /// Declare, in their TDZ, the names of `patterns` that a parameter
    /// expression reads, recording each slot in `early`.
    fn declare_early<'p, 'a: 'p>(
        &mut self,
        patterns: impl Iterator<Item = &'p BindingPattern<'a>>,
        scan: &ParamScan,
        early: &mut HashMap<String, usize>,
    ) -> R<()> {
        for pattern in patterns {
            let mut names = Vec::new();
            collect_pattern_names(pattern, &mut names)?;
            for name in names {
                if scan.read.contains(&name) && !early.contains_key(&name) {
                    let slot = self.add_local(&name);
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
                    early.insert(name, slot);
                }
            }
        }
        Ok(())
    }

    /// Declare the leaves of a parameter pattern that `declare_early` has not.
    fn declare_param_pattern(
        &mut self,
        pattern: &BindingPattern<'_>,
        early: &HashMap<String, usize>,
    ) -> R<()> {
        let mut names = Vec::new();
        collect_pattern_names(pattern, &mut names)?;
        for name in names.iter().filter(|n| !early.contains_key(*n)) {
            let slot = self.add_local(name);
            self.emit1("DECLARE_SLOT", (slot as i64) << 2);
        }
        Ok(())
    }

    /// Declare a slot for every leaf of a binding pattern, so the following
    /// `destructure_binding` can initialize them. `kind` is the DECLARE_SLOT kind
    /// bit (0 for a mutable parameter slot, the lexical kind for a `const`/`let`
    /// head). Shared by destructured parameters and destructured `for`/`of` and
    /// `for`/`in` heads.
    fn declare_pattern_slots(&mut self, pattern: &BindingPattern<'_>, kind: i64) -> R<()> {
        let mut names = Vec::new();
        collect_pattern_names(pattern, &mut names)?;
        for name in &names {
            let slot = self.add_local(name);
            self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
        }
        Ok(())
    }

    fn add_function(&mut self, mut def: FunctionDef) -> usize {
        // When the chunk never observes a callable name, drop it: a decoded
        // program then carries no original identifier, and `fn.name` reads as the
        // empty string, which nothing in the chunk looks at.
        if !self.keep_names {
            def.name = None;
        }
        // The chunk's strictness decides whether a plain call binds `this` to the
        // global object (sloppy) or leaves it undefined (strict). The runtime
        // reads this on the closure it builds.
        def.is_sloppy = !self.strict;
        let idx = self.functions.len();
        self.functions.push(def);
        idx
    }

    /// Compile an object literal whose properties all have a static key, none
    /// `__proto__`, with no spread, getter or setter, into its values in
    /// source order and one OBJ_LITERAL. Returns false, emitting nothing, for
    /// any other literal, which then defines its properties one by one.
    fn compile_static_object(&mut self, obj: &ObjectExpression<'_>) -> R<bool> {
        let keys: Option<Vec<String>> = obj
            .properties
            .iter()
            .map(|prop| match prop {
                ObjectPropertyKind::ObjectProperty(p)
                    if p.kind == PropertyKind::Init && !p.computed =>
                {
                    static_key(&p.key).filter(|key| key != "__proto__")
                }
                _ => None,
            })
            .collect();
        let Some(keys) = keys.filter(|keys: &Vec<String>| !keys.is_empty()) else {
            return Ok(false);
        };
        // A method that uses `super` needs the literal as its home object
        // while it is made, which this path builds only at the end.
        let uses_super = obj.properties.iter().any(|prop| {
            matches!(prop, ObjectPropertyKind::ObjectProperty(p)
                if p.method && method_uses_super(&p.value))
        });
        if uses_super {
            return Ok(false);
        }
        for (prop, key) in obj.properties.iter().zip(&keys) {
            let ObjectPropertyKind::ObjectProperty(p) = prop else {
                unreachable!("every property was checked above");
            };
            self.compile_named_expr(&p.value, key)?;
            if p.method {
                self.mark_last_function_method();
            }
        }
        let i = self.consts.add_keys(&keys);
        self.emit1("OBJ_LITERAL", i as i64);
        Ok(true)
    }

    /// Mark the function just compiled as a concise method or accessor, which
    /// is not a constructor. A function's def is added after every function
    /// nested in it, so the method's own def is the last one.
    fn mark_last_function_method(&mut self) {
        if let Some(def) = self.functions.last_mut() {
            def.is_method = true;
        }
    }

    /// Make an object literal method, getter or setter that uses `super`, with
    /// the literal under construction as its home object. `keyed` says a
    /// computed key sits above the literal on the stack.
    fn compile_object_method(
        &mut self,
        value: &Expression<'_>,
        name: Option<String>,
        keyed: bool,
    ) -> R<()> {
        let Expression::FunctionExpression(func) = value else {
            return Err(Unsupported("object literal method value"));
        };
        let body = func.body.as_ref().ok_or(Unsupported("function body"))?;
        let index = self.compile_function(
            &func.params,
            FnBody::Block(body),
            name,
            false,
            func.r#async,
            func.generator,
        )?;
        self.emit1("MAKE_METHOD", ((index as i64) << 1) | i64::from(keyed));
        Ok(())
    }

    /// A directly initialized binding or field gives an anonymous function,
    /// arrow, or class its own name. Other expressions retain their own names.
    fn compile_named_expr(&mut self, value: &Expression<'_>, name: &str) -> R<()> {
        // Named evaluation sees through parentheses: `const k = (class {})`
        // names the class `k`.
        match strip_parens(value) {
            Expression::ClassExpression(class) if class.id.is_none() => {
                self.compile_class(class, Some(name), None)
            }
            Expression::FunctionExpression(func) if func.id.is_none() => {
                let body = func.body.as_ref().ok_or(Unsupported("function body"))?;
                let index = self.compile_function(
                    &func.params,
                    FnBody::Block(body),
                    Some(name.to_string()),
                    false,
                    func.r#async,
                    func.generator,
                )?;
                self.emit1("MAKE_FUNC", index as i64);
                Ok(())
            }
            Expression::ArrowFunctionExpression(arrow) => {
                let body = match &arrow.body {
                    ArrowFunctionBody::FunctionBody(body) => FnBody::Block(body),
                    _ => FnBody::Expr(arrow.get_expression().ok_or(Unsupported("arrow body"))?),
                };
                let index = self.compile_function(
                    &arrow.params,
                    body,
                    Some(name.to_string()),
                    true,
                    arrow.r#async,
                    false,
                )?;
                self.emit1("MAKE_FUNC", index as i64);
                Ok(())
            }
            _ => self.compile_expr(value),
        }
    }

    /// The value of a field with a computed key. An anonymous function, arrow
    /// or class value takes the key as its name, as V8's named evaluation
    /// does: the key is the initializer's first argument, loaded under the
    /// value so SET_FUNCTION_NAME or a keyed BUILD_CLASS reads it. A chunk
    /// that drops names keeps the empty name.
    fn compile_computed_field_value(&mut self, value: &Expression<'_>) -> R<()> {
        let inner = strip_parens(value);
        let anonymous_fn = matches!(inner, Expression::FunctionExpression(f) if f.id.is_none())
            || matches!(inner, Expression::ArrowFunctionExpression(_));
        let class = anonymous_class(inner);
        if !self.keep_names || !(anonymous_fn || class.is_some()) {
            return self.compile_named_expr(value, "");
        }
        self.emit1("LOAD_ARG", 0);
        match class {
            Some(class) => self.compile_class_named(class, None, None, true)?,
            None => {
                self.compile_expr(inner)?;
                self.emit1("SET_FUNCTION_NAME", 0);
            }
        }
        self.emit0("SWAP");
        self.emit0("POP");
        Ok(())
    }

    /// A field initializer is run with its receiver as `this` when the class is
    /// defined (static) or when an instance is allocated. Compiling it as its
    /// own function preserves closure capture, evaluation order and early TDZ.
    /// `name` is `None` for a computed key, which the runtime passes as the
    /// initializer's first argument.
    fn compile_field_initializer(
        &mut self,
        value: &Expression<'_>,
        name: Option<&str>,
    ) -> R<usize> {
        self.fns.push(FnState {
            code: Vec::new(),
            error_sites: Vec::new(),
            loops: Vec::new(),
            is_module_main: false,
            base_scope_index: self.scopes.len(),
            var_slots: Vec::new(),
            is_async: false,
            is_generator: false,
            handlers: Vec::new(),
            finally_floors: Vec::new(),
            pending_labels: Vec::new(),

            reads_args: false,
        });
        self.scopes.push(Scope::default());
        match name {
            Some(name) => self.compile_named_expr(value, name)?,
            None => self.compile_computed_field_value(value)?,
        }
        self.emit0("RETURN");
        let num_slots = self.scopes.last().expect("function scope").names.len();
        self.scopes.pop();
        let state = self.fns.pop().expect("field frame");
        Ok(self.add_function(FunctionDef {
            code: state.code,
            error_sites: state.error_sites,
            name: None,
            is_async: false,
            is_arrow: false,
            is_generator: false,
            num_params: 0,
            direct_params: 0,
            num_slots,
            args_unused: false,
            is_sloppy: false,
            is_method: false,
            source: None,
        }))
    }

    /// A `static { ... }` block runs once at class definition time with the
    /// class as `this`, in source order with the static fields. Compile it as a
    /// nullary function whose body is the block; `BUILD_CLASS` runs it and
    /// discards the result.
    fn compile_static_block(&mut self, stmts: &[Statement<'_>]) -> R<usize> {
        self.fns.push(FnState {
            code: Vec::new(),
            error_sites: Vec::new(),
            loops: Vec::new(),
            handlers: Vec::new(),
            finally_floors: Vec::new(),
            pending_labels: Vec::new(),

            reads_args: false,
            is_module_main: false,
            base_scope_index: self.scopes.len(),
            var_slots: Vec::new(),
            is_async: false,
            is_generator: false,
        });
        self.scopes.push(Scope::default());
        self.predeclare_vars(stmts)?;
        self.compile_scope_body(stmts, false)?;
        self.emit0("RETURN_UNDEF");
        let num_slots = self.scopes.last().expect("function scope").names.len();
        self.scopes.pop();
        let state = self.fns.pop().expect("static block frame");
        Ok(self.add_function(FunctionDef {
            code: state.code,
            error_sites: state.error_sites,
            name: None,
            is_async: false,
            is_arrow: false,
            is_generator: false,
            num_params: 0,
            direct_params: 0,
            num_slots,
            args_unused: false,
            is_sloppy: false,
            is_method: false,
            source: None,
        }))
    }

    /// Only public, non-derived classes enter the VM. The class descriptor
    /// holds function indices rather than values; BUILD_CLASS creates all
    /// methods and initializes the class binding before evaluating static fields.
    fn compile_class(
        &mut self,
        class: &Class<'_>,
        inferred_name: Option<&str>,
        bind: Option<i64>,
    ) -> R<()> {
        self.compile_class_named(class, inferred_name, bind, false)
    }

    /// Compile a class. `keyed` marks an anonymous class whose name is the
    /// property key on top of the stack, as under a computed object key: the
    /// runtime names it from that key before any static member runs.
    fn compile_class_named(
        &mut self,
        class: &Class<'_>,
        inferred_name: Option<&str>,
        bind: Option<i64>,
        keyed: bool,
    ) -> R<()> {
        // Every part of a class body is strict code, whatever the chunk is, so a
        // method called without a receiver keeps `this` undefined.
        let saved_strict = self.strict;
        self.strict = true;
        let result = self.compile_class_body(class, inferred_name, bind, keyed);
        self.strict = saved_strict;
        result
    }

    fn compile_class_body(
        &mut self,
        class: &Class<'_>,
        inferred_name: Option<&str>,
        bind: Option<i64>,
        keyed: bool,
    ) -> R<()> {
        if !class.decorators.is_empty() {
            return Err(Unsupported("decorated class"));
        }
        let has_super = class.heritage.is_some();
        let name = class
            .id
            .as_ref()
            .map_or(inferred_name.unwrap_or(""), |id| id.name.as_str());
        let mut constructor = None;
        let mut methods = Vec::new();
        let mut fields = Vec::new();
        let mut priv_names: Vec<String> = Vec::new();
        // Computed member keys, in source order. Each computed method or field
        // records an index into this list; the key expressions are evaluated at
        // class-definition time into one array that BUILD_CLASS_DYN reads.
        let mut computed_keys: Vec<&Expression<'_>> = Vec::new();
        // The class binding initializes before any method, field initializer
        // or static block can run, but after the heritage and computed keys,
        // so only reads from those can find it in its TDZ.
        let binding = bind.map(|addr| {
            (
                self.scopes.len() - 1 - (addr >> 16) as usize,
                (addr & 0xffff) as usize,
            )
        });
        if let Some(cell) = binding {
            self.tdz_init(cell, true);
        }
        for element in &class.body.body {
            match element {
                ClassElement::MethodDefinition(method) => {
                    if !method.decorators.is_empty() {
                        return Err(Unsupported("decorated class method"));
                    }
                    let body = method
                        .value
                        .body
                        .as_ref()
                        .ok_or(Unsupported("class method body"))?;
                    if let MethodDefinitionKind::Constructor = method.kind {
                        if constructor.is_some() || method.r#static {
                            return Err(Unsupported("class constructor kind"));
                        }
                        let saved = self.derived_ctor;
                        self.derived_ctor = has_super.then_some(self.fns.len() + 1);
                        constructor = Some(self.compile_function(
                            &method.value.params,
                            FnBody::Block(body),
                            None,
                            false,
                            false,
                            false,
                        )?);
                        self.derived_ctor = saved;
                    } else {
                        // A plain method, a getter, or a setter. All compile to a
                        // function; `kind` tells BUILD_CLASS whether to install a
                        // value or an accessor on the prototype or the class.
                        let kind = match method.kind {
                            MethodDefinitionKind::Method => "method",
                            MethodDefinitionKind::Get => "get",
                            MethodDefinitionKind::Set => "set",
                            MethodDefinitionKind::Constructor => unreachable!(),
                        };
                        // A private method or accessor is keyed by its `#name` in
                        // the class private env and brand-checked, not installed as
                        // a prototype property. A get and set that share one name
                        // reuse one env entry.
                        let private = if let PropertyKey::PrivateIdentifier(id) = &method.key {
                            Some(format!("#{}", id.name))
                        } else {
                            None
                        };
                        // A computed key is evaluated at class definition and read
                        // from the keys array by index. A computed getter or setter
                        // key works the same way; the runtime installs the accessor
                        // under the evaluated key, including a symbol key.
                        let (key, ckey) = if private.is_some() {
                            (serde_json::Value::Null, None)
                        } else if method.computed {
                            let ke = method
                                .key
                                .as_expression()
                                .ok_or(Unsupported("class method key expression"))?;
                            let idx = computed_keys.len();
                            computed_keys.push(ke);
                            (serde_json::Value::Null, Some(idx))
                        } else {
                            let k = static_key(&method.key)
                                .ok_or(Unsupported("non-static class method key"))?;
                            (serde_json::Value::String(k), None)
                        };
                        // A getter or setter is never async or generator (that is
                        // a syntax error), so only a plain method carries either
                        // flag; the body compiles through the same async and
                        // generator machinery a standalone function uses.
                        let index = self.compile_function(
                            &method.value.params,
                            FnBody::Block(body),
                            None,
                            false,
                            method.value.r#async,
                            method.value.generator,
                        )?;
                        let mut entry = json!({
                            "key": key,
                            "static": method.r#static,
                            "fn": index,
                            "kind": kind,
                        });
                        if let Some(idx) = ckey {
                            entry["ckey"] = json!(idx);
                        }
                        if let Some(pn) = private {
                            if !priv_names.contains(&pn) {
                                priv_names.push(pn.clone());
                            }
                            entry["priv"] = json!(pn);
                        }
                        methods.push(entry);
                    }
                }
                ClassElement::PropertyDefinition(field) => {
                    if !field.decorators.is_empty() {
                        return Err(Unsupported("decorated class field"));
                    }
                    // A private field lives in the class's per-name WeakMap, not
                    // as a string property. An instance field is keyed by the
                    // instance; a static field is keyed by the class object.
                    if let PropertyKey::PrivateIdentifier(id) = &field.key {
                        let pn = format!("#{}", id.name);
                        let initializer = match &field.value {
                            Some(value) => Some(self.compile_field_initializer(value, Some(&pn))?),
                            None => None,
                        };
                        priv_names.push(pn.clone());
                        fields.push(json!({
                            "key": null,
                            "static": field.r#static,
                            "priv": pn,
                            "fn": initializer,
                        }));
                        continue;
                    }
                    let (key, ckey, init_name) = if field.computed {
                        let ke = field
                            .key
                            .as_expression()
                            .ok_or(Unsupported("class field key expression"))?;
                        let idx = computed_keys.len();
                        computed_keys.push(ke);
                        // An anonymous function or class value takes the
                        // evaluated key as its name; the runtime passes the key
                        // to the initializer.
                        (serde_json::Value::Null, Some(idx), None)
                    } else {
                        let k = static_key(&field.key)
                            .ok_or(Unsupported("non-static class field key"))?;
                        (serde_json::Value::String(k.clone()), None, Some(k))
                    };
                    let initializer = match &field.value {
                        Some(value) => {
                            Some(self.compile_field_initializer(value, init_name.as_deref())?)
                        }
                        None => None,
                    };
                    let mut entry =
                        json!({"key": key, "static": field.r#static, "fn": initializer});
                    if let Some(idx) = ckey {
                        entry["ckey"] = json!(idx);
                    }
                    fields.push(entry);
                }
                ClassElement::StaticBlock(block) => {
                    let index = self.compile_static_block(&block.body)?;
                    fields.push(json!({"key": null, "static": true, "fn": index, "block": true}));
                }
                _ => return Err(Unsupported("class accessor or private member")),
            }
        }
        // Drop the class name too when nothing in the chunk observes a callable
        // name, so the decoded descriptor carries no original identifier and
        // `constructor.name` reads as the empty string.
        // V8 names a class in a private brand check by its own binding only,
        // so a name inferred from the context reads as `anonymous` there.
        let inferred_brand = class.id.is_none()
            && !name.is_empty()
            && self.keep_names
            && methods.iter().any(|m| m.get("priv").is_some());
        let mut descriptor = json!({
            "name": if self.keep_names { name } else { "" },
            "bind": bind,
            "ctor": constructor,
            "methods": methods,
            "fields": fields,
            "hasSuper": has_super,
            "privNames": priv_names,
        });
        if keyed && self.keep_names {
            descriptor["nk"] = json!(1);
        }
        if inferred_brand {
            descriptor["an"] = json!(1);
        }
        let index = self.consts.add_class(descriptor);
        // Push the superclass value (null for a non-derived class) first, since a
        // class heritage evaluates before the body's computed keys, for
        // BUILD_CLASS to pop.
        if let Some(cell) = binding {
            self.tdz_init(cell, false);
        }
        match class.heritage.as_ref() {
            Some(heritage) => {
                self.compile_expr(&heritage.expression)?;
            }
            None => self.emit0("PUSH_NULL"),
        }
        if computed_keys.is_empty() {
            self.emit1("BUILD_CLASS", index as i64);
        } else {
            // Evaluate each computed key in source order into one array on top of
            // the superclass; BUILD_CLASS_DYN pops the array, then the superclass.
            self.emit0("ARR_EMPTY");
            // Each key converts to a property key before the next evaluates.
            for key_expr in &computed_keys {
                self.compile_expr(key_expr)?;
                self.emit0("TO_PROPERTY_KEY");
                self.emit0("ARR_APPEND");
            }
            self.emit1("BUILD_CLASS_DYN", index as i64);
        }
        if let Some(cell) = binding {
            self.tdz_init(cell, true);
        }
        Ok(())
    }

    /// Compile an anonymous `export default` declaration onto the stack. Named
    /// function and class defaults are root bindings handled by the main body's
    /// declaration pass. Every other form is an expression.
    fn compile_export_default(&mut self, decl: &ExportDefaultDeclarationKind<'_>) -> R<()> {
        match decl {
            ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                let fb = func
                    .body
                    .as_ref()
                    .ok_or(Unsupported("function without a body"))?;
                let name = func.id.as_ref().map(|id| id.name.as_str().to_string());
                let idx = self.compile_function(
                    &func.params,
                    FnBody::Block(fb),
                    name,
                    false,
                    func.r#async,
                    func.generator,
                )?;
                self.emit1("MAKE_FUNC", idx as i64);
                Ok(())
            }
            ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                // A named default class binds its own name in a wrapper scope for
                // self-reference, the same as a named class expression.
                if let Some(id) = &class.id {
                    self.open_scope();
                    let slot = self.add_local(id.name.as_str());
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 2);
                    self.compile_class(class, None, Some(pack_addr(0, slot)))?;
                    self.close_scope();
                } else {
                    self.compile_class(class, None, None)?;
                }
                Ok(())
            }
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {
                Err(Unsupported("export default interface"))
            }
            _ => {
                let expr = decl
                    .as_expression()
                    .ok_or(Unsupported("export default declaration"))?;
                self.compile_expr(expr)
            }
        }
    }

    /// Annex B.3.2.1 for a sloppy function: each block-level function the
    /// function's own `var` could also name gets that `var`, `undefined` until
    /// the declaration evaluates. A parameter keeps its value and blocks the
    /// copy, a `var` or top-level function of the same name is shared, and
    /// `arguments` keeps the arguments object until the copy replaces it.
    fn predeclare_annex_b(
        &mut self,
        params: &FormalParameters<'_>,
        stmts: &[Statement<'_>],
        is_arrow: bool,
    ) -> R<()> {
        let mut blocked = Vec::new();
        for param in &params.items {
            collect_pattern_names(&param.pattern, &mut blocked)?;
        }
        if let Some(rest) = &params.rest {
            collect_pattern_names(&rest.rest.argument, &mut blocked)?;
        }
        for statement in stmts {
            collect_lexical_names(statement, &mut blocked)?;
        }
        for (start, name) in annex_b_functions(stmts, blocked)? {
            if name == "arguments" {
                if is_arrow {
                    return Err(Unsupported("block function named arguments in an arrow"));
                }
            } else if !self
                .scopes
                .last()
                .expect("base scope")
                .names
                .contains(&name)
            {
                let slot = self.add_local(&name);
                self.emit1("DECLARE_SLOT", (slot as i64) << 2);
            }
            self.annex_b.insert(start);
        }
        Ok(())
    }

    /// Evaluate an Annex B block function declaration: copy the block binding
    /// the hoist pass made to the function's `var` of the same name, or in a
    /// classic script's top level to the global `var`, with a sloppy write.
    fn emit_annex_b_copy(&mut self, name: &str) -> R<()> {
        let (depth, slot) = self
            .resolve(name)
            .ok_or(Unsupported("block function binding"))?;
        let frame = self.fns.last().expect("frame");
        if frame.is_module_main {
            if self.classic.is_none() {
                return Err(Unsupported("block function var outside a function"));
            }
            self.emit1("LOAD_SLOT", pack_addr(depth, slot));
            let i = self.consts.add_str(name);
            self.note_global(name, GLOBAL_WRITE);
            self.emit1("STORE_GLOBAL", i as i64);
            self.emit0("POP");
            return Ok(());
        }
        let base = frame.base_scope_index;
        // `arguments` without a slot is never read, so its copy is dropped.
        let Some(var_slot) = self.scopes[base].names.iter().position(|n| n == name) else {
            return Ok(());
        };
        self.emit1("LOAD_SLOT", pack_addr(depth, slot));
        let var_depth = self.scopes.len() - 1 - base;
        self.emit1("STORE_SLOT", pack_addr(var_depth, var_slot));
        self.emit0("POP");
        Ok(())
    }

    fn predeclare_vars(&mut self, stmts: &[Statement<'_>]) -> R<()> {
        let mut var_names = Vec::new();
        collect_function_vars(stmts, &mut var_names)?;
        for name in var_names {
            let local_name = self.current_scope_name(&name);
            let existing = self
                .scopes
                .last()
                .expect("base scope")
                .names
                .iter()
                .position(|n| n == local_name);
            // A new var slot needs no DECLARE_SLOT. Every caller runs this in
            // the prologue of a scope the runtime has just built (a function's
            // root scope, its parameter-expression var scope, the main, a
            // static block), where an unwritten slot already reads undefined,
            // and the slot is new, so no earlier instruction addresses it.
            // Emscripten glue hoists a few vars per import call, and these
            // were about 7 of its 115 instructions.
            let slot = match existing {
                Some(slot) => slot,
                None => self.add_local(&name),
            };
            self.fns
                .last_mut()
                .expect("frame")
                .var_slots
                .push((name, slot));
        }
        Ok(())
    }

    /// Compile a statement list in the current scope: declare its lexical slots
    /// (TDZ cells) and hoist its function declarations, then compile the
    /// statements in order. `top_level` is true only for the module body, where
    /// the last expression statement sets the module completion value.
    fn compile_scope_body(&mut self, stmts: &[Statement<'_>], top_level: bool) -> R<()> {
        // An opaque-predicate dead branch at the body entry (--vm-harden). The
        // guard is net-zero and never taken, so it is safe before any
        // statement and the deriver never walks back into it.
        if self.harden {
            self.emit_opaque_guard();
        }
        // A classic script's top level binds into the global environment, not
        // into slots: the native wrapper declares every name, so nothing here
        // allocates a slot for a top-level declaration.
        let global_top = top_level && self.classic.is_some();
        // Declare lexical slots and collect function declarations to hoist.
        let mut hoisted: Vec<(usize, &Function<'_>)> = Vec::new();
        let mut hoisted_global: Vec<&Function<'_>> = Vec::new();
        for stmt in stmts {
            match stmt {
                Statement::VariableDeclaration(decl) => {
                    if decl.kind == VariableDeclarationKind::Var {
                        // Var bindings live in the function base scope and
                        // were instantiated before the body is evaluated.
                        continue;
                    }
                    let kind = lexical_kind(decl.kind)?;
                    if global_top {
                        continue;
                    }
                    for d in &decl.declarations {
                        let mut names = Vec::new();
                        collect_pattern_names(&d.id, &mut names)?;
                        for name in names {
                            let slot = self.add_local(&name);
                            self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                        }
                    }
                }
                Statement::FunctionDeclaration(_) | Statement::LabeledStatement(_)
                    if global_top && labeled_function(stmt).is_some() =>
                {
                    hoisted_global.push(labeled_function(stmt).expect("checked"));
                }
                Statement::FunctionDeclaration(_) | Statement::LabeledStatement(_)
                    if labeled_function(stmt).is_some() =>
                {
                    let func = labeled_function(stmt).expect("checked");
                    let name = func
                        .id
                        .as_ref()
                        .ok_or(Unsupported("function declaration without a name"))?
                        .name
                        .as_str()
                        .to_string();
                    let local_name = self.current_scope_name(&name);
                    let slot = self
                        .scopes
                        .last()
                        .expect("scope")
                        .names
                        .iter()
                        .position(|existing| existing == local_name)
                        .unwrap_or_else(|| self.add_local(&name));
                    hoisted.push((slot, func));
                }
                // A classic script's top-level class binds a global lexical name,
                // which the native wrapper declares, so it takes no slot here.
                Statement::ClassDeclaration(_) if top_level && self.classic.is_some() => {}
                Statement::ClassDeclaration(class) => {
                    let name = class
                        .id
                        .as_ref()
                        .ok_or(Unsupported("anonymous class declaration"))?;
                    let slot = self.add_local(name.name.as_str());
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
                }
                Statement::ExportDefaultDeclaration(ex) if top_level => match &ex.declaration {
                    // A named default function has a module binding and hoists
                    // like any other function declaration.
                    ExportDefaultDeclarationKind::FunctionDeclaration(func)
                        if func.id.is_some() =>
                    {
                        let name = func.id.as_ref().expect("named default function");
                        let name = name.name.as_str().to_string();
                        let local_name = self.current_scope_name(&name);
                        let slot = self
                            .scopes
                            .last()
                            .expect("scope")
                            .names
                            .iter()
                            .position(|existing| existing == local_name)
                            .unwrap_or_else(|| self.add_local(&name));
                        hoisted.push((slot, func));
                        self.exports.push("default".to_string());
                        self.export_writes.push((name, "default".to_string()));
                    }
                    // A named default class has a module binding in TDZ until
                    // its declaration evaluates, in addition to the class's own
                    // name used by its methods.
                    ExportDefaultDeclarationKind::ClassDeclaration(class) if class.id.is_some() => {
                        let name = class.id.as_ref().expect("named default class");
                        let name = name.name.as_str().to_string();
                        let slot = self.add_local(&name);
                        self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
                        self.exports.push("default".to_string());
                        self.export_writes.push((name, "default".to_string()));
                    }
                    _ => {}
                },
                Statement::ExportDeclaration(ex) if top_level => match &ex.declaration {
                    // `export function h() {}` hoists like a plain function
                    // declaration and records `h` as an export the wrapper writes
                    // back after the body runs.
                    Declaration::FunctionDeclaration(func) => {
                        let name = func
                            .id
                            .as_ref()
                            .ok_or(Unsupported("export function without a name"))?
                            .name
                            .as_str()
                            .to_string();
                        let slot = self
                            .scopes
                            .last()
                            .expect("scope")
                            .names
                            .iter()
                            .position(|existing| existing == &name)
                            .unwrap_or_else(|| self.add_local(&name));
                        hoisted.push((slot, func));
                        self.exports.push(name.clone());
                        self.export_writes.push((name.clone(), name));
                    }
                    // `export class C {}` declares its slot here and compiles into
                    // it in the statement pass, like a plain class declaration.
                    Declaration::ClassDeclaration(class) => {
                        let name = class
                            .id
                            .as_ref()
                            .ok_or(Unsupported("anonymous class declaration"))?
                            .name
                            .as_str()
                            .to_string();
                        let slot = self.add_local(&name);
                        self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
                        self.exports.push(name.clone());
                        self.export_writes.push((name.clone(), name));
                    }
                    _ => {
                        let decl = export_const_declaration(ex)?;
                        let kind = lexical_kind(decl.kind)?;
                        // `export const { a, b: [c] } = o` exports every leaf.
                        for d in &decl.declarations {
                            let mut names = Vec::new();
                            collect_pattern_names(&d.id, &mut names)?;
                            for name in names {
                                let slot = self.add_local(&name);
                                self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                                self.exports.push(name.clone());
                                self.export_writes.push((name.clone(), name));
                            }
                        }
                    }
                },
                _ => {}
            }
        }
        // Define the hoisted functions into their slots (they are callable before
        // their textual position, and a function can reference itself).
        for (slot, func) in hoisted {
            let name = func.id.as_ref().map(|id| id.name.as_str().to_string());
            let fb = func
                .body
                .as_ref()
                .ok_or(Unsupported("function without a body"))?;
            let idx = self.compile_function(
                &func.params,
                FnBody::Block(fb),
                name,
                false,
                func.r#async,
                func.generator,
            )?;
            self.emit1("MAKE_FUNC", idx as i64);
            self.emit1("DEF_FUNC_SLOT", slot as i64);
        }
        // A classic script's top-level function is a global object property the
        // wrapper's native stub declared. Store each closure there before any
        // statement runs, in source order, so a repeated name keeps the last.
        for func in hoisted_global {
            let name = func
                .id
                .as_ref()
                .ok_or(Unsupported("function declaration without a name"))?
                .name
                .as_str()
                .to_string();
            let fb = func
                .body
                .as_ref()
                .ok_or(Unsupported("function without a body"))?;
            let idx = self.compile_function(
                &func.params,
                FnBody::Block(fb),
                Some(name.clone()),
                false,
                func.r#async,
                func.generator,
            )?;
            self.emit1("MAKE_FUNC", idx as i64);
            let i = self.consts.add_str(&name);
            self.note_global(&name, GLOBAL_WRITE | GLOBAL_DEFINE);
            self.emit1("DEFINE_GLOBAL_FUNC", i as i64);
        }
        // A scope that declares `using` disposes its resources when it exits by
        // any path, so its statements run inside a finally region.
        let using = scope_using(stmts);
        let using_site = using.map(|_| self.begin_using());
        // Statements in order. Function declarations are already defined, and so
        // is an exported function declaration, which was hoisted above.
        for stmt in stmts {
            if let Some(func) = labeled_function(stmt) {
                if self.annex_b.contains(&func.span.start) {
                    let name = func.id.as_ref().expect("an Annex B function is named");
                    self.emit_annex_b_copy(name.name.as_str())?;
                }
                continue;
            }
            if let Statement::ExportDeclaration(ex) = stmt {
                if matches!(&ex.declaration, Declaration::FunctionDeclaration(_)) {
                    continue;
                }
            }
            if let Statement::ExportDefaultDeclaration(ex) = stmt {
                if matches!(
                    &ex.declaration,
                    ExportDefaultDeclarationKind::FunctionDeclaration(func) if func.id.is_some()
                ) {
                    continue;
                }
            }
            self.compile_statement(stmt, top_level)?;
        }
        if let (Some(site), Some(is_async)) = (using_site, using) {
            self.end_using(site, is_async);
        }
        Ok(())
    }

    /// Open the region a scope's `using` resources live in: a hidden resource
    /// list in the current scope (its DisposeCapability) and a finally handler
    /// over what follows, so every exit runs [`Self::end_using`]'s disposal.
    /// Returns the PUSH_FINALLY site to patch.
    fn begin_using(&mut self) -> usize {
        let list = self.add_local(USING_LIST);
        self.emit1("DECLARE_SLOT", (list as i64) << 2);
        self.emit0("ARR_EMPTY");
        self.emit1("INIT_SLOT", pack_addr(0, list));
        let site = self.emit_jump("PUSH_FINALLY");
        self.push_handler(HandlerKind::Finally {
            scope_depth: self.scopes.len(),
        });
        site
    }

    /// Close the region [`Self::begin_using`] opened, in the same scope: the
    /// finally body runs DisposeResources over the list. With an `await using`
    /// in the scope, DISPOSE stops at each await DisposeResources performs and
    /// pushes true; the loop awaits the value it hands over (`DISPOSE 2`) and
    /// calls it again, and a rejection lands in a catch that folds the error in
    /// (`DISPOSE 1`) and goes on. DISPOSE throws the combined error itself;
    /// otherwise END_FINALLY replays the scope's own completion.
    fn end_using(&mut self, site: usize, is_async: bool) {
        self.emit0("POP_HANDLER");
        self.pop_handler();
        self.emit0("PUSH_COMPLETION_NORMAL");
        self.patch_here(site);
        let floor = self.fns.last().expect("frame").loops.len();
        self.fns
            .last_mut()
            .expect("frame")
            .finally_floors
            .push(floor);
        let (depth, slot) = self
            .resolve(USING_LIST)
            .expect("a using scope has its list");
        let list = pack_addr(depth, slot);
        if is_async {
            let again = self.code_len();
            self.emit1("LOAD_SLOT", list);
            self.emit1("DISPOSE", 0);
            let test = self.code_len();
            let done = self.emit_jump("JMP_IF_FALSE");
            let rejected = self.emit_jump("PUSH_HANDLER");
            self.push_handler(HandlerKind::Catch);
            self.emit1("LOAD_SLOT", list);
            self.emit1("DISPOSE", 2);
            self.emit_await();
            self.emit0("POP_HANDLER");
            self.pop_handler();
            self.emit0("POP");
            self.emit1("JMP", again as i64);
            self.patch_here(rejected);
            self.emit1("LOAD_SLOT", list);
            self.emit1("DISPOSE", 1);
            self.emit1("JMP", test as i64);
            self.patch_here(done);
        } else {
            self.emit1("LOAD_SLOT", list);
            self.emit1("DISPOSE", 0);
            self.emit0("POP");
        }
        self.fns.last_mut().expect("frame").finally_floors.pop();
        let end = self.emit_jump("END_FINALLY");
        self.patch_here(end);
    }

    /// Open an iteration's `using` region and bind the value held in slot
    /// `held` to the head binding `slot`, both in the current scope, through
    /// AddDisposableResource. Returns the site [`Self::end_using`] patches.
    fn bind_using_value(&mut self, is_async: bool, (slot, held): (usize, usize)) -> usize {
        let site = self.begin_using();
        let (depth, list) = self.resolve(USING_LIST).expect("begin_using declared it");
        self.emit1("LOAD_SLOT", pack_addr(depth, list));
        self.emit1("LOAD_SLOT", pack_addr(0, held));
        self.emit1("USING_ADD", i64::from(is_async));
        self.emit1("INIT_SLOT", pack_addr(0, slot));
        site
    }

    /// Bind the `using` or `await using` declarators of `decl`, each into its
    /// declared slot after AddDisposableResource puts it on the nearest
    /// resource list.
    fn compile_using_bindings(&mut self, decl: &oxc_ast::ast::VariableDeclaration<'_>) -> R<()> {
        let hint = i64::from(decl.kind == VariableDeclarationKind::AwaitUsing);
        let (depth, slot) = self
            .resolve(USING_LIST)
            .ok_or(Unsupported("using declaration outside a scope"))?;
        let list = pack_addr(depth, slot);
        for d in &decl.declarations {
            let id = binding_identifier(&d.id)?;
            let name = id.name.as_str();
            self.emit1("LOAD_SLOT", list);
            match &d.init {
                Some(init) => self.compile_named_expr(init, name)?,
                None => self.emit0("PUSH_UNDEF"),
            }
            self.emit1("USING_ADD", hint);
            let (depth, slot) = self
                .resolve(name)
                .ok_or(Unsupported("binding not declared in its scope"))?;
            self.emit1("INIT_SLOT", pack_addr(depth, slot));
        }
        Ok(())
    }

    // ---- statements ----

    fn compile_statement(&mut self, stmt: &Statement<'_>, top_level: bool) -> R<()> {
        match stmt {
            // The native ESM wrapper keeps static imports and supplies their
            // live bindings to this VM frame as read-only globals.
            Statement::ImportDeclaration(_) if top_level => Ok(()),
            // Reexports have no local bindings or executable body. Native ESM
            // linking remains responsible for their live export bindings.
            Statement::ExportAllDeclaration(_) if top_level => Ok(()),
            Statement::ExportFromDeclaration(_) if top_level => Ok(()),
            // A local `export const <bindings>` compiles its declaration here;
            // the slot was declared in the hoist pass and the name recorded for
            // the wrapper. The main emits EXPORT_BINDING for each at the end.
            Statement::ExportDeclaration(ex) if top_level => match &ex.declaration {
                // The exported function was already defined in the hoist pass.
                Declaration::FunctionDeclaration(_) => Ok(()),
                // `export class C {}`: compile into the slot declared in the hoist
                // pass, like a plain class declaration.
                Declaration::ClassDeclaration(class) => {
                    let name = class
                        .id
                        .as_ref()
                        .ok_or(Unsupported("anonymous class declaration"))?;
                    let (depth, slot) = self
                        .resolve(name.name.as_str())
                        .ok_or(Unsupported("class binding"))?;
                    self.compile_class(class, None, Some(pack_addr(depth, slot)))?;
                    self.emit0("POP");
                    Ok(())
                }
                _ => {
                    let decl = export_const_declaration(ex)?;
                    for d in &decl.declarations {
                        let init = d
                            .init
                            .as_ref()
                            .ok_or(Unsupported("export const without an initializer"))?;
                        let BindingPattern::BindingIdentifier(id) = &d.id else {
                            // The hoist pass declared a slot for every leaf.
                            self.compile_declared(init, &d.id, BindMode::Lexical)?;
                            continue;
                        };
                        let (_, slot) = self
                            .resolve(id.name.as_str())
                            .ok_or(Unsupported("export binding not declared"))?;
                        self.compile_named_expr(init, id.name.as_str())?;
                        self.emit1("INIT_SLOT", pack_addr(0, slot));
                    }
                    Ok(())
                }
            },
            Statement::EmptyStatement(_) => Ok(()),
            Statement::ExpressionStatement(s) => {
                if top_level {
                    self.compile_expr(&s.expression)?;
                } else {
                    self.compile_expr_discard(&s.expression)?;
                }
                if top_level {
                    // The last top-level expression statement sets the module
                    // completion value, which `run()` returns.
                    self.emit0("SET_COMPLETION");
                } else {
                    self.emit0("POP");
                }
                Ok(())
            }
            Statement::VariableDeclaration(decl) => {
                if decl.kind == VariableDeclarationKind::Var {
                    for d in &decl.declarations {
                        match &d.id {
                            BindingPattern::BindingIdentifier(id) => {
                                if let Some(init) = &d.init {
                                    self.compile_var_init(id.name.as_str(), init)?;
                                }
                            }
                            _ => {
                                let init = d.init.as_ref().ok_or(Unsupported(
                                    "destructuring var without an initializer",
                                ))?;
                                self.compile_declared(init, &d.id, BindMode::Var)?;
                            }
                        }
                    }
                    return Ok(());
                }
                if decl.kind.is_using() {
                    return self.compile_using_bindings(decl);
                }
                let kind = lexical_kind(decl.kind)?;
                if top_level && self.classic.is_some() {
                    // A classic top-level `let`/`const` binds in the global
                    // declarative record. Evaluate each value and yield it to
                    // the native declaration that initializes the binding.
                    let is_const = kind == 2;
                    for d in &decl.declarations {
                        match &d.id {
                            BindingPattern::BindingIdentifier(id) => {
                                match &d.init {
                                    Some(init) => {
                                        self.compile_named_expr(init, id.name.as_str())?
                                    }
                                    None => self.emit0("PUSH_UNDEF"),
                                }
                                self.emit_global_lexical_init(id.name.as_str(), is_const);
                            }
                            _ => {
                                let init = d.init.as_ref().ok_or(Unsupported(
                                    "destructuring binding without an initializer",
                                ))?;
                                self.compile_declared(
                                    init,
                                    &d.id,
                                    BindMode::GlobalLexical(is_const),
                                )?;
                            }
                        }
                    }
                    return Ok(());
                }
                for d in &decl.declarations {
                    let id = match &d.id {
                        BindingPattern::BindingIdentifier(id) => id,
                        _ => {
                            let init = d.init.as_ref().ok_or(Unsupported(
                                "destructuring binding without an initializer",
                            ))?;
                            self.compile_declared(init, &d.id, BindMode::Lexical)?;
                            continue;
                        }
                    };
                    let (depth, slot) = self
                        .resolve(id.name.as_str())
                        .ok_or(Unsupported("binding not declared in its scope"))?;
                    debug_assert_eq!(depth, 0, "a declaration initializes a current-scope slot");
                    match &d.init {
                        Some(init) => self.compile_named_expr(init, id.name.as_str())?,
                        None => self.emit0("PUSH_UNDEF"),
                    }
                    self.emit1("INIT_SLOT", pack_addr(0, slot));
                }
                Ok(())
            }
            Statement::BlockStatement(b) => self.compile_block(&b.body),
            Statement::ClassDeclaration(class) if top_level && self.classic.is_some() => {
                // A classic top-level class binds a mutable global lexical name
                // the native wrapper declares. Its body sees its own immutable
                // inner binding, as a named class expression does, so build it
                // in a scope holding that binding and yield the class value to
                // the native declaration.
                let name = class
                    .id
                    .as_ref()
                    .ok_or(Unsupported("anonymous class declaration"))?
                    .name
                    .as_str()
                    .to_string();
                self.open_scope();
                let slot = self.add_local(&name);
                self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 2);
                self.compile_class(class, None, Some(pack_addr(0, slot)))?;
                self.close_scope();
                self.emit_global_lexical_init(&name, false);
                Ok(())
            }
            Statement::ClassDeclaration(class) => {
                let name = class
                    .id
                    .as_ref()
                    .ok_or(Unsupported("anonymous class declaration"))?;
                let (depth, slot) = self
                    .resolve(name.name.as_str())
                    .ok_or(Unsupported("class binding"))?;
                self.compile_class(class, None, Some(pack_addr(depth, slot)))?;
                self.emit0("POP");
                Ok(())
            }
            Statement::IfStatement(s) => self.compile_if(s),
            Statement::WhileStatement(s) => self.compile_while(&s.test, &s.body, None),
            Statement::DoWhileStatement(s) => self.compile_do_while(&s.body, &s.test, None),
            Statement::ForStatement(s) => self.compile_for(s, None),
            Statement::ForOfStatement(s) if !s.r#await => {
                self.compile_iterated(&s.left, &s.right, &s.body, false, None)
            }
            Statement::ForInStatement(s) => {
                self.compile_iterated(&s.left, &s.right, &s.body, true, None)
            }
            Statement::SwitchStatement(s) => self.compile_switch(s, None),
            Statement::LabeledStatement(s) => self.compile_labeled(s),
            Statement::TryStatement(s) => self.compile_try(s),
            Statement::ThrowStatement(s) => {
                self.compile_expr(&s.argument)?;
                self.emit0("THROW");
                Ok(())
            }
            Statement::ReturnStatement(s) => {
                if self.fns.last().expect("frame").is_module_main {
                    return Err(Unsupported("return at the top level"));
                }
                match &s.argument {
                    Some(arg) => {
                        self.compile_expr(arg)?;
                        // An async generator awaits `return expr` in its body,
                        // before any finally runs, so a rejection is catchable
                        // there; the driver then settles the request directly.
                        let frame = self.fns.last().expect("frame");
                        if frame.is_async && frame.is_generator {
                            self.emit_await();
                        }
                    }
                    None => self.emit0("PUSH_UNDEF"),
                }
                // The runtime's doReturn closes every open for-of iterator as it
                // unwinds the handler stack, interleaved with any finally it
                // crosses, so no iterator close is emitted inline here.
                self.emit0("RETURN");
                Ok(())
            }
            Statement::BreakStatement(s) => match &s.label {
                Some(l) => self.emit_break_label(l.name.as_str()),
                None => self.emit_break(),
            },
            Statement::ContinueStatement(s) => match &s.label {
                Some(l) => self.emit_continue_label(l.name.as_str()),
                None => self.emit_continue(),
            },
            // Only sloppy code reaches here, with `if (x) function f() {}`,
            // which declares `f` as a block holding the declaration would
            // (Annex B.3.4).
            Statement::FunctionDeclaration(_) => self.compile_block(std::slice::from_ref(stmt)),
            // A local `export { a, b as c }` list. The specifiers name bindings
            // already declared in this module; record each as a deferred export
            // writeback that the main emits at the end, mapping the local binding
            // to its public name. A re-export (`export { x } from 'm'`) is a
            // separate statement the native wrapper keeps; this arm is only the
            // local list, which carries no `source`.
            Statement::ExportNamedDeclaration(decl) if top_level => {
                if decl.export_kind != ImportOrExportKind::Value {
                    // `export type { T }` emits nothing at runtime.
                    return Ok(());
                }
                for spec in &decl.specifiers {
                    if spec.export_kind != ImportOrExportKind::Value {
                        continue;
                    }
                    let local = module_export_name(&spec.local)?;
                    let public = module_export_name(&spec.exported)?;
                    self.exports.push(public.to_string());
                    self.export_writes
                        .push((local.to_string(), public.to_string()));
                }
                Ok(())
            }
            // `export default <expr|function|class>`. A named function was
            // hoisted above. A named class initializes its root binding here.
            // Every other form writes the `default` export immediately.
            Statement::ExportDefaultDeclaration(ex) if top_level => match &ex.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(func) if func.id.is_some() => {
                    Ok(())
                }
                ExportDefaultDeclarationKind::ClassDeclaration(class) if class.id.is_some() => {
                    let name = class.id.as_ref().expect("named default class");
                    let (depth, outer_slot) = self
                        .resolve(name.name.as_str())
                        .ok_or(Unsupported("default class binding"))?;
                    // The outer module binding is mutable, but methods capture a
                    // separate immutable class-name binding. Build with that inner
                    // binding in scope, then initialize the outer binding with the
                    // class value left on the stack.
                    self.open_scope();
                    let inner_slot = self.add_local(name.name.as_str());
                    self.emit1("DECLARE_SLOT", ((inner_slot as i64) << 2) | 2);
                    self.compile_class(class, None, Some(pack_addr(0, inner_slot)))?;
                    self.close_scope();
                    self.emit1("INIT_SLOT", pack_addr(depth, outer_slot));
                    Ok(())
                }
                _ => {
                    self.compile_export_default(&ex.declaration)?;
                    let idx = self.consts.add_str("default");
                    self.emit1("EXPORT_BINDING", idx as i64);
                    self.exports.push("default".to_string());
                    Ok(())
                }
            },
            Statement::ForOfStatement(s) => {
                // An async generator also suspends across its for-await
                // iterator close. The compiler's finally closure is resumable
                // by the async generator driver through await/yield.
                self.compile_for_await(&s.left, &s.right, &s.body, None)
            }
            Statement::WithStatement(_) => Err(Unsupported("with statement outside the subset")),
            Statement::DebuggerStatement(_) => {
                self.emit0("DEBUGGER");
                Ok(())
            }
            _ => Err(Unsupported("statement outside the subset")),
        }
    }

    fn compile_block(&mut self, stmts: &[Statement<'_>]) -> R<()> {
        let needs_scope = block_needs_scope(stmts);
        if needs_scope {
            self.open_scope();
        }
        self.compile_scope_body(stmts, false)?;
        if needs_scope {
            self.close_scope();
        }
        Ok(())
    }

    fn compile_try(&mut self, stmt: &TryStatement<'_>) -> R<()> {
        // Generator frames keep their handler stack across yield and await.
        // Consumer return/throw uses the same unwind machinery in the sync
        // and async drivers, and async finally bodies may suspend again.
        let catch = stmt.handler.as_ref();
        let finalizer = stmt.finalizer.as_ref();
        if catch.is_none() && finalizer.is_none() {
            return Err(Unsupported("try without catch or finally"));
        }
        // A break/continue/return that escapes the try is routed by emit_break,
        // emit_continue, and doReturn: a catch it crosses is popped, a finally it
        // crosses runs first (through ABRUPT_JUMP). The compile-time handler
        // stack below mirrors the runtime handlers so those jumps know what they
        // cross.

        // `finally` pushes a handler that stays live through the body and the
        // catch, so an abrupt completion routes its completion record through
        // the finally block before leaving.
        let try_scope_depth = self.scopes.len();
        let finally_handler = finalizer.map(|_| self.emit_jump("PUSH_FINALLY"));
        if finalizer.is_some() {
            self.push_handler(HandlerKind::Finally {
                scope_depth: try_scope_depth,
            });
        }

        if let Some(catch) = catch {
            let catch_target = self.emit_jump("PUSH_HANDLER");
            self.push_handler(HandlerKind::Catch);
            self.compile_block(&stmt.block.body)?;
            self.emit0("POP_HANDLER");
            self.pop_handler();
            let after_catch = self.emit_jump("JMP");
            self.patch_here(catch_target);

            // The handler enters after unwinding the try block. An exception is
            // left on the stack, ready to initialize the optional catch binding.
            self.open_scope();
            if let Some(parameter) = &catch.param {
                if let BindingPattern::BindingIdentifier(name) = &parameter.pattern {
                    let slot = self.add_local(name.name.as_str());
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
                    self.emit1("INIT_SLOT", pack_addr(0, slot));
                } else {
                    // `catch ({ errors: [first] })`: the parameter's names are
                    // mutable bindings of the catch scope, initialized from the
                    // thrown value as a `let` pattern would be, so a default
                    // that reads a later name still hits its TDZ.
                    self.declare_pattern_slots(&parameter.pattern, 1)?;
                    let source = PatternSource::internal(".catch", false);
                    self.destructure_binding(&parameter.pattern, BindMode::Lexical, &source)?;
                }
            } else {
                self.emit0("POP");
            }
            self.compile_scope_body(&catch.body.body, false)?;
            self.close_scope();
            self.patch_here(after_catch);
        } else {
            self.compile_block(&stmt.block.body)?;
        }

        if let (Some(finally_handler), Some(finalizer)) = (finally_handler, finalizer) {
            // Normal completion: drop the finally handler, record a normal
            // completion, and fall into the finally body. An abrupt completion
            // jumped here with its own record already pushed.
            self.emit0("POP_HANDLER");
            self.pop_handler();
            self.emit0("PUSH_COMPLETION_NORMAL");
            self.patch_here(finally_handler);
            let floor = self.fns.last().expect("frame").loops.len();
            self.fns
                .last_mut()
                .expect("frame")
                .finally_floors
                .push(floor);
            self.compile_block(&finalizer.body)?;
            self.fns.last_mut().expect("frame").finally_floors.pop();
            let end = self.emit_jump("END_FINALLY");
            self.patch_here(end);
        }
        Ok(())
    }

    fn compile_if(&mut self, s: &IfStatement<'_>) -> R<()> {
        self.compile_expr(&s.test)?;
        let to_else = self.emit_jump("JMP_IF_FALSE");
        self.compile_statement(&s.consequent, false)?;
        if let Some(alt) = &s.alternate {
            let to_end = self.emit_jump("JMP");
            self.patch_here(to_else);
            self.compile_statement(alt, false)?;
            self.patch_here(to_end);
        } else {
            self.patch_here(to_else);
        }
        Ok(())
    }

    fn compile_while(
        &mut self,
        test: &Expression<'_>,
        body: &Statement<'_>,
        label: Option<&str>,
    ) -> R<()> {
        let l_top = self.code_len();
        let depth = self.scopes.len();
        self.push_loop(depth, depth, false, label);
        self.compile_expr(test)?;
        let exit = self.emit_jump("JMP_IF_FALSE");
        self.compile_statement(body, false)?;
        self.emit1("JMP", l_top as i64);
        let l_end = self.code_len();
        self.patch_to(exit, l_end);
        let lp = self.pop_loop();
        self.patch_all(&lp.break_sites, l_end);
        self.patch_all(&lp.continue_sites, l_top);
        Ok(())
    }

    fn compile_do_while(
        &mut self,
        body: &Statement<'_>,
        test: &Expression<'_>,
        label: Option<&str>,
    ) -> R<()> {
        let l_top = self.code_len();
        let depth = self.scopes.len();
        self.push_loop(depth, depth, false, label);
        self.compile_statement(body, false)?;
        let l_cont = self.code_len();
        self.compile_expr(test)?;
        self.emit1("JMP_IF_TRUE", l_top as i64);
        let l_end = self.code_len();
        let lp = self.pop_loop();
        self.patch_all(&lp.break_sites, l_end);
        self.patch_all(&lp.continue_sites, l_cont);
        Ok(())
    }

    fn compile_for(&mut self, s: &ForStatement<'_>, label: Option<&str>) -> R<()> {
        let lexical_head = s
            .init
            .as_ref()
            .is_some_and(ForStatementInit::is_lexical_declaration);
        // A `for (let ...)` binding is fresh per iteration: the spec copies it
        // into a new environment (CreatePerIterationEnvironment) once after the
        // head and again before each update, so a closure in the head sees the
        // first environment, a closure in the test or body sees its iteration's,
        // and a closure in the update sees the next iteration's. Only a closure
        // can tell the environments apart, so without one the loop keeps a
        // single environment. A `const` head has no per-iteration copies.
        let mut per_iteration = Vec::new();
        // A `using` head is disposed once, when the whole loop exits, so the
        // loop runs inside its scope's finally region and a break lands there.
        let using_head = match &s.init {
            Some(ForStatementInit::VariableDeclaration(d)) if d.kind.is_using() => {
                Some(d.kind == VariableDeclarationKind::AwaitUsing)
            }
            _ => None,
        };
        if lexical_head {
            self.open_scope();
        }
        let using_site = using_head.map(|_| self.begin_using());
        let break_depth = self.scopes.len() - usize::from(lexical_head && using_head.is_none());

        match &s.init {
            None => {}
            Some(ForStatementInit::VariableDeclaration(decl)) => {
                if decl.kind == VariableDeclarationKind::Var {
                    for d in &decl.declarations {
                        let id = binding_identifier(&d.id)?;
                        if let Some(init) = &d.init {
                            self.compile_var_init(id.name.as_str(), init)?;
                        }
                    }
                } else {
                    let kind = lexical_kind(decl.kind)?;
                    let mut slots = Vec::with_capacity(decl.declarations.len());
                    for d in &decl.declarations {
                        let mut names = Vec::new();
                        collect_pattern_names(&d.id, &mut names)?;
                        for name in &names {
                            let slot = self.add_local(name);
                            self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                            slots.push(slot);
                        }
                    }
                    if decl.kind.is_using() {
                        self.compile_using_bindings(decl)?;
                    } else {
                        for d in &decl.declarations {
                            self.init_lexical_declarator(d)?;
                        }
                    }
                    let captures = decl.declarations.iter().any(|d| {
                        !matches!(d.id, BindingPattern::BindingIdentifier(_))
                            || d.init.as_ref().is_some_and(has_closure_expr)
                    }) || s.test.as_ref().is_some_and(|e| has_closure_expr(e))
                        || s.update.as_ref().is_some_and(|e| has_closure_expr(e))
                        || has_closure_stmt(&s.body);
                    if kind == 1 && captures {
                        per_iteration = slots;
                        self.emit_per_iteration_copy(&per_iteration);
                    }
                }
            }
            Some(other) => {
                let e = other
                    .as_expression()
                    .ok_or(Unsupported("for-init expression"))?;
                self.compile_expr(e)?;
                self.emit0("POP");
            }
        }

        let l_test = self.code_len();
        let continue_depth = self.scopes.len();
        self.push_loop(break_depth, continue_depth, false, label);
        let exit = match &s.test {
            Some(t) => {
                self.compile_expr(t)?;
                Some(self.emit_jump("JMP_IF_FALSE"))
            }
            None => None,
        };
        self.compile_statement(&s.body, false)?;
        let l_cont = self.code_len();
        self.emit_per_iteration_copy(&per_iteration);
        if let Some(u) = &s.update {
            self.compile_expr_discard(u)?;
            self.emit0("POP");
        }
        self.emit1("JMP", l_test as i64);
        if let Some(exit) = exit {
            self.patch_here(exit);
        }
        let l_end;
        if let (Some(site), Some(is_async)) = (using_site, using_head) {
            l_end = self.code_len();
            self.end_using(site, is_async);
            self.close_scope();
        } else {
            if lexical_head {
                self.close_scope();
            }
            l_end = self.code_len();
        }
        let lp = self.pop_loop();
        self.patch_all(&lp.break_sites, l_end);
        self.patch_all(&lp.continue_sites, l_cont);
        Ok(())
    }

    /// Initialize one `let` or `const` declarator of a loop head into the slots
    /// declared for it in the current scope.
    fn init_lexical_declarator(&mut self, d: &oxc_ast::ast::VariableDeclarator<'_>) -> R<()> {
        match (&d.id, &d.init) {
            (BindingPattern::BindingIdentifier(id), init) => {
                match init {
                    Some(e) => self.compile_named_expr(e, id.name.as_str())?,
                    None => self.emit0("PUSH_UNDEF"),
                }
                let (_, slot) = self
                    .resolve(id.name.as_str())
                    .ok_or(Unsupported("binding not declared in its scope"))?;
                self.emit1("INIT_SLOT", pack_addr(0, slot));
                Ok(())
            }
            (pattern, Some(init)) => self.compile_declared(init, pattern, BindMode::Lexical),
            (_, None) => Err(Unsupported("destructuring binding without an initializer")),
        }
    }

    /// CreatePerIterationEnvironment for a `for (let ...)` head: read each
    /// binding, replace the loop's environment with a new one, and initialize
    /// the same slots there with the values read. The compile-time scope does
    /// not change, so every slot address stays valid. Emits nothing for an
    /// empty list.
    fn emit_per_iteration_copy(&mut self, slots: &[usize]) {
        if slots.is_empty() {
            return;
        }
        for &slot in slots {
            self.emit1("LOAD_SLOT", pack_addr(0, slot));
        }
        self.emit0("EXIT_SCOPE");
        self.emit0("ENTER_SCOPE");
        for &slot in slots {
            self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
        }
        for &slot in slots.iter().rev() {
            self.emit1("INIT_SLOT", pack_addr(0, slot));
        }
    }

    fn compile_iterated(
        &mut self,
        left: &ForStatementLeft<'_>,
        right: &Expression<'_>,
        body: &Statement<'_>,
        for_in: bool,
        label: Option<&str>,
    ) -> R<()> {
        // Synchronous for-of/in iterators in both sync and async generators
        // close through the existing iterator handler during return/throw,
        // even if the body awaits or yields while that handler is active.
        // The loop head is either a fresh binding declaration or an existing
        // assignment target. `for (let x of it)` declares a per-iteration
        // binding; `for (obj.k of it)`, `for (x of it)` with an outer `x`, and a
        // destructuring head like `for ([a, b] of pairs)` store the yielded value
        // into a place that already exists, so no fresh binding is made.
        let (decl, target) = match left {
            ForStatementLeft::VariableDeclaration(decl) => (Some(decl), None),
            _ => (
                None,
                Some(
                    left.as_assignment_target()
                        .ok_or(Unsupported("iterated head kind"))?,
                ),
            ),
        };
        let (head, head_ident, lexical) = if let Some(decl) = decl {
            if decl.declarations.len() != 1 || decl.declarations[0].init.is_some() {
                return Err(Unsupported("iterated binding declaration"));
            }
            let head = &decl.declarations[0].id;
            let head_ident = match head {
                BindingPattern::BindingIdentifier(id) => Some(id.name.as_str()),
                _ => None,
            };
            let lexical = decl.kind != VariableDeclarationKind::Var;
            (Some(head), head_ident, lexical)
        } else {
            (None, None, false)
        };
        // A `using` head registers each iteration's value on that iteration's
        // own resource list, disposed before the next step or the close.
        let using_head = decl
            .filter(|d| d.kind.is_using())
            .map(|d| d.kind == VariableDeclarationKind::AwaitUsing);
        self.open_scope();
        let head_scope_index = self.scopes.len() - 1;
        if lexical {
            // The RHS resolves its head binding to this uninitialized slot.
            // Every subsequent iteration gets a separate initialized scope, so
            // these outer slots are shadowed and never read.
            let head = head.expect("lexical head");
            match head_ident {
                Some(name) => {
                    let slot = self.add_local(name);
                    let kind = lexical_kind(decl.expect("lexical decl").kind)?;
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                }
                None => self.declare_pattern_slots(head, 0)?,
            }
        }
        let iterator = self.add_local("\0iterator");
        self.emit1("DECLARE_SLOT", (iterator as i64) << 2);
        if for_in {
            self.compile_expr(right)?;
            self.emit0("FOR_IN_KEYS");
        } else {
            // V8 names the subject in a for-of TypeError. The label rides with
            // the opcode site, so GET_ITERATOR keeps its arity and stack.
            let call = CallLabel {
                label: None,
                tail: TAIL_CALL_ITER,
            };
            self.compile_iterated_operand(right, Some(call), None)?;
            if let Some((label, tail)) = for_of_label(right) {
                self.note_site(&label, tail);
            }
        }
        self.emit0("GET_ITERATOR");
        self.emit1("INIT_SLOT", pack_addr(0, iterator));

        let top = self.code_len();
        self.emit1("LOAD_SLOT", pack_addr(0, iterator));
        let normal_end = self.emit_jump("FOR_ITER");
        let depth = self.scopes.len();
        self.push_loop(depth - 1, depth, false, label);
        self.fns
            .last_mut()
            .expect("frame")
            .loops
            .last_mut()
            .expect("loop")
            .iterator = Some(IteratorLoop {
            slot: iterator,
            head_scope_index,
            handler_active: false,
        });
        let mut using_value = None;
        // Push an iterator handler over the head and the body. On any abrupt
        // completion that unwinds past it (a throw from the head's binding or
        // assignment or from the body, a return, or a break/continue routed
        // through the finally trampoline) the runtime closes the iterator, in
        // handler-stack order so a finally between the completion and the
        // iterator runs first. A throw closes it with the throw flag (a close
        // error is swallowed) and keeps propagating; normal per-iteration
        // completion drops it with POP_HANDLER below.
        let it_depth = self.scopes.len() - 1 - head_scope_index;
        self.emit1("LOAD_SLOT", pack_addr(it_depth, iterator));
        self.emit0("PUSH_ITERATOR");
        self.push_handler(HandlerKind::Iterator);
        if lexical {
            self.open_scope();
            let head = head.expect("lexical head");
            let kind = lexical_kind(decl.expect("lexical decl").kind)?;
            match head_ident {
                Some(name) if using_head.is_some() => {
                    // Hold the value until the iteration's using region opens
                    // after the head; a value AddDisposableResource rejects
                    // closes the iterator through the handler pushed above.
                    let slot = self.add_local(name);
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                    let held = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, held));
                    using_value = Some((slot, held));
                }
                Some(name) => {
                    let slot = self.add_local(name);
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                    self.emit1("INIT_SLOT", pack_addr(0, slot));
                }
                None => {
                    self.declare_pattern_slots(head, kind)?;
                    let source = PatternSource::internal(FOR_LABEL, true);
                    self.destructure_binding(head, BindMode::Lexical, &source)?;
                }
            }
        } else if let Some(head) = head {
            // A `var` declaration head stores the yielded value by binding.
            match head_ident {
                Some(name) => {
                    self.emit_store_name(name);
                    self.emit0("POP");
                }
                None => {
                    let source = PatternSource::internal(FOR_LABEL, true);
                    self.destructure_binding(head, BindMode::Var, &source)?
                }
            }
        } else {
            // An assignment target head stores the yielded value into the place
            // that already exists (a member, an outer binding, or a destructuring
            // pattern over existing targets).
            self.assign_leaf(target.expect("assignment target"), &PatternSource::plain())?;
        }

        // The loop body runs above its own iterator handler, so a jump out of
        // the body does not count that handler among the ones it crosses.
        let body_handler_base = self.fns.last().expect("frame").handlers.len();
        {
            let frame = self.fns.last_mut().expect("frame");
            let loop_state = frame.loops.last_mut().expect("loop");
            loop_state.handler_base = body_handler_base;
            loop_state
                .iterator
                .as_mut()
                .expect("iterator")
                .handler_active = true;
        }
        let using_site = match (using_head, using_value) {
            (Some(is_async), Some(binding)) => Some(self.bind_using_value(is_async, binding)),
            (Some(_), None) => return Err(Unsupported("using head without a plain binding")),
            _ => None,
        };
        self.compile_statement(body, false)?;
        if let (Some(site), Some(is_async)) = (using_site, using_head) {
            self.end_using(site, is_async);
        }
        self.fns
            .last_mut()
            .expect("frame")
            .loops
            .last_mut()
            .expect("loop")
            .iterator
            .as_mut()
            .expect("iterator")
            .handler_active = false;
        self.emit0("POP_HANDLER");
        self.pop_handler();
        if lexical {
            self.close_scope();
        }
        self.emit1("JMP", top as i64);
        let normal_exit = self.code_len();
        self.patch_to(normal_end, normal_exit);
        self.close_scope();
        let break_exit = self.code_len();
        let loop_state = self.pop_loop();
        self.patch_all(&loop_state.break_sites, break_exit);
        self.patch_all(&loop_state.continue_sites, top);
        Ok(())
    }

    fn emit_await(&mut self) {
        let top = self.fns.last().expect("frame").is_module_main;
        self.fns.last_mut().expect("frame").is_async = true;
        self.emit0(if top { "AWAIT_TOP" } else { "AWAIT" });
    }

    /// Lower `for await (left of right) body`. The async iterator close lives in a
    /// `finally`, whose `await` the async driver already drives, so the unwind
    /// core needs no change. `it` is the runtime's iterator record from
    /// GET_ASYNC_ITERATOR: `next()` calls the next method read once at
    /// GetIterator, `check(r)` throws V8's TypeError for a result that is not
    /// an object, and the `return` getter is GetMethod(iterator, "return").
    /// Equivalent to:
    /// `const it = GetAsyncIterator(right); let abrupt=false, didErr=false, errVal;
    ///  try { for(;;){ abrupt=false; let step=it.check(await it.next()); if(step.done) break;
    ///  step=step.value; abrupt=true; <bind step>; <body> } } catch(e){ didErr=true; errVal=e }
    ///  finally { if(abrupt){ try{ const ret=it.return; if(ret) it.check(await ret()) }
    ///  catch(ce){ if(!didErr) throw ce } } if(didErr) throw errVal }`. A failed
    ///  `next`, `done` or `value` read leaves the iterator open, as the spec's
    ///  `?` steps do, and a failed close never replaces a pending throw. Binding
    ///  and assignment heads reuse the same destructuring paths as ordinary
    ///  for-of; each lexical iteration gets a fresh scope, and member targets
    ///  are evaluated once per yielded value, after the value is read.
    fn compile_for_await(
        &mut self,
        left: &ForStatementLeft<'_>,
        right: &Expression<'_>,
        body: &Statement<'_>,
        label: Option<&str>,
    ) -> R<()> {
        // A module main awaits at its top level, so a top-level `for await`
        // makes it async the way a top-level `await` does. A classic script
        // cannot hold one: compile_main declines an async classic main.
        let frame = self.fns.last_mut().expect("frame");
        if frame.is_module_main {
            frame.is_async = true;
        }
        if !frame.is_async {
            return Err(Unsupported("for-await-of outside an async frame"));
        }
        // Validate the declaration form before emitting any code. Assignment
        // targets can be identifiers, members, or destructuring patterns.
        let lexical_kind = match left {
            ForStatementLeft::VariableDeclaration(decl) => {
                if decl.declarations.len() != 1 || decl.declarations[0].init.is_some() {
                    return Err(Unsupported("iterated binding declaration"));
                }
                match decl.kind {
                    VariableDeclarationKind::Var => None,
                    _ => Some(lexical_kind(decl.kind)?),
                }
            }
            _ => {
                left.as_assignment_target()
                    .ok_or(Unsupported("for-await head kind"))?;
                None
            }
        };
        let is_var_decl = matches!(left, ForStatementLeft::VariableDeclaration(_));
        let using_head = match left {
            ForStatementLeft::VariableDeclaration(decl) if decl.kind.is_using() => {
                Some(decl.kind == VariableDeclarationKind::AwaitUsing)
            }
            _ => None,
        };
        let mut using_site = None;

        self.open_scope();
        let it = self.declare_temp();
        let abrupt = self.declare_temp();
        let did_err = self.declare_temp();
        let err_val = self.declare_temp();
        let step = self.declare_temp();
        let ret = self.declare_temp();

        // V8 names a for-await subject that produces the value by a call with
        // the whole call, `f(...)`, and a construct as an intermediate value.
        let call = call_site::render(right).map(|label| CallLabel {
            label: Some(label),
            tail: TAIL_CALL_ASYNC,
        });
        let new = CallLabel {
            label: Some(call_site::INTERMEDIATE.to_string()),
            tail: TAIL_NEW,
        };
        self.compile_iterated_operand(right, call, Some(new))?;
        if let Some((label, tail)) = for_await_label(right) {
            self.note_site(&label, tail);
        }
        self.emit0("GET_ASYNC_ITERATOR");
        self.emit1("INIT_SLOT", pack_addr(0, it));
        self.emit0("PUSH_FALSE");
        self.emit1("INIT_SLOT", pack_addr(0, abrupt));
        self.emit0("PUSH_FALSE");
        self.emit1("INIT_SLOT", pack_addr(0, did_err));
        self.emit0("PUSH_UNDEF");
        self.emit1("INIT_SLOT", pack_addr(0, err_val));

        // try { <loop> } catch (e) { didErr = true; errVal = e } finally { <close> }
        let try_scope_depth = self.scopes.len();
        let finally_handler = self.emit_jump("PUSH_FINALLY");
        self.push_handler(HandlerKind::Finally {
            scope_depth: try_scope_depth,
        });
        let catch_jump = self.emit_jump("PUSH_HANDLER");
        self.push_handler(HandlerKind::Catch);

        let l_top = self.code_len();
        // abrupt = false
        self.emit0("PUSH_FALSE");
        self.emit1("STORE_SLOT", pack_addr(0, abrupt));
        self.emit0("POP");
        // step = await it.next()
        self.emit1("LOAD_SLOT", pack_addr(0, it));
        self.emit0("DUP");
        let next_i = self.consts.add_str("next");
        self.emit1("GET_PROP", next_i as i64);
        self.emit1("CALL_METHOD", 0);
        self.emit_await();
        self.emit1("STORE_SLOT", pack_addr(0, step));
        self.emit0("POP");
        // step = it.check(step); if step.done: break; step = step.value
        let check_i = self.consts.add_str("check");
        self.emit1("LOAD_SLOT", pack_addr(0, it));
        self.emit0("DUP");
        self.emit1("GET_PROP", check_i as i64);
        self.emit1("LOAD_SLOT", pack_addr(0, step));
        self.emit1("CALL_METHOD", 1);
        let done_i = self.consts.add_str("done");
        self.emit1("GET_PROP", done_i as i64);
        let done_exit = self.emit_jump("JMP_IF_TRUE");
        self.emit1("LOAD_SLOT", pack_addr(0, step));
        let value_i = self.consts.add_str("value");
        self.emit1("GET_PROP", value_i as i64);
        self.emit1("STORE_SLOT", pack_addr(0, step));
        self.emit0("POP");
        // abrupt = true
        self.emit0("PUSH_TRUE");
        self.emit1("STORE_SLOT", pack_addr(0, abrupt));
        self.emit0("POP");

        // A break/continue in the body targets this loop. break lands after the
        // loop (still inside the try, so its abrupt=true reaches the finally);
        // continue exits the per-iteration scope and lands at l_cont.
        let loop_base = self.scopes.len();
        self.push_loop(loop_base, loop_base, false, label);

        // bind step.value to the head
        if let Some(kind) = lexical_kind {
            let head = match left {
                ForStatementLeft::VariableDeclaration(decl) => &decl.declarations[0].id,
                _ => unreachable!("lexical kind requires declaration"),
            };
            self.open_scope();
            let identifier_slot = if let BindingPattern::BindingIdentifier(id) = head {
                let slot = self.add_local(id.name.as_str());
                self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                Some(slot)
            } else {
                self.declare_pattern_slots(head, kind)?;
                None
            };
            self.emit1("LOAD_SLOT", pack_addr(1, step));
            if let (Some(is_async), Some(slot)) = (using_head, identifier_slot) {
                let held = self.declare_temp();
                self.emit1("INIT_SLOT", pack_addr(0, held));
                using_site = Some(self.bind_using_value(is_async, (slot, held)));
            } else if let Some(slot) = identifier_slot {
                self.emit1("INIT_SLOT", pack_addr(0, slot));
            } else {
                let source = PatternSource::internal(FOR_LABEL, true);
                self.destructure_binding(head, BindMode::Lexical, &source)?;
            }
        } else {
            self.emit1("LOAD_SLOT", pack_addr(0, step));
            if is_var_decl {
                let head = match left {
                    ForStatementLeft::VariableDeclaration(decl) => &decl.declarations[0].id,
                    _ => unreachable!("var head requires declaration"),
                };
                if let BindingPattern::BindingIdentifier(id) = head {
                    self.emit_store_name(id.name.as_str());
                    self.emit0("POP");
                } else {
                    let source = PatternSource::internal(FOR_LABEL, true);
                    self.destructure_binding(head, BindMode::Var, &source)?;
                }
            } else {
                let target = left.as_assignment_target().expect("assignment target");
                self.assign_leaf(target, &PatternSource::plain())?;
            }
        }

        self.compile_statement(body, false)?;
        if let (Some(site), Some(is_async)) = (using_site, using_head) {
            self.end_using(site, is_async);
        }
        if lexical_kind.is_some() {
            self.close_scope();
        }
        // A continue exits the iteration scope itself (its depth is the loop
        // base), so it lands after this iteration's EXIT_SCOPE.
        let l_cont = self.code_len();
        self.emit1("JMP", l_top as i64);

        let loop_end = self.code_len();
        self.patch_to(done_exit, loop_end);
        let lp = self.pop_loop();
        self.patch_all(&lp.break_sites, loop_end);
        self.patch_all(&lp.continue_sites, l_cont);

        // end of try body: drop the catch handler and jump past the catch.
        self.emit0("POP_HANDLER");
        self.pop_handler();
        let after_catch = self.emit_jump("JMP");
        // catch (e): the exception is on the stack. errVal = e; didErr = true.
        self.patch_here(catch_jump);
        self.emit1("STORE_SLOT", pack_addr(0, err_val));
        self.emit0("POP");
        self.emit0("PUSH_TRUE");
        self.emit1("STORE_SLOT", pack_addr(0, did_err));
        self.emit0("POP");
        self.patch_here(after_catch);

        // finally: run with the completion record on the stack. The body below is
        // stack neutral, leaving that record for END_FINALLY, except on a throw
        // path, which unwinds.
        self.emit0("POP_HANDLER");
        self.pop_handler();
        self.emit0("PUSH_COMPLETION_NORMAL");
        self.patch_here(finally_handler);
        let floor = self.fns.last().expect("frame").loops.len();
        self.fns
            .last_mut()
            .expect("frame")
            .finally_floors
            .push(floor);

        // if (abrupt) { try { const ret = it.return; if (ret) it.check(await ret()) }
        // catch (ce) { if (!didErr) throw ce } }. The getter is GetMethod, so a
        // non-callable `return` throws inside the try, where a pending throw
        // still wins; a missing one skips the await entirely.
        self.emit1("LOAD_SLOT", pack_addr(0, abrupt));
        let skip_close = self.emit_jump("JMP_IF_FALSE");
        let close_catch = self.emit_jump("PUSH_HANDLER");
        self.push_handler(HandlerKind::Catch);
        self.emit1("LOAD_SLOT", pack_addr(0, it));
        let return_i = self.consts.add_str("return");
        self.emit1("GET_PROP", return_i as i64);
        self.emit1("STORE_SLOT", pack_addr(0, ret));
        self.emit0("POP");
        self.emit1("LOAD_SLOT", pack_addr(0, ret));
        let no_return = self.emit_jump("JMP_IF_FALSE");
        self.emit1("LOAD_SLOT", pack_addr(0, it));
        self.emit1("LOAD_SLOT", pack_addr(0, ret));
        self.emit1("CALL_METHOD", 0);
        self.emit_await();
        self.emit1("STORE_SLOT", pack_addr(0, ret));
        self.emit0("POP");
        self.emit1("LOAD_SLOT", pack_addr(0, it));
        self.emit0("DUP");
        self.emit1("GET_PROP", check_i as i64);
        self.emit1("LOAD_SLOT", pack_addr(0, ret));
        self.emit1("CALL_METHOD", 1);
        self.emit0("POP");
        self.patch_here(no_return);
        self.emit0("POP_HANDLER");
        self.pop_handler();
        let after_close = self.emit_jump("JMP");
        self.patch_here(close_catch);
        // catch (ce): [ce]. if didErr swallow, else rethrow.
        self.emit1("LOAD_SLOT", pack_addr(0, did_err));
        let swallow = self.emit_jump("JMP_IF_TRUE");
        self.emit0("THROW");
        self.patch_here(swallow);
        self.emit0("POP");
        self.patch_here(after_close);
        self.patch_here(skip_close);

        // if (didErr) throw errVal
        self.emit1("LOAD_SLOT", pack_addr(0, did_err));
        let no_rethrow = self.emit_jump("JMP_IF_FALSE");
        self.emit1("LOAD_SLOT", pack_addr(0, err_val));
        self.emit0("THROW");
        self.patch_here(no_rethrow);

        self.fns.last_mut().expect("frame").finally_floors.pop();
        let end = self.emit_jump("END_FINALLY");
        self.patch_here(end);

        self.close_scope();
        Ok(())
    }

    fn compile_switch(&mut self, s: &SwitchStatement<'_>, label: Option<&str>) -> R<()> {
        // The discriminant lives in a temp slot, not on the operand stack, so a
        // `break`/`continue` out of the switch never leaves a stray value.
        self.open_scope();
        let temp = self.add_local("*switch*");
        self.emit1("DECLARE_SLOT", (temp as i64) << 2);
        self.compile_expr(&s.discriminant)?;
        self.emit1("INIT_SLOT", pack_addr(0, temp));

        // The whole case block is one lexical scope the cases share. Declare its
        // `let`/`const`/`class` bindings up front as TDZ cells (after the
        // discriminant, so a discriminant that shadows one still reads the outer
        // binding), so a declaration in any case resolves to a slot and a case
        // that reaches it initializes it. A `var` is hoisted at the function
        // level already. A function declaration is hoisted into the case block,
        // and in sloppy code its evaluation also copies it to the `var` Annex B
        // gives it.
        let mut hoisted: Vec<(usize, &Function<'_>)> = Vec::new();
        for case in &s.cases {
            for stmt in &case.consequent {
                if let Some(func) = labeled_function(stmt) {
                    let name = func
                        .id
                        .as_ref()
                        .ok_or(Unsupported("function declaration without a name"))?
                        .name
                        .as_str();
                    let slot = self
                        .scopes
                        .last()
                        .expect("scope")
                        .names
                        .iter()
                        .position(|existing| existing == name)
                        .unwrap_or_else(|| self.add_local(name));
                    hoisted.push((slot, func));
                    continue;
                }
                match stmt {
                    Statement::VariableDeclaration(decl)
                        if decl.kind != VariableDeclarationKind::Var =>
                    {
                        let kind = lexical_kind(decl.kind)?;
                        for d in &decl.declarations {
                            let mut names = Vec::new();
                            collect_pattern_names(&d.id, &mut names)?;
                            for name in names {
                                let slot = self.add_local(&name);
                                self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | kind);
                            }
                        }
                    }
                    Statement::ClassDeclaration(class) => {
                        let name = class
                            .id
                            .as_ref()
                            .ok_or(Unsupported("anonymous class declaration"))?;
                        let slot = self.add_local(name.name.as_str());
                        self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 1);
                    }
                    _ => {}
                }
            }
        }
        for (slot, func) in hoisted {
            let name = func.id.as_ref().map(|id| id.name.as_str().to_string());
            let fb = func
                .body
                .as_ref()
                .ok_or(Unsupported("function without a body"))?;
            let idx = self.compile_function(
                &func.params,
                FnBody::Block(fb),
                name,
                false,
                func.r#async,
                func.generator,
            )?;
            self.emit1("MAKE_FUNC", idx as i64);
            self.emit1("DEF_FUNC_SLOT", slot as i64);
        }

        let mut body_sites: Vec<(usize, usize)> = Vec::new();
        let mut default_case: Option<usize> = None;
        for (ci, case) in s.cases.iter().enumerate() {
            match &case.test {
                Some(t) => {
                    self.emit1("LOAD_SLOT", pack_addr(0, temp));
                    self.compile_expr(t)?;
                    self.emit0("SEQ");
                    let site = self.emit_jump("JMP_IF_TRUE");
                    body_sites.push((ci, site));
                }
                None => default_case = Some(ci),
            }
        }
        let to_default = self.emit_jump("JMP");

        let depth = self.scopes.len();
        self.push_loop(depth, depth, true, label);
        let mut body_pos = vec![0usize; s.cases.len()];
        for (ci, case) in s.cases.iter().enumerate() {
            body_pos[ci] = self.code_len();
            // Control can enter at any case, past the declarations before it.
            for cell in self
                .scopes
                .last_mut()
                .expect("switch scope")
                .tdz
                .values_mut()
            {
                cell.init = false;
            }
            for stmt in &case.consequent {
                if let Some(func) = labeled_function(stmt) {
                    if self.annex_b.contains(&func.span.start) {
                        let name = func.id.as_ref().expect("an Annex B function is named");
                        self.emit_annex_b_copy(name.name.as_str())?;
                    }
                    continue;
                }
                self.compile_statement(stmt, false)?;
            }
        }
        let l_end = self.code_len();
        for (ci, site) in body_sites {
            self.patch_to(site, body_pos[ci]);
        }
        match default_case {
            Some(di) => self.patch_to(to_default, body_pos[di]),
            None => self.patch_to(to_default, l_end),
        }
        let lp = self.pop_loop();
        self.patch_all(&lp.break_sites, l_end);
        self.close_scope();
        Ok(())
    }

    /// Compile `label: <statement>`. When the body is a loop or `switch`, the
    /// label rides on that construct's loop entry, so `break label` and (for a
    /// loop) `continue label` resolve to it. When the body is anything else, the
    /// label names a breakable block: `break label` jumps past the statement, and
    /// `continue label` is a syntax error the parser already rejects.
    fn compile_labeled(&mut self, s: &LabeledStatement<'_>) -> R<()> {
        let label = s.label.name.as_str();
        match &s.body {
            Statement::WhileStatement(w) => self.compile_while(&w.test, &w.body, Some(label)),
            Statement::DoWhileStatement(w) => self.compile_do_while(&w.body, &w.test, Some(label)),
            Statement::ForStatement(f) => self.compile_for(f, Some(label)),
            Statement::ForOfStatement(f) if !f.r#await => {
                self.compile_iterated(&f.left, &f.right, &f.body, false, Some(label))
            }
            Statement::ForOfStatement(f) => {
                self.compile_for_await(&f.left, &f.right, &f.body, Some(label))
            }
            Statement::ForInStatement(f) => {
                self.compile_iterated(&f.left, &f.right, &f.body, true, Some(label))
            }
            Statement::SwitchStatement(sw) => self.compile_switch(sw, Some(label)),
            // `a: b: for (...)`: every label in the chain names the inner
            // construct, so `continue a` continues that loop.
            Statement::LabeledStatement(_) => {
                self.fns
                    .last_mut()
                    .expect("frame")
                    .pending_labels
                    .push(label.to_string());
                self.compile_statement(&s.body, false)
            }
            other => {
                let depth = self.scopes.len();
                self.push_loop(depth, depth, true, Some(label));
                self.compile_statement(other, false)?;
                let lp = self.pop_loop();
                let l_end = self.code_len();
                self.patch_all(&lp.break_sites, l_end);
                debug_assert!(
                    lp.continue_sites.is_empty(),
                    "continue cannot target a non-loop label",
                );
                Ok(())
            }
        }
    }

    // ---- expressions ----

    fn compile_expr(&mut self, expr: &Expression<'_>) -> R<()> {
        match expr {
            Expression::NumericLiteral(lit) => {
                let i = self.consts.add_num(lit.value);
                self.emit1("PUSH_CONST", i as i64);
            }
            Expression::StringLiteral(lit) => {
                let v = lit
                    .value
                    .as_str()
                    .ok_or(Unsupported("string literal with a lone surrogate"))?;
                let i = self.consts.add_str(v);
                self.emit1("PUSH_CONST", i as i64);
            }
            Expression::BooleanLiteral(lit) => {
                self.emit0(if lit.value { "PUSH_TRUE" } else { "PUSH_FALSE" });
            }
            Expression::NullLiteral(_) => self.emit0("PUSH_NULL"),
            Expression::RegExpLiteral(lit) => {
                let index = self.consts.add_regexp(
                    lit.regex.pattern.text.as_str(),
                    &lit.regex.flags.to_string(),
                );
                self.emit1("PUSH_CONST", index as i64);
            }
            Expression::BigIntLiteral(lit) => {
                let raw = lit.raw.as_ref().map_or("", |a| a.as_str());
                let digits = raw.trim_end_matches('n').replace('_', "");
                if digits.is_empty() {
                    return Err(Unsupported("bigint literal with no raw text"));
                }
                let i = self.consts.add_bigint(&digits);
                self.emit1("PUSH_CONST", i as i64);
            }
            Expression::Identifier(id) => self.emit_load_name(id.name.as_str())?,
            Expression::ThisExpression(_) => self.emit0("PUSH_THIS"),
            Expression::ParenthesizedExpression(p) => self.compile_expr(&p.expression)?,
            Expression::ChainExpression(chain) => self.compile_chain(chain)?,
            Expression::SequenceExpression(seq) => {
                let n = seq.expressions.len();
                for (i, e) in seq.expressions.iter().enumerate() {
                    if i + 1 < n {
                        self.compile_expr_discard(e)?;
                        self.emit0("POP");
                    } else {
                        self.compile_expr(e)?;
                    }
                }
            }
            Expression::TemplateLiteral(tpl) => {
                if tpl.quasis.len() != tpl.expressions.len() + 1 {
                    return Err(Unsupported("template quasi count"));
                }
                for (index, quasi) in tpl.quasis.iter().enumerate() {
                    if index != 0 {
                        // The internal helper converts with string hint and
                        // rejects Symbol values, as template substitution
                        // does. JS addition alone uses the default hint.
                        let helper = self.consts.add_str("\0t");
                        self.emit1("LOAD_GLOBAL", helper as i64);
                        self.compile_expr(&tpl.expressions[index - 1])?;
                        self.emit1("CALL", 1);
                        self.emit0("ADD");
                    }
                    let cooked = quasi
                        .value
                        .cooked
                        .ok_or(Unsupported("untagged template with invalid escape"))?;
                    // OXC stores cooked JavaScript strings as WTF-8. A lone
                    // surrogate has a valid UTF-16 value but no UTF-8 view.
                    // Preserve its exact code units instead of declining.
                    let i = match cooked.as_str() {
                        Some(text) => self.consts.add_str(text),
                        None => self
                            .consts
                            .add_utf16(&cooked.encode_utf16().collect::<Vec<_>>()),
                    };
                    self.emit1("PUSH_CONST", i as i64);
                    if index != 0 {
                        self.emit0("ADD");
                    }
                }
            }
            Expression::UnaryExpression(u) => self.compile_unary(u)?,
            Expression::BinaryExpression(b) => {
                self.compile_expr(&b.left)?;
                self.compile_expr(&b.right)?;
                self.emit0(binary_op(b.operator)?);
            }
            Expression::LogicalExpression(l) => self.compile_logical(l)?,
            Expression::ConditionalExpression(c) => {
                self.compile_expr(&c.test)?;
                let to_else = self.emit_jump("JMP_IF_FALSE");
                self.compile_expr(&c.consequent)?;
                let to_end = self.emit_jump("JMP");
                self.patch_here(to_else);
                self.compile_expr(&c.alternate)?;
                self.patch_here(to_end);
            }
            Expression::AssignmentExpression(a) => self.compile_assign(a)?,
            Expression::UpdateExpression(u) => self.compile_update(u, u.prefix)?,
            Expression::FunctionExpression(func) => {
                let fb = func
                    .body
                    .as_ref()
                    .ok_or(Unsupported("function without a body"))?;
                match &func.id {
                    None => {
                        let idx = self.compile_function(
                            &func.params,
                            FnBody::Block(fb),
                            None,
                            false,
                            func.r#async,
                            func.generator,
                        )?;
                        self.emit1("MAKE_FUNC", idx as i64);
                    }
                    Some(id) => {
                        // A named function expression binds its own name to the
                        // function, visible only inside the body. A wrapper scope
                        // holds the slot; the closure captures that scope, so the
                        // name resolves there even after the scope leaves the
                        // chain. The outer scope never sees the name.
                        let name = id.name.as_str().to_string();
                        self.open_scope();
                        let slot = self.add_local(&name);
                        self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 2);
                        let idx = self.compile_function(
                            &func.params,
                            FnBody::Block(fb),
                            Some(name),
                            false,
                            func.r#async,
                            func.generator,
                        )?;
                        self.emit1("MAKE_FUNC", idx as i64);
                        self.emit0("DUP");
                        self.emit1("INIT_SLOT", pack_addr(0, slot));
                        self.close_scope();
                    }
                }
            }
            Expression::ClassExpression(class) => {
                if let Some(name) = &class.id {
                    self.open_scope();
                    let slot = self.add_local(name.name.as_str());
                    self.emit1("DECLARE_SLOT", ((slot as i64) << 2) | 2);
                    self.compile_class(class, None, Some(pack_addr(0, slot)))?;
                    self.close_scope();
                } else {
                    // A bare anonymous class expression reaches this arm only
                    // outside a named-evaluation position: a declarator, a field,
                    // or a plain identifier assignment routes through
                    // `compile_named_expr` with its inferred name. Outside those,
                    // `(class {}).name` is the empty string by spec, so compiling
                    // with no inferred name matches native whether or not the chunk
                    // observes a callable name.
                    self.compile_class(class, None, None)?;
                }
            }
            Expression::ArrowFunctionExpression(arrow) => {
                let idx = match &arrow.body {
                    ArrowFunctionBody::FunctionBody(fb) => self.compile_function(
                        &arrow.params,
                        FnBody::Block(fb),
                        None,
                        true,
                        arrow.r#async,
                        false,
                    )?,
                    _ => {
                        let e = arrow.get_expression().ok_or(Unsupported("arrow body"))?;
                        self.compile_function(
                            &arrow.params,
                            FnBody::Expr(e),
                            None,
                            true,
                            arrow.r#async,
                            false,
                        )?
                    }
                };
                self.emit1("MAKE_FUNC", idx as i64);
            }
            Expression::StaticMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional member access"));
                }
                // super.prop reads off the prototype of the method's home
                // object with `this` as the receiver.
                if matches!(&m.object, Expression::Super(_)) {
                    let i = self.consts.add_str(m.property.name.as_str());
                    self.emit1("SUPER_GET", i as i64);
                } else {
                    self.compile_expr(&m.object)?;
                    let i = self.consts.add_str(m.property.name.as_str());
                    self.emit1("GET_PROP", i as i64);
                }
            }
            Expression::ComputedMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional member access"));
                }
                if matches!(&m.object, Expression::Super(_)) {
                    // super[k]: `this` is checked, then the key evaluates.
                    self.emit0("SUPER_BASE");
                    self.compile_expr(&m.expression)?;
                    self.emit0("SUPER_GET_DYN");
                } else {
                    self.compile_expr(&m.object)?;
                    self.compile_expr(&m.expression)?;
                    self.emit0("GET_PROP_DYN");
                }
            }
            Expression::PrivateFieldExpression(m) => {
                // `obj.#x`: read the private field through the class private env,
                // which brand-checks the receiver.
                if m.optional {
                    return Err(Unsupported("optional private member access"));
                }
                self.compile_expr(&m.object)?;
                let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                self.emit1("GET_PRIVATE", i as i64);
            }
            Expression::PrivateInExpression(e) => {
                // `#x in obj`: a brand check, not a property lookup.
                self.compile_expr(&e.right)?;
                let i = self.consts.add_str(format!("#{}", e.left.name).as_str());
                self.emit1("HAS_PRIVATE", i as i64);
            }
            Expression::CallExpression(call) => self.compile_call(call)?,
            Expression::NewExpression(new) => {
                let site = self.call_label(&new.callee, TAIL_NEW);
                self.compile_expr(&new.callee)?;
                let (argc, spread) = self.compile_args(&new.arguments)?;
                self.note_call(&site);
                if spread {
                    self.emit0("NEW_APPLY");
                } else {
                    self.emit1("NEW", argc as i64);
                }
            }
            Expression::ArrayExpression(arr) => {
                self.emit0("ARR_EMPTY");
                for el in &arr.elements {
                    match el {
                        ArrayExpressionElement::Elision(_) => {
                            // Increasing an array's length creates a hole.
                            // Pushing undefined would instead create an own
                            // element and change property-existence checks.
                            self.emit0("DUP");
                            self.emit0("DUP");
                            let length = self.consts.add_str("length");
                            self.emit1("GET_PROP", length as i64);
                            let one = self.consts.add_num(1.0);
                            self.emit1("PUSH_CONST", one as i64);
                            self.emit0("ADD");
                            self.emit1("SET_PROP", length as i64);
                            self.emit0("POP");
                        }
                        ArrayExpressionElement::SpreadElement(spread) => {
                            let call = CallLabel {
                                label: None,
                                tail: TAIL_CALL_ITER,
                            };
                            self.compile_iterated_operand(&spread.argument, Some(call), None)?;
                            if let Some((label, tail)) = array_spread_label(&spread.argument) {
                                self.note_site(&label, tail);
                            }
                            self.emit0("ARR_SPREAD");
                        }
                        other => {
                            let e = other.as_expression().ok_or(Unsupported("array element"))?;
                            self.compile_expr(e)?;
                            self.emit0("ARR_APPEND");
                        }
                    }
                }
            }
            Expression::ObjectExpression(obj) => 'obj: {
                if self.compile_static_object(obj)? {
                    break 'obj;
                }
                self.emit0("OBJ_EMPTY");
                for prop in &obj.properties {
                    let p = match prop {
                        ObjectPropertyKind::ObjectProperty(p) => p,
                        ObjectPropertyKind::SpreadProperty(spread) => {
                            self.compile_expr(&spread.argument)?;
                            self.emit0("OBJ_SPREAD");
                            continue;
                        }
                    };
                    // An object literal method, getter or setter that uses
                    // `super` takes the literal as its home object, the way V8
                    // sets [[HomeObject]], through MAKE_METHOD.
                    let home = (p.method
                        || matches!(p.kind, PropertyKind::Get | PropertyKind::Set))
                        && method_uses_super(&p.value);
                    if matches!(p.kind, PropertyKind::Get | PropertyKind::Set) {
                        // A getter or setter defines an accessor. Two accessors
                        // on the same configurable key merge, so `get`/`set`
                        // pairs compose. A computed key is evaluated and pushed
                        // before the accessor function, then a dynamic define op
                        // reads it off the stack.
                        let static_key = if p.computed { None } else { static_key(&p.key) };
                        if let Some(key) = static_key {
                            let name = if p.kind == PropertyKind::Get {
                                format!("get {key}")
                            } else {
                                format!("set {key}")
                            };
                            if home {
                                self.compile_object_method(&p.value, Some(name), false)?;
                            } else {
                                self.compile_named_expr(&p.value, &name)?;
                            }
                            self.mark_last_function_method();
                            let i = self.consts.add_str(&key);
                            let op = if p.kind == PropertyKind::Get {
                                "OBJ_DEFINE_GETTER"
                            } else {
                                "OBJ_DEFINE_SETTER"
                            };
                            self.emit1(op, i as i64);
                        } else {
                            let key = p
                                .key
                                .as_expression()
                                .ok_or(Unsupported("object accessor key expression"))?;
                            self.compile_expr(key)?;
                            self.emit0("TO_PROPERTY_KEY");
                            if home {
                                self.compile_object_method(&p.value, None, true)?;
                            } else {
                                self.compile_expr(&p.value)?;
                            }
                            self.mark_last_function_method();
                            self.emit1(
                                "SET_FUNCTION_NAME",
                                if p.kind == PropertyKind::Get { 1 } else { 2 },
                            );
                            let op = if p.kind == PropertyKind::Get {
                                "OBJ_DEFINE_GETTER_DYN"
                            } else {
                                "OBJ_DEFINE_SETTER_DYN"
                            };
                            self.emit0(op);
                        }
                        continue;
                    }
                    // A method shorthand (`{ foo() {} }`) is an Init property
                    // whose value is a function, so it takes the path below.
                    let static_key = if p.computed { None } else { static_key(&p.key) };
                    // `{ __proto__ }` and `{ __proto__() {} }` define an own
                    // property; only `__proto__: v` sets the prototype.
                    let computed_key = static_key.is_none()
                        || ((p.shorthand || p.method)
                            && static_key.as_deref() == Some("__proto__"));
                    if computed_key {
                        if p.computed || static_key.is_none() {
                            let key = p
                                .key
                                .as_expression()
                                .ok_or(Unsupported("object property expression"))?;
                            self.compile_expr(key)?;
                            self.emit0("TO_PROPERTY_KEY");
                        } else {
                            let key = static_key.as_deref().expect("shorthand proto");
                            let i = self.consts.add_str(key);
                            self.emit1("PUSH_CONST", i as i64);
                        }
                    }
                    if computed_key {
                        let infer_name = p.method
                            || matches!(&p.value, Expression::FunctionExpression(f) if f.id.is_none())
                            || matches!(&p.value, Expression::ArrowFunctionExpression(_));
                        if home {
                            self.compile_object_method(&p.value, None, true)?;
                        } else if let Some(class) = anonymous_class(&p.value) {
                            // The key was converted by TO_PROPERTY_KEY before the
                            // heritage runs; an anonymous class takes it as its
                            // name from the stack.
                            self.compile_class_named(class, None, None, true)?;
                        } else {
                            self.compile_expr(&p.value)?;
                        }
                        if p.method {
                            self.mark_last_function_method();
                        }
                        if infer_name {
                            self.emit1("SET_FUNCTION_NAME", 0);
                        }
                        self.emit0("OBJ_SET_DYN");
                    } else {
                        let key = static_key.as_deref().expect("static key");
                        // A static-key data property names an anonymous class or
                        // function value after its key. `__proto__:` sets the
                        // prototype and triggers no named evaluation.
                        if home {
                            self.compile_object_method(&p.value, Some(key.to_string()), false)?;
                        } else if key == "__proto__" {
                            self.compile_expr(&p.value)?;
                        } else {
                            self.compile_named_expr(&p.value, key)?;
                        }
                        if p.method {
                            self.mark_last_function_method();
                        }
                        let i = self.consts.add_str(key);
                        self.emit1("OBJ_SET", i as i64);
                    }
                }
            }
            Expression::AwaitExpression(a) => {
                self.compile_expr(&a.argument)?;
                // The parser only accepts await inside an async function or a
                // module top level, so the enclosing frame runs async. Raise the
                // flag (already set for a source `async` function; this is what
                // turns a module main with top-level await into a promise) and
                // suspend. AWAIT_TOP is the module-root form; both suspend the
                // same way in the runtime.
                let top = self.fns.last().expect("frame").is_module_main;
                self.fns.last_mut().expect("frame").is_async = true;
                self.emit0(if top { "AWAIT_TOP" } else { "AWAIT" });
            }
            Expression::YieldExpression(y) => {
                // The parser only accepts yield inside a generator, so the frame
                // is a generator. `yield arg` suspends with the value; the driver
                // pushes the value sent to the next `next` call as this
                // expression's result. `yield* arg` pushes the iterable and
                // delegates: the driver drives its iterator, forwarding
                // next/throw/return, and leaves the delegate's return value here.
                // The sync and async generator drivers both support yield*.
                // The async driver runs the spec's async delegation loop
                // itself, wrapping a sync delegate as async-from-sync.
                match &y.argument {
                    Some(arg) if y.delegate => {
                        // V8 reports a failed delegation, and a failed call or
                        // construct of the operand, as `yield* (intermediate
                        // value)`, unless the operand is a plain name or literal.
                        // V8 rewrites each try region around the yield* (a try
                        // with catch and finally is two), and each one adds an
                        // intermediate value to the printed label.
                        let frame = self.fns.last().expect("frame");
                        let tail = if frame.is_async {
                            TAIL_ASYNC
                        } else {
                            TAIL_ITER
                        };
                        let tries = frame
                            .handlers
                            .iter()
                            .filter(|h| !matches!(h, HandlerKind::Iterator))
                            .count();
                        let site = format!(
                            "{YIELD_STAR_LABEL}{}",
                            call_site::INTERMEDIATE.repeat(tries)
                        );
                        let label = || Some(site.clone());
                        let call = CallLabel {
                            label: label(),
                            tail,
                        };
                        let new = CallLabel {
                            label: label(),
                            tail: TAIL_NEW,
                        };
                        self.compile_iterated_operand(arg, Some(call), Some(new))?;
                        if yield_star_traced(arg) {
                            self.note_site(&site, tail);
                        }
                    }
                    Some(arg) => self.compile_expr(arg)?,
                    None => self.emit0("PUSH_UNDEF"),
                }
                self.emit0(if y.delegate { "YIELD_STAR" } else { "YIELD" });
            }
            Expression::TaggedTemplateExpression(tagged) => self.compile_tagged_template(tagged)?,
            Expression::ImportMeta(_) => {
                // import.meta is read from the native module wrapper.
                self.uses_import_meta = true;
                self.emit0("IMPORT_META");
            }
            Expression::NewTarget(_) => {
                self.emit0("LOAD_NEW_TARGET");
            }
            Expression::ImportExpression(i) => {
                // Dynamic import() calls the native import the wrapper supplies.
                // Import options and phases are not forwarded yet.
                if i.options.is_some() || i.phase.is_some() {
                    return Err(Unsupported("dynamic import options or phase"));
                }
                self.compile_expr(&i.source)?;
                self.uses_dynamic_import = true;
                self.emit0("DYNAMIC_IMPORT");
            }
            _ => return Err(Unsupported("expression outside the subset")),
        }
        Ok(())
    }

    fn compile_unary(&mut self, u: &oxc_ast::ast::UnaryExpression<'_>) -> R<()> {
        match u.operator {
            UnaryOperator::Typeof => {
                if let Expression::Identifier(id) = &u.argument {
                    self.emit_typeof_name(id.name.as_str())?;
                } else {
                    self.compile_expr(&u.argument)?;
                    self.emit0("TYPEOF");
                }
            }
            UnaryOperator::UnaryNegation => {
                self.compile_expr(&u.argument)?;
                self.emit0("NEG");
            }
            UnaryOperator::UnaryPlus => {
                self.compile_expr(&u.argument)?;
                self.emit0("POS");
            }
            UnaryOperator::LogicalNot => {
                self.compile_expr(&u.argument)?;
                self.emit0("NOT");
            }
            UnaryOperator::BitwiseNot => {
                self.compile_expr(&u.argument)?;
                self.emit0("BNOT");
            }
            UnaryOperator::Void => {
                self.compile_expr(&u.argument)?;
                self.emit0("POP");
                self.emit0("PUSH_UNDEF");
            }
            UnaryOperator::Delete => match strip_parens(&u.argument) {
                // `delete super.x` throws a ReferenceError once a computed key
                // evaluates. V8 neither checks `this` nor converts the key.
                Expression::StaticMemberExpression(m)
                    if matches!(m.object, Expression::Super(_)) =>
                {
                    self.emit0("DELETE_SUPER");
                }
                Expression::ComputedMemberExpression(m)
                    if matches!(m.object, Expression::Super(_)) =>
                {
                    self.compile_expr(&m.expression)?;
                    self.emit0("POP");
                    self.emit0("DELETE_SUPER");
                }
                Expression::StaticMemberExpression(m) if !m.optional => {
                    self.compile_expr(&m.object)?;
                    let i = self.consts.add_str(m.property.name.as_str());
                    self.emit1("DELETE_PROP", i as i64);
                }
                Expression::ComputedMemberExpression(m) if !m.optional => {
                    self.compile_expr(&m.object)?;
                    self.compile_expr(&m.expression)?;
                    self.emit0("DELETE_PROP_DYN");
                }
                // `delete x` on a plain binding is a strict-mode syntax error,
                // and an optional or private member delete is out of the subset.
                _ => return Err(Unsupported("delete of this target")),
            },
        }
        Ok(())
    }

    /// Compile `obj.key <op>= rhs` and `obj[key] <op>= rhs` (plain compound) by
    /// evaluating the object (and computed key) once, reading the current value,
    /// combining, and writing back. The result is the stored value.
    fn compile_member_compound(
        &mut self,
        me: &MemberExpression<'_>,
        bin: &'static str,
        rhs: &Expression<'_>,
    ) -> R<()> {
        if is_super_member(me) {
            return self.compile_super_compound(me, bin, rhs);
        }
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional assignment target"));
                }
                let key = self.consts.add_str(m.property.name.as_str());
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                self.emit1("GET_PROP", key as i64);
                self.compile_expr(rhs)?;
                self.emit0(bin);
                self.emit1("SET_PROP", key as i64);
            }
            MemberExpression::ComputedMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional assignment target"));
                }
                let t_o = self.declare_temp();
                let t_k = self.declare_temp();
                let t_v = self.declare_temp();
                self.compile_expr(&m.object)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_o));
                self.compile_expr(&m.expression)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit0("GET_PROP_DYN");
                self.compile_expr(rhs)?;
                self.emit0(bin);
                self.emit1("INIT_SLOT", pack_addr(0, t_v));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                self.emit0("SET_PROP_DYN");
            }
            MemberExpression::PrivateFieldExpression(m) => {
                // `obj.#x <op>= rhs`: read through the private env, combine, write
                // back. The receiver runs once and the brand check happens on
                // both the read and the write.
                let t_o = self.declare_temp();
                let t_v = self.declare_temp();
                let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                self.compile_expr(&m.object)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("GET_PRIVATE", i as i64);
                self.compile_expr(rhs)?;
                self.emit0(bin);
                self.emit1("INIT_SLOT", pack_addr(0, t_v));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                self.emit1("SET_PRIVATE", i as i64);
            }
        }
        Ok(())
    }

    /// Compile `obj.key <op>= rhs` for the logical operators (`&&=`, `||=`,
    /// `??=`), which read the current value and assign `rhs` only when the
    /// short-circuit condition fails. `keep_jump` is the KEEP jump that skips the
    /// assignment: truthy for `||=`, falsy for `&&=`, non-nullish for `??=`. The
    /// object (and computed key) is evaluated once; `rhs` only when it runs.
    fn compile_member_logical(
        &mut self,
        me: &MemberExpression<'_>,
        keep_jump: &'static str,
        rhs: &Expression<'_>,
    ) -> R<()> {
        if is_super_member(me) {
            return self.compile_super_logical(me, keep_jump, rhs);
        }
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional assignment target"));
                }
                let key = self.consts.add_str(m.property.name.as_str());
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                self.emit1("GET_PROP", key as i64);
                let keep = self.emit_jump(keep_jump);
                self.compile_expr(rhs)?;
                self.emit1("SET_PROP", key as i64);
                let to_end = self.emit_jump("JMP");
                self.patch_here(keep);
                self.emit0("SWAP");
                self.emit0("POP");
                self.patch_here(to_end);
            }
            MemberExpression::ComputedMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional assignment target"));
                }
                let t_o = self.declare_temp();
                let t_k = self.declare_temp();
                self.compile_expr(&m.object)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_o));
                self.compile_expr(&m.expression)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit0("GET_PROP_DYN");
                let keep = self.emit_jump(keep_jump);
                let t_v = self.declare_temp();
                self.compile_expr(rhs)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_v));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                self.emit0("SET_PROP_DYN");
                let to_end = self.emit_jump("JMP");
                self.patch_here(keep);
                self.patch_here(to_end);
            }
            MemberExpression::PrivateFieldExpression(m) => {
                // `obj.#x &&= rhs` and the other logical compounds: read through
                // the private env, assign only when the short-circuit fails.
                let t_o = self.declare_temp();
                let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                self.compile_expr(&m.object)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("GET_PRIVATE", i as i64);
                let keep = self.emit_jump(keep_jump);
                let t_v = self.declare_temp();
                self.compile_expr(rhs)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_v));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                self.emit1("SET_PRIVATE", i as i64);
                let to_end = self.emit_jump("JMP");
                self.patch_here(keep);
                self.patch_here(to_end);
            }
        }
        Ok(())
    }

    fn compile_logical(&mut self, l: &oxc_ast::ast::LogicalExpression<'_>) -> R<()> {
        self.compile_expr(&l.left)?;
        let short = match l.operator {
            LogicalOperator::And => "JMP_IF_FALSY_KEEP",
            LogicalOperator::Or => "JMP_IF_TRUTHY_KEEP",
            LogicalOperator::Coalesce => "JMP_IF_NOT_NULLISH_KEEP",
        };
        let to_end = self.emit_jump(short);
        self.compile_expr(&l.right)?;
        self.patch_here(to_end);
        Ok(())
    }

    fn compile_assign(&mut self, node: &AssignmentExpression<'_>) -> R<()> {
        match node.operator {
            AssignmentOperator::Assign => match &node.left {
                AssignmentTarget::AssignmentTargetIdentifier(id) => {
                    // Assigning an anonymous class, function, or arrow to a plain
                    // identifier infers the binding's name, the same as a
                    // declarator does, so route it through the named path.
                    self.compile_named_expr(&node.right, id.name.as_str())?;
                    self.emit_store_name(id.name.as_str());
                }
                AssignmentTarget::ArrayAssignmentTarget(_)
                | AssignmentTarget::ObjectAssignmentTarget(_) => {
                    // The assignment value is the right side; keep a copy as the
                    // expression result and destructure the duplicate.
                    if matches!(node.left, AssignmentTarget::ArrayAssignmentTarget(_)) {
                        let call = CallLabel {
                            label: None,
                            tail: TAIL_CALL_ITER,
                        };
                        self.compile_iterated_operand(&node.right, Some(call), None)?;
                    } else {
                        self.compile_expr(&node.right)?;
                    }
                    self.emit0("DUP");
                    let source = PatternSource::assigned(&node.right, false);
                    self.destructure_assign(&node.left, &source)?;
                }
                other => {
                    let me = other
                        .as_member_expression()
                        .ok_or(Unsupported("assignment target"))?;
                    match me {
                        MemberExpression::StaticMemberExpression(m) => {
                            if m.optional {
                                return Err(Unsupported("optional assignment target"));
                            }
                            if matches!(&m.object, Expression::Super(_)) {
                                // `super.x = v`: `this` is checked before the
                                // right side; the home object's prototype is read
                                // at the write, as V8 does, with `this` as the
                                // receiver. The low
                                // operand bit marks strict code, where a failed
                                // write throws.
                                self.compile_super_assign(me, &node.right)?;
                            } else {
                                self.compile_expr(&m.object)?;
                                self.compile_expr(&node.right)?;
                                let i = self.consts.add_str(m.property.name.as_str());
                                self.emit1("SET_PROP", i as i64);
                            }
                        }
                        MemberExpression::ComputedMemberExpression(m) => {
                            if m.optional {
                                return Err(Unsupported("optional assignment target"));
                            }
                            if matches!(&m.object, Expression::Super(_)) {
                                // `super[k] = v`: the key converts after the
                                // right side, at SUPER_SET_DYN.
                                self.compile_super_assign(me, &node.right)?;
                            } else {
                                self.compile_expr(&m.object)?;
                                self.compile_expr(&m.expression)?;
                                self.compile_expr(&node.right)?;
                                self.emit0("SET_PROP_DYN");
                            }
                        }
                        MemberExpression::PrivateFieldExpression(m) => {
                            // `obj.#x = v`: write through the class private env,
                            // which brand-checks the receiver.
                            self.compile_expr(&m.object)?;
                            self.compile_expr(&node.right)?;
                            let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                            self.emit1("SET_PRIVATE", i as i64);
                        }
                    }
                }
            },
            AssignmentOperator::LogicalAnd
            | AssignmentOperator::LogicalOr
            | AssignmentOperator::LogicalNullish => {
                let short = match node.operator {
                    AssignmentOperator::LogicalAnd => "JMP_IF_FALSY_KEEP",
                    AssignmentOperator::LogicalOr => "JMP_IF_TRUTHY_KEEP",
                    _ => "JMP_IF_NOT_NULLISH_KEEP",
                };
                match &node.left {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => {
                        self.emit_load_name(id.name.as_str())?;
                        // The KEEP jump pops the read value on the assign path and
                        // keeps it on the short-circuit path, so the branch below
                        // must not pop again. A second POP here ate the value below
                        // on the stack (an earlier call argument), corrupting a
                        // `f(x, (a ??= b))` call.
                        let to_end = self.emit_jump(short);
                        // `x ||= class {}` names the class `x`, as `=` does.
                        self.compile_named_expr(&node.right, id.name.as_str())?;
                        self.emit_store_name(id.name.as_str());
                        self.patch_here(to_end);
                    }
                    left => {
                        let me = left
                            .as_member_expression()
                            .ok_or(Unsupported("logical assignment to this target"))?;
                        self.compile_member_logical(me, short, &node.right)?;
                    }
                }
            }
            other => {
                let bin = compound_binary_op(other)?;
                match &node.left {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => {
                        self.emit_load_name(id.name.as_str())?;
                        self.compile_expr(&node.right)?;
                        self.emit0(bin);
                        self.emit_store_name(id.name.as_str());
                    }
                    left => {
                        let me = left
                            .as_member_expression()
                            .ok_or(Unsupported("compound assignment to this target"))?;
                        self.compile_member_compound(me, bin, &node.right)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Compile an expression whose value the caller pops unused. A postfix
    /// update there compiles as a prefix one: the same read, conversion and
    /// write without keeping the old value, so `i++` in a for loop's update
    /// is three instructions instead of six. Pushes one value, as
    /// `compile_expr` does.
    fn compile_expr_discard(&mut self, expr: &Expression<'_>) -> R<()> {
        match expr {
            Expression::UpdateExpression(u) => self.compile_update(u, true),
            Expression::ParenthesizedExpression(p) => self.compile_expr_discard(&p.expression),
            Expression::SequenceExpression(seq) => {
                let n = seq.expressions.len();
                for (i, e) in seq.expressions.iter().enumerate() {
                    self.compile_expr_discard(e)?;
                    if i + 1 < n {
                        self.emit0("POP");
                    }
                }
                Ok(())
            }
            _ => self.compile_expr(expr),
        }
    }

    /// Compile `x++`, `--x` and the member forms. `prefix` is the operator's
    /// position, or true where the caller discards the value.
    fn compile_update(&mut self, node: &oxc_ast::ast::UpdateExpression<'_>, prefix: bool) -> R<()> {
        let step = match node.operator {
            UpdateOperator::Increment => "INC",
            UpdateOperator::Decrement => "DEC",
        };
        let id = match &node.argument {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => id,
            other => {
                let me = other
                    .as_member_expression()
                    .ok_or(Unsupported("update on this target"))?;
                return self.compile_member_update(me, step, prefix);
            }
        };
        let name = id.name.as_str().to_string();
        // INC and DEC run `++` and `--`, which ToNumeric the operand and step
        // it in its own type, so a BigInt stays a BigInt. A postfix update
        // yields the converted old value, so it converts first and keeps a copy.
        self.emit_load_name(&name)?;
        if prefix {
            self.emit0(step);
            self.emit_store_name(&name);
        } else {
            self.emit0("TO_NUMERIC");
            self.emit0("DUP");
            self.emit0(step);
            self.emit_store_name(&name);
            self.emit0("POP");
        }
        Ok(())
    }

    /// Compile `obj.key++`, `--obj[key]`, and friends. The object (and computed
    /// key) is evaluated once. Like the identifier form, the operand goes
    /// through `TO_NUMERIC` and then `INC` or `DEC`, so a BigInt operand stays a
    /// BigInt. A prefix update yields the new value, a postfix update the old.
    fn compile_member_update(
        &mut self,
        me: &MemberExpression<'_>,
        step: &'static str,
        prefix: bool,
    ) -> R<()> {
        if is_super_member(me) {
            return self.compile_super_update(me, step, prefix);
        }
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional update target"));
                }
                let key = self.consts.add_str(m.property.name.as_str());
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                self.emit1("GET_PROP", key as i64);
                if prefix {
                    self.emit0(step);
                    self.emit1("SET_PROP", key as i64);
                } else {
                    self.emit0("TO_NUMERIC");
                    let t_old = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_old));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_old));
                    self.emit0(step);
                    self.emit1("SET_PROP", key as i64);
                    self.emit0("POP");
                    self.emit1("LOAD_SLOT", pack_addr(0, t_old));
                }
            }
            MemberExpression::ComputedMemberExpression(m) => {
                if m.optional {
                    return Err(Unsupported("optional update target"));
                }
                let t_o = self.declare_temp();
                let t_k = self.declare_temp();
                self.compile_expr(&m.object)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_o));
                self.compile_expr(&m.expression)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit0("GET_PROP_DYN");
                if prefix {
                    self.emit0(step);
                    let t_v = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_v));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                    self.emit0("SET_PROP_DYN");
                } else {
                    self.emit0("TO_NUMERIC");
                    let t_old = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_old));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_old));
                    self.emit0(step);
                    let t_v = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_v));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                    self.emit0("SET_PROP_DYN");
                    self.emit0("POP");
                    self.emit1("LOAD_SLOT", pack_addr(0, t_old));
                }
            }
            MemberExpression::PrivateFieldExpression(m) => {
                // `obj.#x++` / `++obj.#x`: ToNumeric the current value, write
                // the stepped value, and leave the pre- or post-value.
                let t_o = self.declare_temp();
                let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                self.compile_expr(&m.object)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_o));
                self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                self.emit1("GET_PRIVATE", i as i64);
                self.emit0("TO_NUMERIC");
                if prefix {
                    self.emit0(step);
                    let t_v = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_v));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                    self.emit1("SET_PRIVATE", i as i64);
                } else {
                    let t_old = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_old));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_old));
                    self.emit0(step);
                    let t_v = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_v));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_o));
                    self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                    self.emit1("SET_PRIVATE", i as i64);
                    self.emit0("POP");
                    self.emit1("LOAD_SLOT", pack_addr(0, t_old));
                }
            }
        }
        Ok(())
    }

    // ---- super property references ----
    //
    // V8's order for a reference through `super`: `this` is checked first
    // (SUPER_BASE or SUPER_GET throw before a derived constructor's `super()`),
    // then a computed key evaluates. A read converts the key and reads the home
    // object's prototype at the get. A write runs the right side first, then
    // converts the key and reads the prototype at the put. A compound, logical
    // or update form reads the prototype and converts a computed key again for
    // the put, so it keeps the raw key in a temp.

    /// The opcode for `super[k] = v` in the current mode.
    fn super_set_dyn(&self) -> &'static str {
        if self.strict {
            "SUPER_SET_DYN"
        } else {
            "SUPER_SET_DYN_SLOPPY"
        }
    }

    /// The SUPER_SET operand for a static key: the const index with the strict
    /// bit low.
    fn super_set_operand(&mut self, name: &str) -> i64 {
        let i = self.consts.add_str(name);
        ((i as i64) << 1) | i64::from(self.strict)
    }

    /// Push the value of `super.x` or `super[x]`.
    fn compile_super_get(&mut self, me: &MemberExpression<'_>) -> R<()> {
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                let i = self.consts.add_str(m.property.name.as_str());
                self.emit1("SUPER_GET", i as i64);
            }
            MemberExpression::ComputedMemberExpression(m) => {
                self.emit0("SUPER_BASE");
                self.compile_expr(&m.expression)?;
                self.emit0("SUPER_GET_DYN");
            }
            MemberExpression::PrivateFieldExpression(_) => {
                return Err(Unsupported("private name on super"));
            }
        }
        Ok(())
    }

    /// Evaluate the parts of a `super` reference that come before its value:
    /// the `this` check and, for a computed key, the key into a temp. A
    /// destructuring target does this before the iterator step or property
    /// read that produces its value, as V8 does.
    fn prepare_super_target(&mut self, me: &MemberExpression<'_>) -> R<SuperRef> {
        self.emit0("SUPER_BASE");
        self.emit0("POP");
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                Ok(SuperRef::Static(m.property.name.as_str().to_string()))
            }
            MemberExpression::ComputedMemberExpression(m) => {
                let t_k = self.declare_temp();
                self.compile_expr(&m.expression)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_k));
                Ok(SuperRef::Computed(t_k))
            }
            MemberExpression::PrivateFieldExpression(_) => {
                Err(Unsupported("private name on super"))
            }
        }
    }

    /// Store the value on top of the stack through a prepared `super`
    /// reference, consuming it.
    fn store_super_target(&mut self, r: SuperRef) {
        match r {
            SuperRef::Static(name) => {
                self.emit0("SUPER_BASE");
                self.emit0("SWAP");
                let op = self.super_set_operand(&name);
                self.emit1("SUPER_SET", op);
            }
            SuperRef::Computed(t_k) => {
                let t_v = self.declare_temp();
                self.emit1("INIT_SLOT", pack_addr(0, t_v));
                self.emit0("SUPER_BASE");
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                let op = self.super_set_dyn();
                self.emit0(op);
            }
        }
        self.emit0("POP");
    }

    /// `super.x = v` and `super[k] = v`.
    fn compile_super_assign(&mut self, me: &MemberExpression<'_>, rhs: &Expression<'_>) -> R<()> {
        self.emit0("SUPER_BASE");
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                self.compile_expr(rhs)?;
                let op = self.super_set_operand(m.property.name.as_str());
                self.emit1("SUPER_SET", op);
            }
            MemberExpression::ComputedMemberExpression(m) => {
                self.compile_expr(&m.expression)?;
                self.compile_expr(rhs)?;
                let op = self.super_set_dyn();
                self.emit0(op);
            }
            MemberExpression::PrivateFieldExpression(_) => {
                return Err(Unsupported("private name on super"));
            }
        }
        Ok(())
    }

    /// Read a `super` reference for a compound, logical or update form,
    /// leaving `[home, value]` for a static key, or `[value]` with the raw key
    /// in the returned temp for a computed one.
    fn compile_super_read_for_write(&mut self, me: &MemberExpression<'_>) -> R<Option<usize>> {
        self.emit0("SUPER_BASE");
        match me {
            MemberExpression::StaticMemberExpression(m) => {
                let i = self.consts.add_str(m.property.name.as_str());
                self.emit1("SUPER_GET", i as i64);
                Ok(None)
            }
            MemberExpression::ComputedMemberExpression(m) => {
                let t_k = self.declare_temp();
                self.compile_expr(&m.expression)?;
                self.emit1("INIT_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit0("SUPER_GET_DYN");
                Ok(Some(t_k))
            }
            MemberExpression::PrivateFieldExpression(_) => {
                Err(Unsupported("private name on super"))
            }
        }
    }

    /// Write the new value on top of the stack back through the reference
    /// [`Self::compile_super_read_for_write`] read, leaving the value.
    fn compile_super_write_back(&mut self, me: &MemberExpression<'_>, t_k: Option<usize>) {
        match (me, t_k) {
            (MemberExpression::StaticMemberExpression(m), _) => {
                let op = self.super_set_operand(m.property.name.as_str());
                self.emit1("SUPER_SET", op);
            }
            (_, Some(t_k)) => {
                let t_v = self.declare_temp();
                self.emit1("INIT_SLOT", pack_addr(0, t_v));
                self.emit0("SUPER_BASE");
                self.emit1("LOAD_SLOT", pack_addr(0, t_k));
                self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                let op = self.super_set_dyn();
                self.emit0(op);
            }
            _ => unreachable!("a computed super read keeps its key"),
        }
    }

    /// `super.x += v` and the other compound operators.
    fn compile_super_compound(
        &mut self,
        me: &MemberExpression<'_>,
        bin: &'static str,
        rhs: &Expression<'_>,
    ) -> R<()> {
        let t_k = self.compile_super_read_for_write(me)?;
        self.compile_expr(rhs)?;
        self.emit0(bin);
        self.compile_super_write_back(me, t_k);
        Ok(())
    }

    /// `super.x ??= v` and the other logical assignments: the right side and
    /// the write run only when the short circuit fails.
    fn compile_super_logical(
        &mut self,
        me: &MemberExpression<'_>,
        keep_jump: &'static str,
        rhs: &Expression<'_>,
    ) -> R<()> {
        let t_k = self.compile_super_read_for_write(me)?;
        let keep = self.emit_jump(keep_jump);
        self.compile_expr(rhs)?;
        self.compile_super_write_back(me, t_k);
        let to_end = self.emit_jump("JMP");
        self.patch_here(keep);
        if t_k.is_none() {
            // Drop the home under the kept value.
            self.emit0("SWAP");
            self.emit0("POP");
        }
        self.patch_here(to_end);
        Ok(())
    }

    /// `super.x++`, `--super[k]` and friends, through `TO_NUMERIC` and then
    /// `INC` or `DEC` like the other update forms, so a BigInt stays a BigInt.
    fn compile_super_update(
        &mut self,
        me: &MemberExpression<'_>,
        step: &'static str,
        prefix: bool,
    ) -> R<()> {
        let t_k = self.compile_super_read_for_write(me)?;
        self.emit0("TO_NUMERIC");
        let t_old = if prefix {
            None
        } else {
            let t_old = self.declare_temp();
            self.emit1("INIT_SLOT", pack_addr(0, t_old));
            self.emit1("LOAD_SLOT", pack_addr(0, t_old));
            Some(t_old)
        };
        self.emit0(step);
        self.compile_super_write_back(me, t_k);
        if let Some(t_old) = t_old {
            self.emit0("POP");
            self.emit1("LOAD_SLOT", pack_addr(0, t_old));
        }
        Ok(())
    }

    /// Push `[this, method]` for a call or tagged template through `super`.
    /// SUPER_GET or SUPER_BASE checks `this` before PUSH_THIS reads it, so a
    /// derived constructor throws V8's `super` message.
    fn compile_super_callee(&mut self, me: &MemberExpression<'_>) -> R<()> {
        self.compile_super_get(me)?;
        self.emit0("PUSH_THIS");
        self.emit0("SWAP");
        Ok(())
    }

    fn compile_call(&mut self, call: &oxc_ast::ast::CallExpression<'_>) -> R<()> {
        // Taken first, so a call nested in the callee or arguments never sees it.
        let site = self.call_label(&call.callee, TAIL_CALL);
        if call.optional {
            return Err(Unsupported("optional call"));
        }
        // Parentheses preserve the receiver of a method reference. A comma
        // expression drops the receiver, so leave that expression intact.
        let mut callee = &call.callee;
        while let Expression::ParenthesizedExpression(parenthesized) = callee {
            callee = &parenthesized.expression;
        }
        if let Expression::ChainExpression(chain) = callee {
            self.compile_chain_value(chain, true)?;
            let (argc, spread) = self.compile_args(&call.arguments)?;
            self.note_call(&site);
            if spread {
                self.emit0("CALL_METHOD_APPLY");
            } else {
                self.emit1("CALL_METHOD", argc as i64);
            }
            return Ok(());
        }
        // Direct eval observes its caller's lexical bindings. An indirect
        // global call from the VM would give a different environment.
        if let Expression::Identifier(id) = callee {
            if id.name == "eval" {
                return Err(Unsupported("direct eval"));
            }
        }
        match callee {
            // super(...args): construct the superclass and bind `this`.
            Expression::Super(_) if self.final_spread_super(&call.arguments) => {
                self.compile_final_spread_super(&call.arguments)?;
            }
            Expression::Super(_) => {
                let (argc, spread) = self.compile_args(&call.arguments)?;
                if spread {
                    // The arguments were gathered into one array; construct the
                    // superclass by applying it, the same as a spread call or new.
                    // A spread whose iterator has no callable next names the
                    // call, which V8 prints as `super`.
                    self.note_site("super", TAIL_CALL);
                    self.emit0("SUPER_CALL_APPLY");
                } else {
                    self.emit1("SUPER_CALL", argc as i64);
                }
            }
            // super.method(args) and super[k](args): the receiver is `this`, but
            // the method comes from the prototype of the method's home object.
            Expression::StaticMemberExpression(_) | Expression::ComputedMemberExpression(_)
                if callee
                    .as_member_expression()
                    .is_some_and(|me| !me.optional() && is_super_member(me)) =>
            {
                self.compile_super_callee(callee.as_member_expression().expect("a member callee"))?;
                let (argc, spread) = self.compile_args(&call.arguments)?;
                if spread {
                    // The args were gathered into one array. With the receiver
                    // `this` and the super-prototype method already on the stack,
                    // apply the method, the same as a spread call on an ordinary
                    // member: `super.m(...a)` is `superProto.m.apply(this, a)`.
                    self.note_call(&site);
                    self.emit0("CALL_METHOD_APPLY");
                } else {
                    self.note_call(&site);
                    self.emit1("CALL_METHOD", argc as i64);
                }
            }
            Expression::StaticMemberExpression(m) if !m.optional => {
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                let i = self.consts.add_str(m.property.name.as_str());
                self.emit1("GET_PROP", i as i64);
                let (argc, spread) = self.compile_args(&call.arguments)?;
                if spread {
                    self.note_call(&site);
                    self.emit0("CALL_METHOD_APPLY");
                } else {
                    self.note_call(&site);
                    self.emit1("CALL_METHOD", argc as i64);
                }
            }
            Expression::ComputedMemberExpression(m) if !m.optional => {
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                self.compile_expr(&m.expression)?;
                self.emit0("GET_PROP_DYN");
                let (argc, spread) = self.compile_args(&call.arguments)?;
                if spread {
                    self.note_call(&site);
                    self.emit0("CALL_METHOD_APPLY");
                } else {
                    self.note_call(&site);
                    self.emit1("CALL_METHOD", argc as i64);
                }
            }
            // `obj.#x(args)`: the receiver is kept so a private field holding a
            // regular function sees the right `this`.
            Expression::PrivateFieldExpression(m) if !m.optional => {
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                self.emit1("GET_PRIVATE", i as i64);
                let (argc, spread) = self.compile_args(&call.arguments)?;
                if spread {
                    self.note_call(&site);
                    self.emit0("CALL_METHOD_APPLY");
                } else {
                    self.note_call(&site);
                    self.emit1("CALL_METHOD", argc as i64);
                }
            }
            callee => {
                self.compile_expr(callee)?;
                let (argc, spread) = self.compile_args(&call.arguments)?;
                if spread {
                    self.note_call(&site);
                    self.emit0("CALL_APPLY");
                } else {
                    self.note_call(&site);
                    self.emit1("CALL", argc as i64);
                }
            }
        }
        Ok(())
    }

    /// `tag`...`` calls `tag(strings, ...substitutions)`. The strings object is a
    /// frozen const built once per site (see `ConstPool::add_template`), so the
    /// call site always passes the same object. A member tag keeps its receiver
    /// so `this` is the object, matching a normal method call.
    fn compile_tagged_template(
        &mut self,
        tagged: &oxc_ast::ast::TaggedTemplateExpression<'_>,
    ) -> R<()> {
        let mut tag = &tagged.tag;
        while let Expression::ParenthesizedExpression(p) = tag {
            tag = &p.expression;
        }
        let quasi = &tagged.quasi;
        let cooked: Vec<Option<TemplateCooked>> = quasi
            .quasis
            .iter()
            .map(|q| {
                q.value.cooked.map(|c| match c.as_str() {
                    Some(text) => TemplateCooked::Utf8(text.to_string()),
                    None => TemplateCooked::Utf16(c.encode_utf16().collect()),
                })
            })
            .collect();
        let raw: Vec<String> = quasi
            .quasis
            .iter()
            .map(|q| q.value.raw.as_str().to_string())
            .collect();
        let strings = self.consts.add_template(&cooked, &raw);
        let site = self.call_label(tag, TAIL_CALL);
        let is_method = match tag {
            Expression::StaticMemberExpression(_) | Expression::ComputedMemberExpression(_)
                if tag.as_member_expression().is_some_and(is_super_member) =>
            {
                self.compile_super_callee(tag.as_member_expression().expect("a member tag"))?;
                true
            }
            Expression::StaticMemberExpression(m) if !m.optional => {
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                let i = self.consts.add_str(m.property.name.as_str());
                self.emit1("GET_PROP", i as i64);
                true
            }
            Expression::ComputedMemberExpression(m) if !m.optional => {
                self.compile_expr(&m.object)?;
                self.emit0("DUP");
                self.compile_expr(&m.expression)?;
                self.emit0("GET_PROP_DYN");
                true
            }
            Expression::ChainExpression(chain) => {
                self.compile_chain_value(chain, true)?;
                true
            }
            other => {
                self.compile_expr(other)?;
                false
            }
        };
        self.emit1("PUSH_CONST", strings as i64);
        for expr in &quasi.expressions {
            self.compile_expr(expr)?;
        }
        let argc = (quasi.expressions.len() + 1) as i64;
        self.note_call(&site);
        if is_method {
            self.emit1("CALL_METHOD", argc);
        } else {
            self.emit1("CALL", argc);
        }
        Ok(())
    }

    // A chain maintains [receiver, value] as its stack pair. The receiver is
    // preserved across a method lookup and consumed only when a call occurs.
    // Every optional step jumps to the same final result on nullish input, so
    // subsequent computed keys and arguments are never evaluated.
    fn compile_chain(&mut self, chain: &ChainExpression<'_>) -> R<()> {
        self.compile_chain_value(chain, false)
    }

    /// Compile a chain and leave the value, or with `keep_receiver` the
    /// `[receiver, value]` pair a call through `(a?.b)()` or a tag `(a?.b)`` `
    /// uses: a parenthesized chain is still a reference, so the call gets `a` as
    /// `this`. A short circuit leaves `[undefined, undefined]`, and a chain that
    /// ends in a call has no receiver.
    fn compile_chain_value(&mut self, chain: &ChainExpression<'_>, keep_receiver: bool) -> R<()> {
        let mut early_exits = Vec::new();
        match &chain.expression {
            ChainElement::StaticMemberExpression(member) => {
                self.compile_chain_static(member, &mut early_exits)?;
            }
            ChainElement::ComputedMemberExpression(member) => {
                self.compile_chain_computed(member, &mut early_exits)?;
            }
            ChainElement::PrivateFieldExpression(member) => {
                self.compile_chain_private(member, &mut early_exits)?;
            }
            ChainElement::CallExpression(call) => {
                self.compile_chain_call(call, &mut early_exits)?;
            }
            _ => return Err(Unsupported("unsupported chain element")),
        }
        if keep_receiver {
            if early_exits.is_empty() {
                return Ok(());
            }
            let over = self.emit_jump("JMP");
            for exit in early_exits {
                self.patch_here(exit);
            }
            self.emit0("PUSH_UNDEF");
            self.patch_here(over);
            return Ok(());
        }
        self.emit0("SWAP");
        self.emit0("POP");
        for exit in early_exits {
            self.patch_here(exit);
        }
        Ok(())
    }

    fn compile_chain_inner(&mut self, expr: &Expression<'_>, exits: &mut Vec<usize>) -> R<()> {
        match expr {
            Expression::StaticMemberExpression(member) => self.compile_chain_static(member, exits),
            Expression::ComputedMemberExpression(member) => {
                self.compile_chain_computed(member, exits)
            }
            Expression::PrivateFieldExpression(member) => self.compile_chain_private(member, exits),
            Expression::CallExpression(call) => self.compile_chain_call(call, exits),
            base => {
                self.emit0("PUSH_UNDEF");
                self.compile_expr(base)
            }
        }
    }

    fn optional_chain_guard(&mut self, exits: &mut Vec<usize>) {
        self.emit0("DUP");
        let present = self.emit_jump("JMP_IF_NOT_NULLISH_KEEP");
        // On nullish input the jump opcode discarded the duplicate. Discard
        // the receiver and value, then push the chain's undefined result.
        self.emit0("POP");
        self.emit0("POP");
        self.emit0("PUSH_UNDEF");
        exits.push(self.emit_jump("JMP"));
        self.patch_here(present);
        self.emit0("POP");
    }

    fn compile_chain_static(
        &mut self,
        member: &StaticMemberExpression<'_>,
        exits: &mut Vec<usize>,
    ) -> R<()> {
        if matches!(&member.object, Expression::Super(_)) {
            // `super.x?.y`, `super.m?.()`: the pair is `[this, super.x]`.
            let i = self.consts.add_str(member.property.name.as_str());
            self.emit1("SUPER_GET", i as i64);
            self.emit0("PUSH_THIS");
            self.emit0("SWAP");
            return Ok(());
        }
        self.compile_chain_inner(&member.object, exits)?;
        if member.optional {
            self.optional_chain_guard(exits);
        }
        self.emit0("SWAP");
        self.emit0("POP");
        self.emit0("DUP");
        let index = self.consts.add_str(member.property.name.as_str());
        self.emit1("GET_PROP", index as i64);
        Ok(())
    }

    fn compile_chain_computed(
        &mut self,
        member: &ComputedMemberExpression<'_>,
        exits: &mut Vec<usize>,
    ) -> R<()> {
        if matches!(&member.object, Expression::Super(_)) {
            // `super[k]?.y`: the pair is `[this, super[k]]`.
            self.emit0("SUPER_BASE");
            self.compile_expr(&member.expression)?;
            self.emit0("SUPER_GET_DYN");
            self.emit0("PUSH_THIS");
            self.emit0("SWAP");
            return Ok(());
        }
        self.compile_chain_inner(&member.object, exits)?;
        if member.optional {
            self.optional_chain_guard(exits);
        }
        self.emit0("SWAP");
        self.emit0("POP");
        self.emit0("DUP");
        self.compile_expr(&member.expression)?;
        self.emit0("GET_PROP_DYN");
        Ok(())
    }

    fn compile_chain_private(
        &mut self,
        member: &oxc_ast::ast::PrivateFieldExpression<'_>,
        exits: &mut Vec<usize>,
    ) -> R<()> {
        self.compile_chain_inner(&member.object, exits)?;
        if member.optional {
            self.optional_chain_guard(exits);
        }
        self.emit0("SWAP");
        self.emit0("POP");
        // Keep the receiver for a subsequent call (`obj?.#fn()`); GET_PRIVATE
        // performs the same brand check as an ordinary private member read.
        self.emit0("DUP");
        let index = self
            .consts
            .add_str(format!("#{}", member.field.name).as_str());
        self.emit1("GET_PRIVATE", index as i64);
        Ok(())
    }

    fn compile_chain_call(
        &mut self,
        call: &oxc_ast::ast::CallExpression<'_>,
        exits: &mut Vec<usize>,
    ) -> R<()> {
        let site = call_site::render(&call.callee).map(|label| (label, TAIL_CALL));
        self.compile_chain_inner(&call.callee, exits)?;
        if call.optional {
            self.optional_chain_guard(exits);
        }
        let (count, spread) = self.compile_args(&call.arguments)?;
        self.note_call(&site);
        if spread {
            self.emit0("CALL_METHOD_APPLY");
        } else {
            self.emit1("CALL_METHOD", count as i64);
        }
        self.emit0("PUSH_UNDEF");
        self.emit0("SWAP");
        Ok(())
    }

    /// Whether `super(args)` is in the derived constructor's own body and its
    /// only spread is the last argument: V8 finds the target constructor
    /// between that spread's evaluation and its iteration.
    fn final_spread_super(&self, args: &[Argument<'_>]) -> bool {
        self.derived_ctor == Some(self.fns.len())
            && matches!(args.last(), Some(Argument::SpreadElement(_)))
            && args
                .iter()
                .filter(|arg| matches!(arg, Argument::SpreadElement(_)))
                .count()
                == 1
    }

    /// `super(a, ...b)` in a derived constructor, in V8's order: the leading
    /// arguments and `b` evaluate, SUPER_FIND looks up the target, and only
    /// then does `b` spread. When the chain ends at a default base
    /// constructor, SUPER_FIND builds the instance and jumps past the spread.
    fn compile_final_spread_super(&mut self, args: &[Argument<'_>]) -> R<()> {
        let (last, leading) = args.split_last().expect("a final spread");
        let Argument::SpreadElement(element) = last else {
            unreachable!("final_spread_super checked the last argument");
        };
        self.emit0("ARR_EMPTY");
        for arg in leading {
            let expression = arg.as_expression().ok_or(Unsupported("call argument"))?;
            self.compile_expr(expression)?;
            self.emit0("ARR_APPEND");
        }
        self.compile_expr(&element.argument)?;
        let done = self.emit_jump("SUPER_FIND");
        let label = call_site::render(&element.argument)
            .and_then(|label| self.finish_label(&label))
            .unwrap_or_default();
        self.record_site(label, TAIL_SPREAD_CALL);
        self.emit0("ARR_SPREAD");
        self.note_site("super", TAIL_CALL);
        self.emit0("SUPER_CALL_APPLY");
        self.patch_here(done);
        Ok(())
    }

    fn compile_args(&mut self, args: &[Argument<'_>]) -> R<(usize, bool)> {
        let spreads = args
            .iter()
            .filter(|arg| matches!(arg, Argument::SpreadElement(_)))
            .count();
        let spread = spreads > 0;
        if spread {
            self.emit0("ARR_EMPTY");
        }
        for (i, arg) in args.iter().enumerate() {
            match arg {
                Argument::SpreadElement(element) => {
                    self.compile_expr(&element.argument)?;
                    // V8 runs a lone spread in the last position through
                    // CallWithSpread, which words its own errors. Any other
                    // spread builds an array first and reports by type.
                    if spreads == 1 && i + 1 == args.len() {
                        let label = call_site::render(&element.argument)
                            .and_then(|label| self.finish_label(&label))
                            .unwrap_or_default();
                        self.record_site(label, TAIL_SPREAD_CALL);
                    }
                    self.emit0("ARR_SPREAD");
                }
                other => {
                    let expression = other.as_expression().ok_or(Unsupported("call argument"))?;
                    self.compile_expr(expression)?;
                    if spread {
                        self.emit0("ARR_APPEND");
                    }
                }
            }
        }
        Ok((args.len(), spread))
    }

    // ---- name resolution ----

    fn current_scope_name<'a>(&'a self, name: &'a str) -> &'a str {
        let module_root =
            self.scopes.len() == 1 && self.fns.last().is_some_and(|frame| frame.is_module_main);
        if module_root {
            self.module_names.get(name).map_or(name, String::as_str)
        } else {
            name
        }
    }

    fn add_local(&mut self, name: &str) -> usize {
        let name = self.current_scope_name(name).to_string();
        let scope = self.scopes.last_mut().expect("a scope is open");
        let idx = scope.names.len();
        scope.names.push(name);
        idx
    }

    /// Reserve a throwaway slot in the current scope for an intermediate value,
    /// declared as a plain (var-kind) cell so it can be initialized and read
    /// freely. Used to hold the object, key, and new value while rewriting a
    /// member compound assignment or update, so each is evaluated once.
    fn declare_temp(&mut self) -> usize {
        let slot = self.add_local("*tmp*");
        self.emit1("DECLARE_SLOT", (slot as i64) << 2);
        slot
    }

    /// Store the destructured value on top of the stack into a binding leaf,
    /// consuming it. A lexical leaf initializes its TDZ cell; a `var` leaf
    /// stores and drops the duplicate the store leaves behind.
    fn bind_leaf(&mut self, name: &str, mode: BindMode) {
        match mode {
            BindMode::Lexical => self.emit_init_name(name),
            BindMode::Var => {
                self.emit_store_name(name);
                self.emit0("POP");
            }
            BindMode::GlobalLexical(is_const) => self.emit_global_lexical_init(name, is_const),
        }
    }

    /// Yield the value on top of the stack to the native wrapper, which
    /// initializes the classic top-level binding `name` with it, and record the
    /// binding so the wrapper writes its declarations in the same order.
    fn emit_global_lexical_init(&mut self, name: &str, is_const: bool) {
        self.emit0("YIELD");
        self.classic
            .as_mut()
            .expect("a global lexical binding is classic")
            .lexicals
            .push((name.to_string(), is_const));
    }

    fn emit_init_name(&mut self, name: &str) {
        let (depth, slot) = self
            .resolve(name)
            .expect("a destructuring leaf initializes a declared slot");
        self.emit1("INIT_SLOT", pack_addr(depth, slot));
    }

    /// Value on top of the stack: if it is `undefined`, replace it with the
    /// default. This is the per-leaf default of `{ a = 1 }` and `[a = 2]`, which
    /// applies only to `undefined`, not to `null` or other falsy values.
    /// `name` is the identifier the default initializes, if any: an anonymous
    /// function, arrow or class default takes it as its name, as V8's named
    /// evaluation does. A default for a member or pattern target keeps none.
    fn apply_default(&mut self, default: &Expression<'_>, name: Option<&str>) -> R<()> {
        self.emit0("DUP");
        self.emit0("PUSH_UNDEF");
        self.emit0("SEQ");
        let have = self.emit_jump("JMP_IF_FALSE");
        self.emit0("POP");
        match name {
            Some(name) => self.compile_named_expr(default, name)?,
            None => self.compile_expr(default)?,
        }
        self.patch_here(have);
        Ok(())
    }

    /// Compile a declarator's initializer and destructure it into `pattern`.
    fn compile_declared(
        &mut self,
        init: &Expression<'_>,
        pattern: &BindingPattern<'_>,
        mode: BindMode,
    ) -> R<()> {
        if matches!(pattern, BindingPattern::ArrayPattern(_)) {
            let call = CallLabel {
                label: None,
                tail: TAIL_CALL_ITER,
            };
            self.compile_iterated_operand(init, Some(call), None)?;
        } else {
            self.compile_expr(init)?;
        }
        self.destructure_binding(pattern, mode, &PatternSource::assigned(init, true))
    }

    /// Compile the value an iteration consumes. When a call or construct makes
    /// that value, V8 words its own TypeError for the iteration, so its site
    /// takes `call` or `new` instead of the plain label.
    fn compile_iterated_operand(
        &mut self,
        expr: &Expression<'_>,
        call: Option<CallLabel>,
        new: Option<CallLabel>,
    ) -> R<()> {
        match strip_parens(expr) {
            Expression::CallExpression(c) if !c.optional => self.call_site = call,
            Expression::TaggedTemplateExpression(_) => self.call_site = call,
            Expression::NewExpression(_) => self.call_site = new,
            _ => {}
        }
        self.compile_expr(expr)
    }

    /// `label` as shipped, or `None` when it prints a callable name the
    /// program drops.
    fn finish_label(&self, label: &str) -> Option<String> {
        call_site::finish(label, |_, offset| {
            !self.keep_names && self.callable_references.contains(&offset)
        })
    }

    /// Record the error label of the opcode emitted next. A label that spells
    /// a dropped callable name is left out, and the runtime uses V8's typed
    /// fallback text instead.
    fn note_site(&mut self, label: &str, tail: u8) {
        let Some(label) = self.finish_label(label) else {
            return;
        };
        self.record_site(label, tail);
    }

    /// Record `label`, as shipped, for the opcode emitted next.
    fn record_site(&mut self, label: String, tail: u8) {
        let next = self.labels.len();
        let index = *self.label_index.entry(label.clone()).or_insert(next);
        if index == next {
            self.labels.push(label);
        }
        let pc = self.code_len();
        self.fns
            .last_mut()
            .expect("frame")
            .error_sites
            .push((pc, index * 16 + tail as usize));
    }

    fn note_call(&mut self, site: &Option<(String, u8)>) {
        if let Some((label, tail)) = site {
            self.note_site(label, *tail);
        }
    }

    /// The label and tail for a call or construct of `callee`, taking a label
    /// [`compile_iterated_operand`](Self::compile_iterated_operand) left.
    fn call_label(&mut self, callee: &Expression<'_>, tail: u8) -> Option<(String, u8)> {
        match self.call_site.take() {
            Some(CallLabel {
                label: Some(label),
                tail,
            }) => Some((label, tail)),
            Some(CallLabel { label: None, tail }) => {
                call_site::render_iterated(callee).map(|l| (l, tail))
            }
            None => call_site::render(callee).map(|l| (l, tail)),
        }
    }

    /// Emit an object pattern's null check, worded as V8 words it for this
    /// source and first property. A first property V8 reports as a plain read
    /// needs no check: the read throws that message itself.
    fn require_object(&mut self, source: &ObjectSource, first: FirstProperty) {
        let named = |key: &str, label: &str| format!("property '{key}' of '{label}'");
        // The key the typed fallback names: the first property's, or for a
        // nested pattern with no named first property, the outer key it sits
        // under.
        let first_key = match (&first, source) {
            (FirstProperty::Named(key), _) => Some(key.clone()),
            (FirstProperty::Bare, ObjectSource::Property(key, _)) => key.clone(),
            _ => None,
        };
        let (text, form) = match (source, first) {
            (_, FirstProperty::Read) => return,
            (ObjectSource::Label(label), FirstProperty::Named(key)) => (named(&key, label), 0),
            (ObjectSource::Label(label), _) => (format!("'{label}'"), 0),
            (ObjectSource::Typed, FirstProperty::Named(key)) => {
                (format!("property '{key}' of "), 1)
            }
            (ObjectSource::Typed, _) => (String::new(), 1),
            (ObjectSource::Property(..) | ObjectSource::Plain, FirstProperty::Named(_)) => return,
            (ObjectSource::Property(key, outer), FirstProperty::Bare) => {
                match (key, outer.as_ref()) {
                    (Some(key), ObjectSource::Label(label)) => (named(key, label), 0),
                    (None, ObjectSource::Label(label)) => (format!("'{label}'"), 0),
                    (Some(key), ObjectSource::Typed) => (format!("property '{key}' of "), 1),
                    (None, ObjectSource::Typed) => (String::new(), 1),
                    _ => (String::new(), 2),
                }
            }
            (ObjectSource::Property(..) | ObjectSource::Plain, _) => (String::new(), 2),
        };
        // A label that spells a dropped callable name falls back to the typed
        // form, which names the value by its type.
        let (text, form) = match (self.finish_label(&text), first_key) {
            (Some(text), _) => (text, form),
            (None, Some(key)) => (format!("property '{key}' of "), 1),
            (None, None) => (String::new(), 1),
        };
        let index = self.consts.add_str(&text);
        self.emit1("REQUIRE_OBJECT", ((index as i64) << 2) | form);
    }

    /// Destructure the value on top of the stack into a binding pattern,
    /// consuming it. Leaves bind through [`bind_leaf`]. Array patterns walk the
    /// iterator protocol; object patterns read named properties and copy the
    /// remainder for `...rest`. `source` says how V8 names the value in a
    /// TypeError.
    fn destructure_binding(
        &mut self,
        pat: &BindingPattern<'_>,
        mode: BindMode,
        source: &PatternSource,
    ) -> R<()> {
        match pat {
            BindingPattern::BindingIdentifier(id) => {
                self.bind_leaf(id.name.as_str(), mode);
            }
            BindingPattern::AssignmentPattern(ap) => {
                let name = match &ap.left {
                    BindingPattern::BindingIdentifier(id) => Some(id.name.as_str()),
                    _ => None,
                };
                self.apply_default(&ap.right, name)?;
                self.destructure_binding(&ap.left, mode, &PatternSource::defaulted(&ap.right))?;
            }
            BindingPattern::ArrayPattern(arr) => {
                if let Some((label, tail)) = &source.array {
                    self.note_site(label, *tail);
                }
                self.open_pattern_iterator();
                let element = PatternSource::plain();
                for element_pattern in &arr.elements {
                    match element_pattern {
                        None => self.emit0("ITER_SKIP"),
                        Some(target) => {
                            self.emit0("ITER_NEXT_PUSH");
                            self.destructure_binding(target, mode, &element)?;
                        }
                    }
                }
                if let Some(rest) = &arr.rest {
                    self.emit0("ITER_REST_PUSH");
                    self.destructure_binding(&rest.argument, mode, &element)?;
                }
                self.close_pattern_iterator();
            }
            BindingPattern::ObjectPattern(obj) => {
                let first = match obj.properties.first() {
                    None if obj.rest.is_some() => FirstProperty::Rest,
                    None => FirstProperty::Bare,
                    Some(prop) if prop.computed => FirstProperty::Bare,
                    Some(prop) => match (static_key(&prop.key), &prop.value) {
                        (Some(_), BindingPattern::AssignmentPattern(_)) => FirstProperty::Read,
                        (Some(key), _) => FirstProperty::Named(key),
                        (None, _) => FirstProperty::Bare,
                    },
                };
                self.require_object(&source.object, first);
                let has_computed = obj.properties.iter().any(|prop| prop.computed);
                if obj.rest.is_some() && has_computed {
                    return self.destructure_object_rest_dynamic(obj, mode, source);
                }
                let mut excluded: Vec<String> = Vec::new();
                for prop in &obj.properties {
                    self.emit0("DUP");
                    let key = if prop.computed {
                        let key = prop
                            .key
                            .as_expression()
                            .ok_or(Unsupported("object pattern computed key"))?;
                        self.compile_expr(key)?;
                        self.emit0("GET_PROP_DYN");
                        None
                    } else {
                        let key = static_key(&prop.key).ok_or(Unsupported("object pattern key"))?;
                        let index = self.consts.add_str(&key);
                        excluded.push(key.clone());
                        self.emit1("GET_PROP", index as i64);
                        Some(key)
                    };
                    self.destructure_binding(&prop.value, mode, &source.property(key))?;
                }
                if let Some(rest) = &obj.rest {
                    let json = serde_json::to_string(&excluded).expect("string list serializes");
                    let index = self.consts.add_str(&json);
                    self.emit1("OBJ_REST", index as i64);
                    self.destructure_binding(&rest.argument, mode, &PatternSource::plain())?;
                } else {
                    self.emit0("POP");
                }
            }
        }
        Ok(())
    }

    /// Object pattern with `...rest` after a computed key: the excluded-key set
    /// is not known until the computed keys evaluate, so it is built in a runtime
    /// array and `OBJ_REST_DYN` reads it.
    fn destructure_object_rest_dynamic(
        &mut self,
        obj: &oxc_ast::ast::ObjectPattern<'_>,
        mode: BindMode,
        source: &PatternSource,
    ) -> R<()> {
        let excluded = self.declare_temp();
        self.emit0("ARR_EMPTY");
        self.emit1("INIT_SLOT", pack_addr(0, excluded));
        for prop in &obj.properties {
            let key_tmp = self.declare_temp();
            let key = if prop.computed {
                let key = prop
                    .key
                    .as_expression()
                    .ok_or(Unsupported("object pattern computed key"))?;
                self.compile_expr(key)?;
                None
            } else {
                let key = static_key(&prop.key).ok_or(Unsupported("object pattern key"))?;
                let index = self.consts.add_str(&key);
                self.emit1("PUSH_CONST", index as i64);
                Some(key)
            };
            self.emit1("INIT_SLOT", pack_addr(0, key_tmp));
            self.emit1("LOAD_SLOT", pack_addr(0, excluded));
            self.emit1("LOAD_SLOT", pack_addr(0, key_tmp));
            self.emit0("ARR_APPEND");
            self.emit0("POP");
            self.emit0("DUP");
            self.emit1("LOAD_SLOT", pack_addr(0, key_tmp));
            self.emit0("GET_PROP_DYN");
            self.destructure_binding(&prop.value, mode, &source.property(key))?;
        }
        let rest = obj.rest.as_ref().expect("dynamic rest path has a rest");
        self.emit1("LOAD_SLOT", pack_addr(0, excluded));
        self.emit0("OBJ_REST_DYN");
        self.destructure_binding(&rest.argument, mode, &PatternSource::plain())?;
        Ok(())
    }

    /// Destructure the value on top of the stack into an assignment target
    /// pattern (`[a, b] = v`, `({ a } = v)`), consuming it. Leaves store to an
    /// existing identifier or member, mirroring [`destructure_binding`] but
    /// targeting places rather than fresh bindings.
    fn destructure_assign(
        &mut self,
        target: &AssignmentTarget<'_>,
        source: &PatternSource,
    ) -> R<()> {
        match target {
            AssignmentTarget::ArrayAssignmentTarget(arr) => {
                if let Some((label, tail)) = &source.array {
                    self.note_site(label, *tail);
                }
                self.open_pattern_iterator();
                let element = PatternSource::plain();
                for element_target in &arr.elements {
                    match element_target {
                        None => self.emit0("ITER_SKIP"),
                        Some(target) => {
                            let prepared = self.prepare_element_target(target)?;
                            self.emit0("ITER_NEXT_PUSH");
                            self.assign_maybe_default(target, &element, prepared)?;
                        }
                    }
                }
                if let Some(rest) = &arr.rest {
                    match self.prepare_target(&rest.target)? {
                        Some(prepared) => {
                            self.emit0("ITER_REST_PUSH");
                            self.store_target(prepared);
                        }
                        None => {
                            self.emit0("ITER_REST_PUSH");
                            self.assign_leaf(&rest.target, &element)?;
                        }
                    }
                }
                self.close_pattern_iterator();
            }
            AssignmentTarget::ObjectAssignmentTarget(obj) => {
                let first = match obj.properties.first() {
                    None if obj.rest.is_some() => FirstProperty::Rest,
                    None => FirstProperty::Bare,
                    Some(AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id)) => {
                        if id.init.is_some() {
                            FirstProperty::Read
                        } else {
                            FirstProperty::Named(id.binding.name.as_str().to_string())
                        }
                    }
                    Some(AssignmentTargetProperty::AssignmentTargetPropertyProperty(pp)) => {
                        match (pp.computed, static_key(&pp.name), &pp.binding) {
                            (false, Some(_), binding)
                                if matches!(
                                    binding,
                                    AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(_)
                                ) || binding
                                    .as_assignment_target()
                                    .is_some_and(|t| t.as_member_expression().is_some()) =>
                            {
                                FirstProperty::Read
                            }
                            (false, Some(key), _) => FirstProperty::Named(key),
                            _ => FirstProperty::Bare,
                        }
                    }
                };
                self.require_object(&source.object, first);
                let mut excluded: Vec<String> = Vec::new();
                for prop in &obj.properties {
                    match prop {
                        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id) => {
                            let name = id.binding.name.as_str().to_string();
                            self.emit0("DUP");
                            let index = self.consts.add_str(&name);
                            self.emit1("GET_PROP", index as i64);
                            if let Some(init) = &id.init {
                                self.apply_default(init, Some(&name))?;
                            }
                            self.emit_store_name(&name);
                            self.emit0("POP");
                            excluded.push(name);
                        }
                        AssignmentTargetProperty::AssignmentTargetPropertyProperty(pp) => {
                            self.emit0("DUP");
                            // A member target is evaluated after the key and
                            // before the property read; the key converts first.
                            let is_member = maybe_default_member(&pp.binding).is_some();
                            let (key, prepared) = if pp.computed {
                                let key = pp
                                    .name
                                    .as_expression()
                                    .ok_or(Unsupported("object assign computed key"))?;
                                self.compile_expr(key)?;
                                if is_member {
                                    self.emit0("TO_PROPERTY_KEY");
                                }
                                let prepared = self.prepare_element_target(&pp.binding)?;
                                self.emit0("GET_PROP_DYN");
                                (None, prepared)
                            } else {
                                let key =
                                    static_key(&pp.name).ok_or(Unsupported("object assign key"))?;
                                let index = self.consts.add_str(&key);
                                excluded.push(key.clone());
                                let prepared = self.prepare_element_target(&pp.binding)?;
                                self.emit1("GET_PROP", index as i64);
                                (Some(key), prepared)
                            };
                            self.assign_maybe_default(
                                &pp.binding,
                                &source.property(key),
                                prepared,
                            )?;
                        }
                    }
                }
                if let Some(rest) = &obj.rest {
                    let json = serde_json::to_string(&excluded).expect("string list serializes");
                    let index = self.consts.add_str(&json);
                    match self.prepare_target(&rest.target)? {
                        Some(prepared) => {
                            self.emit1("OBJ_REST", index as i64);
                            self.store_target(prepared);
                        }
                        None => {
                            self.emit1("OBJ_REST", index as i64);
                            self.assign_leaf(&rest.target, &PatternSource::plain())?;
                        }
                    }
                } else {
                    self.emit0("POP");
                }
            }
            simple => self.assign_leaf(simple, source)?,
        }
        Ok(())
    }

    /// One array or object element target, which may carry a default and may
    /// itself be a nested pattern. Value on top of the stack, consumed.
    /// `prepared` is the member reference [`Self::prepare_element_target`]
    /// evaluated before the value was read, which the value is stored through.
    fn assign_maybe_default(
        &mut self,
        mb: &AssignmentTargetMaybeDefault<'_>,
        source: &PatternSource,
        prepared: Option<TargetRef>,
    ) -> R<()> {
        if let Some(prepared) = prepared {
            if let AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(wd) = mb {
                self.apply_default(&wd.init, None)?;
            }
            self.store_target(prepared);
            return Ok(());
        }
        match mb {
            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(wd) => {
                let name = match &wd.binding {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => Some(id.name.as_str()),
                    _ => None,
                };
                self.apply_default(&wd.init, name)?;
                self.assign_leaf(&wd.binding, &PatternSource::defaulted(&wd.init))
            }
            other => {
                let target = other
                    .as_assignment_target()
                    .ok_or(Unsupported("assignment target element"))?;
                self.assign_leaf(target, source)
            }
        }
    }

    /// Evaluate the reference of a member element target before its value is
    /// read, as a destructuring assignment evaluates a target that is not a
    /// pattern first. Identifiers and nested patterns return `None` and are
    /// evaluated at the store.
    fn prepare_element_target(
        &mut self,
        mb: &AssignmentTargetMaybeDefault<'_>,
    ) -> R<Option<TargetRef>> {
        match mb {
            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(wd) => {
                self.prepare_target(&wd.binding)
            }
            other => match other.as_assignment_target() {
                Some(target) => self.prepare_target(target),
                None => Ok(None),
            },
        }
    }

    /// Evaluate a member target's reference: the `this` check and key of a
    /// `super` member, or the object and raw computed key of any other, into
    /// temps. The key converts at the store.
    fn prepare_target(&mut self, target: &AssignmentTarget<'_>) -> R<Option<TargetRef>> {
        if let Some(me) = super_member(target) {
            return Ok(Some(TargetRef::Super(self.prepare_super_target(me)?)));
        }
        let Some(me) = target.as_member_expression() else {
            return Ok(None);
        };
        if me.optional() {
            return Err(Unsupported("optional assignment target"));
        }
        let object = self.declare_temp();
        self.compile_expr(me.object())?;
        self.emit1("INIT_SLOT", pack_addr(0, object));
        Ok(Some(match me {
            MemberExpression::StaticMemberExpression(m) => {
                TargetRef::Named(object, m.property.name.as_str().to_string())
            }
            MemberExpression::ComputedMemberExpression(m) => {
                let key = self.declare_temp();
                self.compile_expr(&m.expression)?;
                self.emit1("INIT_SLOT", pack_addr(0, key));
                TargetRef::Computed(object, key)
            }
            MemberExpression::PrivateFieldExpression(m) => {
                TargetRef::Private(object, format!("#{}", m.field.name))
            }
        }))
    }

    /// Store the value on top of the stack through a prepared member
    /// reference, consuming it.
    fn store_target(&mut self, r: TargetRef) {
        match r {
            TargetRef::Super(r) => {
                self.store_super_target(r);
                return;
            }
            TargetRef::Named(object, name) => {
                self.emit1("LOAD_SLOT", pack_addr(0, object));
                self.emit0("SWAP");
                let index = self.consts.add_str(&name);
                self.emit1("SET_PROP", index as i64);
            }
            TargetRef::Computed(object, key) => {
                let value = self.declare_temp();
                self.emit1("INIT_SLOT", pack_addr(0, value));
                self.emit1("LOAD_SLOT", pack_addr(0, object));
                self.emit1("LOAD_SLOT", pack_addr(0, key));
                self.emit1("LOAD_SLOT", pack_addr(0, value));
                self.emit0("SET_PROP_DYN");
            }
            TargetRef::Private(object, name) => {
                self.emit1("LOAD_SLOT", pack_addr(0, object));
                self.emit0("SWAP");
                let index = self.consts.add_str(&name);
                self.emit1("SET_PRIVATE", index as i64);
            }
        }
        self.emit0("POP");
    }

    /// Start an array pattern over the value on top of the stack: get its
    /// iterator record and put an iterator handler over the pattern, so an
    /// abrupt completion inside it closes an iterator it has not finished.
    fn open_pattern_iterator(&mut self) {
        self.emit0("GET_ITERATOR");
        self.emit0("DUP");
        self.emit0("PUSH_ITERATOR");
        self.push_handler(HandlerKind::Iterator);
    }

    /// End an array pattern: drop its handler and record, closing the
    /// iterator when the pattern did not finish it.
    fn close_pattern_iterator(&mut self) {
        self.emit0("ITER_CLOSE");
        self.pop_handler();
    }

    /// Store the value on top of the stack into an assignment target, consuming
    /// it. A nested pattern recurses with `source`; an identifier stores by
    /// name; a member stashes the value, rebuilds the reference, and sets the
    /// property. A `super` member, as a `for`/`of` head, checks `this` and
    /// evaluates its key after the value, as V8 does there.
    fn assign_leaf(&mut self, target: &AssignmentTarget<'_>, source: &PatternSource) -> R<()> {
        if let Some(me) = super_member(target) {
            match me {
                MemberExpression::StaticMemberExpression(m) => {
                    self.store_super_target(SuperRef::Static(m.property.name.as_str().to_string()));
                }
                _ => {
                    let t_v = self.declare_temp();
                    self.emit1("INIT_SLOT", pack_addr(0, t_v));
                    let prepared = self.prepare_super_target(me)?;
                    self.emit1("LOAD_SLOT", pack_addr(0, t_v));
                    self.store_super_target(prepared);
                }
            }
            return Ok(());
        }
        match target {
            AssignmentTarget::ArrayAssignmentTarget(_)
            | AssignmentTarget::ObjectAssignmentTarget(_) => {
                self.destructure_assign(target, source)
            }
            AssignmentTarget::AssignmentTargetIdentifier(id) => {
                self.emit_store_name(id.name.as_str());
                self.emit0("POP");
                Ok(())
            }
            member => {
                let me = member
                    .as_member_expression()
                    .ok_or(Unsupported("destructuring assign target"))?;
                let tmp = self.declare_temp();
                self.emit1("INIT_SLOT", pack_addr(0, tmp));
                match me {
                    MemberExpression::StaticMemberExpression(m) => {
                        if m.optional {
                            return Err(Unsupported("optional assignment target"));
                        }
                        self.compile_expr(&m.object)?;
                        self.emit1("LOAD_SLOT", pack_addr(0, tmp));
                        let index = self.consts.add_str(m.property.name.as_str());
                        self.emit1("SET_PROP", index as i64);
                    }
                    MemberExpression::ComputedMemberExpression(m) => {
                        if m.optional {
                            return Err(Unsupported("optional assignment target"));
                        }
                        self.compile_expr(&m.object)?;
                        self.compile_expr(&m.expression)?;
                        self.emit1("LOAD_SLOT", pack_addr(0, tmp));
                        self.emit0("SET_PROP_DYN");
                    }
                    MemberExpression::PrivateFieldExpression(m) => {
                        // `[this.#x] = arr` and `({ a: this.#x } = o)`: store the
                        // destructured value through the private env brand check.
                        self.compile_expr(&m.object)?;
                        self.emit1("LOAD_SLOT", pack_addr(0, tmp));
                        let i = self.consts.add_str(format!("#{}", m.field.name).as_str());
                        self.emit1("SET_PRIVATE", i as i64);
                    }
                }
                self.emit0("POP");
                Ok(())
            }
        }
    }

    fn compile_var_init(&mut self, name: &str, init: &Expression<'_>) -> R<()> {
        let frame = self.fns.last().expect("frame");
        if frame.is_module_main && self.classic.is_some() {
            // A classic script's `var` outside any function is a global object
            // property the native wrapper declared. Store through the name, so
            // a `var` in a catch block that names the catch parameter writes
            // the parameter, as Annex B.3.4 has it.
            self.compile_named_expr(init, name)?;
            self.emit_store_name(name);
            self.emit0("POP");
            return Ok(());
        }
        let slot = frame
            .var_slots
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, slot)| *slot)
            .ok_or(Unsupported("var not hoisted in the function"))?;
        let depth = self.scopes.len() - 1 - frame.base_scope_index;
        self.compile_named_expr(init, name)?;
        self.emit1("STORE_SLOT", pack_addr(depth, slot));
        self.emit0("POP");
        Ok(())
    }

    /// Resolve a name to a packed slot address `(depth, index)`, or `None` for a
    /// free name (a global). `depth` is the number of scope hops up the chain.
    fn resolve(&self, name: &str) -> Option<(usize, usize)> {
        let top = self.scopes.len();
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            // Inner declarations shadow a root binding under its original name.
            // Only the module-root scope uses the private spelling.
            let local = if i == 0 {
                self.module_names.get(name).map_or(name, String::as_str)
            } else {
                name
            };
            if let Some(pos) = scope.names.iter().position(|n| n == local) {
                return Some((top - 1 - i, pos));
            }
        }
        None
    }

    /// Record that a classic script reaches the free name `name` with access
    /// `flag`, so the wrapper writes the matching native accessor.
    fn note_global(&mut self, name: &str, flag: u8) {
        if let Some(classic) = self.classic.as_mut() {
            *classic.access.entry(name.to_string()).or_default() |= flag;
        }
    }

    /// The opcode for a free name read or write. A classic script reaches the
    /// name through the accessors its wrapper writes; a module's runtime
    /// falls back to the global environment where the global object misses.
    fn free_name_op(&self, classic_op: &'static str) -> &'static str {
        match (self.classic.is_some(), classic_op) {
            (true, _) => classic_op,
            (false, "LOAD_GLOBAL") => "LOAD_MODULE_GLOBAL",
            _ => "STORE_MODULE_GLOBAL",
        }
    }

    fn emit_load_name(&mut self, name: &str) -> R<()> {
        match self.resolve(name) {
            Some((depth, slot)) => self.emit1("LOAD_SLOT", pack_addr(depth, slot)),
            None => {
                let renamed = self.module_names.get(name).cloned();
                let name = renamed.as_deref().unwrap_or(name);
                self.note_global(name, GLOBAL_READ);
                let i = self.consts.add_str(name);
                self.emit1(self.free_name_op("LOAD_GLOBAL"), i as i64);
            }
        }
        Ok(())
    }

    fn emit_store_name(&mut self, name: &str) {
        match self.resolve(name) {
            Some((depth, slot)) => self.emit1("STORE_SLOT", pack_addr(depth, slot)),
            None => {
                let renamed = self.module_names.get(name).cloned();
                let name = renamed.as_deref().unwrap_or(name);
                let i = self.consts.add_str(name);
                // Strict code in a classic script must not create a global for
                // an unresolvable name; it takes the strict accessor.
                if self.classic.is_some() && self.strict {
                    self.note_global(name, GLOBAL_STRICT_WRITE);
                    self.emit1("STORE_GLOBAL_STRICT", i as i64);
                } else {
                    self.note_global(name, GLOBAL_WRITE);
                    self.emit1(self.free_name_op("STORE_GLOBAL"), i as i64);
                }
            }
        }
    }

    fn emit_typeof_name(&mut self, name: &str) -> R<()> {
        match self.resolve(name) {
            Some((depth, slot)) => self.emit1("TYPEOF_SLOT", pack_addr(depth, slot)),
            None => {
                let renamed = self.module_names.get(name).cloned();
                let name = renamed.as_deref().unwrap_or(name);
                self.note_global(name, GLOBAL_TYPEOF);
                let i = self.consts.add_str(name);
                self.emit1("TYPEOF_GLOBAL", i as i64);
            }
        }
        Ok(())
    }

    // ---- scopes ----

    fn open_scope(&mut self) {
        self.scopes.push(Scope::default());
        self.emit0("ENTER_SCOPE");
    }

    fn close_scope(&mut self) {
        self.emit0("EXIT_SCOPE");
        self.scopes.pop();
    }

    // ---- loops ----

    fn push_loop(
        &mut self,
        break_depth: usize,
        continue_depth: usize,
        is_switch: bool,
        label: Option<&str>,
    ) {
        let frame = self.fns.last_mut().expect("frame");
        let handler_base = frame.handlers.len();
        let mut labels = std::mem::take(&mut frame.pending_labels);
        labels.extend(label.map(str::to_string));
        frame.loops.push(LoopState {
            break_sites: Vec::new(),
            continue_sites: Vec::new(),
            break_depth,
            continue_depth,
            is_switch,
            iterator: None,
            labels,
            handler_base,
        });
    }

    fn emit_close_iterator(&mut self, iterator: IteratorLoop) {
        let depth = self.scopes.len() - 1 - iterator.head_scope_index;
        self.emit1("LOAD_SLOT", pack_addr(depth, iterator.slot));
        self.emit0("DUP");
        let close = self.consts.add_str("close");
        self.emit1("GET_PROP", close as i64);
        self.emit1("CALL_METHOD", 0);
        self.emit0("POP");
    }

    fn pop_loop(&mut self) -> LoopState {
        self.fns
            .last_mut()
            .expect("frame")
            .loops
            .pop()
            .expect("open loop")
    }

    fn push_handler(&mut self, kind: HandlerKind) {
        self.fns.last_mut().expect("frame").handlers.push(kind);
    }

    fn pop_handler(&mut self) {
        self.fns.last_mut().expect("frame").handlers.pop();
    }

    /// The handlers a jump out to `loops[idx]` crosses, innermost first.
    fn crossed_handlers(&self, idx: usize) -> Vec<HandlerKind> {
        let frame = self.fns.last().expect("frame");
        let base = frame.loops[idx].handler_base;
        frame.handlers[base..].iter().rev().copied().collect()
    }

    /// How many finally bodies a jump out to `loops[idx]` leaves. Each one is
    /// running with its pending completion record on top of the runtime's
    /// completion stack, innermost on top, and the jump replaces that
    /// completion, so the records are dropped before the jump unwinds.
    fn escaped_finally_bodies(&self, idx: usize) -> usize {
        self.fns
            .last()
            .expect("frame")
            .finally_floors
            .iter()
            .filter(|&&floor| idx < floor)
            .count()
    }

    /// Emit a `break` or `continue` out to `loops[idx]`.
    ///
    /// When the jump crosses nothing but catch handlers and leaves no finally
    /// body, it pops those handlers, closes or drops the target for-of's own
    /// iterator handler, exits the block scopes and jumps. Every other jump
    /// goes through ABRUPT_JUMP, which unwinds the runtime handler stack in
    /// order: a crossed catch is dropped, a crossed iterator is closed (a
    /// throwing `return()` turns the jump into that throw), and a crossed
    /// finally runs with the jump as its pending completion, then END_FINALLY
    /// resumes the unwind. The unwind ends at a trampoline that exits the
    /// scopes left over and jumps to the loop. A `break` out of a for-of
    /// includes the target's iterator handler, one below the loop base, so the
    /// unwind closes it after the inner finallys and iterators. A `continue`
    /// leaves that handler on the stack, and the trampoline pops it with no
    /// close so the next iteration advances the same iterator.
    fn emit_loop_jump(&mut self, idx: usize, kind: JumpKind) {
        let crossed = self.crossed_handlers(idx);
        let escaped = self.escaped_finally_bodies(idx);
        let (target_depth, base, target_iterator) = {
            let lp = &self.fns.last().expect("frame").loops[idx];
            let depth = match kind {
                JumpKind::Break => lp.break_depth,
                JumpKind::Continue => lp.continue_depth,
            };
            (
                depth,
                lp.handler_base,
                lp.iterator.filter(|i| i.handler_active),
            )
        };
        let site = if escaped == 0 && crossed.iter().all(|h| matches!(h, HandlerKind::Catch)) {
            for _ in &crossed {
                self.emit0("POP_HANDLER");
            }
            if let Some(iterator) = target_iterator {
                self.emit0("POP_HANDLER");
                if kind == JumpKind::Break {
                    self.emit_close_iterator(iterator);
                }
            }
            self.unwind_scopes(target_depth);
            self.emit_jump("JMP")
        } else {
            // A crossed finally restores its try scope before its body runs, so
            // after the outermost one the trampoline starts at that depth.
            // Catch and iterator handlers leave the scope chain alone.
            let landing_depth = crossed
                .iter()
                .rev()
                .find_map(|h| match h {
                    HandlerKind::Finally { scope_depth } => Some(*scope_depth),
                    HandlerKind::Catch | HandlerKind::Iterator => None,
                })
                .unwrap_or(self.scopes.len());
            let stop = if target_iterator.is_some() && kind == JumpKind::Break {
                base - 1
            } else {
                base
            };
            let op_site = self.emit_jump("ABRUPT_JUMP");
            let trampoline = self.code_len();
            if target_iterator.is_some() && kind == JumpKind::Continue {
                self.emit0("POP_HANDLER");
            }
            for _ in target_depth..landing_depth {
                self.emit0("EXIT_SCOPE");
            }
            let jump_site = self.emit_jump("JMP");
            let record =
                self.consts
                    .add_jump_record(trampoline as i64, stop as i64, escaped as i64);
            self.patch_to(op_site, record);
            jump_site
        };
        let lp = &mut self.fns.last_mut().expect("frame").loops[idx];
        match kind {
            JumpKind::Break => lp.break_sites.push(site),
            JumpKind::Continue => lp.continue_sites.push(site),
        }
    }

    fn emit_break(&mut self) -> R<()> {
        let idx = self
            .fns
            .last()
            .expect("frame")
            .loops
            .len()
            .checked_sub(1)
            .ok_or(Unsupported("break outside a loop or switch"))?;
        self.emit_loop_jump(idx, JumpKind::Break);
        Ok(())
    }

    fn emit_continue(&mut self) -> R<()> {
        let idx = self
            .fns
            .last()
            .expect("frame")
            .loops
            .iter()
            .rposition(|l| !l.is_switch)
            .ok_or(Unsupported("continue outside a loop"))?;
        self.emit_loop_jump(idx, JumpKind::Continue);
        Ok(())
    }

    fn emit_break_label(&mut self, label: &str) -> R<()> {
        let idx = self
            .fns
            .last()
            .expect("frame")
            .loops
            .iter()
            .rposition(|l| l.labels.iter().any(|l| l == label))
            .ok_or(Unsupported("labeled break target not found"))?;
        self.emit_loop_jump(idx, JumpKind::Break);
        Ok(())
    }

    fn emit_continue_label(&mut self, label: &str) -> R<()> {
        let idx = self
            .fns
            .last()
            .expect("frame")
            .loops
            .iter()
            .rposition(|l| l.labels.iter().any(|l| l == label))
            .ok_or(Unsupported("labeled continue target not found"))?;
        if self.fns.last().expect("frame").loops[idx].is_switch {
            // `continue` to a `switch` or a labeled block is a syntax error the
            // parser rejects; decline rather than emit a bad jump if it reaches
            // here.
            return Err(Unsupported("continue to a non-loop label"));
        }
        self.emit_loop_jump(idx, JumpKind::Continue);
        Ok(())
    }

    /// Emit `EXIT_SCOPE` for every block scope open between here and `target`
    /// depth, so a `break`/`continue` that jumps out of blocks leaves the runtime
    /// scope chain at the depth its landing site expects.
    fn unwind_scopes(&mut self, target: usize) {
        for _ in target..self.scopes.len() {
            self.emit0("EXIT_SCOPE");
        }
    }

    // ---- emit ----

    fn code_len(&self) -> usize {
        self.fns.last().expect("frame").code.len()
    }

    /// Emit an opaque-predicate dead branch: a value that is always false, so
    /// JMP_IF_FALSE always jumps over the dead body, which never runs. Every
    /// form is net-zero on the operand stack (the predicate pushes one value,
    /// JMP_IF_FALSE pops it, the dead body balances itself), so it is safe at
    /// any point the stack is consistent, and the dead body carries no call or
    /// construct, so the error deriver has nothing to reconstruct inside it.
    ///
    /// The predicate and the dead body are drawn per guard from the seed, so the
    /// guards are polymorphic: one devirtualizer signature does not match them
    /// all, and two builds place different forms. Each form is always false: a
    /// static devirtualizer that folds none of `![]`, `!!undefined` or `!true`
    /// keeps the unreachable branch and must reconstruct code that never runs.
    fn emit_opaque_guard(&mut self) {
        let draw = self
            .layout
            .seed_hash()
            .wrapping_add(self.harden_counter.wrapping_mul(0x9e37_79b9));
        self.harden_counter = self.harden_counter.wrapping_add(1);
        // The always-false predicate.
        match draw % 3 {
            0 => {
                self.emit0("ARR_EMPTY");
                self.emit0("NOT");
            }
            1 => {
                self.emit0("PUSH_UNDEF");
                self.emit0("NOT");
                self.emit0("NOT");
            }
            _ => {
                self.emit0("PUSH_TRUE");
                self.emit0("NOT");
            }
        }
        let over = self.emit_jump("JMP_IF_FALSE");
        // The unreachable, net-zero dead body.
        match (draw / 3) % 3 {
            0 => {
                self.emit0("PUSH_UNDEF");
                self.emit0("POP");
            }
            1 => {
                self.emit0("PUSH_TRUE");
                self.emit0("POP");
            }
            _ => {
                self.emit0("ARR_EMPTY");
                self.emit0("POP");
            }
        }
        self.patch_here(over);
    }

    fn emit0(&mut self, name: &str) {
        debug_assert_eq!(super::opcodes::arity(name), 0, "{name} is not nullary");
        let byte = self.layout.byte_of(name) as i64;
        let st = self.fns.last_mut().expect("frame");
        st.reads_args |= reads_args(name);
        st.code.push(byte);
    }

    fn emit1(&mut self, name: &str, operand: i64) {
        debug_assert_eq!(super::opcodes::arity(name), 1, "{name} takes no operand");
        self.track_tdz(name, operand);
        let byte = self.layout.byte_of(name) as i64;
        let st = self.fns.last_mut().expect("frame");
        st.reads_args |= reads_args(name);
        st.code.push(byte);
        st.code.push(operand);
    }

    /// Follow the lexical cells' TDZ state through the slot opcodes: a
    /// lexical DECLARE_SLOT starts one, an initializing write ends it, and a
    /// read while it holds names the cell.
    fn track_tdz(&mut self, name: &str, operand: i64) {
        let Some(top) = self.scopes.len().checked_sub(1) else {
            return;
        };
        let addressed = |operand: i64| {
            let depth = (operand >> 16) as usize;
            (top.checked_sub(depth), (operand & 0xffff) as usize)
        };
        match name {
            "DECLARE_SLOT" if operand & 3 != 0 => {
                let fn_depth = self.fns.len() - 1;
                let at = (fn_depth, self.fns[fn_depth].code.len() + 1);
                let tdz = Tdz {
                    at,
                    init: false,
                    named: false,
                };
                self.scopes[top].tdz.insert((operand >> 2) as usize, tdz);
            }
            "DECLARE_SLOT" => {
                self.scopes[top].tdz.remove(&((operand >> 2) as usize));
            }
            "BIND_PARAM" => {
                self.scopes[top].tdz.remove(&((operand >> 8) as usize));
            }
            "DEF_FUNC_SLOT" => {
                self.scopes[top].tdz.remove(&(operand as usize));
            }
            "INIT_SLOT" => {
                if let (Some(scope), slot) = addressed(operand) {
                    self.tdz_init((scope, slot), true);
                }
            }
            "LOAD_SLOT" | "STORE_SLOT" | "TYPEOF_SLOT" => {
                let (Some(scope), slot) = addressed(operand) else {
                    return;
                };
                let Some(cell) = self.scopes[scope].tdz.get_mut(&slot) else {
                    return;
                };
                if cell.init || cell.named {
                    return;
                }
                cell.named = true;
                let (fn_depth, pos) = cell.at;
                let local = &self.scopes[scope].names[slot];
                // A module root binding's slot holds its private spelling.
                let source = self
                    .module_names
                    .iter()
                    .find(|(_, private)| *private == local)
                    .map_or(local.as_str(), |(name, _)| name.as_str())
                    .to_string();
                // A dropped callable name stays dropped: the read keeps the
                // runtime's unnamed message.
                if self.hidden_callables.contains(&source) {
                    return;
                }
                let index = self.consts.add_str(&source) as i64;
                self.fns[fn_depth].code[pos] += (index + 1) << 18;
            }
            _ => {}
        }
    }

    /// Mark the lexical cell at `(scope, slot)` initialized or not.
    fn tdz_init(&mut self, (scope, slot): (usize, usize), init: bool) {
        if let Some(cell) = self.scopes[scope].tdz.get_mut(&slot) {
            cell.init = init;
        }
    }

    /// Emit a jump opcode with a placeholder target, and return the code index of
    /// the operand to patch once the target is known.
    fn emit_jump(&mut self, name: &str) -> usize {
        let byte = self.layout.byte_of(name) as i64;
        let code = &mut self.fns.last_mut().expect("frame").code;
        code.push(byte);
        let slot = code.len();
        code.push(0);
        slot
    }

    fn patch_here(&mut self, slot: usize) {
        let target = self.code_len();
        self.patch_to(slot, target);
    }

    fn patch_to(&mut self, slot: usize, target: usize) {
        self.fns.last_mut().expect("frame").code[slot] = target as i64;
    }

    fn patch_all(&mut self, slots: &[usize], target: usize) {
        for &slot in slots {
            self.patch_to(slot, target);
        }
    }
}

/// Pack a slot address the way the runtime unpacks it: `depth << 16 | index`.
fn collect_var_decl(
    decl: &oxc_ast::ast::VariableDeclaration<'_>,
    names: &mut Vec<String>,
) -> R<()> {
    if decl.kind != VariableDeclarationKind::Var {
        return Ok(());
    }
    for d in &decl.declarations {
        collect_pattern_names(&d.id, names)?;
    }
    Ok(())
}

/// Collect every binding name a pattern introduces, deduped, in source order.
/// Used to declare lexical slots and to hoist `var` names for a destructuring
/// declaration. Computed keys and default expressions bind no name here; only
/// the leaf identifiers do.
fn collect_pattern_names(pat: &BindingPattern<'_>, out: &mut Vec<String>) -> R<()> {
    match pat {
        BindingPattern::BindingIdentifier(id) => {
            let name = id.name.as_str();
            if !out.iter().any(|existing| existing == name) {
                out.push(name.to_string());
            }
        }
        BindingPattern::AssignmentPattern(ap) => collect_pattern_names(&ap.left, out)?,
        BindingPattern::ArrayPattern(arr) => {
            for element in arr.elements.iter().flatten() {
                collect_pattern_names(element, out)?;
            }
            if let Some(rest) = &arr.rest {
                collect_pattern_names(&rest.argument, out)?;
            }
        }
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_pattern_names(&prop.value, out)?;
            }
            if let Some(rest) = &obj.rest {
                collect_pattern_names(&rest.argument, out)?;
            }
        }
    }
    Ok(())
}

fn collect_function_vars(stmts: &[Statement<'_>], names: &mut Vec<String>) -> R<()> {
    for statement in stmts {
        collect_function_var_stmt(statement, names)?;
    }
    Ok(())
}

fn collect_function_var_stmt(stmt: &Statement<'_>, names: &mut Vec<String>) -> R<()> {
    match stmt {
        Statement::VariableDeclaration(decl) => collect_var_decl(decl, names)?,
        Statement::BlockStatement(block) => collect_function_vars(&block.body, names)?,
        Statement::IfStatement(branch) => {
            collect_function_var_stmt(&branch.consequent, names)?;
            if let Some(else_branch) = &branch.alternate {
                collect_function_var_stmt(else_branch, names)?;
            }
        }
        Statement::WhileStatement(loop_stmt) => {
            collect_function_var_stmt(&loop_stmt.body, names)?;
        }
        Statement::DoWhileStatement(loop_stmt) => {
            collect_function_var_stmt(&loop_stmt.body, names)?;
        }
        Statement::ForStatement(loop_stmt) => {
            if let Some(ForStatementInit::VariableDeclaration(decl)) = &loop_stmt.init {
                collect_var_decl(decl, names)?;
            }
            collect_function_var_stmt(&loop_stmt.body, names)?;
        }
        Statement::ForOfStatement(loop_stmt) => {
            if let ForStatementLeft::VariableDeclaration(decl) = &loop_stmt.left {
                collect_var_decl(decl, names)?;
            }
            collect_function_var_stmt(&loop_stmt.body, names)?;
        }
        Statement::ForInStatement(loop_stmt) => {
            if let ForStatementLeft::VariableDeclaration(decl) = &loop_stmt.left {
                collect_var_decl(decl, names)?;
            }
            collect_function_var_stmt(&loop_stmt.body, names)?;
        }
        Statement::SwitchStatement(switch_stmt) => {
            for case in &switch_stmt.cases {
                collect_function_vars(&case.consequent, names)?;
            }
        }
        Statement::TryStatement(try_stmt) => {
            collect_function_vars(&try_stmt.block.body, names)?;
            if let Some(catch) = &try_stmt.handler {
                collect_function_vars(&catch.body.body, names)?;
            }
            if let Some(finalizer) = &try_stmt.finalizer {
                collect_function_vars(&finalizer.body, names)?;
            }
        }
        Statement::LabeledStatement(labeled) => {
            collect_function_var_stmt(&labeled.body, names)?;
        }
        // Nested functions and classes have separate var environments. Other
        // unrecognized statements are rejected by the actual compiler.
        _ => {}
    }
    Ok(())
}

fn pack_addr(depth: usize, index: usize) -> i64 {
    ((depth as i64) << 16) | (index as i64)
}

/// The opcodes that read a frame's argument list. A function that emits none
/// is marked `args_unused`.
fn reads_args(name: &str) -> bool {
    matches!(
        name,
        "BIND_PARAM" | "LOAD_ARG" | "LOAD_ARGS_FROM" | "LOAD_ARGUMENTS" | "MAP_ARGUMENTS"
    )
}

/// The TDZ kind tag for a lexical declaration (1 = let, 2 = const, 3 =
/// `using` or `await using`, immutable like `const` with V8's own message for
/// a write), or [`Unsupported`] for `var`. The code that declares a `using`
/// binding also registers its resource.
fn lexical_kind(kind: VariableDeclarationKind) -> R<i64> {
    match kind {
        VariableDeclarationKind::Let => Ok(1),
        VariableDeclarationKind::Const => Ok(2),
        VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing => Ok(3),
        VariableDeclarationKind::Var => Err(Unsupported("var declaration")),
    }
}

/// Whether a statement list declares `using` directly: `None` for no, and
/// otherwise whether any of them is an `await using`, whose disposal awaits.
fn scope_using(stmts: &[Statement<'_>]) -> Option<bool> {
    let mut found = None;
    for stmt in stmts {
        if let Statement::VariableDeclaration(decl) = stmt {
            match decl.kind {
                VariableDeclarationKind::Using => found = Some(found.unwrap_or(false)),
                VariableDeclarationKind::AwaitUsing => found = Some(true),
                _ => {}
            }
        }
    }
    found
}

/// The identifier of a plain binding, or [`Unsupported`] for a destructuring
/// pattern.
fn binding_identifier<'a, 'b>(
    pat: &'b BindingPattern<'a>,
) -> R<&'b oxc_ast::ast::BindingIdentifier<'a>> {
    match pat {
        BindingPattern::BindingIdentifier(id) => Ok(id),
        _ => Err(Unsupported("destructuring binding")),
    }
}

/// The function a statement declares, through any labels: `l: function f(){}`
/// declares `f` like a bare declaration in sloppy code (Annex B.3.1).
fn labeled_function<'s, 'a>(statement: &'s Statement<'a>) -> Option<&'s Function<'a>> {
    match statement {
        Statement::FunctionDeclaration(func) => Some(func),
        Statement::LabeledStatement(labeled) => labeled_function(&labeled.body),
        _ => None,
    }
}

/// The `let`, `const`, `using` and `class` names one statement of a statement
/// list declares in that list's scope.
fn collect_lexical_names(statement: &Statement<'_>, names: &mut Vec<String>) -> R<()> {
    match statement {
        Statement::VariableDeclaration(decl) if decl.kind.is_lexical() => {
            for d in &decl.declarations {
                collect_pattern_names(&d.id, names)?;
            }
        }
        Statement::ClassDeclaration(class) => {
            if let Some(id) = &class.id {
                names.push(id.name.as_str().to_string());
            }
        }
        _ => {}
    }
    Ok(())
}

/// The sloppy block-level function declarations Annex B.3.3 also binds as a
/// `var` of the function or script whose top-level statements are `stmts`,
/// as `(span start, name)` in source order. A plain (not generator or async)
/// declaration in a block, a case clause or an `if` branch qualifies unless a
/// `var` of its name would be an early error: a parameter or a `let`, `const`
/// or `class` of the same name in an enclosing scope, a loop head binding, or
/// a destructured catch parameter. `blocked` starts with the parameters and
/// the top-level lexical names. A simple catch parameter does not block, and
/// neither does an enclosing block's function of the same name, as in V8.
fn annex_b_functions(stmts: &[Statement<'_>], mut blocked: Vec<String>) -> R<Vec<(u32, String)>> {
    let mut found = Vec::new();
    for statement in stmts {
        annex_walk_statement(statement, &mut blocked, &mut found)?;
    }
    Ok(found)
}

fn annex_walk_list<'s, 'a>(
    lists: &[&'s [Statement<'a>]],
    blocked: &mut Vec<String>,
    found: &mut Vec<(u32, String)>,
) -> R<()> {
    let mark = blocked.len();
    for statement in lists.iter().flat_map(|list| list.iter()) {
        collect_lexical_names(statement, blocked)?;
    }
    for statement in lists.iter().flat_map(|list| list.iter()) {
        if let Some(func) = labeled_function(statement) {
            if let (false, false, Some(id)) = (func.generator, func.r#async, &func.id) {
                if !blocked.iter().any(|name| name == id.name.as_str()) {
                    found.push((func.span.start, id.name.as_str().to_string()));
                }
            }
            continue;
        }
        annex_walk_statement(statement, blocked, found)?;
    }
    blocked.truncate(mark);
    Ok(())
}

fn annex_walk_statement(
    statement: &Statement<'_>,
    blocked: &mut Vec<String>,
    found: &mut Vec<(u32, String)>,
) -> R<()> {
    let mark = blocked.len();
    match statement {
        Statement::BlockStatement(block) => annex_walk_list(&[&block.body], blocked, found)?,
        Statement::IfStatement(branch) => {
            for arm in std::iter::once(&branch.consequent).chain(&branch.alternate) {
                // `if (x) function f() {}` is a block holding the declaration
                // (Annex B.3.4).
                if matches!(arm, Statement::FunctionDeclaration(_)) {
                    annex_walk_list(&[std::slice::from_ref(arm)], blocked, found)?;
                } else {
                    annex_walk_statement(arm, blocked, found)?;
                }
            }
        }
        Statement::WhileStatement(s) => annex_walk_statement(&s.body, blocked, found)?,
        Statement::DoWhileStatement(s) => annex_walk_statement(&s.body, blocked, found)?,
        Statement::ForStatement(s) => {
            if let Some(ForStatementInit::VariableDeclaration(decl)) = &s.init {
                if decl.kind.is_lexical() {
                    for d in &decl.declarations {
                        collect_pattern_names(&d.id, blocked)?;
                    }
                }
            }
            annex_walk_statement(&s.body, blocked, found)?;
        }
        Statement::ForInStatement(s) => {
            if let ForStatementLeft::VariableDeclaration(decl) = &s.left {
                if decl.kind.is_lexical() {
                    for d in &decl.declarations {
                        collect_pattern_names(&d.id, blocked)?;
                    }
                }
            }
            annex_walk_statement(&s.body, blocked, found)?;
        }
        Statement::ForOfStatement(s) => {
            if let ForStatementLeft::VariableDeclaration(decl) = &s.left {
                if decl.kind.is_lexical() {
                    for d in &decl.declarations {
                        collect_pattern_names(&d.id, blocked)?;
                    }
                }
            }
            annex_walk_statement(&s.body, blocked, found)?;
        }
        Statement::SwitchStatement(s) => {
            let lists: Vec<&[Statement<'_>]> = s
                .cases
                .iter()
                .map(|case| case.consequent.as_slice())
                .collect();
            annex_walk_list(&lists, blocked, found)?;
        }
        Statement::TryStatement(s) => {
            annex_walk_list(&[&s.block.body], blocked, found)?;
            if let Some(handler) = &s.handler {
                if let Some(param) = &handler.param {
                    if !matches!(param.pattern, BindingPattern::BindingIdentifier(_)) {
                        collect_pattern_names(&param.pattern, blocked)?;
                    }
                }
                annex_walk_list(&[&handler.body.body], blocked, found)?;
                blocked.truncate(mark);
            }
            if let Some(finalizer) = &s.finalizer {
                annex_walk_list(&[&finalizer.body], blocked, found)?;
            }
        }
        Statement::LabeledStatement(s) => annex_walk_statement(&s.body, blocked, found)?,
        _ => {}
    }
    blocked.truncate(mark);
    Ok(())
}

/// The spelling of one side of an export specifier. A local is an identifier
/// reference; a public name is an identifier or a string literal (`export { a as
/// "x" }`). A string with a lone surrogate (only a built AST can hold one)
/// declines.
fn module_export_name<'a>(name: &'a ModuleExportName<'a>) -> R<&'a str> {
    match name {
        ModuleExportName::IdentifierName(id) => Ok(id.name.as_str()),
        ModuleExportName::IdentifierReference(id) => Ok(id.name.as_str()),
        ModuleExportName::StringLiteral(s) => s
            .value
            .as_str()
            .ok_or(Unsupported("export name with a lone surrogate")),
    }
}

/// A local `export <decl>` is supported only for `const`, with identifier or
/// destructuring bindings. A `const` is never reassigned, so the wrapper can re-export its
/// final value after the module runs without missing a later mutation. Every
/// other export declaration, and `export { ... }` specifiers, decline.
/// A `super` assignment target whose `this` check and computed key already
/// ran: the static key, or the temp slot holding the raw computed key.
enum SuperRef {
    Static(String),
    Computed(usize),
}

/// A destructuring assignment target whose reference evaluated before its
/// value was read: a `super` member, or the temp slot holding the object
/// with the property name, the temp slot of the raw computed key, or the
/// private name.
enum TargetRef {
    Super(SuperRef),
    Named(usize, String),
    Computed(usize, usize),
    Private(usize, String),
}

/// The `super.x` or `super[x]` member a target names, if it is one.
fn super_member<'b, 'a>(target: &'b AssignmentTarget<'a>) -> Option<&'b MemberExpression<'a>> {
    target
        .as_member_expression()
        .filter(|me| matches!(me.object(), Expression::Super(_)))
}

/// The member an element target names, under any default.
fn maybe_default_member<'b, 'a>(
    mb: &'b AssignmentTargetMaybeDefault<'a>,
) -> Option<&'b MemberExpression<'a>> {
    match mb {
        AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(wd) => {
            wd.binding.as_member_expression()
        }
        other => other
            .as_assignment_target()
            .and_then(|t| t.as_member_expression()),
    }
}

/// Whether a member reads through `super`.
fn is_super_member(me: &MemberExpression<'_>) -> bool {
    matches!(me.object(), Expression::Super(_))
}

/// The class of an anonymous class expression, whose `.name` a
/// named-evaluation position sets to its binding or key.
fn anonymous_class<'b, 'a>(expr: &'b Expression<'a>) -> Option<&'b Class<'a>> {
    match expr {
        Expression::ClassExpression(class) if class.id.is_none() => Some(class),
        _ => None,
    }
}

fn export_const_declaration<'a, 'b>(
    ex: &'b oxc_ast::ast::ExportDeclaration<'a>,
) -> R<&'b oxc_ast::ast::VariableDeclaration<'a>> {
    match &ex.declaration {
        oxc_ast::ast::Declaration::VariableDeclaration(decl)
            if decl.kind == VariableDeclarationKind::Const =>
        {
            Ok(decl)
        }
        _ => Err(Unsupported("export declaration outside the subset")),
    }
}

/// The plain identifier names of a parameter list, or [`Unsupported`] for rest,
/// default, or destructured parameters.
/// Whether the chunk observes a callable's name, so dropping function and class
/// names would change what it sees. It is true when any `.name` or `.constructor`
/// member access, any `"name"` or `"constructor"` string (a computed access like
/// `obj["name"]`), or `new.target` appears. When it is false, every function and
/// class name is dropped from the emitted program, so a decoded program carries
/// no original identifier and `fn.name`/`constructor.name` read as the empty
/// string, which nothing in the chunk looks at. The scan is deliberately broad:
/// a false positive keeps a name, which is only less concealment, never wrong.
/// This mirrors the mangle pass's `reads_callable_names`, with `.constructor`
/// added because the VM also drops the class descriptor name.
/// Whether the program awaits outside any function: an `await` expression or a
/// `for await` loop at the top level. Only a module can do that.
fn has_top_level_await(program: &Program<'_>) -> bool {
    struct Scan(bool);
    impl<'a> Visit<'a> for Scan {
        fn visit_function(&mut self, _it: &Function<'a>, _flags: oxc_semantic::ScopeFlags) {}
        fn visit_arrow_function_expression(
            &mut self,
            _it: &oxc_ast::ast::ArrowFunctionExpression<'a>,
        ) {
        }
        fn visit_await_expression(&mut self, _it: &oxc_ast::ast::AwaitExpression<'a>) {
            self.0 = true;
        }
        fn visit_for_of_statement(&mut self, it: &oxc_ast::ast::ForOfStatement<'a>) {
            if it.r#await {
                self.0 = true;
            }
            oxc_ast_visit::walk::walk_for_of_statement(self, it);
        }
    }
    let mut scan = Scan(false);
    scan.visit_program(program);
    scan.0
}

/// Whether an object literal method, getter or setter reads `super` in its
/// own parameters or body. A nested function or method has its own `super`
/// binding, so the scan stops there; an arrow inherits it, so the scan goes on.
fn method_uses_super(value: &Expression<'_>) -> bool {
    struct Scan(bool);
    impl<'a> Visit<'a> for Scan {
        fn visit_function(&mut self, _it: &Function<'a>, _flags: oxc_semantic::ScopeFlags) {}
        fn visit_super(&mut self, _it: &oxc_ast::ast::Super) {
            self.0 = true;
        }
    }
    let Expression::FunctionExpression(f) = value else {
        return false;
    };
    let mut scan = Scan(false);
    scan.visit_formal_parameters(&f.params);
    if let Some(body) = &f.body {
        scan.visit_function_body(body);
    }
    scan.0
}

/// `import.meta` is only legal in a module. Look for it before compiling the
/// body, since a module may declare `var` or functions before its first use.
/// This does not turn an ordinary classic script into a module.
fn contains_import_meta(program: &Program<'_>) -> bool {
    struct Scan(bool);
    impl<'a> Visit<'a> for Scan {
        fn visit_import_meta(&mut self, _it: &oxc_ast::ast::ImportMeta) {
            self.0 = true;
        }
    }
    let mut scan = Scan(false);
    scan.visit_program(program);
    scan.0
}

/// Whether the program assigns an anonymous function, arrow or class to a
/// plain identifier, which names it after the identifier. In a classic script
/// that identifier can be a global another script reads the name through.
fn assigns_anonymous_callable(program: &Program<'_>) -> bool {
    struct Scan(bool);
    impl<'a> Visit<'a> for Scan {
        fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
            let anonymous = match &it.right {
                Expression::FunctionExpression(f) => f.id.is_none(),
                Expression::ClassExpression(c) => c.id.is_none(),
                Expression::ArrowFunctionExpression(_) => true,
                _ => false,
            };
            if anonymous && matches!(it.left, AssignmentTarget::AssignmentTargetIdentifier(_)) {
                self.0 = true;
            }
            oxc_ast_visit::walk::walk_assignment_expression(self, it);
        }
    }
    let mut scan = Scan(false);
    scan.visit_program(program);
    scan.0
}

/// The source offsets of the references to every function and class binding in
/// `program`: declarations, named expressions, and variables initialized with
/// a function, arrow or class.
fn callable_references(program: &Program<'_>) -> std::collections::HashSet<u32> {
    use oxc_semantic::{Scoping, SymbolId};
    /// Collects the callable bindings' symbols, then the references to them.
    struct Scan<'s> {
        scoping: &'s Scoping,
        symbols: std::collections::HashSet<SymbolId>,
        offsets: Option<std::collections::HashSet<u32>>,
    }
    impl Scan<'_> {
        fn declare(&mut self, id: &oxc_ast::ast::BindingIdentifier<'_>) {
            if let Some(symbol) = id.symbol_id.get() {
                self.symbols.insert(symbol);
            }
        }
    }
    impl<'a> Visit<'a> for Scan<'_> {
        fn visit_function(&mut self, it: &Function<'a>, flags: oxc_semantic::ScopeFlags) {
            if let Some(id) = &it.id {
                self.declare(id);
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
        fn visit_class(&mut self, it: &oxc_ast::ast::Class<'a>) {
            if let Some(id) = &it.id {
                self.declare(id);
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
        fn visit_variable_declarator(&mut self, it: &oxc_ast::ast::VariableDeclarator<'a>) {
            if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init) {
                if matches!(
                    strip_parens(init),
                    Expression::FunctionExpression(_)
                        | Expression::ArrowFunctionExpression(_)
                        | Expression::ClassExpression(_)
                ) {
                    self.declare(id);
                }
            }
            oxc_ast_visit::walk::walk_variable_declarator(self, it);
        }
        fn visit_identifier_reference(&mut self, it: &oxc_ast::ast::IdentifierReference<'a>) {
            let Some(offsets) = self.offsets.as_mut() else {
                return;
            };
            let symbol = it
                .reference_id
                .get()
                .and_then(|id| self.scoping.get_reference(id).symbol_id());
            if symbol.is_some_and(|symbol| self.symbols.contains(&symbol)) {
                offsets.insert(it.span.start);
            }
        }
    }
    let semantic = oxc_semantic::SemanticBuilder::new().build(program).semantic;
    let mut scan = Scan {
        scoping: semantic.scoping(),
        symbols: Default::default(),
        offsets: None,
    };
    scan.visit_program(program);
    scan.offsets = Some(Default::default());
    scan.visit_program(program);
    scan.offsets.unwrap_or_default()
}

/// The names of every class binding and every declarator bound to a
/// function, arrow or class expression.
fn callable_binding_names(program: &Program<'_>) -> std::collections::HashSet<String> {
    struct Scan {
        names: std::collections::HashSet<String>,
    }
    impl<'a> Visit<'a> for Scan {
        fn visit_class(&mut self, it: &oxc_ast::ast::Class<'a>) {
            if let Some(id) = &it.id {
                self.names.insert(id.name.to_string());
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
        fn visit_variable_declarator(&mut self, it: &oxc_ast::ast::VariableDeclarator<'a>) {
            if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init) {
                if matches!(
                    strip_parens(init),
                    Expression::FunctionExpression(_)
                        | Expression::ArrowFunctionExpression(_)
                        | Expression::ClassExpression(_)
                ) {
                    self.names.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_variable_declarator(self, it);
        }
    }
    let mut scan = Scan {
        names: Default::default(),
    };
    scan.visit_program(program);
    scan.names
}

fn names_observable(program: &Program<'_>) -> bool {
    struct Scan {
        found: bool,
    }
    impl<'a> Visit<'a> for Scan {
        fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
            if it.property.name == "name" || it.property.name == "constructor" {
                self.found = true;
            }
            oxc_ast_visit::walk::walk_static_member_expression(self, it);
        }
        fn visit_string_literal(&mut self, it: &oxc_ast::ast::StringLiteral<'a>) {
            if matches!(it.value.as_str(), Some("name") | Some("constructor")) {
                self.found = true;
            }
        }
        fn visit_new_target(&mut self, _it: &oxc_ast::ast::NewTarget) {
            // `new.target` is the running constructor, so the chunk can reach its
            // name. `import.meta` is a separate node and does not count.
            self.found = true;
        }
    }
    let mut scan = Scan { found: false };
    scan.visit_program(program);
    scan.found
}

/// The most parameters a mapped arguments object covers: the runtime's
/// `mappedArguments` helper has this many.
const MAPPED_PARAMS: usize = 8;

/// What a function's parameter list holds, for FunctionDeclarationInstantiation.
struct ParamScan {
    /// Plain identifiers only, with no default and no rest.
    simple: bool,
    /// Some default or computed pattern key evaluates an expression.
    expressions: bool,
    /// The index of the first parameter with an expression, the rest
    /// parameter counting as the last index.
    first_expression: Option<usize>,
    /// Every name an expression in the list reads, nested functions included.
    read: std::collections::HashSet<String>,
    /// Every name the list binds.
    bound: std::collections::HashSet<String>,
    /// An expression reads this function's `arguments`.
    arguments: bool,
}

impl ParamScan {
    fn of(params: &FormalParameters<'_>) -> Self {
        struct Scan {
            expression: bool,
            functions: usize,
            read: std::collections::HashSet<String>,
            arguments: bool,
        }
        impl<'a> Visit<'a> for Scan {
            fn visit_expression(&mut self, it: &Expression<'a>) {
                self.expression = true;
                oxc_ast_visit::walk::walk_expression(self, it);
            }
            fn visit_function(&mut self, it: &Function<'a>, flags: oxc_semantic::ScopeFlags) {
                self.functions += 1;
                oxc_ast_visit::walk::walk_function(self, it, flags);
                self.functions -= 1;
            }
            fn visit_identifier_reference(&mut self, it: &oxc_ast::ast::IdentifierReference<'a>) {
                if it.name == "arguments" && self.functions == 0 {
                    self.arguments = true;
                }
                self.read.insert(it.name.to_string());
            }
        }
        let mut scan = Scan {
            expression: false,
            functions: 0,
            read: Default::default(),
            arguments: false,
        };
        let mut first_expression = None;
        let mut bound = Vec::new();
        let patterns = params
            .items
            .iter()
            .map(|p| (&p.pattern, p.initializer.as_deref()))
            .chain(params.rest.as_ref().map(|r| (&r.rest.argument, None)));
        for (i, (pattern, initializer)) in patterns.enumerate() {
            let before = scan.expression;
            scan.expression = false;
            scan.visit_binding_pattern(pattern);
            if let Some(init) = initializer {
                scan.visit_expression(init);
            }
            if scan.expression && first_expression.is_none() {
                first_expression = Some(i);
            }
            scan.expression |= before;
            collect_pattern_names(pattern, &mut bound).ok();
        }
        let simple = params.rest.is_none()
            && params.items.iter().all(|p| {
                p.initializer.is_none() && matches!(p.pattern, BindingPattern::BindingIdentifier(_))
            });
        Self {
            simple,
            expressions: first_expression.is_some(),
            first_expression,
            read: scan.read,
            bound: bound.into_iter().collect(),
            arguments: scan.arguments,
        }
    }
}

/// Whether a function body references `arguments` as a free name. It matches an
/// identifier reference only, so `obj.arguments` (a property) and `{ arguments:
/// 1 }` (a key) do not count. Nested function bodies are not pruned, so a nested
/// function's own `arguments` can raise this; that only makes the enclosing
/// function build an unused arguments object, which is harmless.
fn references_arguments(stmts: &[Statement<'_>]) -> bool {
    struct Scan {
        found: bool,
    }
    impl<'a> Visit<'a> for Scan {
        fn visit_identifier_reference(&mut self, it: &oxc_ast::ast::IdentifierReference<'a>) {
            if it.name == "arguments" {
                self.found = true;
            }
        }
        // A nested function or method has its own `arguments`; an arrow reads
        // this one.
        fn visit_function(&mut self, _it: &Function<'a>, _flags: oxc_semantic::ScopeFlags) {}
    }
    let mut scan = Scan { found: false };
    for stmt in stmts {
        scan.visit_statement(stmt);
    }
    scan.found
}

/// Whether a parameter is named `arguments`, so the parameter itself binds the
/// name and no arguments object is synthesized.
fn params_bind_arguments(params: &FormalParameters<'_>) -> bool {
    let item = params
        .items
        .iter()
        .any(|p| binding_identifier(&p.pattern).is_ok_and(|id| id.name == "arguments"));
    let rest = params.rest.as_ref().is_some_and(|r| {
        binding_identifier(&r.rest.argument).is_ok_and(|id| id.name == "arguments")
    });
    item || rest
}

/// Whether a function body declares `arguments` with a `var`, lexical, function,
/// or class binding. Such a binding would shadow a synthesized arguments object,
/// which the slot model does not express, so the function declines instead.
fn body_binds_arguments(stmts: &[Statement<'_>]) -> bool {
    let mut vars = Vec::new();
    if collect_function_vars(stmts, &mut vars).is_ok() && vars.iter().any(|n| n == "arguments") {
        return true;
    }
    stmts.iter().any(|s| match s {
        Statement::FunctionDeclaration(f) => f.id.as_ref().is_some_and(|id| id.name == "arguments"),
        Statement::ClassDeclaration(c) => c.id.as_ref().is_some_and(|id| id.name == "arguments"),
        Statement::VariableDeclaration(d) if !matches!(d.kind, VariableDeclarationKind::Var) => d
            .declarations
            .iter()
            .any(|dc| binding_identifier(&dc.id).is_ok_and(|id| id.name == "arguments")),
        _ => false,
    })
}

/// Whether a block's statement list introduces a lexical scope (a `let`/`const`,
/// a function declaration, or a class declaration directly inside it).
fn block_needs_scope(stmts: &[Statement<'_>]) -> bool {
    stmts.iter().any(|s| match s {
        Statement::VariableDeclaration(d) => d.kind.is_lexical(),
        Statement::FunctionDeclaration(_) | Statement::ClassDeclaration(_) => true,
        Statement::LabeledStatement(_) => labeled_function(s).is_some(),
        _ => false,
    })
}

/// The opcode for a binary operator, or [`Unsupported`] for one with no plain
/// binary opcode.
fn binary_op(op: BinaryOperator) -> R<&'static str> {
    Ok(match op {
        BinaryOperator::Addition => "ADD",
        BinaryOperator::Subtraction => "SUB",
        BinaryOperator::Multiplication => "MUL",
        BinaryOperator::Division => "DIV",
        BinaryOperator::Remainder => "MOD",
        BinaryOperator::Exponential => "EXP",
        BinaryOperator::Equality => "EQ",
        BinaryOperator::Inequality => "NEQ",
        BinaryOperator::StrictEquality => "SEQ",
        BinaryOperator::StrictInequality => "SNEQ",
        BinaryOperator::LessThan => "LT",
        BinaryOperator::LessEqualThan => "LTE",
        BinaryOperator::GreaterThan => "GT",
        BinaryOperator::GreaterEqualThan => "GTE",
        BinaryOperator::BitwiseAnd => "BAND",
        BinaryOperator::BitwiseOR => "BOR",
        BinaryOperator::BitwiseXOR => "BXOR",
        BinaryOperator::ShiftLeft => "SHL",
        BinaryOperator::ShiftRight => "SHR",
        BinaryOperator::ShiftRightZeroFill => "USHR",
        BinaryOperator::Instanceof => "INSTANCEOF",
        BinaryOperator::In => "IN",
    })
}

/// The binary opcode for a compound assignment operator (`+=` and friends), or
/// [`Unsupported`] for one estrogen does not lower.
fn compound_binary_op(op: AssignmentOperator) -> R<&'static str> {
    Ok(match op {
        AssignmentOperator::Addition => "ADD",
        AssignmentOperator::Subtraction => "SUB",
        AssignmentOperator::Multiplication => "MUL",
        AssignmentOperator::Division => "DIV",
        AssignmentOperator::Remainder => "MOD",
        AssignmentOperator::Exponential => "EXP",
        AssignmentOperator::ShiftLeft => "SHL",
        AssignmentOperator::ShiftRight => "SHR",
        AssignmentOperator::ShiftRightZeroFill => "USHR",
        AssignmentOperator::BitwiseOR => "BOR",
        AssignmentOperator::BitwiseXOR => "BXOR",
        AssignmentOperator::BitwiseAnd => "BAND",
        _ => return Err(Unsupported("compound assignment operator")),
    })
}

/// The string key of a non-computed object property, or `None` for a key estrogen
/// does not lower (computed, private, a complex expression).
fn static_key(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.as_str().to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(|v| v.to_string()),
        // A numeric literal key is the property name `ToString(value)`: `0` is
        // "0", `1e3` is "1000", `1e21` is "1e+21" and `0.0000001` is "1e-7".
        PropertyKey::NumericLiteral(n) => Some(js_number_string(n.value)),
        // A BigInt key is its decimal digits: `0x10n` is "16". OXC keeps the
        // value in base 10 already.
        PropertyKey::BigIntLiteral(b) => Some(b.value.as_str().to_string()),
        _ => None,
    }
}

/// Number::toString(10) for a literal's value (never negative or NaN). Rust's
/// `{:e}` gives the shortest digits that round-trip, as the spec asks for;
/// this places the decimal point and exponent the way the spec does.
fn js_number_string(v: f64) -> String {
    if v.is_infinite() {
        return "Infinity".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let sci = format!("{v:e}");
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp has an exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i64;
    let n = exp.parse::<i64>().expect("LowerExp exponent is an integer") + 1;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let sign = if n - 1 < 0 { '-' } else { '+' };
        let e = (n - 1).abs();
        if k == 1 {
            format!("{digits}e{sign}{e}")
        } else {
            format!("{}.{}e{sign}{e}", &digits[..1], &digits[1..])
        }
    }
}

/// The label V8 puts in an iteration TypeError for a `yield*` operand it traces.
const YIELD_STAR_LABEL: &str = "yield* (intermediate value)";

fn strip_parens<'a, 'b>(mut expr: &'a Expression<'b>) -> &'a Expression<'b> {
    while let Expression::ParenthesizedExpression(p) = expr {
        expr = &p.expression;
    }
    expr
}

/// The GET_ITERATOR label of an array declaration `const [a] = value`. V8
/// names the value only when the expression's own position is where the
/// initializer starts: a name, a literal or a prefix operator, a call of a
/// plain name, or a construct. A member read, a method call or a parenthesized
/// value report the typed fallback.
fn declaration_array_label(value: &Expression<'_>) -> Option<(String, u8)> {
    match value {
        Expression::Identifier(_)
        | Expression::NullLiteral(_)
        | Expression::BooleanLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::ThisExpression(_)
        | Expression::ObjectExpression(_)
        | Expression::FunctionExpression(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::ClassExpression(_)
        | Expression::ConditionalExpression(_)
        | Expression::AwaitExpression(_) => {
            call_site::render_iterated(value).map(|l| (l, TAIL_ITER))
        }
        // V8 folds `+1` into the literal at the literal's own position.
        Expression::UnaryExpression(u)
            if u.operator == UnaryOperator::UnaryPlus
                && matches!(
                    call_site::fold(&u.argument),
                    Some(call_site::Literal::Number(_))
                ) =>
        {
            None
        }
        Expression::UnaryExpression(_) => call_site::render_iterated(value).map(|l| (l, TAIL_ITER)),
        Expression::CallExpression(call)
            if !call.optional && matches!(call.callee, Expression::Identifier(_)) =>
        {
            call_site::render_iterated(&call.callee).map(|l| (l, TAIL_CALL_ITER))
        }
        // A call of a call of a plain name, `h()()`, reports the no-load text.
        Expression::CallExpression(call) if !call.optional && called_name(&call.callee) => {
            call_site::render_iterated(&call.callee).map(|l| (l, TAIL_NO_LOAD))
        }
        Expression::NewExpression(new) => {
            call_site::render_iterated(&new.callee).map(|l| (l, TAIL_CALL_ITER))
        }
        _ => None,
    }
}

/// Whether `expr` is a chain of calls that starts at a plain name: `h()`,
/// `h()()`.
fn called_name(expr: &Expression<'_>) -> bool {
    match expr {
        Expression::CallExpression(call) if !call.optional => {
            matches!(call.callee, Expression::Identifier(_)) || called_name(&call.callee)
        }
        _ => false,
    }
}

/// The GET_ITERATOR label of a `for...of` subject. A call or construct names
/// its callee, a call in an optional chain reports the no-load message, and a
/// conditional or a `||`/`&&` operand, or a member read in an optional chain,
/// reports the typed fallback.
fn for_of_label(subject: &Expression<'_>) -> Option<(String, u8)> {
    let subject = strip_parens(subject);
    match subject {
        Expression::CallExpression(call) if !call.optional => {
            call_site::render_iterated(&call.callee).map(|l| (l, TAIL_CALL_ITER))
        }
        Expression::TaggedTemplateExpression(tagged) => {
            call_site::render_iterated(&tagged.tag).map(|l| (l, TAIL_CALL_ITER))
        }
        Expression::NewExpression(new) => {
            call_site::render_iterated(&new.callee).map(|l| (l, TAIL_CALL_ITER))
        }
        Expression::ChainExpression(chain) => match &chain.expression {
            ChainElement::CallExpression(call) => {
                call_site::render_iterated(&call.callee).map(|l| (l, TAIL_NO_LOAD))
            }
            _ => None,
        },
        Expression::ConditionalExpression(_) | Expression::CallExpression(_) => None,
        Expression::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => None,
        _ => call_site::render_iterated(subject).map(|l| (l, TAIL_ITER)),
    }
}

/// The ARR_SPREAD label of `[...value]`. A call or construct names its callee
/// with the call message, as in a `for...of` subject; any other value, an
/// optional chain or a conditional included, prints whole.
fn array_spread_label(value: &Expression<'_>) -> Option<(String, u8)> {
    match strip_parens(value) {
        Expression::CallExpression(call) if !call.optional => {
            call_site::render_iterated(&call.callee).map(|l| (l, TAIL_CALL_ITER))
        }
        Expression::TaggedTemplateExpression(tagged) => {
            call_site::render_iterated(&tagged.tag).map(|l| (l, TAIL_CALL_ITER))
        }
        Expression::NewExpression(new) => {
            call_site::render_iterated(&new.callee).map(|l| (l, TAIL_CALL_ITER))
        }
        _ => call_site::render_iterated(value).map(|l| (l, TAIL_ITER)),
    }
}

/// The GET_ASYNC_ITERATOR label of a `for await...of` subject. V8 prints a call
/// or construct whole here, `f(...)`, with the call message.
fn for_await_label(subject: &Expression<'_>) -> Option<(String, u8)> {
    let subject = strip_parens(subject);
    match subject {
        Expression::CallExpression(call) if call.optional => None,
        Expression::CallExpression(_)
        | Expression::TaggedTemplateExpression(_)
        | Expression::NewExpression(_) => call_site::render(subject).map(|l| (l, TAIL_CALL_ASYNC)),
        Expression::ChainExpression(_) | Expression::ConditionalExpression(_) => None,
        Expression::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => None,
        _ => call_site::render(subject).map(|l| (l, TAIL_ASYNC)),
    }
}

/// Whether V8 traces a `yield*` operand to its own position, which reports
/// `yield* (intermediate value)`. A name, a literal or a value V8 folds into
/// one, `this`, an object or array literal, a conditional, a logical
/// operator, `!`, `void`, `delete`, an n-ary operator run and an optional
/// chain do not, and report the typed fallback.
fn yield_star_traced(operand: &Expression<'_>) -> bool {
    let operand = strip_parens(operand);
    match operand {
        Expression::StaticMemberExpression(_)
        | Expression::ComputedMemberExpression(_)
        | Expression::PrivateFieldExpression(_)
        | Expression::CallExpression(_)
        | Expression::NewExpression(_)
        | Expression::TaggedTemplateExpression(_)
        | Expression::SequenceExpression(_)
        | Expression::UpdateExpression(_)
        | Expression::AssignmentExpression(_) => true,
        Expression::UnaryExpression(u) => {
            !matches!(
                u.operator,
                UnaryOperator::LogicalNot | UnaryOperator::Void | UnaryOperator::Delete
            ) && call_site::fold(operand).is_none()
        }
        Expression::BinaryExpression(b) => {
            call_site::fold(operand).is_none() && !call_site::is_nary(b)
        }
        _ => false,
    }
}

// ---- closure detection (for the for-loop lexical-head soundness guard) ----
//
// These answer one question conservatively: could this subtree create a closure?
// A yes forces a `for (let ...)` to decline, because estrogen uses one binding
// per loop variable and a closure would observe the difference from native's
// per-iteration binding. Anything not recognized returns true (decline), so the
// guard never misses a closure.

fn has_closure_expr(e: &Expression<'_>) -> bool {
    match e {
        Expression::FunctionExpression(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::ClassExpression(_) => true,
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::Identifier(_)
        | Expression::ThisExpression(_) => false,
        Expression::TemplateLiteral(t) => t.expressions.iter().any(has_closure_expr),
        Expression::ParenthesizedExpression(p) => has_closure_expr(&p.expression),
        Expression::UnaryExpression(u) => has_closure_expr(&u.argument),
        Expression::UpdateExpression(u) => simple_target_has_closure(&u.argument),
        Expression::BinaryExpression(b) => has_closure_expr(&b.left) || has_closure_expr(&b.right),
        Expression::LogicalExpression(l) => has_closure_expr(&l.left) || has_closure_expr(&l.right),
        Expression::ConditionalExpression(c) => {
            has_closure_expr(&c.test)
                || has_closure_expr(&c.consequent)
                || has_closure_expr(&c.alternate)
        }
        Expression::SequenceExpression(s) => s.expressions.iter().any(has_closure_expr),
        Expression::AssignmentExpression(a) => {
            has_closure_expr(&a.right) || target_has_closure(&a.left)
        }
        Expression::StaticMemberExpression(m) => has_closure_expr(&m.object),
        Expression::ComputedMemberExpression(m) => {
            has_closure_expr(&m.object) || has_closure_expr(&m.expression)
        }
        Expression::CallExpression(c) => {
            has_closure_expr(&c.callee) || c.arguments.iter().any(arg_has_closure)
        }
        Expression::NewExpression(n) => {
            has_closure_expr(&n.callee) || n.arguments.iter().any(arg_has_closure)
        }
        Expression::ArrayExpression(a) => a.elements.iter().any(|el| match el {
            ArrayExpressionElement::Elision(_) => false,
            other => other.as_expression().is_none_or(has_closure_expr),
        }),
        Expression::ObjectExpression(o) => o.properties.iter().any(|p| match p {
            ObjectPropertyKind::ObjectProperty(op) => {
                op.method
                    || op.computed
                    || op.kind != PropertyKind::Init
                    || has_closure_expr(&op.value)
            }
            ObjectPropertyKind::SpreadProperty(s) => has_closure_expr(&s.argument),
        }),
        // await and yield are not closures; a closure is only in their argument.
        Expression::AwaitExpression(a) => has_closure_expr(&a.argument),
        Expression::YieldExpression(y) => y.argument.as_ref().is_some_and(has_closure_expr),
        _ => true,
    }
}

fn arg_has_closure(a: &Argument<'_>) -> bool {
    a.as_expression().is_none_or(has_closure_expr)
}

fn simple_target_has_closure(t: &SimpleAssignmentTarget<'_>) -> bool {
    t.as_member_expression().is_some_and(member_has_closure)
}

fn target_has_closure(t: &AssignmentTarget<'_>) -> bool {
    if let AssignmentTarget::AssignmentTargetIdentifier(_) = t {
        return false;
    }
    t.as_member_expression().is_none_or(member_has_closure)
}

fn member_has_closure(me: &MemberExpression<'_>) -> bool {
    match me {
        MemberExpression::StaticMemberExpression(m) => has_closure_expr(&m.object),
        MemberExpression::ComputedMemberExpression(m) => {
            has_closure_expr(&m.object) || has_closure_expr(&m.expression)
        }
        MemberExpression::PrivateFieldExpression(m) => has_closure_expr(&m.object),
    }
}

fn has_closure_stmt(s: &Statement<'_>) -> bool {
    match s {
        Statement::EmptyStatement(_)
        | Statement::BreakStatement(_)
        | Statement::ContinueStatement(_) => false,
        Statement::ExpressionStatement(e) => has_closure_expr(&e.expression),
        Statement::VariableDeclaration(d) => d
            .declarations
            .iter()
            .any(|dc| dc.init.as_ref().is_some_and(has_closure_expr)),
        Statement::BlockStatement(b) => b.body.iter().any(has_closure_stmt),
        Statement::IfStatement(i) => {
            has_closure_expr(&i.test)
                || has_closure_stmt(&i.consequent)
                || i.alternate.as_ref().is_some_and(|a| has_closure_stmt(a))
        }
        Statement::WhileStatement(w) => has_closure_expr(&w.test) || has_closure_stmt(&w.body),
        Statement::DoWhileStatement(w) => has_closure_expr(&w.test) || has_closure_stmt(&w.body),
        Statement::ForStatement(f) => {
            f.init.as_ref().is_some_and(for_init_has_closure)
                || f.test.as_ref().is_some_and(|e| has_closure_expr(e))
                || f.update.as_ref().is_some_and(|e| has_closure_expr(e))
                || has_closure_stmt(&f.body)
        }
        Statement::SwitchStatement(sw) => {
            has_closure_expr(&sw.discriminant)
                || sw.cases.iter().any(|c| {
                    c.test.as_ref().is_some_and(|e| has_closure_expr(e))
                        || c.consequent.iter().any(has_closure_stmt)
                })
        }
        Statement::ReturnStatement(r) => r.argument.as_ref().is_some_and(has_closure_expr),
        // A for-of/in body or iterable can hold a closure that captures the outer
        // for-let binding. The head's binding target cannot hide one that matters
        // here: the only target the VM compiles is a single plain identifier (a
        // destructuring or assignment-target head declines in compile_iterated),
        // so recursing into the iterable and body is sound.
        Statement::ForOfStatement(f) => has_closure_expr(&f.right) || has_closure_stmt(&f.body),
        Statement::ForInStatement(f) => has_closure_expr(&f.right) || has_closure_stmt(&f.body),
        Statement::LabeledStatement(l) => has_closure_stmt(&l.body),
        Statement::ThrowStatement(t) => has_closure_expr(&t.argument),
        // A destructuring catch binding declines in compile_try, so only the
        // block, catch, and finally bodies can hold a closure that reaches here.
        Statement::TryStatement(t) => {
            t.block.body.iter().any(has_closure_stmt)
                || t.handler
                    .as_ref()
                    .is_some_and(|h| h.body.body.iter().any(has_closure_stmt))
                || t.finalizer
                    .as_ref()
                    .is_some_and(|f| f.body.iter().any(has_closure_stmt))
        }
        _ => true,
    }
}

fn for_init_has_closure(i: &ForStatementInit<'_>) -> bool {
    match i {
        ForStatementInit::VariableDeclaration(d) => d
            .declarations
            .iter()
            .any(|dc| dc.init.as_ref().is_some_and(has_closure_expr)),
        other => other.as_expression().is_none_or(has_closure_expr),
    }
}
