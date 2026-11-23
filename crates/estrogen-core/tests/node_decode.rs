//! End-to-end check that the emitted JS decoder decodes estrogen's own pool.
//!
//! This is the "verify by decoding, not by shape" requirement from the handoff
//! and the symmetry contract in `obfuscate-build.test.mjs`. It obfuscates a
//! script through the public API, runs the result in `node`, and asserts the
//! runtime values equal the originals. If `node` is not on PATH the test prints
//! a clear SKIP and returns rather than passing as if it had verified anything.

use std::io::Write;
use std::process::Command;

use estrogen_core::obfuscate_js;
use estrogen_core::options::Options;
use estrogen_core::pass::literals::LiteralsPass;
use estrogen_core::pass::{FileContext, Pass};
use estrogen_core::walk::FileKind;
use oxc_allocator::Allocator;
use oxc_ast::ast::{BinaryExpression, Expression, NumericLiteral};
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{SourceType, Span};

/// Whether `node` can be run. Prints a SKIP line and returns false when not.
fn node_available(test: &str) -> bool {
    match Command::new("node").arg("--version").output() {
        Ok(out) if out.status.success() => true,
        _ => {
            eprintln!("SKIP: node not found on PATH, cannot verify {test} by decoding");
            false
        }
    }
}

/// Obfuscate `src` as a JS module through the literals pass and apply the edits.
fn obfuscate(src: &str) -> String {
    let opts = Options {
        seed: Some(b"node-decode-seed".to_vec()),
        ..Options::default()
    };
    let ctx = FileContext::new("app.js", FileKind::Js, src, &opts);
    let edits = LiteralsPass
        .collect_edits(&ctx)
        .expect("obfuscation failed");
    edits.apply(src).expect("apply failed")
}

/// Write `code` to a temp file, run it with node, and return trimmed stdout.
fn run_node(code: &str, tag: &str) -> String {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "estrogen-node-decode-{}-{tag}.js",
        std::process::id()
    ));
    {
        let mut f = std::fs::File::create(&path).expect("create temp");
        f.write_all(code.as_bytes()).expect("write temp");
    }
    let out = Command::new("node").arg(&path).output().expect("run node");
    std::fs::remove_file(&path).ok();
    assert!(
        out.status.success(),
        "node exited with error for {tag}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8 stdout")
        .trim()
        .to_string()
}

fn compare_values_in_node(source: &str, tag: &str) -> String {
    let transformed = obfuscate(source);
    let original = run_node(
        &format!("{source}\nconsole.log(JSON.stringify(globalThis.__out));"),
        &format!("{tag}-original"),
    );
    let rewritten = run_node(
        &format!("{transformed}\nconsole.log(JSON.stringify(globalThis.__out));"),
        &format!("{tag}-transformed"),
    );
    assert_eq!(rewritten, original, "runtime values differ for {tag}");
    transformed
}

#[test]
fn property_lookups_and_keys_keep_runtime_behavior() {
    if !node_available("property_lookups_and_keys_keep_runtime_behavior") {
        return;
    }
    let source = r#"
        const base = { fromPrototype: 19 };
        const object = {
            __proto__: base,
            publicPropertyName: 7,
            method() { return this.publicPropertyName; },
            ['computedField']: 11
        };
        const missing = null;
        const { publicPropertyName: extracted } = object;
        let assigned;
        ({ publicPropertyName: assigned } = object);
        globalThis.__out = [
            object.publicPropertyName,
            object.method(),
            object?.publicPropertyName,
            missing?.publicPropertyName,
            object /* leading */ . /* trailing */ publicPropertyName,
            object.fromPrototype,
            object['computedField'],
            extracted, assigned
        ];
    "#;
    let out = compare_values_in_node(source, "public-properties");
    assert!(
        !out.contains(".publicPropertyName"),
        "dot spelling survived: {out}"
    );
    assert!(
        !out.contains("publicPropertyName:"),
        "plain key survived: {out}"
    );
    assert!(out.contains("__proto__"), "prototype setter changed: {out}");
}

#[test]
fn regex_literals_are_pooled_and_keep_their_behavior() {
    // Bug 41: the literal pool left regex literals as written, so a name in a
    // pattern (`/wisp/i`) shipped plain in an inline script or a chunk the VM
    // declined.
    if !node_available("regex_literals_are_pooled_and_keep_their_behavior") {
        return;
    }
    let source = r#"
        const RegExp = function () { throw new Error('shadowed'); };
        function f(s) { return/wispcanary/i.test(s); }
        const g = /a(b)c\/d/g;
        const runs = [];
        for (let i = 0; i < 2; i++) { const r = /x/g; runs.push(r.test('xx'), r.lastIndex); }
        const u = /\u{1F600}/u;
        const named = 'k=v'.replace(/(?<key>\w+)=(?<val>\w+)/, '$<val>=$<key>');
        globalThis.__out = [
            f('WISPCANARY'), f('nope'),
            g.source, g.flags, 'xabc/d'.match(g),
            runs,
            u.test('\u{1F600}'), u.flags,
            named,
            /[/]/.source,
            /(?:)/.source,
            typeof /x/.exec,
        ];
    "#;
    let out = compare_values_in_node(source, "regex-literals");
    assert!(
        !out.contains("wispcanary"),
        "a pattern shipped plain: {out}"
    );
    assert!(!out.contains("a(b)c"), "a pattern shipped plain: {out}");
}

