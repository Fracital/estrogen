//! Functions a chunk turns into strings.
//!
//! A VM function's source text is not its code, so code that rebuilds a
//! function from its text in another frame or worker breaks under the VM. The
//! Scramjet controller does this: it puts `getInjectScripts.toString()` and its
//! codec's `encode.toString()` into a `data:` script for each proxied frame.
//!
//! This pass finds the functions a chunk stringifies, statically, so the VM can
//! keep their source as their `toString` text. A stringification is any of
//! `f.toString()`, `String(f)`, `f + x` or `x + f`, `s += f`, `` `${f}` ``,
//! `x.concat(f)`, `Function.prototype.toString.call(f)` or `.apply(f)`,
//! `Reflect.apply(Function.prototype.toString, f, [])`, and
//! `encodeURIComponent(f)`, `encodeURI(f)`, `escape(f)` or `btoa(f)`. Its
//! target is resolved to a definition:
//!
//! - an identifier resolves through scope analysis to the binding it reads,
//!   which is a function declaration, a named function expression's own name,
//!   `const f = () => {}` or `f = function () {}`;
//! - a member resolves by its owner and key: `a.k` names property `k` of the
//!   binding `a`, as in `const a = { k() {} }` or `a.k = () => {}`, and
//!   `x.p.k` names property `k` of any object stored under key `p`, as in
//!   `{ p: { k: () => {} } }` or `x.p.k = function () {}`. A key alone never
//!   matches, so `t.value.toString()` does not keep every `value: function`
//!   in a bundle;
//! - a function literal stringified in place, `(() => 1).toString()`, is
//!   itself.
//!
//! A cheap pass over names alone runs first, so a chunk with no stringified
//! function never builds scope analysis.

use std::collections::{HashMap, HashSet};

use oxc_ast::ast::{
    Argument, ArrowFunctionExpression, AssignmentExpression, AssignmentOperator, AssignmentTarget,
    BinaryExpression, BinaryOperator, BindingPattern, CallExpression, Expression, Function,
    ObjectExpression, ObjectProperty, Program, PropertyKey, PropertyKind, TaggedTemplateExpression,
    TemplateLiteral, VariableDeclarator,
};
use oxc_ast_visit::{walk, Visit};
use oxc_semantic::{ScopeFlags, Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, Span};

/// One function the chunk turns into a string, for the warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringifiedFunction {
    /// Its name: the binding, the property key, or `anonymous`.
    pub name: String,
    /// 1-based line of the function's start in the chunk.
    pub line: usize,
    /// 1-based column of the function's start, in characters.
    pub column: usize,
    /// The expression that stringifies it, shortened to one line.
    pub via: String,
    /// Whether its source is kept as its `toString` text.
    pub kept: bool,
}

/// What the scan found: each stringified function's source, keyed by the
/// start of its body, which is how the compiler meets the function.
#[derive(Debug, Default)]
pub struct Stringified {
    /// Each kept function's source text, by its body start. Empty when the
    /// caller does not keep sources.
    pub sources: HashMap<u32, String>,
    /// Every stringified function found, in source order of its definition.
    pub functions: Vec<StringifiedFunction>,
}

/// Find the functions `program` turns into strings. `keep` decides whether
/// their source is returned for the compiler to keep; the list is filled
/// either way, for the warning.
pub fn scan(program: &Program<'_>, source: &str, keep: bool) -> Stringified {
    // Names alone first: a stringified name that no function binding or key
    // shares means there is nothing to resolve.
    let mut names = Targets::new(None);
    names.visit_program(program);
    let mut bound = BoundNames::default();
    bound.visit_program(program);
    if names.direct.is_empty()
        && names.names.keys().all(|name| !bound.names.contains(name))
        && names.keys.keys().all(|key| !bound.keys.contains(key))
    {
        return Stringified::default();
    }
    let semantic = SemanticBuilder::new().build(program).semantic;
    let mut targets = Targets::new(Some(semantic.scoping()));
    targets.visit_program(program);
    let mut marks = Marks {
        targets: &targets,
        scoping: semantic.scoping(),
        source,
        keep,
        seen: HashSet::new(),
        owners: HashMap::new(),
        objects: Vec::new(),
        labels: HashMap::new(),
        out: Stringified::default(),
    };
    marks.visit_program(program);
    marks.out
}

