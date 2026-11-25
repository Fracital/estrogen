//! Opcode names and arities.
//!
//! The names and their order match abulxt's shield `opcodes.ts` exactly (the
//! insertion order of its `ARITY` object). The order is load-bearing:
//! [`super::layout::build_layout`] assigns each name a byte by shuffling a slot
//! pool in this order, so a different order would produce a different layout
//! than the shield runtime expects. The arities match the runtime's dispatch
//! (`arity` operands follow each opcode byte in the flat code array).
//!
//! estrogen's compiler emits a subset of these. The full list is kept so the
//! per-build layout is a bijection over the same name set the shield uses, which
//! keeps the on-disk program shape one contract with the runtime.

/// Every opcode name, in the shield's `ARITY` insertion order.
pub const OP_NAMES: &[&str] = &[
    "HALT",
    "NOP",
    "POP",
    "DUP",
    "DUP2",
    "SWAP",
    "ROTL3",
    "PUSH_CONST",
    "PUSH_UNDEF",
    "PUSH_NULL",
    "PUSH_TRUE",
    "PUSH_FALSE",
    "PUSH_THIS",
    "LOAD_VAR",
    "STORE_VAR",
    "INIT_VAR",
    "DECLARE_VAR",
    "DECLARE_LET",
    "DECLARE_CONST",
    "DEF_FUNC",
    "TYPEOF_VAR",
    "LOAD_ARG",
    "LOAD_ARGS_FROM",
    "LOAD_SLOT",
    "STORE_SLOT",
    "INIT_SLOT",
    "TYPEOF_SLOT",
    "DECLARE_SLOT",
    "DEF_FUNC_SLOT",
    "LOAD_GLOBAL",
    "STORE_GLOBAL",
    "TYPEOF_GLOBAL",
    "IMPORT_SLOT",
    "BIND_PARAM",
    "LOAD_SLOT_PROP",
    "LOAD_GLOBAL_PROP",
    "LOAD_SLOT_DUP_PROP",
    "LOAD_GLOBAL_DUP_PROP",
    "OBJ_SET_CONST",
    "DECLARE_SLOTS",
    "ENTER_SCOPE",
    "EXIT_SCOPE",
    "ADD",
    "SUB",
    "MUL",
    "DIV",
    "MOD",
    "EXP",
    "EQ",
    "NEQ",
    "SEQ",
    "SNEQ",
    "LT",
    "LTE",
    "GT",
    "GTE",
    "BAND",
    "BOR",
    "BXOR",
    "SHL",
    "SHR",
    "USHR",
    "NOT",
    "NEG",
    "POS",
    "BNOT",
    "TYPEOF",
    "INSTANCEOF",
    "IN",
    "GET_PROP",
    "GET_PROP_DYN",
    "SET_PROP",
    "SET_PROP_DYN",
    "DELETE_PROP",
    "DELETE_PROP_DYN",
    "JMP",
    "JMP_IF_FALSE",
    "JMP_IF_TRUE",
    "JMP_IF_FALSY_KEEP",
    "JMP_IF_TRUTHY_KEEP",
    "JMP_IF_NOT_NULLISH_KEEP",
    "OPT_SHORT",
    "OPT_SHORT_CALL",
    "CALL",
    "CALL_METHOD",
    "NEW",
    "CALL_APPLY",
    "CALL_METHOD_APPLY",
    "NEW_APPLY",
    "MAKE_FUNC",
    "RETURN",
    "RETURN_UNDEF",
    "ARR_EMPTY",
    "ARR_APPEND",
    "ARR_SPREAD",
    "OBJ_EMPTY",
    "OBJ_SET",
    "OBJ_SET_DYN",
    "OBJ_SPREAD",
    "OBJ_DEFINE_GETTER",
    "OBJ_DEFINE_SETTER",
    "OBJ_REST",
    "OBJ_REST_DYN",
    "GET_ITERATOR",
    "FOR_ITER",
    "ITER_NEXT_PUSH",
    "ITER_REST_PUSH",
    "FOR_IN_KEYS",
    "THROW",
    "RETHROW",
    "PUSH_HANDLER",
    "PUSH_FINALLY",
    "POP_HANDLER",
    "PUSH_COMPLETION_NORMAL",
    "END_FINALLY",
    "ABRUPT_JUMP",
    "AWAIT",
    "BUILD_CLASS",
    "LOAD_NEW_TARGET",
    "SUPER_GET",
    "SUPER_GET_DYN",
    "SUPER_SET",
    "SUPER_SET_DYN",
    "SUPER_CALL",
    "SUPER_CALL_APPLY",
    "GET_PRIVATE",
    "SET_PRIVATE",
    "HAS_PRIVATE",
    "INIT_PRIVATE",
    "MODULE_INIT",
    "IMPORT_BINDING",
    "EXPORT_BINDING",
    "DYNAMIC_IMPORT",
    "IMPORT_META",
    "AWAIT_TOP",
    "SET_COMPLETION",
    "LOAD_ARGUMENTS",
    "YIELD",
    "YIELD_STAR",
    "OBJ_DEFINE_GETTER_DYN",
    "OBJ_DEFINE_SETTER_DYN",
    "BUILD_CLASS_DYN",
    "PUSH_ITERATOR",
    "GET_ASYNC_ITERATOR",
    "DEBUGGER",
    // Estrogen extension: normalize a computed object key and give a newly
    // created method/accessor/anonymous function its inferred JS name.
    "SET_FUNCTION_NAME",
    // Estrogen extension: convert the computed key on top of the stack to a
    // property key at once, so its `toString` runs before the value evaluates.
    "TO_PROPERTY_KEY",
    // Estrogen extension: a strict-mode write to a free name in a classic
    // script. It throws for an unresolvable name instead of creating a global.
    "STORE_GLOBAL_STRICT",
    // Estrogen extension: check the `this` binding and push the method's home
    // object, whose prototype is the base of a `super.x = v` write.
    "SUPER_BASE",
    // Estrogen extension: build an object literal whose keys are all static
    // from the values on the stack, in one step. The operand is the constant
    // index of its key list.
    "OBJ_LITERAL",
    // Estrogen extension: throw V8's object pattern TypeError when the value
    // on top of the stack is null or undefined, before any key evaluates. The
    // operand is a message constant index times 4 plus its form.
    "REQUIRE_OBJECT",
    // Estrogen extension: make an object literal method, getter or setter
    // whose home object, the base of its `super`, is the literal under
    // construction on the stack. The operand is the function index times 2
    // plus 1 when a computed key sits above the literal.
    "MAKE_METHOD",
    // Estrogen extension: the sloppy-mode form of SUPER_SET_DYN, where a
    // failed `super[k] = v` write is silent instead of a TypeError.
    "SUPER_SET_DYN_SLOPPY",
    // Estrogen extension: replace the value on top of the stack with its
    // ToNumeric, a Number or a BigInt, as the old value of `x++` is.
    "TO_NUMERIC",
    // Estrogen extension: add one to, or subtract one from, the numeric on top
    // of the stack, in its own type, so a BigInt stays a BigInt.
    "INC",
    "DEC",
    // Estrogen extension: AddDisposableResource. The stack holds a scope's
    // resource list and the declared value; the value stays. The operand is 0
    // for `using` and 1 for `await using`.
    "USING_ADD",
    // Estrogen extension: DisposeResources over the resource list on top of the
    // stack, inside a finally block. It pushes true when it needs an await and
    // false when it is done. The operand is 1 when the value under the list is
    // an awaited disposal's rejection.
    "DISPOSE",
    // Estrogen extension: store a classic script's top-level function, popped
    // from the stack, into its global. The operand is the name's constant
    // index; the wrapper's accessors do the write.
    "DEFINE_GLOBAL_FUNC",
    // Estrogen extension: an array pattern elision, which steps the iterator
    // on top of the stack without reading the result's value.
    "ITER_SKIP",
    // Estrogen extension: the end of an array pattern. It pops the pattern's
    // iterator handler and record, and closes an iterator not yet done.
    "ITER_CLOSE",
    // Estrogen extension: `delete super.x`, which throws a ReferenceError.
    "DELETE_SUPER",
    // Estrogen extension: find the target of a constructor's own
    // `super(...)` with a final spread before the spread runs. The operand is
    // the jump target past the call, taken when no spread is needed.
    "SUPER_FIND",
    // Estrogen extension: a sloppy function's mapped arguments object. The
    // operand is the first parameter's slot times 256 plus the parameter
    // count.
    "MAP_ARGUMENTS",
    // Estrogen extension: read and write of a module's free name. The operand
    // is the name's constant index. Each looks the name up on the global
    // object, and where that misses, resolves it through the global
    // environment, which holds a classic script's `let`, `const` and `class`.
    "LOAD_MODULE_GLOBAL",
    "STORE_MODULE_GLOBAL",
];

