//! Native parity of the tagged-template escape forms found in Abstract v2's KaTeX build.

use estrogen_core::options::Options;
use estrogen_core::vm::try_compile_chunk_with_kind;
use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::process::Command;

fn run_node(source: &str, label: &str) -> String {
    let path =
        std::env::temp_dir().join(format!("estrogen-katex-{}-{label}.mjs", std::process::id()));
    std::fs::write(&path, source).expect("write node script");
    let output = Command::new("node").arg(&path).output().expect("run node");
    std::fs::remove_file(path).ok();
    assert!(
        output.status.success(),
        "Node {label} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8 output")
}

fn fixture() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/consumer-integration/abstract-katex-worker/site/dist-raw/assets/katex-BU0w39hb.js")
}

struct TemplateProbe<'a> {
    source: &'a str,
    parent_stack: Vec<AstKind<'a>>,
    invalid: Vec<(String, bool)>,
}

impl<'a> Visit<'a> for TemplateProbe<'a> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        if let AstKind::TemplateLiteral(tpl) = kind {
            let tagged = matches!(self.parent_stack.last(), Some(AstKind::TaggedTemplateExpression(tag)) if tag.quasi.span == tpl.span);
            for quasi in &tpl.quasis {
                if quasi.value.cooked.and_then(|c| c.as_str()).is_none() {
                    let snippet = self
                        .source
                        .get(tpl.span.start as usize..tpl.span.end as usize)
                        .unwrap_or("<invalid span>");
                    self.invalid
                        .push((snippet.chars().take(200).collect(), tagged));
                }
            }
        }
        self.parent_stack.push(kind);
    }

    fn leave_node(&mut self, _: AstKind<'a>) {
        self.parent_stack.pop();
    }
}

#[test]
fn inspect_abstract_katex_missing_cooked_value() {
    let path = fixture();
    if !path.exists() {
        eprintln!("SKIP: Abstract v2 KaTeX fixture not present");
        return;
    }
    let source = std::fs::read_to_string(path).expect("KaTeX source");
    assert_eq!(source.len(), 259_112, "source bytes changed");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &source, SourceType::mjs()).parse();
    assert!(parsed.diagnostics.is_empty(), "KaTeX must parse");
    let mut visitor = TemplateProbe {
        source: &source,
        parent_stack: Vec::new(),
        invalid: Vec::new(),
    };
    visitor.visit_program(&parsed.program);
    eprintln!("KaTeX invalid cooked templates: {:?}", visitor.invalid);
    assert_eq!(
        visitor.invalid.len(),
        2,
        "expected two KaTeX surrogate quasis"
    );
    assert!(
        visitor.invalid.iter().all(|(_, tagged)| !tagged),
        "KaTeX surrogate templates are untagged"
    );
}