/// What a member's object names: a binding, a key it was read through, or
/// `this`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Owner {
    Symbol(SymbolId),
    /// A name no binding in the chunk declares, such as `window`.
    Global(String),
    Key(String),
    This,
}

/// The symbol an identifier reference reads, when it resolves to one.
fn reference_symbol(
    scoping: &Scoping,
    reference: &oxc_ast::ast::IdentifierReference<'_>,
) -> Option<SymbolId> {
    reference
        .reference_id
        .get()
        .and_then(|id| scoping.get_reference(id).symbol_id())
}

/// The owner a member's object names, as in `a` of `a.k` or `p` of `x.p.k`.
fn owner_of(object: &Expression<'_>, scoping: &Scoping) -> Option<Owner> {
    match object.get_inner_expression() {
        Expression::Identifier(reference) => Some(
            reference_symbol(scoping, reference)
                .map_or_else(|| Owner::Global(reference.name.to_string()), Owner::Symbol),
        ),
        Expression::ThisExpression(_) => Some(Owner::This),
        member => member_key(member).map(Owner::Key),
    }
}

/// The key of `x.k` or `x['k']`.
fn member_key(expression: &Expression<'_>) -> Option<String> {
    match expression {
        Expression::StaticMemberExpression(member) => Some(member.property.name.to_string()),
        Expression::ComputedMemberExpression(member) => match &member.expression {
            Expression::StringLiteral(key) => key.value.as_str().map(str::to_string),
            _ => None,
        },
        _ => None,
    }
}

/// The expressions a chunk stringifies, by what they name.
struct Targets<'s> {
    scoping: Option<&'s Scoping>,
    /// Identifier names, before scope analysis.
    names: HashMap<String, Span>,
    /// Resolved bindings, after it.
    symbols: HashMap<SymbolId, Span>,
    /// Property keys of stringified members, before scope analysis.
    keys: HashMap<String, Span>,
    /// Stringified members by owner and key, after it.
    members: HashMap<(Owner, String), Span>,
    /// Function literals stringified in place, by their start.
    direct: HashMap<u32, Span>,
}

impl<'s> Targets<'s> {
    fn new(scoping: Option<&'s Scoping>) -> Self {
        Targets {
            scoping,
            names: HashMap::new(),
            symbols: HashMap::new(),
            keys: HashMap::new(),
            members: HashMap::new(),
            direct: HashMap::new(),
        }
    }

    fn target(&mut self, expression: &Expression<'_>, via: Span) {
        match expression.get_inner_expression() {
            Expression::Identifier(reference) => {
                self.names.entry(reference.name.to_string()).or_insert(via);
                if let Some(symbol) = self
                    .scoping
                    .and_then(|scoping| reference_symbol(scoping, reference))
                {
                    self.symbols.entry(symbol).or_insert(via);
                }
            }
            member @ (Expression::StaticMemberExpression(_)
            | Expression::ComputedMemberExpression(_)) => {
                let Some(key) = member_key(member) else {
                    return;
                };
                self.keys.entry(key.clone()).or_insert(via);
                let object = member.as_member_expression().map(|m| m.object());
                if let Some(owner) = self
                    .scoping
                    .zip(object)
                    .and_then(|(scoping, object)| owner_of(object, scoping))
                {
                    self.members.entry((owner, key)).or_insert(via);
                }
            }
            Expression::FunctionExpression(function) => {
                self.direct.entry(function.span.start).or_insert(via);
            }
            Expression::ArrowFunctionExpression(arrow) => {
                self.direct.entry(arrow.span.start).or_insert(via);
            }
            _ => {}
        }
    }

    fn target_argument(&mut self, argument: Option<&Argument<'_>>, via: Span) {
        if let Some(expression) = argument.and_then(Argument::as_expression) {
            self.target(expression, via);
        }
    }
}

/// Whether `expression` is a member read of `toString`, such as
/// `Function.prototype.toString`.
fn is_to_string(expression: &Expression<'_>) -> bool {
    matches!(expression.get_inner_expression(),
        Expression::StaticMemberExpression(member) if member.property.name == "toString")
}

