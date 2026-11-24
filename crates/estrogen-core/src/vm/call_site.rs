//! Source labels for the VM's TypeError messages, printed the way V8 prints them.
//!
//! V8 names the failing expression in a call, construct or iterator TypeError
//! ("a.b is not a function", "f(...) is not iterable") by walking the AST with
//! its `CallPrinter` (src/ast/prettyprinter.cc). [`render`] is a port of that
//! printer for the expression forms the VM compiles: member chains print in
//! source order, a nested call prints as `callee(...)` (as `callee` alone in a
//! sync iterator error, see [`render_iterated`]), and a form the printer
//! does not spell out prints as `(intermediate value)`. V8's parser folds
//! operators on literals before the printer runs, so `(1 + 2)()` reads "3 is
//! not a function"; [`fold`] applies the same folds. It returns `None` for a
//! form whose V8 text this port does not follow, and the runtime then uses
//! V8's fallback text.
//!
//! The labels ship in the program's label table, encrypted with the rest of
//! the program, and are read only when the opcode they belong to throws.

use oxc_ast::ast::{
    ArrayExpressionElement, AssignmentOperator, AssignmentTarget, BinaryExpression, BinaryOperator,
    Expression, IdentifierReference, MemberExpression, ObjectPropertyKind, SimpleAssignmentTarget,
    UnaryOperator,
};

/// What V8 prints for an expression it does not spell out.
pub(super) const INTERMEDIATE: &str = "(intermediate value)";

/// A label longer than this is left out of the program, so one long literal in
/// a call cannot inflate it. The runtime then falls back to V8's type-only text.
const MAX_LABEL: usize = 128;

/// The label being printed. For a sync iterator error V8 prints a nested call
/// as its callee alone, so `h()()` reads `h` and `h().x` reads `h.x`.
struct Out {
    text: String,
    iterator: bool,
}

impl std::ops::Deref for Out {
    type Target = String;
    fn deref(&self) -> &String {
        &self.text
    }
}

impl std::ops::DerefMut for Out {
    fn deref_mut(&mut self) -> &mut String {
        &mut self.text
    }
}

/// V8's text for `expr` when it is printed as part of an error label.
pub(super) fn render(expr: &Expression<'_>) -> Option<String> {
    print(expr, false)
}

/// V8's text for `expr` in a sync iterator error ("x is not iterable").
pub(super) fn render_iterated(expr: &Expression<'_>) -> Option<String> {
    print(expr, true)
}

fn print(expr: &Expression<'_>, iterator: bool) -> Option<String> {
    let mut out = Out {
        text: String::new(),
        iterator,
    };
    find(expr, &mut out)?;
    let shown = finish(&out, |_, _| false)?;
    (shown.len() <= MAX_LABEL).then_some(out.text)
}

/// Brackets each identifier reference a label prints, so [`finish`] can tell
/// a name from a property key or string with the same spelling.
const NAME_MARK: char = '\u{1}';
/// Separates a marked name from the source offset of its reference.
const OFFSET_MARK: char = '\u{2}';

/// The label to ship, without its name marks, or `None` when it prints a
/// reference that `hidden` says names a binding the program drops. `hidden`
/// gets the name and the source offset of the reference.
pub(super) fn finish(label: &str, hidden: impl Fn(&str, u32) -> bool) -> Option<String> {
    let mut text = String::with_capacity(label.len());
    for (i, part) in label.split(NAME_MARK).enumerate() {
        if i % 2 == 1 {
            let (name, offset) = part.split_once(OFFSET_MARK)?;
            if hidden(name, offset.parse().ok()?) {
                return None;
            }
            text.push_str(name);
        } else {
            text.push_str(part);
        }
    }
    Some(text)
}

fn name(id: &IdentifierReference<'_>, out: &mut Out) {
    out.push(NAME_MARK);
    out.push_str(id.name.as_str());
    out.push(OFFSET_MARK);
    out.push_str(&id.span.start.to_string());
    out.push(NAME_MARK);
}

