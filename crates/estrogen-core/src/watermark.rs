//! Output headers and repeat-run recognition. Recognize the comment estrogen
//! emits or its existing generated code structure, not a package name that
//! happens to occur in a string or an import.

use std::borrow::Cow;
use std::sync::{OnceLock, RwLock};

use crate::format::MARKER;
use crate::walk::FileKind;

const LEGACY: &str = "__FRX_OBF__";

/// Site markers set with `--marker`, registered by each obfuscator so a second
/// run recognizes output written with them. Markers are only ever added: a
/// marker any run in this process used still means "already processed".
static SITE_MARKERS: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Recognize `marker` as an output header from now on.
pub(crate) fn register_marker(marker: &str) {
    let marker = marker.trim();
    if marker.is_empty() {
        return;
    }
    let mut markers = SITE_MARKERS.write().unwrap_or_else(|e| e.into_inner());
    if !markers.iter().any(|m| m == marker) {
        markers.push(marker.to_string());
    }
}

fn matches_header(body: &str) -> bool {
    let body = body.trim();
    body == LEGACY
        || body.strip_suffix('/').unwrap_or(body) == MARKER
        || SITE_MARKERS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|m| m == body)
}

/// Check a `--marker` value: it lands inside `/* */` and `<!-- -->`, so it may
/// not close either comment or span lines.
pub(crate) fn validate_marker(marker: &str) -> std::result::Result<(), String> {
    if marker.contains("*/") || marker.contains("-->") || marker.contains("--") {
        return Err("a marker may not contain */, --> or --".into());
    }
    if marker.contains(['\n', '\r', '<', '>']) {
        return Err("a marker may not contain a line break, < or >".into());
    }
    Ok(())
}

/// Apply the configured header policy to generated output. A non-empty marker
/// replaces the default comment. `header = false`, or the legacy empty marker,
/// drops the exact comments estrogen emits and inserts nothing in their place.
pub(crate) fn apply_header<'a>(text: &'a str, marker: Option<&str>, header: bool) -> Cow<'a, str> {
    let js = format!("/* {MARKER} */");
    let markup = format!("<!-- {MARKER} -->");
    let no_header = !header || marker.is_some_and(|m| m.trim().is_empty());
    if !no_header {
        let Some(marker) = marker else {
            return Cow::Borrowed(text);
        };
        if !text.contains(&js) && !text.contains(&markup) {
            return Cow::Borrowed(text);
        }
        let marker = marker.trim();
        return Cow::Owned(
            text.replace(&js, &format!("/* {marker} */"))
                .replace(&markup, &format!("<!-- {marker} -->")),
        );
    }
    if !text.contains(&js) && !text.contains(&markup) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace(&js, "").replace(&markup, ""))
}

/// Rewrite the legacy `__FRX_OBF__` header comments in a file estrogen
/// skips as already obfuscated to estrogen's own header, which
/// [`apply_header`] then turns into the site marker or drops. The legacy
/// header names the tool that wrote it, so it must not ship. Only header
/// positions are touched: the first comment of a JS file or a page (after a
/// BOM, a shebang or an XML declaration) and the first comment of an inline
/// `<script>` body, never the marker text inside a string. `None` when the
/// file has none.
pub(crate) fn rewrite_legacy_headers(text: &str, kind: FileKind) -> Option<String> {
    if !text.contains(LEGACY) {
        return None;
    }
    let js_header = format!("/* {MARKER} */");
    let markup_header = format!("<!-- {MARKER} -->");
    // A leading `/*...*/` or `<!--...-->` whose body is the legacy marker,
    // starting at `at`: the byte range of the whole comment.
    let leading = |at: usize, open: &str, close: &str| -> Option<std::ops::Range<usize>> {
        let rest = &text[at..];
        let start = at + (rest.len() - rest.trim_start().len());
        let after = text[start..].strip_prefix(open)?;
        let (body, _) = after.split_once(close)?;
        (body.trim() == LEGACY).then(|| start..start + open.len() + body.len() + close.len())
    };
    let mut edits: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
    match kind {
        FileKind::Js => {
            if let Some(r) = leading(js_start(text), "/*", "*/") {
                edits.push((r, &js_header));
            }
        }
        FileKind::Html | FileKind::Svg => {
            if let Some(r) = leading(markup_start(text, kind == FileKind::Svg), "<!--", "-->") {
                edits.push((r, &markup_header));
            }
            let lower = text.to_ascii_lowercase();
            let mut pos = 0;
            while let Some(open) = lower[pos..].find("<script").map(|i| i + pos) {
                let Some(gt) = lower[open..].find('>').map(|i| i + open) else {
                    break;
                };
                if let Some(r) = leading(gt + 1, "/*", "*/") {
                    edits.push((r, &js_header));
                }
                pos = gt + 1;
            }
        }
        _ => {}
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, header) in edits {
        out.push_str(&text[last..range.start]);
        out.push_str(header);
        last = range.end;
    }
    out.push_str(&text[last..]);
    Some(out)
}