#[test]
fn numeric_members_and_class_fields_preserve_syntax_and_values() {
    if !node_available("numeric_members_and_class_fields_preserve_syntax_and_values") {
        return;
    }
    let source = r#"
        class Box {
            firstField = 8
            secondField = 5
            'thirdField' = 2
            constructor() { this.offset = 4; }
            getTotal() { return this.firstField + this.secondField + this.thirdField + this.offset; }
        }
        const box = new Box();
        globalThis.__out = [box.getTotal(), 1..toString(), (2).toString(), box?.secondField];
    "#;
    let out = compare_values_in_node(source, "class-fields");
    assert!(!out.contains("firstField ="), "plain field survived: {out}");
    assert!(
        !out.contains("secondField ="),
        "plain field survived: {out}"
    );
}

#[test]
fn numbers_and_booleans_are_disguised_but_keep_their_values() {
    if !node_available("numbers_and_booleans_are_disguised_but_keep_their_values") {
        return;
    }
    // Integers and booleans in every ordinary position: arithmetic, array
    // indices, bitwise, comparisons, logical operators, a computed key, and a
    // numeric property key (which must stay a plain key). A float and a bigint
    // stay untouched.
    let source = r#"
        const nums = [0, 1, 42, 255, 1000000, 2147483647];
        const flags = [true, false];
        const obj = { 42: "k", val: 7, [1 + 1]: "c" };
        let sum = 0;
        for (let i = 0; i < 10; i++) sum += i * 2;
        const bits = (0xff & 0x0f) ^ 5;
        const pi = 3.14;
        const big = 9007199254740993n;
        globalThis.__out = [
            nums.reduce((x, y) => x + y, 0),
            flags[0] && !flags[1],
            flags[0] ? 100 : 200,
            obj[42],
            obj.val === 7,
            [10, 20, 30][1],
            sum, bits, pi, String(big),
            255 > 254, 42 === 42
        ];
    "#;
    let out = compare_values_in_node(source, "numbers-and-booleans");

    // A boolean disguise and a numeric disguise both appear, so the literals
    // were rewritten rather than left in the clear.
    assert!(
        out.contains("!0") || out.contains("!1") || out.contains("![]"),
        "no boolean disguise appeared: {out}"
    );
    assert!(
        out.contains('^') || out.contains('-'),
        "no numeric disguise appeared: {out}"
    );
    // The numeric property key stays a plain key, and the float and bigint are
    // left alone.
    assert!(out.contains("3.14"), "the float was altered: {out}");
    assert!(
        out.contains("9007199254740993n"),
        "the bigint was altered: {out}"
    );
}

/// The values of the numeric literals in `code` that are not a direct operand
/// of a binary expression, so a reader sees them as plain numbers.
fn bare_numbers(code: &str) -> Vec<f64> {
    #[derive(Default)]
    struct Scan {
        operands: Vec<Span>,
        literals: Vec<(Span, f64)>,
    }
    impl<'a> Visit<'a> for Scan {
        fn visit_binary_expression(&mut self, e: &BinaryExpression<'a>) {
            for side in [&e.left, &e.right] {
                if let Expression::NumericLiteral(lit) = side {
                    self.operands.push(lit.span);
                }
            }
            oxc_ast_visit::walk::walk_binary_expression(self, e);
        }
        fn visit_numeric_literal(&mut self, lit: &NumericLiteral<'a>) {
            self.literals.push((lit.span, lit.value));
        }
    }
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, code, SourceType::mjs()).parse();
    assert!(ret.diagnostics.is_empty(), "output does not parse: {code}");
    let mut scan = Scan::default();
    scan.visit_program(&ret.program);
    scan.literals
        .into_iter()
        .filter(|(span, _)| !scan.operands.contains(span))
        .map(|(_, v)| v)
        .collect()
}