/// `CallPrinter::Find(node, true)`: print the node, or the intermediate value
/// marker when the node prints nothing.
fn find(expr: &Expression<'_>, out: &mut Out) -> Option<()> {
    let start = out.len();
    visit(expr, out)?;
    if out.len() == start {
        out.push_str(INTERMEDIATE);
    }
    Some(())
}

fn visit(expr: &Expression<'_>, out: &mut Out) -> Option<()> {
    match expr {
        Expression::Identifier(id) => name(id, out),
        Expression::ThisExpression(_) => out.push_str("this"),
        Expression::NullLiteral(_) => out.push_str("null"),
        Expression::BooleanLiteral(lit) => out.push_str(if lit.value { "true" } else { "false" }),
        Expression::NumericLiteral(lit) => out.push_str(&js_number(lit.value)),
        Expression::StringLiteral(lit) => {
            quoted(lit.value.as_str()?, out)?;
        }
        Expression::RegExpLiteral(lit) => {
            out.push('/');
            out.push_str(lit.regex.pattern.text.as_str());
            out.push('/');
            let flags = lit.regex.flags.to_string();
            out.extend("dgilmsuvy".chars().filter(|flag| flags.contains(*flag)));
        }
        Expression::TemplateLiteral(tpl) => {
            if tpl.expressions.is_empty() {
                // V8 parses a template without substitutions as a string.
                quoted(&string_key(expr)?, out)?;
            } else {
                for sub in &tpl.expressions {
                    find(sub, out)?;
                }
            }
        }
        Expression::ParenthesizedExpression(p) => visit(&p.expression, out)?,
        Expression::StaticMemberExpression(m) => {
            find(&m.object, out)?;
            out.push_str(if m.optional { "?." } else { "." });
            out.push_str(m.property.name.as_str());
        }
        Expression::ComputedMemberExpression(m) => {
            find(&m.object, out)?;
            if let Some(key) = string_key(&m.expression) {
                out.push_str(if m.optional { "?." } else { "." });
                out.push_str(&key);
            } else {
                if m.optional {
                    out.push_str("?.");
                }
                out.push('[');
                find(&m.expression, out)?;
                out.push(']');
            }
        }
        Expression::PrivateFieldExpression(m) => {
            find(&m.object, out)?;
            if m.optional {
                out.push_str("?.");
            }
            out.push_str("[#");
            out.push_str(m.field.name.as_str());
            out.push(']');
        }
        // `super` prints nothing, so `super.m` reads `(intermediate value).m`.
        Expression::Super(_) => {}
        Expression::CallExpression(call) => {
            find(&call.callee, out)?;
            if !out.iterator {
                out.push_str("(...)");
            }
        }
        Expression::TaggedTemplateExpression(tagged) => {
            find(&tagged.tag, out)?;
            if !out.iterator {
                out.push_str("(...)");
            }
        }
        // A construct that did not throw prints its callee without printing,
        // which is the intermediate value marker.
        Expression::NewExpression(_)
        | Expression::ChainExpression(_)
        | Expression::AwaitExpression(_)
        | Expression::YieldExpression(_) => out.push_str(INTERMEDIATE),
        Expression::ConditionalExpression(_) => {
            for _ in 0..3 {
                out.push_str(INTERMEDIATE);
            }
        }
        Expression::FunctionExpression(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::ClassExpression(_)
        | Expression::BigIntLiteral(_) => {}
        Expression::SequenceExpression(seq) => {
            out.push('(');
            for (i, e) in seq.expressions.iter().enumerate() {
                if i > 0 {
                    out.push_str(" , ");
                }
                find(e, out)?;
            }
            out.push(')');
        }
        Expression::BinaryExpression(b) => {
            if let Some(literal) = fold(expr) {
                return literal.print(out);
            }
            let (negate, op) = match b.operator {
                BinaryOperator::Inequality => (true, "=="),
                BinaryOperator::StrictInequality => (true, "==="),
                other => (false, other.as_str()),
            };
            if negate {
                out.push_str("(!");
            }
            out.push('(');
            if is_compare(b.operator) {
                find(&b.left, out)?;
            } else {
                nary_left(&b.left, b.operator.as_str(), out)?;
            }
            out.push(' ');
            out.push_str(op);
            out.push(' ');
            find(&b.right, out)?;
            out.push(')');
            if negate {
                out.push(')');
            }
        }
        Expression::LogicalExpression(l) => {
            let op = l.operator.as_str();
            out.push('(');
            logical_left(&l.left, op, out)?;
            out.push(' ');
            out.push_str(op);
            out.push(' ');
            find(&l.right, out)?;
            out.push(')');
        }
        Expression::UnaryExpression(u) => {
            if let Some(literal) = fold(expr) {
                return literal.print(out);
            }
            unary(u.operator, &u.argument, out)?;
        }
        Expression::UpdateExpression(u) => {
            out.push('(');
            if u.prefix {
                out.push_str(u.operator.as_str());
            }
            simple_target(&u.argument, out)?;
            if !u.prefix {
                out.push_str(u.operator.as_str());
            }
            out.push(')');
        }
        // V8 prints only the target of an assignment.
        Expression::AssignmentExpression(a) => {
            if matches!(
                a.operator,
                AssignmentOperator::LogicalAnd
                    | AssignmentOperator::LogicalOr
                    | AssignmentOperator::LogicalNullish
            ) {
                return None;
            }
            match &a.left {
                AssignmentTarget::AssignmentTargetIdentifier(id) => name(id, out),
                target => member(target.as_member_expression()?, out)?,
            }
        }
        Expression::ArrayExpression(arr) => {
            out.push('[');
            for (i, element) in arr.elements.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match element {
                    ArrayExpressionElement::Elision(_) => out.push_str(INTERMEDIATE),
                    ArrayExpressionElement::SpreadElement(spread) => {
                        out.push_str("(...");
                        find(&spread.argument, out)?;
                        out.push(')');
                    }
                    other => find(other.as_expression()?, out)?,
                }
            }
            out.push(']');
        }
        Expression::ObjectExpression(obj) => {
            out.push('{');
            for property in &obj.properties {
                match property {
                    ObjectPropertyKind::ObjectProperty(_)
                    | ObjectPropertyKind::SpreadProperty(_) => out.push_str(INTERMEDIATE),
                }
            }
            out.push('}');
        }
        _ => return None,
    }
    Some(())
}