impl<'a> Visit<'a> for Targets<'_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let via = it.span;
        match it.callee.get_inner_expression() {
            Expression::StaticMemberExpression(member) => match member.property.name.as_str() {
                "toString" => self.target(&member.object, via),
                "call" | "apply" if is_to_string(&member.object) => {
                    self.target_argument(it.arguments.first(), via);
                }
                "concat" => {
                    for argument in &it.arguments {
                        self.target_argument(Some(argument), via);
                    }
                }
                "apply"
                    if matches!(member.object.get_inner_expression(),
                    Expression::Identifier(id) if id.name == "Reflect")
                        && it
                            .arguments
                            .first()
                            .and_then(Argument::as_expression)
                            .is_some_and(is_to_string) =>
                {
                    self.target_argument(it.arguments.get(1), via);
                }
                _ => {}
            },
            Expression::Identifier(callee)
                if matches!(
                    callee.name.as_str(),
                    "String" | "encodeURIComponent" | "encodeURI" | "escape" | "btoa"
                ) =>
            {
                self.target_argument(it.arguments.first(), via);
            }
            _ => {}
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_binary_expression(&mut self, it: &BinaryExpression<'a>) {
        // A function is never a number, so `+` with a function on either side
        // concatenates its source text.
        if it.operator == BinaryOperator::Addition {
            self.target(&it.left, it.span);
            self.target(&it.right, it.span);
        }
        walk::walk_binary_expression(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if it.operator == AssignmentOperator::Addition {
            self.target(&it.right, it.span);
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        for expression in &it.expressions {
            self.target(expression, expression.span());
        }
        walk::walk_template_literal(self, it);
    }

    fn visit_tagged_template_expression(&mut self, it: &TaggedTemplateExpression<'a>) {
        // A tag receives the values themselves, not their text.
        self.visit_expression(&it.tag);
        for expression in &it.quasi.expressions {
            self.visit_expression(expression);
        }
    }
}

/// Every name a function is bound to and every key a function is stored
/// under, by name only, for the quick check.
#[derive(Default)]
struct BoundNames {
    names: HashSet<String>,
    keys: HashSet<String>,
}

fn is_function(expression: &Expression<'_>) -> bool {
    matches!(
        expression.get_inner_expression(),
        Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_)
    )
}

impl<'a> Visit<'a> for BoundNames {
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        if let Some(id) = &it.id {
            self.names.insert(id.name.to_string());
        }
        walk::walk_function(self, it, flags);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init) {
            if is_function(init) {
                self.names.insert(id.name.to_string());
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if it.operator == AssignmentOperator::Assign && is_function(&it.right) {
            match &it.left {
                AssignmentTarget::AssignmentTargetIdentifier(id) => {
                    self.names.insert(id.name.to_string());
                }
                AssignmentTarget::StaticMemberExpression(member) => {
                    self.keys.insert(member.property.name.to_string());
                }
                _ => {}
            }
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.kind == PropertyKind::Init && is_function(&it.value) {
            if let Some(key) = property_key(&it.key) {
                self.keys.insert(key);
            }
        }
        walk::walk_object_property(self, it);
    }
}

fn property_key(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(str::to_string),
        _ => None,
    }
}

/// Mark the definitions the targets name.
struct Marks<'t, 's> {
    targets: &'t Targets<'s>,
    scoping: &'s Scoping,
    source: &'s str,
    keep: bool,
    seen: HashSet<u32>,
    /// The owner of each object literal stored under a binding or a key, by
    /// the literal's start.
    owners: HashMap<u32, Owner>,
    /// The owner of each object literal being walked, innermost last.
    objects: Vec<Option<Owner>>,
    /// A readable name for a function value, by its start: the key or binding
    /// it is stored under, which reads better than a minified own name.
    labels: HashMap<u32, String>,
    out: Stringified,
}

impl Marks<'_, '_> {
    /// Record one function: `span` is its source text, `body` the start of its
    /// body, and `via` the expression that stringifies it.
    fn mark(&mut self, name: &str, span: Span, body: u32, via: Span) {
        if !self.seen.insert(body) {
            return;
        }
        let Some(text) = self.source.get(span.start as usize..span.end as usize) else {
            return;
        };
        if self.keep {
            self.out.sources.insert(body, text.to_string());
        }
        let (line, column) = line_column(self.source, span.start as usize);
        self.out.functions.push(StringifiedFunction {
            name: if name.is_empty() {
                "anonymous".into()
            } else {
                name.into()
            },
            line,
            column,
            via: shorten(
                self.source
                    .get(via.start as usize..via.end as usize)
                    .unwrap_or(""),
            ),
            kept: self.keep,
        });
    }

    /// Mark a function value bound to `name`, if `stringified` found it.
    fn mark_value(&mut self, value: &Expression<'_>, name: &str, via: Option<Span>) {
        let Some(via) = via else { return };
        match value.get_inner_expression() {
            Expression::FunctionExpression(function) => {
                if let Some(body) = &function.body {
                    self.mark(name, function.span, body.span.start, via);
                }
            }
            Expression::ArrowFunctionExpression(arrow) => {
                self.mark(name, arrow.span, arrow_body_start(arrow), via);
            }
            _ => {}
        }
    }

    fn symbol_via(&self, symbol: Option<SymbolId>) -> Option<Span> {
        symbol.and_then(|symbol| self.targets.symbols.get(&symbol).copied())
    }

    fn member_via(&self, owner: Option<Owner>, key: &str) -> Option<Span> {
        owner.and_then(|owner| self.targets.members.get(&(owner, key.to_string())).copied())
    }

    /// Remember `name` as the label of the function `value`, if it is one.
    fn label(&mut self, value: &Expression<'_>, name: &str) {
        if let Expression::FunctionExpression(function) = value.get_inner_expression() {
            self.labels.insert(function.span.start, name.to_string());
        }
    }

    /// Record that the object literal `value`, if it is one, is stored under
    /// `owner`, for its properties to match `owner.k`.
    fn note_object(&mut self, value: &Expression<'_>, owner: Option<Owner>) {
        if let (Expression::ObjectExpression(object), Some(owner)) =
            (value.get_inner_expression(), owner)
        {
            self.owners.insert(object.span.start, owner);
        }
    }
}

/// Where the compiler meets an arrow's body: its block, or its expression.
fn arrow_body_start(arrow: &ArrowFunctionExpression<'_>) -> u32 {
    match arrow.get_expression() {
        Some(expression) => expression.span().start,
        None => arrow.body.span().start,
    }
}

impl<'a> Visit<'a> for Marks<'_, '_> {
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        if let Some(body) = &it.body {
            let by_name = it
                .id
                .as_ref()
                .and_then(|id| self.symbol_via(id.symbol_id.get()));
            let via = by_name.or_else(|| self.targets.direct.get(&it.span.start).copied());
            if let Some(via) = via {
                let name = match self.labels.get(&it.span.start) {
                    Some(label) => label.clone(),
                    None => it
                        .id
                        .as_ref()
                        .map_or(String::new(), |id| id.name.to_string()),
                };
                self.mark(&name, it.span, body.span.start, via);
            }
        }
        walk::walk_function(self, it, flags);
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        if let Some(via) = self.targets.direct.get(&it.span.start).copied() {
            self.mark("", it.span, arrow_body_start(it), via);
        }
        walk::walk_arrow_function_expression(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init) {
            let symbol = id.symbol_id.get();
            self.label(init, id.name.as_str());
            self.mark_value(init, id.name.as_str(), self.symbol_via(symbol));
            self.note_object(init, symbol.map(Owner::Symbol));
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if it.operator == AssignmentOperator::Assign {
            match &it.left {
                AssignmentTarget::AssignmentTargetIdentifier(id) => {
                    let symbol = reference_symbol(self.scoping, id);
                    self.mark_value(&it.right, id.name.as_str(), self.symbol_via(symbol));
                    self.note_object(&it.right, symbol.map(Owner::Symbol));
                }
                AssignmentTarget::StaticMemberExpression(member) => {
                    let key = member.property.name.as_str();
                    let owner = owner_of(&member.object, self.scoping);
                    self.mark_value(&it.right, key, self.member_via(owner, key));
                    self.note_object(&it.right, Some(Owner::Key(key.to_string())));
                }
                _ => {}
            }
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        self.objects.push(self.owners.remove(&it.span.start));
        walk::walk_object_expression(self, it);
        self.objects.pop();
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.kind == PropertyKind::Init && !it.computed {
            if let Some(key) = property_key(&it.key) {
                self.note_object(&it.value, Some(Owner::Key(key.clone())));
                self.label(&it.value, &key);
                let owner = self.objects.last().cloned().flatten();
                if let Some(via) = self.member_via(owner, &key) {
                    if it.method {
                        // A method's text starts at its key: `k() {}`.
                        if let Expression::FunctionExpression(function) = &it.value {
                            if let Some(body) = &function.body {
                                self.mark(&key, it.span, body.span.start, via);
                            }
                        }
                    } else {
                        self.mark_value(&it.value, &key, Some(via));
                    }
                }
            }
        }
        walk::walk_object_property(self, it);
    }
}

/// 1-based line and column of a byte offset.
fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let before = &source[..offset.min(source.len())];
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, before[start..].chars().count() + 1)
}