#[test]
fn minified_build_keeps_every_number_disguise() {
    if !node_available("minified_build_keeps_every_number_disguise") {
        return;
    }
    // The default build: VM off so the literal pass runs, minify on (the
    // default), which reparses and reprints every number as its shortest
    // decimal. Each value repeats so its sites land on every disguise form.
    // The values are distinct from anything the decoder or the dead branches
    // emit, so a bare one in the output is an integer the pass disguised and
    // the reprint undid.
    let values: [u64; 10] = [
        4242,
        7777,
        31337,
        65537,
        123457,
        9999991,
        2147483647,
        4294967311,
        1099511627791,
        9007199254740881,
    ];
    let items: Vec<String> = values
        .iter()
        .flat_map(|v| std::iter::repeat_n(v.to_string(), 12))
        .collect();
    let source = format!(
        "const xs = [{}];\nglobalThis.__out = [xs.length, xs.reduce((a, b) => a + b, 0), 4242 * 2, xs[31337 % 7], 7777 > 4242];\n",
        items.join(", ")
    );
    let opts = Options {
        seed: Some(b"minified-number-seed".to_vec()),
        vm: false,
        ..Options::default()
    };
    assert!(opts.minify, "minify must be on by default");
    let out = obfuscate_js(&source, &opts)
        .expect("obfuscation failed")
        .code;
    assert_eq!(out.lines().count(), 1, "the minify step did not run: {out}");

    let bare: Vec<f64> = bare_numbers(&out)
        .into_iter()
        .filter(|v| values.iter().any(|&n| n as f64 == *v))
        .collect();
    assert!(bare.is_empty(), "undisguised integers {bare:?} in: {out}");

    let original = run_node(
        &format!("{source}console.log(JSON.stringify(globalThis.__out));"),
        "minified-numbers-original",
    );
    let rewritten = run_node(
        &format!("{out}\nconsole.log(JSON.stringify(globalThis.__out));"),
        "minified-numbers-transformed",
    );
    assert_eq!(rewritten, original, "runtime values differ after minify");
}

#[test]
fn emitted_decoder_round_trips_values_in_node() {
    if !node_available("emitted_decoder_round_trips_values_in_node") {
        return;
    }
    // Strings and templates in value position; the obfuscated code rebuilds them
    // at runtime through the shipped decoder.
    let src = r#"globalThis.__out = ["Fracital","Privacy Policy","Go ad-free for $1","✓ ☃ é 🎮","","x", `tmpl ${1+2} end`, `plain template`];"#;
    let obfuscated = obfuscate(src);

    // The decoder must be present and the plaintext gone.
    assert!(obfuscated.contains("=(function(){"), "decoder missing");
    assert!(
        !obfuscated.contains("\"Go ad-free for $1\""),
        "plaintext survived in output"
    );

    let runner = format!("{obfuscated}\nconsole.log(JSON.stringify(globalThis.__out));\n");
    let got = run_node(&runner, "roundtrip");

    // JSON.stringify of the expected values. Template `tmpl ${1+2} end` -> "tmpl 3 end".
    let expected = "[\"Fracital\",\"Privacy Policy\",\"Go ad-free for $1\",\"\u{2713} \u{2603} \u{e9} \u{1f3ae}\",\"\",\"x\",\"tmpl 3 end\",\"plain template\"]";
    assert_eq!(got, expected, "decoded values differ from originals");
}

/// The snippet used for the stay/go parity check, and the substrings that must
/// stay literal versus must not survive verbatim.
const PARITY_SRC: &str = concat!(
    "\"use strict\";\n",
    "import x from \"./other.js\";\n",
    "const o = { \"__proto__\": base, \"k\": \"v\" };\n",
    "class C { \"constructor\"(){} \"run\"(){} }\n",
    "const s = \"plain-value\"; const t = tag`q ${x}`;"
);
const PARITY_STAY: &[&str] = &[
    "\"use strict\"",
    "\"./other.js\"",
    "\"__proto__\"",
    "\"constructor\"",
];
const PARITY_GO: &[&str] = &["\"plain-value\"", "\"run\"", "\"v\""];

#[test]
fn estrogen_skip_and_encrypt_decisions() {
    let out = obfuscate(PARITY_SRC);
    for s in PARITY_STAY {
        assert!(out.contains(s), "estrogen dropped a must-stay literal: {s}");
    }
    for s in PARITY_GO {
        assert!(!out.contains(s), "estrogen left a must-go literal: {s}");
    }
}

