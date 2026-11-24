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
    /// result came from the edit-and-splice path and the header-adjusted edits
    /// reproduce the final output. A VM chunk is a whole-file replacement with
    /// no edit list, so it carries no map, and unchanged input carries none either.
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
    crate::obfuscator::validate_header_options(options)?;
    let path = Path::new("input.js");

    // The VM path: a whole-file replacement, the default for a chunk it covers.
    let mut vm_declined = None;
    if options.vm {
        match crate::vm::try_compile_chunk_reporting(source, options, None, false)? {
            crate::vm::VmOutcome::Compiled { code, .. } => {
                let code = output_header(&code, options);
                ensure_js_reparses(path, &code)?;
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
    let rewritten = output_header(&rewritten, options);
    ensure_js_reparses(path, &rewritten)?;
    check_canaries(path, &rewritten, options)?;

    // Collapse to a single line when minify is on (the default), matching the
    // directory walk. The reprint does not line up with the source, so a
    // minified chunk carries no map. minify_js re-parses its own output; if the
    // minified text would reintroduce a canary, keep the edit-and-splice output.
    if options.minify {
        if let Some(minified) = crate::minify::minify_js(path, &rewritten) {
            if check_canaries(path, &minified, options).is_ok() {
                let code = output_header(&minified, options);
                ensure_js_reparses(path, &code)?;
                check_canaries(path, &code, options)?;
                return Ok(Obfuscated {
                    code,
                    edits: count,
                    map: None,
                    vm: false,
                    vm_declined,
                });
            }
        }
    }

    let edits = crate::obfuscator::apply_header_to_edits(&edits, options);
    let map = match edits.apply(source) {
        Ok(mapped) if mapped == rewritten => Some(crate::sourcemap::build_v3(
            "input.js",
            source,
            &edits.sorted(),
        )),
        // Header replacement in untouched source text is outside the edit list.
        // Omit the map rather than ship positions for different output bytes.
        _ => None,
    };
    Ok(Obfuscated {
        code: rewritten,
        edits: count,
        map,
        vm: false,
        vm_declined,
    })
}

/// Apply the same header policy as the directory walk. The wasm demo uses this
/// in-memory path, so its header toggle must not stop at the CLI.
fn output_header(code: &str, options: &Options) -> String {
    crate::watermark::apply_header(code, options.marker.as_deref(), options.header).into_owned()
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
    fn the_vm_shell_hides_top_level_names_when_asked() {
        let src = "function greet(name) { return 'hello, ' + name; }\nfunction sumTo(n) { return n; }\nconsole.log(greet('world'), sumTo(10));\n";
        let kept = Options {
            seed: Some(b"vm-tl".to_vec()),
            ..Options::default()
        };
        let shown = obfuscate_js(src, &kept).unwrap();
        assert!(shown.vm);
        assert!(shown.code.contains("function greet"));
        assert!(shown.code.contains("function sumTo"));

        let hidden = obfuscate_js(
            src,
            &Options {
                top_level_names: true,
                ..kept
            },
        )
        .unwrap();
        assert!(hidden.vm, "declined: {:?}", hidden.vm_declined);
        assert!(
            !hidden.code.contains("function greet") && !hidden.code.contains("function sumTo"),
            "names still spelled: {}",
            hidden.code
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
    fn header_option_applies_to_vm_and_literal_pool_output() {
        for vm in [true, false] {
            let out = obfuscate_js(
                "const greeting = 'header test'; console.log(greeting);",
                &Options {
                    seed: Some(b"header-api".to_vec()),
                    vm,
                    header: false,
                    ..Options::default()
                },
            )
            .unwrap();
            assert!(out.edits > 0);
            assert_eq!(out.vm, vm);
            assert!(
                !out.code.contains(crate::format::MARKER),
                "header survived with vm = {vm}"
            );
            assert!(!out.code.starts_with("/*"));
        }
    }

    #[test]
    fn marker_options_match_directory_validation() {
        let cases = [
            (
                Options {
                    marker: Some("bad */".to_string()),
                    ..Options::default()
                },
                "--marker",
            ),
            (
                Options {
                    header: false,
                    marker: Some("build 7f3a".to_string()),
                    ..Options::default()
                },
                "--no-header",
            ),
            (
                Options {
                    marker: Some("built by Fracital".to_string()),
                    canaries: vec![crate::options::Canary {
                        value: "Fracital".to_string(),
                        reason: String::new(),
                        word: false,
                    }],
                    ..Options::default()
                },
                "--marker",
            ),
        ];
        for (options, setting) in cases {
            let expected = crate::Obfuscator::new(options.clone())
                .err()
                .expect("directory validation must refuse the options");
            let err = obfuscate_js("const greeting = 'hello world';", &options)
                .expect_err("in-memory validation must refuse the options");
            assert!(matches!(err, Error::Config { .. }), "{err}");
            assert_eq!(err.to_string(), expected.to_string());
            let Error::Config { path, .. } = err else {
                unreachable!()
            };
            assert_eq!(path, Path::new(setting));
        }
    }

    #[test]
    fn custom_marker_output_reparses_on_every_path() {
        for vm in [true, false] {
            for minify in [true, false] {
                let out = obfuscate_js(
                    "const greeting = 'header test'; console.log(greeting);",
                    &Options {
                        seed: Some(b"marker-api".to_vec()),
                        marker: Some("build 7f3a".to_string()),
                        vm,
                        minify,
                        ..Options::default()
                    },
                )
                .unwrap();
                assert!(out.code.starts_with("/* build 7f3a */"));
                assert!(!out.code.contains(crate::format::MARKER));
                ensure_js_reparses(Path::new("input.js"), &out.code).unwrap();
            }
        }
    }

    #[test]
    fn source_map_columns_follow_the_header_policy() {
        let default_header = format!("/* {} */", crate::format::MARKER);
        let cases = [
            (None, true, default_header.clone()),
            (None, false, String::new()),
            (
                Some("map build".to_string()),
                true,
                "/* map build */".to_string(),
            ),
        ];
        let mut maps = Vec::new();
        for (marker, header, prefix) in cases {
            let out = obfuscate_js(
                "export const greeting = 'hello world';\nconsole.log(greeting);\n",
                &Options {
                    marker,
                    header,
                    ..literal_opts(b"header-map")
                },
            )
            .unwrap();
            if prefix.is_empty() {
                assert!(!out.code.starts_with("/*"));
            } else {
                assert!(out.code.starts_with(&prefix), "{}", out.code);
            }
            let map = out.map.expect("unminified literal output has a map");
            let value: serde_json::Value = serde_json::from_str(&map).unwrap();
            let decoded = crate::sourcemap::decode_mappings(value["mappings"].as_str().unwrap());
            assert!(
                decoded.contains(&(0, prefix.len() as i64, 0, 0)),
                "decoder start should follow the {prefix:?} header: {decoded:?}"
            );
            maps.push(map);
        }
        assert_ne!(maps[0], maps[1], "header removal must move mappings");
        assert_ne!(maps[0], maps[2], "marker substitution must move mappings");
    }

    #[test]
    fn a_map_is_omitted_when_header_removal_changes_unedited_text() {
        let source = format!(
            "const greeting = 'hello world'; // /* {} */\n",
            crate::format::MARKER
        );
        let out = obfuscate_js(
            &source,
            &Options {
                header: false,
                ..literal_opts(b"header-outside-edits")
            },
        )
        .unwrap();
        ensure_js_reparses(Path::new("input.js"), &out.code).unwrap();
        assert!(!out.code.contains(crate::format::MARKER));
        assert!(out.map.is_none());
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
            word: false,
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