fn unary(op: UnaryOperator, argument: &Expression<'_>, out: &mut Out) -> Option<()> {
    out.push('(');
    out.push_str(op.as_str());
    if matches!(
        op,
        UnaryOperator::Delete | UnaryOperator::Typeof | UnaryOperator::Void
    ) {
        out.push(' ');
    }
    find(argument, out)?;
    out.push(')');
    Some(())
}

fn unparen<'a, 'b>(mut expr: &'a Expression<'b>) -> &'a Expression<'b> {
    while let Expression::ParenthesizedExpression(p) = expr {
        expr = &p.expression;
    }
    expr
}

/// The left operand of a binary operator. V8 collects a left-nested run of one
/// operator, parenthesized or not, into a single n-ary node, printed without
/// inner parentheses.
fn nary_left(left: &Expression<'_>, op: &str, out: &mut Out) -> Option<()> {
    match unparen(left) {
        Expression::BinaryExpression(b) if b.operator.as_str() == op && !is_compare(b.operator) => {
            if let Some(literal) = fold(left) {
                return literal.print(out);
            }
            nary_left(&b.left, op, out)?;
            out.push(' ');
            out.push_str(op);
            out.push(' ');
            find(&b.right, out)
        }
        other => find(other, out),
    }
}

/// Whether V8 parses `b` as an n-ary node: a left-nested run of one
/// non-comparison operator whose left operand does not fold.
pub(super) fn is_nary(b: &BinaryExpression<'_>) -> bool {
    !is_compare(b.operator)
        && matches!(unparen(&b.left), Expression::BinaryExpression(l) if l.operator == b.operator)
        && fold(&b.left).is_none()
}

fn logical_left(left: &Expression<'_>, op: &str, out: &mut Out) -> Option<()> {
    match left {
        Expression::LogicalExpression(l) if l.operator.as_str() == op => {
            logical_left(&l.left, op, out)?;
            out.push(' ');
            out.push_str(op);
            out.push(' ');
            find(&l.right, out)
        }
        other => find(other, out),
    }
}