/// How many operand numbers follow this opcode's byte in the flat code array.
/// Every opcode is either nullary or takes one operand. Unknown names are a
/// compiler bug, so this panics rather than guessing.
pub fn arity(name: &str) -> usize {
    match name {
        // one operand: a const index, a packed slot address, a jump target, or
        // an argument count.
        "PUSH_CONST"
        | "LOAD_VAR"
        | "STORE_VAR"
        | "INIT_VAR"
        | "DECLARE_VAR"
        | "DECLARE_LET"
        | "DECLARE_CONST"
        | "DEF_FUNC"
        | "TYPEOF_VAR"
        | "LOAD_ARG"
        | "LOAD_ARGS_FROM"
        | "LOAD_SLOT"
        | "STORE_SLOT"
        | "INIT_SLOT"
        | "TYPEOF_SLOT"
        | "DECLARE_SLOT"
        | "DEF_FUNC_SLOT"
        | "LOAD_GLOBAL"
        | "STORE_GLOBAL"
        | "TYPEOF_GLOBAL"
        | "IMPORT_SLOT"
        | "BIND_PARAM"
        | "LOAD_SLOT_PROP"
        | "LOAD_GLOBAL_PROP"
        | "LOAD_SLOT_DUP_PROP"
        | "LOAD_GLOBAL_DUP_PROP"
        | "OBJ_SET_CONST"
        | "DECLARE_SLOTS"
        | "GET_PROP"
        | "SET_PROP"
        | "DELETE_PROP"
        | "JMP"
        | "JMP_IF_FALSE"
        | "JMP_IF_TRUE"
        | "JMP_IF_FALSY_KEEP"
        | "JMP_IF_TRUTHY_KEEP"
        | "JMP_IF_NOT_NULLISH_KEEP"
        | "OPT_SHORT"
        | "OPT_SHORT_CALL"
        | "CALL"
        | "CALL_METHOD"
        | "NEW"
        | "MAKE_FUNC"
        | "OBJ_SET"
        // Constant index of the literal's key list.
        | "OBJ_LITERAL"
        // Message constant index times 4 plus the message form.
        | "REQUIRE_OBJECT"
        | "OBJ_DEFINE_GETTER"
        | "OBJ_DEFINE_SETTER"
        | "OBJ_REST"
        | "FOR_ITER"
        | "PUSH_HANDLER"
        | "PUSH_FINALLY"
        | "END_FINALLY"
        | "ABRUPT_JUMP"
        | "BUILD_CLASS"
        | "BUILD_CLASS_DYN"
        | "SUPER_GET"
        | "SUPER_SET"
        | "SUPER_CALL"
        | "GET_PRIVATE"
        | "SET_PRIVATE"
        | "HAS_PRIVATE"
        | "INIT_PRIVATE"
        | "MODULE_INIT"
        | "IMPORT_BINDING"
        | "EXPORT_BINDING"
        | "SET_FUNCTION_NAME"
        | "STORE_GLOBAL_STRICT"
        // Function index times 2 plus the home object's depth flag.
        | "MAKE_METHOD"
        // 0 for `using`, 1 for `await using`.
        | "USING_ADD"
        // 1 when an awaited disposal rejected.
        | "DISPOSE"
        // The name's constant index.
        | "DEFINE_GLOBAL_FUNC"
        // The jump target past the super call.
        | "SUPER_FIND"
        // The first parameter's slot times 256 plus the parameter count.
        | "MAP_ARGUMENTS"
        // The name's constant index.
        | "LOAD_MODULE_GLOBAL"
        | "STORE_MODULE_GLOBAL" => 1,
        // nullary.
        "HALT"
        | "NOP"
        | "POP"
        | "DUP"
        | "DUP2"
        | "SWAP"
        | "ROTL3"
        | "PUSH_UNDEF"
        | "PUSH_NULL"
        | "PUSH_TRUE"
        | "PUSH_FALSE"
        | "PUSH_THIS"
        | "ENTER_SCOPE"
        | "EXIT_SCOPE"
        | "ADD"
        | "SUB"
        | "MUL"
        | "DIV"
        | "MOD"
        | "EXP"
        | "EQ"
        | "NEQ"
        | "SEQ"
        | "SNEQ"
        | "LT"
        | "LTE"
        | "GT"
        | "GTE"
        | "BAND"
        | "BOR"
        | "BXOR"
        | "SHL"
        | "SHR"
        | "USHR"
        | "NOT"
        | "NEG"
        | "POS"
        | "BNOT"
        | "TYPEOF"
        | "INSTANCEOF"
        | "IN"
        | "GET_PROP_DYN"
        | "SET_PROP_DYN"
        | "DELETE_PROP_DYN"
        | "CALL_APPLY"
        | "CALL_METHOD_APPLY"
        | "NEW_APPLY"
        | "RETURN"
        | "RETURN_UNDEF"
        | "ARR_EMPTY"
        | "ARR_APPEND"
        | "ARR_SPREAD"
        | "OBJ_EMPTY"
        | "OBJ_SET_DYN"
        | "OBJ_SPREAD"
        | "OBJ_REST_DYN"
        | "GET_ITERATOR"
        | "ITER_NEXT_PUSH"
        | "ITER_REST_PUSH"
        | "FOR_IN_KEYS"
        | "THROW"
        | "RETHROW"
        | "POP_HANDLER"
        | "PUSH_COMPLETION_NORMAL"
        | "AWAIT"
        | "LOAD_NEW_TARGET"
        | "SUPER_GET_DYN"
        | "SUPER_SET_DYN"
        | "SUPER_CALL_APPLY"
        | "DYNAMIC_IMPORT"
        | "IMPORT_META"
        | "AWAIT_TOP"
        | "SET_COMPLETION"
        | "LOAD_ARGUMENTS"
        | "YIELD"
        | "YIELD_STAR"
        | "OBJ_DEFINE_GETTER_DYN"
        | "OBJ_DEFINE_SETTER_DYN"
        // Pops the iterator wrapper into a new iterator handler; no operand.
        | "PUSH_ITERATOR"
        // Replaces the top object with its async iterator; no operand.
        | "GET_ASYNC_ITERATOR"
        | "DEBUGGER"
        // Replaces the top value with its property key; no operand.
        | "TO_PROPERTY_KEY"
        // Pushes the home object prototype for a super write; no operand.
        | "SUPER_BASE"
        // Pops home, key and value for a sloppy super write; no operand.
        | "SUPER_SET_DYN_SLOPPY"
        | "TO_NUMERIC"
        | "INC"
        | "DEC"
        // Step or close the iterator record on top of the stack; no operand.
        | "ITER_SKIP"
        | "ITER_CLOSE"
        // Throws; no operand.
        | "DELETE_SUPER" => 0,
        other => panic!("estrogen vm: unknown opcode {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_names_fit_the_table_and_are_unique() {
        assert!(
            OP_NAMES.len() <= 256,
            "too many opcodes for a 256-slot table"
        );
        let mut seen = std::collections::HashSet::new();
        for name in OP_NAMES {
            assert!(seen.insert(*name), "duplicate opcode name {name}");
            // every name has a defined arity.
            let _ = arity(name);
        }
    }
}