/// One line of at most 48 characters.
fn shorten(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= 48 {
        flat
    } else {
        let head: String = flat.chars().take(45).collect();
        format!("{head}...")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    fn names(source: &str) -> Vec<(String, String)> {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
        let found = scan(&parsed.program, source, true);
        for function in &found.functions {
            assert!(function.kept);
        }
        assert_eq!(found.sources.len(), found.functions.len());
        found
            .functions
            .into_iter()
            .map(|f| (f.name, f.via))
            .collect()
    }

    #[test]
    fn finds_each_stringification_form() {
        let found = names(
            "function a(){} const b=()=>1; let c=function(){}; var d; d=function(){};\
             const e=()=>2, f=()=>3, g=()=>4, h=()=>5, i=()=>6;\
             a.toString(); String(b); c+''; `${d}`; ''.concat(e);\
             Function.prototype.toString.call(f); Reflect.apply(Function.prototype.toString,g,[]);\
             let s=''; s+=h; btoa(i);",
        );
        let got: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(got, ["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    }

    #[test]
    fn resolves_scope_not_just_names() {
        // Three functions share the minified name `e`; only the one whose own
        // name is stringified is marked, under the key that stores it.
        let found = names(
            "const x={m:function e(t){return e.toString()+t}};\
             function g(e){return e} const y=function e(){return 1};",
        );
        assert_eq!(found, [("m".to_string(), "e.toString()".to_string())]);
    }

    #[test]
    fn matches_member_keys_and_literals() {
        let found = names(
            "const c={codec:{encode:e=>e,decode(e){return e}}};\
             const s=c.codec.encode.toString()+c.codec.decode.toString();\
             const o={run(){}}; o.run+''; let w={}; w.go=()=>1; String(w.go);\
             window.hook=function(){}; ''+window.hook;\
             (()=>7).toString();",
        );
        let got: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(got, ["encode", "decode", "run", "go", "hook", "anonymous"]);
    }

    #[test]
    fn a_key_alone_does_not_match() {
        // `t.value` and `a.run` name other objects than the ones holding these
        // functions, so nothing is kept.
        assert!(names(
            "Object.defineProperty(x,'k',{value:function(){}}); t.value.toString();\
             const o={run(){}}; const a={}; a.run+'';"
        )
        .is_empty());
    }

    #[test]
    fn ignores_tagged_templates_and_unrelated_adds() {
        assert!(names("const f=()=>1; tag`${f}`; const n=1+2; const g=()=>3; g();").is_empty());
    }

    #[test]
    fn reports_without_keeping_when_off() {
        let source = "function a(){} a.toString();";
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
        let found = scan(&parsed.program, source, false);
        assert!(found.sources.is_empty());
        assert_eq!(found.functions.len(), 1);
        assert!(!found.functions[0].kept);
        assert_eq!((found.functions[0].line, found.functions[0].column), (1, 1));
    }
}