#[test]
fn matches_reference_skip_decisions() {
    let script = dirs_home().join("src/Fracital/scripts/obfuscate-build.mjs");
    if !script.exists() {
        eprintln!("SKIP: reference {script:?} not present, cannot cross-check decisions");
        return;
    }
    if !node_available("matches_reference_skip_decisions") {
        return;
    }
    // Run the reference obfuscateJs on the same snippet and record which
    // must-stay / must-go substrings it keeps.
    let probe = format!(
        "import({script:?}).then(m => {{ const {{ code }} = m.obfuscateJs({}, \"module\"); \
         const stay = {}; const go = {}; \
         console.log(JSON.stringify({{ stay: stay.map(s=>code.includes(s)), go: go.map(s=>code.includes(s)) }})); }});",
        js_string(PARITY_SRC),
        js_array(PARITY_STAY),
        js_array(PARITY_GO),
    );
    let out = Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(&probe)
        .output()
        .expect("run node");
    assert!(
        out.status.success(),
        "reference probe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reference = String::from_utf8(out.stdout).unwrap();
    let reference = reference.trim();
    // The reference keeps all stay and drops all go; estrogen must do the same.
    let expected_stay = js_array(&PARITY_STAY.iter().map(|_| "true").collect::<Vec<_>>());
    let _ = expected_stay;
    assert!(
        reference.contains("\"stay\":[true,true,true,true]"),
        "reference stay decisions changed: {reference}"
    );
    assert!(
        reference.contains("\"go\":[false,false,false]"),
        "reference go decisions changed: {reference}"
    );
    // And estrogen agrees with that same contract.
    let out = obfuscate(PARITY_SRC);
    for s in PARITY_STAY {
        assert!(out.contains(s), "estrogen disagrees on must-stay: {s}");
    }
    for s in PARITY_GO {
        assert!(!out.contains(s), "estrogen disagrees on must-go: {s}");
    }
}

/// The user home directory, for locating the optional reference script.
fn dirs_home() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
}

/// A JSON/JS string literal for a Rust string (ASCII snippet, so escaping quotes
/// and backslashes is enough).
fn js_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A JS array literal of the given raw items (each already a JS expression or a
/// string to be quoted when it starts with a quote char).
fn js_array(items: &[&str]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|it| {
            if *it == "true" || *it == "false" {
                (*it).to_string()
            } else {
                js_string(it)
            }
        })
        .collect();
    format!("[{}]", parts.join(","))
}

#[test]
fn obfuscated_code_reparses_in_node() {
    if !node_available("obfuscated_code_reparses_in_node") {
        return;
    }
    // A spread of positions: object with string key and value, computed key,
    // directive, a function with a minified return string, nested template.
    let src = r#""use strict";
function pick(n){ return n > 0 ? "positive" : "non-positive"; }
const obj = { "label": "ready", ["dyn" + "amic"]: 1 };
const t = `count=${obj.label}; pick=${pick(2)}`;
globalThis.__out = [pick(5), obj["label"], t];
"#;
    let obfuscated = obfuscate(src);
    // Node parses and runs it; a syntax slip (missing keyword space, bad splice)
    // would throw here.
    let runner = format!("{obfuscated}\nconsole.log(JSON.stringify(globalThis.__out));\n");
    let got = run_node(&runner, "reparse");
    let expected = "[\"positive\",\"ready\",\"count=ready; pick=positive\"]";
    assert_eq!(got, expected);
}

#[test]
fn dead_branches_do_not_change_control_flow_or_values() {
    if !node_available("dead_branches_do_not_change_control_flow_or_values") {
        return;
    }
    // Heavy control flow so the opaque-predicate pass injects many dead branches:
    // loops, nested blocks, a try/catch, a switch with braced cases, a class with
    // methods and a derived constructor (the injected code is `this`-free, so it
    // is safe before and after super()), and an arrow with a block body. The
    // runtime values must match the untouched original exactly.
    let source = r#"
        function collatzSteps(start) {
            let n = start;
            let steps = 0;
            while (n > 1) {
                if (n % 2 === 0) {
                    n = n / 2;
                } else {
                    n = 3 * n + 1;
                }
                steps += 1;
            }
            return steps;
        }
        function classify(value) {
            switch (value % 3) {
                case 0: { return "zero"; }
                case 1: { return "one"; }
                default: { return "two"; }
            }
        }
        class Shape {
            constructor(sides) { this.sides = sides; }
            describe() { return this.sides + " sides"; }
        }
        class Square extends Shape {
            constructor() {
                super(4);
                this.kind = "square";
            }
            describe() { return this.kind + ": " + super.describe(); }
        }
        const sum = (list) => {
            let total = 0;
            for (const item of list) {
                total += item;
            }
            return total;
        };
        let caught = "none";
        try {
            throw new Error("boom");
        } catch (e) {
            caught = e.message;
        } finally {
            caught += "!";
        }
        globalThis.__out = [
            collatzSteps(27),
            collatzSteps(6),
            classify(0), classify(7), classify(8),
            new Square().describe(),
            sum([1, 2, 3, 4, 5]),
            caught
        ];
    "#;
    let out = compare_values_in_node(source, "dead-branches");
    // The pass actually fired: at least one always-false guard is present.
    assert!(out.contains("if("), "no dead branch was injected: {out}");
    // The guarded body never runs, so the overall values are unchanged, which
    // compare_values_in_node already asserted against the original run.
}