fn bom_end(source: &str) -> usize {
    source
        .strip_prefix('\u{feff}')
        .map_or(0, |_| '\u{feff}'.len_utf8())
}

/// Keep the BOM and the interpreter line ahead of any inserted JavaScript.
pub(crate) fn js_start(source: &str) -> usize {
    let bom = bom_end(source);
    let text = &source[bom..];
    if !text.starts_with("#!") {
        return bom;
    }
    text.find(['\r', '\n', '\u{2028}', '\u{2029}'])
        .map_or(source.len(), |at| {
            let ending = &text[at..];
            bom + at
                + if ending.starts_with("\r\n") {
                    2
                } else {
                    ending.chars().next().unwrap().len_utf8()
                }
        })
}

/// The shared runtime already has a precise module shape and no pool decoder.
/// Compare its header-less form byte for byte instead of adding a fingerprint.
fn marked_shared_runtime(source: &str) -> bool {
    static UNMARKED: OnceLock<String> = OnceLock::new();
    let unmarked = UNMARKED.get_or_init(|| {
        crate::vm::shared_runtime_module().replacen(&format!("/* {MARKER} */"), "", 1)
    });
    source == unmarked
}

/// The code after an output header, or all of `source` when it has none.
fn after_header(source: &str) -> &str {
    let start = js_start(source);
    let text = source[start..].trim_start();
    text.strip_prefix("/*")
        .and_then(|s| s.split_once("*/"))
        .filter(|(body, _)| matches_header(body))
        .map_or(&source[start..], |(_, rest)| rest)
}

pub(crate) fn marked_js(source: &str) -> bool {
    let comment = source[js_start(source)..]
        .trim_start()
        .strip_prefix("/*")
        .and_then(|s| s.split_once("*/"))
        .is_some_and(|(body, _)| matches_header(body));
    comment || crate::format::has_generated_decoder(source) || marked_shared_runtime(source)
}

/// Whether JS that [`marked_js`] recognizes is VM output, read from its code:
/// the shared runtime module, or a chunk that has a pool decoder and calls a
/// VM runtime on its program, `$vm(JSON.parse(...))`. The runtime is either
/// bound inline as `const $vm=(function(){const e=` or imported from the
/// shared module as `import{V as $vm}from"`. Literal-pool output has the
/// decoder and no such call. `--require-vm` uses this for skipped files.
pub(crate) fn vm_output(source: &str) -> bool {
    if marked_shared_runtime(after_header(source)) {
        return true;
    }
    if !source.contains("(JSON.parse(") || !crate::format::has_generated_decoder(source) {
        return false;
    }
    source.match_indices("(JSON.parse(").any(|(at, _)| {
        let head = &source[..at];
        let start = head
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '$' | '_')))
            .map_or(0, |i| i + 1);
        let name = &head[start..];
        name.len() > 1
            && name.starts_with('$')
            && (source.contains(&format!("const {name}=(function(){{const e="))
                || source.contains(&format!("import{{V as {name}}}from\"")))
    })
}

/// An XML declaration, when present, must remain the first thing in the SVG.
pub(crate) fn markup_start(source: &str, svg: bool) -> usize {
    let bom = bom_end(source);
    let trimmed = source[bom..].trim_start();
    if svg
        && trimmed
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("<?xml"))
    {
        if let Some(end) = trimmed.find("?>") {
            return source.len() - trimmed.len() + end + 2;
        }
    }
    bom
}

pub(crate) fn marked_markup(source: &str, svg: bool) -> bool {
    let comment = source[markup_start(source, svg)..]
        .trim_start()
        .strip_prefix("<!--")
        .and_then(|s| s.split_once("-->"))
        .is_some_and(|(body, _)| matches_header(body));
    if comment {
        return true;
    }
    let lower = source.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(open) = lower[pos..].find("<script").map(|i| i + pos) {
        let Some(gt) = tag_end(&lower, open + "<script".len()) else {
            break;
        };
        let body_start = gt + 1;
        let Some(close) = lower[body_start..]
            .find("</script>")
            .map(|i| i + body_start)
        else {
            break;
        };
        let body = &source[body_start..close];
        let script = if svg {
            let trimmed = body.trim();
            trimmed
                .strip_prefix("<![CDATA[")
                .and_then(|body| body.strip_suffix("]]>"))
                .unwrap_or(body)
        } else {
            body
        };
        if marked_js(script) {
            return true;
        }
        pos = close + "</script>".len();
    }
    false
}