fn is_compare(op: BinaryOperator) -> bool {
    matches!(
        op,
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
    )
}

/// A literal as V8's parser leaves it once it has folded the operators on it.
pub(super) enum Literal {
    Number(f64),
    /// A string, and whether it is a folded concatenation. V8 keeps one as a
    /// cons string, which it does not fold again as a right operand.
    String(String, bool),
    Boolean(bool),
    Null,
    /// A bigint, by whether it is nonzero. The printer prints nothing for it.
    BigInt(bool),
}

impl Literal {
    fn truthy(&self) -> bool {
        match self {
            Literal::Number(v) => *v != 0.0 && !v.is_nan(),
            Literal::String(s, _) => !s.is_empty(),
            Literal::Boolean(b) | Literal::BigInt(b) => *b,
            Literal::Null => false,
        }
    }

    fn print(&self, out: &mut Out) -> Option<()> {
        match self {
            Literal::Number(v) => out.push_str(&js_number(*v)),
            Literal::String(s, _) => quoted(s, out)?,
            Literal::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
            Literal::Null => out.push_str("null"),
            Literal::BigInt(_) => {}
        }
        Some(())
    }
}

/// The literal V8's parser makes of `expr`, or `None` when it is not one. The
/// parser folds `+ - * / % **`, the bitwise and the shift operators on two
/// numbers, `+` on two strings, `-`, `+` and `~` on a number, and `!` on any
/// literal (`ShortcutLiteralBinaryExpression` and `BuildUnaryExpression` in
/// V8's parser). Parentheses make no node of their own.
pub(super) fn fold(expr: &Expression<'_>) -> Option<Literal> {
    Some(match expr {
        Expression::ParenthesizedExpression(p) => return fold(&p.expression),
        Expression::NumericLiteral(lit) => Literal::Number(lit.value),
        Expression::StringLiteral(lit) => Literal::String(lit.value.as_str()?.to_string(), false),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
            Literal::String(string_key(expr)?, false)
        }
        Expression::BooleanLiteral(lit) => Literal::Boolean(lit.value),
        Expression::NullLiteral(_) => Literal::Null,
        Expression::BigIntLiteral(lit) => Literal::BigInt(lit.value.as_str() != "0"),
        Expression::UnaryExpression(u) => match (u.operator, fold(&u.argument)?) {
            (UnaryOperator::LogicalNot, operand) => Literal::Boolean(!operand.truthy()),
            (UnaryOperator::UnaryNegation, Literal::Number(v)) => Literal::Number(-v),
            (UnaryOperator::UnaryPlus, Literal::Number(v)) => Literal::Number(v),
            (UnaryOperator::BitwiseNot, Literal::Number(v)) => {
                Literal::Number(f64::from(!to_int32(v)))
            }
            _ => return None,
        },
        Expression::BinaryExpression(b) => match (fold(&b.left)?, fold(&b.right)?) {
            (Literal::Number(x), Literal::Number(y)) => {
                Literal::Number(arithmetic(b.operator, x, y)?)
            }
            (Literal::String(x, _), Literal::String(y, false))
                if b.operator == BinaryOperator::Addition =>
            {
                Literal::String(x + &y, true)
            }
            _ => return None,
        },
        _ => return None,
    })
}

/// `x op y` on two numbers, for the operators V8 folds.
fn arithmetic(op: BinaryOperator, x: f64, y: f64) -> Option<f64> {
    let shift = to_int32(y) as u32 & 0x1f;
    Some(match op {
        BinaryOperator::Addition => x + y,
        BinaryOperator::Subtraction => x - y,
        BinaryOperator::Multiplication => x * y,
        BinaryOperator::Division => x / y,
        // Rust's `%` on floats keeps the sign of the dividend, as JS does.
        BinaryOperator::Remainder => x % y,
        BinaryOperator::Exponential => power(x, y),
        BinaryOperator::BitwiseOR => f64::from(to_int32(x) | to_int32(y)),
        BinaryOperator::BitwiseAnd => f64::from(to_int32(x) & to_int32(y)),
        BinaryOperator::BitwiseXOR => f64::from(to_int32(x) ^ to_int32(y)),
        BinaryOperator::ShiftLeft => f64::from(to_int32(x).wrapping_shl(shift)),
        BinaryOperator::ShiftRight => f64::from(to_int32(x) >> shift),
        BinaryOperator::ShiftRightZeroFill => f64::from(to_int32(x) as u32 >> shift),
        _ => return None,
    })
}

