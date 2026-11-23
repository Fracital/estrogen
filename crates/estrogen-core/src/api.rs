//! In-memory obfuscation, for callers without a directory on disk.
//!
//! The [`Obfuscator`](crate::Obfuscator) walks a built directory and writes each
//! file back in place. The web demo has no such directory: a browser hands over
//! one source string and wants the obfuscated string back. [`obfuscate_js`] runs
//! the same app-chunk passes as the directory walk and returns the result. It
//! uses no filesystem or thread pool, so it runs on `wasm32-unknown-unknown`.
//!
//! This is the app-chunk transform only: it pools string and template literals
//! and shortens local bindings. It does not run the vendor or markup passes.

use std::path::Path;

use crate::edit::EditSet;
use crate::error::{Error, Result};
use crate::options::Options;
use crate::pass::literals::LiteralsPass;
use crate::pass::{ensure_js_reparses, FileContext, Pass};
use crate::walk::FileKind;

/// What an in-memory obfuscation produced.
#[derive(Debug, Clone)]
pub struct Obfuscated {
    /// The obfuscated source, or the original if nothing changed.
    pub code: String,
    /// Number of byte-range edits, including generated code and the watermark.
    pub edits: usize,
    /// The V3 source map JSON tracing the output back to `source`, when the
    /// result came from the edit-and-splice path. A VM chunk is a whole-file
    /// replacement with no edit list, so it carries no map, and unchanged input
    /// carries none either.
    pub map: Option<String>,
    /// Whether the result is a VM chunk.
    pub vm: bool,
    /// Why the VM declined the source, when `options.vm` was on and the result
    /// fell back to the edit-and-splice path. `None` for a VM chunk and when
    /// the VM was off.
    pub vm_declined: Option<String>,
}

/// Obfuscate one JavaScript source string in memory.
///
/// The source is parsed as an ES module. With `options.vm` set (the default),
/// an app chunk the VM subset covers is compiled to bytecode, a whole-file
/// replacement with no source map; anything outside the subset falls back to
/// the edit-and-splice path, which pools literals, shortens locals, and carries
/// a V3 map. The result must parse and contain no configured canaries. Already
/// watermarked input and input with no edits come back unchanged with
/// `edits == 0`.
///
/// This raises the cost of reading the code. It is not secrecy: the pool key
/// ships in the output, right next to the decoder, so anyone can run it back.
pub fn obfuscate_js(source: &str, options: &Options) -> Result<Obfuscated> {
    let path = Path::new("input.js");

    // The VM path: a whole-file replacement, the default for a chunk it covers.
    let mut vm_declined = None;
    if options.vm {
        match crate::vm::try_compile_chunk_reporting(source, options, None, false)? {
            crate::vm::VmOutcome::Compiled { code, .. } => {
                check_canaries(path, &code, options)?;
                return Ok(Obfuscated {
                    code,
                    edits: 1,
                    map: None,
                    vm: true,
                    vm_declined: None,
                });
            }
            crate::vm::VmOutcome::Declined(reason) => vm_declined = Some(reason),
        }
    }

    // The edit-and-splice path: the fallback, and what runs with the VM off.
    let ctx = FileContext::new(path, FileKind::Js, source, options);
    let edits: EditSet = LiteralsPass.collect_edits(&ctx)?;

    if edits.is_empty() {
        return Ok(Obfuscated {
            code: source.to_string(),
            edits: 0,
            map: None,
            vm: false,
            vm_declined,
        });
    }

    let count = edits.len();
    let rewritten = edits.apply(source)?;
    ensure_js_reparses(path, &rewritten)?;
    check_canaries(path, &rewritten, options)?;

    // Collapse to a single line when minify is on (the default), matching the
    // directory walk. The reprint does not line up with the source, so a
    // minified chunk carries no map. minify_js re-parses its own output; if the
    // minified text would reintroduce a canary, keep the edit-and-splice output.
    if options.minify {
        if let Some(minified) = crate::minify::minify_js(path, &rewritten) {
            if check_canaries(path, &minified, options).is_ok() {
                return Ok(Obfuscated {
                    code: minified,
                    edits: count,
                    map: None,
                    vm: false,
                    vm_declined,
                });
            }
        }
    }

    let map = crate::sourcemap::build_v3("input.js", source, &edits.sorted());
    Ok(Obfuscated {
        code: rewritten,
        edits: count,
        map: Some(map),
        vm: false,
        vm_declined,
    })
}