#[test]
fn native_vm_template_utf16_and_tagged_semantics_match() {
    let cases = [
        // Lone surrogates are valid JavaScript string code units, including
        // inside templates. They cannot be represented by Rust UTF-8.
        r#"const a = `\ud800`, b = `x\udfffx`; globalThis.__result = [a.length, a.charCodeAt(0), b.length, b.charCodeAt(1), a === String.fromCharCode(0xd800)];"#,
        r#"const source = `\\\\[^\ud800-\udfff]`, two = `|[\ud800-\udbff][\udc00-\udfff]`; globalThis.__result = [source.length, source.charCodeAt(source.indexOf('[') + 1), two.length, two.charCodeAt(2), new RegExp(source).source];"#,
        // Invalid escape: the cooked value is undefined; the raw value keeps
        // the literal backslash. Neither array nor .raw may be changed.
        r#"function tag(s) { const desc = Object.getOwnPropertyDescriptor(s, 'raw'); return [s[0] === undefined, s.raw[0], Object.isFrozen(s), Object.isFrozen(s.raw), Object.keys(s), desc.enumerable, desc.writable, desc.configurable]; } globalThis.__result = tag`\u`;"#,
        r#"const tag = s => [s[0].charCodeAt(0), s.raw[0], Object.isFrozen(s)]; globalThis.__result = tag`\ud800`;"#,
        r#"globalThis.__result = String.raw`\u${5}\x`;"#,
        // A source site reuses its frozen strings array on each evaluation,
        // but two distinct sites must not share their arrays.
        r#"function tag(s) { return s; } function site() { return tag`\ud800`; } const one = site(), again = site(), other = tag`\ud800`; globalThis.__result = [one === again, one === other, one[0].charCodeAt(0), one.raw[0]];"#,
        // A tagged member call evaluates the getter and retains its receiver.
        r#"const holder = { base: 7, tag(s, value) { return [this === holder, s[0] === undefined, s.raw[0], value + this.base]; } }; globalThis.__result = holder.tag`\u${4}`;"#,
    ];
    for (index, source) in cases.iter().enumerate() {
        let transformed = try_compile_chunk_with_kind(
            source,
            &Options {
                seed: Some(b"katex-template-parity".to_vec()),
                ..Options::default()
            },
            None,
            true,
        )
        .expect("compiler error")
        .unwrap_or_else(|| panic!("VM declined template case {index}: {source}"));
        assert!(
            transformed.contains("JSON.parse("),
            "not a VM program: {index}"
        );
        let native = run_node(
            &format!("{source}\nconsole.log(JSON.stringify(globalThis.__result));"),
            &format!("native-{index}"),
        );
        let vm = run_node(
            &format!("{transformed}\nconsole.log(JSON.stringify(globalThis.__result));"),
            &format!("vm-{index}"),
        );
        assert_eq!(vm, native, "template parity case {index} changed: {source}");
    }
}

#[test]
fn strict_abstract_katex_chunk_compiles_and_renders_like_native() {
    let path = fixture();
    if !path.exists() {
        eprintln!("SKIP: Abstract v2 KaTeX fixture not present");
        return;
    }
    let source = std::fs::read_to_string(&path).expect("KaTeX source");
    assert_eq!(source.len(), 259_112, "source bytes changed");
    let compiled = try_compile_chunk_with_kind(
        &source,
        &Options {
            seed: Some(b"abstract-v2-strict-katex".to_vec()),
            ..Options::default()
        },
        None,
        true,
    )
    .expect("compiler failure")
    .expect("KaTeX must compile to VM, not a fallback");
    assert!(
        compiled.contains("JSON.parse("),
        "KaTeX output is not VM code"
    );
    let compiled_path = path.with_file_name("katex-full-vm-probe.mjs");
    std::fs::write(&compiled_path, &compiled).expect("write isolated VM probe");
    let native_path = path.canonicalize().expect("native KaTeX path");
    let compiled_path = compiled_path.canonicalize().expect("VM KaTeX path");
    let module_test = |file: &std::path::Path, name: &str| {
        let url = format!("file://{}", file.display());
        let script = format!(
            "import {{ t as katex }} from {url:?};\n\
             const equations = ['\\\\frac{{1}}{{2}}', '\\\\sqrt{{x}}', '\\\\sum_{{i=1}}^n i^2', '\\\\text{{😀}}', String.fromCharCode(0xd800)];\n\
             const output = equations.map((equation) => {{ try {{ return katex.renderToString(equation, {{throwOnError: true}}); }} catch(error) {{ return `${{error.name}}: ${{error.message}}`; }} }});\n\
             console.log(JSON.stringify([katex.version, ...output]));\n"
        );
        run_node(&script, name)
    };
    let native = module_test(&native_path, "katex-native");
    let vm = module_test(&compiled_path, "katex-vm");
    std::fs::remove_file(compiled_path).ok();
    assert_eq!(
        vm, native,
        "VM KaTeX changed math rendering or surrogate lexer"
    );
}