/// `Number::exponentiate`: a NaN exponent, and a base of 1 or -1 with an
/// infinite exponent, give NaN where `powf` gives 1.
fn power(x: f64, y: f64) -> f64 {
    if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        f64::NAN
    } else {
        x.powf(y)
    }
}

/// `ToInt32`: the number truncated and wrapped modulo 2^32.
fn to_int32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
}

/// A string as the printer quotes it, or `None` when it holds a name mark.
fn quoted(value: &str, out: &mut Out) -> Option<()> {
    if value.contains(NAME_MARK) || value.contains(OFFSET_MARK) {
        return None;
    }
    out.push('"');
    out.push_str(value);
    out.push('"');
    Some(())
}

/// A computed key V8 prints as `.key`: a string literal, or a template literal
/// without substitutions. A folded concatenation is not one.
fn string_key(key: &Expression<'_>) -> Option<String> {
    match key {
        Expression::ParenthesizedExpression(p) => string_key(&p.expression),
        Expression::StringLiteral(lit) => lit.value.as_str().map(str::to_string),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
            t.quasis.first()?.value.cooked?.as_str().map(str::to_string)
        }
        _ => None,
    }
}

fn member(m: &MemberExpression<'_>, out: &mut Out) -> Option<()> {
    match m {
        MemberExpression::StaticMemberExpression(s) => {
            find(&s.object, out)?;
            out.push('.');
            out.push_str(s.property.name.as_str());
        }
        MemberExpression::ComputedMemberExpression(c) => {
            find(&c.object, out)?;
            if let Some(key) = string_key(&c.expression) {
                out.push('.');
                out.push_str(&key);
            } else {
                out.push('[');
                find(&c.expression, out)?;
                out.push(']');
            }
        }
        MemberExpression::PrivateFieldExpression(p) => {
            find(&p.object, out)?;
            out.push_str("[#");
            out.push_str(p.field.name.as_str());
            out.push(']');
        }
    }
    Some(())
}

fn simple_target(target: &SimpleAssignmentTarget<'_>, out: &mut Out) -> Option<()> {
    match target {
        SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
            name(id, out);
            Some(())
        }
        other => member(other.as_member_expression()?, out),
    }
}

/// `Number.prototype.toString()` for a finite number: plain decimal digits
/// from 1e-6 up to 1e21, exponent form outside that range.
pub(super) fn js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "NaN"
        } else if value > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        // Rust prints the shortest round-trip digits, as JS does.
        return format!("{value}");
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::{js_number, power, to_int32};

    #[test]
    fn folds_follow_javascript_number_rules() {
        assert_eq!(to_int32(4_294_967_296.0), 0);
        assert_eq!(to_int32(2_147_483_648.0), -2_147_483_648);
        assert_eq!(to_int32(-1.5), -1);
        assert_eq!(to_int32(f64::NAN), 0);
        assert!(power(1.0, f64::INFINITY).is_nan());
        assert!(power(f64::NAN, f64::NAN).is_nan());
        assert_eq!(power(f64::NAN, 0.0), 1.0);
        assert_eq!(power(2.0, 10.0), 1024.0);
    }

    #[test]
    fn numbers_print_as_javascript_does() {
        assert_eq!(js_number(0.0), "0");
        assert_eq!(js_number(-0.0), "0");
        assert_eq!(js_number(16.0), "16");
        assert_eq!(js_number(1.5), "1.5");
        assert_eq!(js_number(0.1), "0.1");
        assert_eq!(js_number(-1.0), "-1");
        assert_eq!(js_number(1e21), "1e+21");
        assert_eq!(js_number(1e-7), "1e-7");
        assert_eq!(
            js_number(123456789012345678901234567890.0),
            "1.2345678901234568e+29"
        );
        assert_eq!(js_number(1e20), "100000000000000000000");
    }
}