/// Fail closed when a configured canary survives in the output.
fn check_canaries(path: &Path, output: &str, options: &Options) -> Result<()> {
    for canary in &options.canaries {
        if !canary.value.is_empty() && output.contains(&canary.value) {
            return Err(Error::Canary {
                path: path.to_path_buf(),
                literal: canary.value.clone(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The literal-path tests pin `vm: false`, since the VM default would compile
    // these simple chunks to bytecode instead of pooling and splicing.
    fn literal_opts(seed: &[u8]) -> Options {
        // minify off so these tests see the edit-and-splice output and its map,
        // not the single-line reprint.
        Options {
            seed: Some(seed.to_vec()),
            vm: false,
            minify: false,
            ..Options::default()
        }
    }

    #[test]
    fn pools_a_string_literal_and_reparses() {
        let out = obfuscate_js(
            "const greeting = 'hello world';",
            &literal_opts(b"demo-seed"),
        )
        .unwrap();
        assert!(out.edits > 0);
        // The plaintext string is gone and the marker decoder is present.
        assert!(!out.code.contains("hello world"));
        assert!(out.code.contains(crate::format::MARKER));
        // The edit-and-splice path carries a source map.
        assert!(out.map.is_some());
    }

    #[test]
    fn top_level_names_flag_renames_a_classic_script_function() {
        // A classic script's top-level function is kept by default (it could be a
        // global), but renamed once the caller opts in with top_level_names.
        let src = "function sumTo(n) { return n; } sumTo(10);";
        let kept = obfuscate_js(src, &literal_opts(b"tl")).unwrap();
        assert!(kept.code.contains("function sumTo"));

        let mut opts = literal_opts(b"tl");
        opts.top_level_names = true;
        let renamed = obfuscate_js(src, &opts).unwrap();
        assert!(
            !renamed.code.contains("sumTo"),
            "sumTo not renamed: {}",
            renamed.code
        );
    }

    #[test]
    fn a_vm_chunk_says_so_and_a_fallback_names_the_reason() {
        // The demo's default sample: the VM compiles it.
        let sample = "function greet(name) {\n\tconst message = 'hello, ' + name + '!';\n\tconsole.log(message);\n\treturn message;\n}\nfunction sumTo(n) {\n\tlet total = 0;\n\tlet i = 1;\n\twhile (i <= n) {\n\t\ttotal = total + i;\n\t\ti = i + 1;\n\t}\n\treturn total;\n}\ngreet('world');\nconsole.log(sumTo(10));\n";
        let vm = obfuscate_js(sample, &Options::default()).unwrap();
        assert!(vm.vm);
        assert_eq!(vm.vm_declined, None);

        // A decorated class is outside the VM subset: the literal pool runs and
        // the reason comes back.
        let src = "function d(c) { return c; }\n@d class A { m() { return 'x'; } }\nconsole.log(new A().m());\n";
        let fell = obfuscate_js(src, &Options::default()).unwrap();
        assert!(!fell.vm);
        assert!(fell.edits > 0);
        let reason = fell.vm_declined.expect("a declined reason");
        assert!(reason.contains("decorat"), "{reason}");

        // With the VM off there is nothing to decline.
        let off = obfuscate_js(src, &literal_opts(b"off")).unwrap();
        assert!(!off.vm);
        assert_eq!(off.vm_declined, None);
    }

    #[test]
    fn source_with_no_literal_is_unchanged() {
        // No string, number, or boolean to disguise, so the pass makes no edits.
        let out = obfuscate_js("const a = b + c;", &literal_opts(b"x")).unwrap();
        assert_eq!(out.edits, 0);
        assert_eq!(out.code, "const a = b + c;");
        assert!(out.map.is_none());
    }

    #[test]
    fn deterministic_under_a_seed() {
        let opts = literal_opts(b"fixed");
        let src = "export const x = 'alpha'; export const y = 'beta';";
        let a = obfuscate_js(src, &opts).unwrap();
        let b = obfuscate_js(src, &opts).unwrap();
        assert_eq!(a.code, b.code);
    }

    #[test]
    fn a_canary_in_the_output_fails_closed() {
        // A canary the literal pass cannot remove (it appears as an identifier,
        // not a string) must make the obfuscation fail rather than ship it.
        let mut opts = literal_opts(b"fixed");
        opts.canaries = vec![crate::options::Canary {
            value: "secretIdent".to_string(),
            reason: String::new(),
        }];
        let err = obfuscate_js("const secretIdent = 'x';", &opts).unwrap_err();
        assert!(matches!(err, Error::Canary { .. }));
    }

    #[test]
    fn the_vm_compiles_a_simple_chunk_with_no_map() {
        // The default: a chunk the VM subset covers compiles to bytecode, a
        // whole-file replacement that carries no edit-list source map.
        let opts = Options {
            seed: Some(b"vm".to_vec()),
            ..Options::default()
        };
        // An IIFE, so there is no top-level declaration (a classic script's
        // top-level binding is a page global and declines); the body still
        // exercises the VM subset.
        let out = obfuscate_js(
            "(() => { const a = 1 + 2; const b = a * 10; return b - 1; })();\n",
            &opts,
        )
        .unwrap();
        assert!(out.code.contains(crate::format::MARKER));
        assert!(
            out.code.contains("JSON.parse("),
            "not a vm chunk: {}",
            out.code
        );
        assert!(out.map.is_none());
    }

    #[test]
    fn a_chunk_off_the_vm_subset_falls_back_with_a_map() {
        // Direct eval is deliberately outside the VM subset because eval must
        // see the original lexical scope. This keeps a fallback coverage test
        // for edit-and-splice and the private debug source map, even when more
        // generator forms become valid VM bytecode.
        let opts = Options {
            seed: Some(b"vm".to_vec()),
            minify: false,
            ..Options::default()
        };
        let out = obfuscate_js(
            "export const s = 'hello world'; function f() { return eval('s'); }",
            &opts,
        )
        .unwrap();
        assert!(!out.code.contains("JSON.parse("), "should have fallen back");
        assert!(!out.code.contains("hello world"));
        assert!(out.map.is_some());
    }
}