/// Find a script tag's closing angle bracket without taking one inside a quoted
/// attribute value. The input is already ASCII-lowercased.
fn tag_end(lower: &str, from: usize) -> Option<usize> {
    let mut quote = None;
    for (at, &byte) in lower.as_bytes().iter().enumerate().skip(from) {
        match quote {
            Some(current) if current == byte => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => {
                if lower[from..at].trim_end().ends_with('=') {
                    quote = Some(byte);
                }
            }
            None if byte == b'>' => return Some(at),
            None => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    #[test]
    fn legacy_headers_are_rewritten_only_where_they_are_headers() {
        let js = format!("/* {MARKER} */");
        let markup = format!("<!-- {MARKER} -->");
        assert_eq!(
            rewrite_legacy_headers("\u{feff}/*__FRX_OBF__*/var x;", FileKind::Js).unwrap(),
            format!("\u{feff}{js}var x;")
        );
        assert_eq!(
            rewrite_legacy_headers(
                "<!--__FRX_OBF__--><!doctype html><script>/*__FRX_OBF__*/f()</script><script> /* __FRX_OBF__ */g()</script>",
                FileKind::Html
            )
            .unwrap(),
            format!("{markup}<!doctype html><script>{js}f()</script><script> {js}g()</script>")
        );
        // The marker as data is not a header.
        assert_eq!(
            rewrite_legacy_headers("const example = '/*__FRX_OBF__*/';", FileKind::Js),
            None
        );
        assert_eq!(
            rewrite_legacy_headers("<p>/*__FRX_OBF__*/</p>", FileKind::Html),
            None
        );
    }

    #[test]
    fn recognizes_headers_not_text_in_the_body() {
        assert!(marked_js(
            "#!/usr/bin/env node\r\n/* generated by https://estro.help */ var x;"
        ));
        assert!(marked_js("\u{feff}/*__FRX_OBF__*/var x;"));
        assert!(marked_js("/* generated by https://estro.help/ */ var x;"));
        assert!(!marked_js(
            "const note = 'generated by https://estro.help';"
        ));
        assert!(!marked_js("const example = '/*__FRX_OBF__*/';"));
        assert!(marked_markup(
            "<?xml version='1.0'?><!--__FRX_OBF__--><svg/>",
            true
        ));
        assert!(!marked_markup("<p>Use @sysce/estrogen</p>", false));
    }

    #[test]
    fn dropping_a_header_inserts_no_directive_or_other_fingerprint() {
        let source = format!("/* {MARKER} */\"use strict\";var renamed = 1;");
        assert_eq!(
            apply_header(&source, None, false),
            "\"use strict\";var renamed = 1;"
        );
        assert!(!marked_js(&apply_header(&source, None, false)));
    }

    #[test]
    fn a_pool_decoder_is_recognized_without_a_comment() {
        let pool = crate::format::Pool {
            key_b64: STANDARD.encode([0u8; 32]),
            entries: vec![STANDARD.encode([0u8; 12])],
        };
        let source = pool.emit_decoder("$a1_b");
        assert!(marked_js(&source));
        assert!(marked_markup(&format!("<script>{source}</script>"), false));
        assert!(marked_markup(
            &format!("<svg><script><![CDATA[{source}]]></script></svg>"),
            true
        ));
    }

    #[test]
    fn a_headerless_shared_runtime_uses_its_existing_exact_shape() {
        let generated = crate::vm::shared_runtime_module();
        let source = apply_header(&generated, None, false);
        assert!(marked_js(&source));
        assert!(!marked_js(&format!("{source}var changed = 1;")));
    }

    #[test]
    fn vm_output_is_read_from_the_code_not_the_header() {
        let shared = crate::vm::shared_runtime_module();
        assert!(vm_output(&shared));
        assert!(vm_output(&apply_header(&shared, None, false)));
        assert!(!vm_output(&format!("{shared}var changed = 1;")));

        let options = |vm| crate::Options {
            seed: Some(b"vm-output".to_vec()),
            vm,
            header: false,
            ..crate::Options::default()
        };
        let source = "globalThis.a = 'hello world';";
        let chunk = crate::obfuscate_js(source, &options(true)).unwrap().code;
        assert!(marked_js(&chunk) && vm_output(&chunk), "{chunk}");
        let pool = crate::obfuscate_js(source, &options(false)).unwrap().code;
        assert!(marked_js(&pool) && !vm_output(&pool), "{pool}");
        // A header alone does not make a file VM output.
        assert!(!vm_output(&format!("/* {MARKER} */{source}")));
        // Nor does a call shaped like the VM's without its runtime binding.
        let lookalike = format!("{pool}$abcd(JSON.parse('[]'));");
        assert!(!vm_output(&lookalike));
    }

    #[test]
    fn no_header_markup_drops_only_the_generated_comments() {
        let source =
            format!("<!-- {MARKER} --><script data-rule=\"a>b\">/* {MARKER} */var a = 1;</script>");
        assert_eq!(
            apply_header(&source, None, false),
            "<script data-rule=\"a>b\">var a = 1;</script>"
        );
    }
}
