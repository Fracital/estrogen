//! HTML shell and SVG cloak pass.
//!
//! Spec: the `obfuscate-build.mjs` header and `neutralizeTitleMeta`,
//! `processHtmlFile`, `obfuscateInlineScript`, `obfuscateSvg`, `xmlScriptToJs`,
//! `decodeXmlEntities`, `wrapCdata`, `insertSvgMarker`. For an HTML shell it
//! neutralizes a canary `<title>` or description `<meta>` and protects each
//! inline JavaScript `<script>` the same way as a JS chunk. For an SVG cloak
//! served as `image/svg+xml` it does the same, with two XML twists: the inline
//! `<script>` body is XML, so entities are decoded (`&amp;` to `&`) and any
//! CDATA section is taken literally before obfuscating, which recovers the exact
//! JS the browser runs; and the obfuscated body, whose decoder uses `<`, `<<`
//! and `&`, is re-emitted inside `<![CDATA[ ... ]]>`, with any `]]>` split across
//! CDATA sections.
//!
//! The reference obfuscates an inline script only when its body carries a
//! canary. estrogen goes further: every inline script of a JavaScript type is
//! protected whether or not it holds a canary, with the literal pool
//! ([`crate::pass::literals`]) by default, or the bytecode VM first when
//! `inline_vm` is on. Otherwise a page's inline config (`window.__APP_KEY__ = "..."`)
//! ships plain whenever no canary happens to name it. A body the reference
//! renames (a proxy name and no canary, or any body in the build scope) is
//! renamed first ([`crate::pass::names`]) and then protected the same way; the
//! reference gave a proxy-only body the proxy transform alone, which left its
//! other strings as written. A `<script>` whose `type` is
//! not JavaScript (JSON, an import map, a template) is left alone; the canary
//! scan still covers it.
//!
//! estrogen edits the source by byte range; it does not rebuild the document. Tag
//! scanning is case-insensitive through an ASCII-lowercased copy of the source,
//! whose byte offsets map one to one onto the original.

use std::ops::Range;
use std::path::Path;

use crate::edit::{Edit, EditSet};
use crate::error::{Error, Result};
use crate::format::MARKER;
use crate::options::Options;
use crate::pass::literals::LiteralsPass;
use crate::pass::names::rename_js;
use crate::pass::{FileContext, Pass};
use crate::proxy::ProxyEngine;
use crate::walk::FileKind;

/// Neutral shell text used when a static `<title>` carried a canary.
const NEUTRAL_TITLE: &str = "Workspace";
/// Neutral shell text used when a description `<meta>` carried a canary.
const NEUTRAL_DESC: &str = "A fast, private workspace.";

/// The neutral text for a `<meta>` whose `name` or `property` is `key`, when
/// its `content` carries a canary: a description takes [`NEUTRAL_DESC`], a
/// site or page name takes [`NEUTRAL_TITLE`]. These are the tags a share card,
/// a bookmark or an installed app shows. `None` for any other `<meta>`, whose
/// content is left to the canary scan.
fn neutral_meta(key: &str) -> Option<&'static str> {
    match key.to_ascii_lowercase().as_str() {
        "description" | "og:description" | "twitter:description" => Some(NEUTRAL_DESC),
        "og:title"
        | "og:site_name"
        | "twitter:title"
        | "application-name"
        | "apple-mobile-web-app-title" => Some(NEUTRAL_TITLE),
        _ => None,
    }
}

/// Collect the HTML or SVG markup pass edits for one file.
///
/// Neutralizes a canary `<title>` or description `<meta>`, and protects each
/// inline JavaScript `<script>` with the app transform (literal pool, or VM
/// with `inline_vm`). A body with a proxy name and no canary, or any body in
/// the build scope, is first renamed by the build-wide `engine`, consistently
/// with the JS files.
///
/// It does not scan for canaries: the caller scans the finished file, after
/// [`rename_markup`] when that follows, since a canary such as a proxy-named
/// `<meta>` is gone only after the rename.
pub(crate) fn collect_markup_edits(ctx: &FileContext, engine: &ProxyEngine) -> Result<EditSet> {
    // Already processed: the decoder a first run added must not be re-wrapped.
    if crate::watermark::marked_markup(ctx.source, ctx.kind == FileKind::Svg) {
        return Ok(EditSet::new());
    }
    let is_svg = ctx.kind == FileKind::Svg;
    let source = ctx.source;
    let lower = source.to_ascii_lowercase();

    let mut edits = EditSet::new();
    let mut changed = false;

    // Title: the first <title>...</title> whose text carries a canary.
    if let Some((inner, _close)) = find_title_inner(&lower) {
        if has_canary(&source[inner.clone()], ctx.options) {
            edits.push(Edit::replace(inner.start, inner.end, NEUTRAL_TITLE));
            changed = true;
        }
    }

    // Description and name <meta>s (`description`, Open Graph, Twitter, the
    // installed-app name): replace a canary content value with neutral text.
    for tag in find_tags(&lower, "<meta") {
        let tag_src = &source[tag.clone()];
        let tag_low = &lower[tag.clone()];
        let neutral = attr_value(tag_low, "name")
            .or_else(|| attr_value(tag_low, "property"))
            .and_then(|r| neutral_meta(tag_src[r].trim()));
        let Some(neutral) = neutral else {
            continue;
        };
        if let Some(val) = attr_value(tag_low, "content") {
            if has_canary(&tag_src[val.clone()], ctx.options) {
                let start = tag.start + val.start;
                let end = tag.start + val.end;
                // The HTML minifier drops the quotes around a one-word value;
                // the neutral text has spaces, so quote it there.
                let quoted =
                    val.start > 0 && matches!(tag_low.as_bytes()[val.start - 1], b'"' | b'\'');
                let text = if quoted {
                    neutral.to_string()
                } else {
                    format!("\"{neutral}\"")
                };
                edits.push(Edit::replace(start, end, text));
                changed = true;
            }
        }
    }

    // Inline JavaScript <script>s.
    for script in find_scripts(source, &lower) {
        let attrs_src = &source[script.attrs.clone()];
        let attrs_low = &lower[script.attrs.clone()];
        if attr_value(attrs_low, "src").is_some() {
            continue; // external script
        }
        let script_type = attr_value(attrs_low, "type").map(|r| attrs_src[r].trim());
        if !is_js_type(script_type) {
            continue; // JSON, an import map, a template: not run as JS
        }
        let body = &source[script.body.clone()];
        if body.trim().is_empty() {
            continue;
        }
        // Every body takes the app transform an external chunk takes, canary
        // or not. A body is renamed first, by the same map as every other
        // file, where the reference obfuscateInlineScript renames it: when it
        // carries a proxy name and no canary, and always in the build scope.
        // The reference sent that body through the proxy transform alone,
        // which pools only what it renames, so its other strings and regex
        // literals shipped as written (bug 43).
        let body_has_canary = has_canary(body, ctx.options);
        let body_has_proxy = engine.has_proxy_name(body);
        let is_module = script_type.is_some_and(|t| t.eq_ignore_ascii_case("module"));

        let js = if is_svg {
            xml_script_to_js(body)
        } else {
            body.to_string()
        };
        let renamed = if body_has_proxy && (!body_has_canary || engine.build_scope()) {
            rename_inline_js(&js, is_module, engine, &ctx.path)?
        } else {
            None
        };
        let obf = protect_inline_app(
            renamed.as_deref().unwrap_or(&js),
            is_module,
            is_svg,
            ctx.options,
            &ctx.path,
        )?;
        if obf != js {
            let replacement = if is_svg { wrap_cdata(&obf) } else { obf };
            edits.push(Edit::replace(
                script.body.start,
                script.body.end,
                replacement,
            ));
            changed = true;
        }
    }

    if !changed {
        return Ok(EditSet::new());
    }

    // Marker: an XML comment, after an optional <?xml ...?> declaration for
    // SVG so the declaration stays first; at the head for HTML.
    let marker = format!("<!-- {MARKER} -->");
    let marker_at = crate::watermark::markup_start(source, is_svg);
    edits.push(Edit::insert(marker_at, marker));

    // The caller scans the finished file for canaries, after the proxy
    // rename when one follows, and reports every hit.
    Ok(edits)
}

/// Whether a `<script>` `type` is one the browser runs as JavaScript: none, an
/// empty value, `module`, or a JavaScript MIME type.
fn is_js_type(script_type: Option<&str>) -> bool {
    let Some(t) = script_type else { return true };
    let t = t.to_ascii_lowercase();
    let essence = t.split(';').next().unwrap_or("").trim();
    matches!(
        essence,
        "" | "module"
            | "text/javascript"
            | "application/javascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "application/ecmascript"
            | "text/jscript"
            | "text/x-javascript"
    )
}

/// Protect an inline script body with the literal pool, or, with `inline_vm`
/// on, compile it to the bytecode VM first, falling back to the literal pool
/// when the VM declines. The literal pool is the default because each VM chunk
/// carries its own runtime and an inline script cannot import the shared one:
/// on SystemYA's 36 inline scripts the VM made the HTML 181 KB gzip against
/// 25 KB with the literal pool and 16.5 KB unprotected. In HTML the result must
/// not contain `</script`, which
/// would close the element early; a VM result that does falls back to the
/// literal pool, and a literal pool result that does fails closed. An SVG body
/// is wrapped in CDATA afterwards, so the check does not apply there.
fn protect_inline_app(
    js: &str,
    is_module: bool,
    is_svg: bool,
    options: &Options,
    hint: &Path,
) -> Result<String> {
    let closes = |code: &str| !is_svg && code.to_ascii_lowercase().contains("</script");
    if options.vm && options.inline_vm {
        if let Some(code) =
            crate::vm::try_compile_chunk_reporting(js, options, None, is_module)?.code()
        {
            if !closes(&code) {
                return Ok(code);
            }
        }
    }
    let code = obfuscate_inline_js(js, is_module, options, hint)?;
    if closes(&code) {
        return Err(Error::Engine(
            "an inline script's protected body contains </script and would close the element",
        ));
    }
    Ok(code)
}

/// Whether any canary value is a substring of `s`.
fn has_canary(s: &str, options: &Options) -> bool {
    options
        .canaries
        .iter()
        .any(|c| !c.value.is_empty() && s.contains(&c.value))
}

/// Obfuscate an inline script body by reusing the literal pool pass. Mirrors the
/// reference `obfuscateInlineScript` / `tryBoth`: parse as the preferred source
/// type, falling back to the other on a parse error. Proxy handling is deferred
/// to the names pass, so this always takes the app path.
fn obfuscate_inline_js(
    body: &str,
    is_module: bool,
    options: &Options,
    hint: &Path,
) -> Result<String> {
    let order = if is_module {
        [true, false]
    } else {
        [false, true]
    };
    let mut last_err = None;
    for &as_module in &order {
        match run_literals(body, as_module, options, hint) {
            Ok(code) => return Ok(code),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.expect("at least one attempt ran"))
}

/// Run the literal pass over one JS string and return the rewritten source. The
/// source type is chosen by giving the file context a `.mjs` or `.cjs` path.
fn run_literals(body: &str, as_module: bool, options: &Options, hint: &Path) -> Result<String> {
    let stem = hint
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("inline");
    let name = format!("{stem}.{}", if as_module { "mjs" } else { "cjs" });
    let path = Path::new(&name);
    let ctx = FileContext::new(path, FileKind::Js, body, options);
    let edits = LiteralsPass.collect_edits(&ctx)?;
    Ok(reprint(path, body, edits.apply(body)?, options))
}

/// Collapse an edited inline body to one line, the minify step an external
/// chunk takes after the same pass, so the body's comments do not ship. The
/// literal pass encrypts strings and member names but leaves comments, and a
/// comment can name what the code hides (`// pm/main.js __pmTorClient`).
/// Keeps `edited` when minify is off, when the pass changed nothing, when the
/// reprint does not re-parse, or when it would spell `</script` where the
/// edited text did not (an escaped `<\/script` printed plain would close the
/// element early). The caller scans the page for canaries after.
fn reprint(path: &Path, body: &str, edited: String, options: &Options) -> String {
    if !options.minify || edited == body {
        return edited;
    }
    let closes = |code: &str| code.to_ascii_lowercase().contains("</script");
    match crate::minify::minify_js(path, &edited) {
        Some(line)
            if crate::pass::ensure_js_reparses(path, &line).is_ok()
                && (closes(&edited) || !closes(&line)) =>
        {
            line
        }
        _ => edited,
    }
}

/// Rename an inline script body ([`rename_js`]) before it is protected, with
/// the same module/script fallback as the literal pool. `None` when
/// nothing in it carries a proxy name.
fn rename_inline_js(
    body: &str,
    is_module: bool,
    engine: &ProxyEngine,
    hint: &Path,
) -> Result<Option<String>> {
    let order = if is_module {
        [true, false]
    } else {
        [false, true]
    };
    let stem = hint
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("inline");
    let mut last_err = None;
    for &as_module in &order {
        let name = format!("{stem}.{}", if as_module { "mjs" } else { "cjs" });
        match rename_js(Path::new(&name), body, engine) {
            Ok(code) => return Ok(code),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.expect("at least one attempt ran"))
}

/// Rename the proxy names in a document's markup outside its scripts (the
/// spec's `mapProxyMarkup`, through [`ProxyEngine::map_markup`]), and mark the
/// document when that changed it. Run on the markup pass's output, so a
/// neutralized title stays neutral and the script bodies, already handled, are
/// left alone. `None` when nothing outside the scripts carries a proxy name.
pub(crate) fn rename_markup(
    text: &str,
    is_svg: bool,
    engine: &ProxyEngine,
) -> Result<Option<String>> {
    let mapped = engine.map_markup(text)?;
    if mapped == text {
        return Ok(None);
    }
    if crate::watermark::marked_markup(&mapped, is_svg) {
        return Ok(Some(mapped));
    }
    let at = crate::watermark::markup_start(&mapped, is_svg);
    let mut out = String::with_capacity(mapped.len() + MARKER.len() + 9);
    out.push_str(&mapped[..at]);
    out.push_str(&format!("<!-- {MARKER} -->"));
    out.push_str(&mapped[at..]);
    Ok(Some(out))
}

/// The byte range of the first `<title>`'s inner text, and the range the closing
/// tag occupies, or `None` if there is no complete title element.
fn find_title_inner(lower: &str) -> Option<(Range<usize>, Range<usize>)> {
    let open = lower.find("<title")?;
    let gt = lower[open..].find('>').map(|i| open + i)?;
    let inner_start = gt + 1;
    let close = lower[inner_start..]
        .find("</title>")
        .map(|i| inner_start + i)?;
    Some((inner_start..close, close..close + "</title>".len()))
}

/// Every full tag that opens with `open` (for example `<meta`), as byte ranges
/// from the `<` through the closing `>`.
/// The index of the `>` that ends the tag whose attributes start at `from`,
/// skipping any `>` inside a quoted attribute value (`data-rules=".q>s"`), as
/// the HTML tokenizer does. `None` when the tag never ends.
fn tag_end(lower: &str, from: usize) -> Option<usize> {
    let bytes = lower.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate().skip(from) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => {
                // A quote opens a value only right after `=` (spaces allowed).
                let before = lower[from..i].trim_end();
                if before.ends_with('=') {
                    quote = Some(b);
                }
            }
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn find_tags(lower: &str, open: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(s) = lower[pos..].find(open).map(|i| i + pos) {
        match tag_end(lower, s + open.len()) {
            Some(gt) => {
                out.push(s..gt + 1);
                pos = gt + 1;
            }
            None => break,
        }
    }
    out
}

/// One inline script element: the attribute range (between `<script` and `>`)
/// and the body range (between `>` and `</script>`).
struct ScriptSpan {
    attrs: Range<usize>,
    body: Range<usize>,
}

/// Every `<script ...>...</script>` in document order.
fn find_scripts(_source: &str, lower: &str) -> Vec<ScriptSpan> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(s) = lower[pos..].find("<script").map(|i| i + pos) {
        let attrs_start = s + "<script".len();
        let gt = match tag_end(lower, attrs_start) {
            Some(g) => g,
            None => break,
        };
        let body_start = gt + 1;
        let close = match lower[body_start..]
            .find("</script>")
            .map(|i| body_start + i)
        {
            Some(c) => c,
            None => break,
        };
        out.push(ScriptSpan {
            attrs: attrs_start..gt,
            body: body_start..close,
        });
        pos = close + "</script>".len();
    }
    out
}

/// Whether a byte can be part of an attribute name.
fn is_attr_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':'
}

/// The byte range of attribute `name`'s value within `attrs`, quoted or bare.
/// `attrs_lower` is the ASCII-lowercased `attrs`, so matching is
/// case-insensitive while the range indexes the original.
fn attr_value(attrs_lower: &str, name: &str) -> Option<Range<usize>> {
    let bytes = attrs_lower.as_bytes();
    let mut search = 0;
    while let Some(p) = attrs_lower[search..].find(name).map(|i| i + search) {
        let after = p + name.len();
        let before_ok = p == 0 || !is_attr_name_char(bytes[p - 1]);
        search = after;
        if !before_ok {
            continue;
        }
        let mut j = after;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'=' {
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() {
            return None;
        }
        if bytes[j] == b'"' || bytes[j] == b'\'' {
            let quote = bytes[j];
            j += 1;
            let start = j;
            while j < bytes.len() && bytes[j] != quote {
                j += 1;
            }
            return Some(start..j);
        }
        // An unquoted value ends at whitespace or at the `>` that closes the
        // tag (HTML's attribute value (unquoted) state), so a minified
        // `content=x>` does not take the `>` with it.
        let start = j;
        while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
            j += 1;
        }
        return Some(start..j);
    }
    None
}

/// Decode the XML predefined entities and numeric char refs the SVG build uses
/// to escape JS into XML. Anything else is left verbatim.
fn decode_xml_entities(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            // Copy one UTF-8 char.
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        match s[i..].find(';') {
            Some(semi) => {
                let ent = &s[i + 1..i + semi];
                if let Some(decoded) = decode_one_entity(ent) {
                    out.push_str(&decoded);
                    i += semi + 1;
                } else {
                    out.push('&');
                    i += 1;
                }
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// Decode one entity body (the text between `&` and `;`), or `None` if it is not
/// one estrogen recognizes.
fn decode_one_entity(ent: &str) -> Option<String> {
    let b = ent.as_bytes();
    if b.first() == Some(&b'#') {
        let code = if b.get(1) == Some(&b'x') || b.get(1) == Some(&b'X') {
            u32::from_str_radix(&ent[2..], 16).ok()?
        } else {
            ent[1..].parse::<u32>().ok()?
        };
        return char::from_u32(code).map(|c| c.to_string());
    }
    let c = match ent {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    };
    Some(c.to_string())
}

/// Reconstruct the JavaScript an XML parser hands the engine for a `<script>`
/// body: CDATA sections are literal, all other text has its entities decoded.
fn xml_script_to_js(body: &str) -> String {
    const OPEN: &str = "<![CDATA[";
    const CLOSE: &str = "]]>";
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        match body[i..].find(OPEN).map(|x| x + i) {
            None => {
                out.push_str(&decode_xml_entities(&body[i..]));
                break;
            }
            Some(start) => {
                out.push_str(&decode_xml_entities(&body[i..start]));
                let content_start = start + OPEN.len();
                match body[content_start..].find(CLOSE).map(|x| x + content_start) {
                    Some(end) => {
                        out.push_str(&body[content_start..end]);
                        i = end + CLOSE.len();
                    }
                    None => {
                        out.push_str(&body[content_start..]);
                        break;
                    }
                }
            }
        }
    }
    out
}

/// Wrap JS in a CDATA section, splitting any `]]>` across sections so it cannot
/// end the section early. The reconstituted text is identical.
fn wrap_cdata(js: &str) -> String {
    let safe = js.replace("]]>", "]]]]><![CDATA[>");
    format!("<![CDATA[{safe}]]>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{Canary, Options};
    use std::process::Command;

    fn opts() -> Options {
        Options {
            seed: Some(b"markup-test-seed".to_vec()),
            canaries: ["Scramjet", "Fracital", "Go ad-free for $1"]
                .iter()
                .map(|v| Canary {
                    value: (*v).to_string(),
                    reason: String::new(),
                    word: false,
                })
                .collect(),
            ..Options::default()
        }
    }

    fn run(kind: FileKind, src: &str) -> String {
        let o = opts();
        let name = if kind == FileKind::Svg {
            "cloak.svg"
        } else {
            "index.html"
        };
        let ctx = FileContext::new(name, kind, src, &o);
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let edits = collect_markup_edits(&ctx, &engine).unwrap();
        edits.apply(src).unwrap()
    }

    #[test]
    fn share_card_and_app_name_metas_are_neutralized() {
        let o = Options {
            canaries: vec![Canary {
                value: "powerMouse".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        };
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let src = r##"<html><head><meta property="og:site_name" content="powerMouse"><meta property="og:description" content="powerMouse proxy"><meta name="twitter:title" content="powerMouse"><meta name="application-name" content="powerMouse"><meta name="theme-color" content="#000"></head></html>"##;
        let ctx = FileContext::new(Path::new("i.html"), FileKind::Html, src, &o);
        let out = collect_markup_edits(&ctx, &engine)
            .unwrap()
            .apply(src)
            .unwrap();
        assert!(!out.contains("powerMouse"), "{out}");
        assert!(out.contains(r#"property="og:description" content="A fast, private workspace.""#));
        assert!(out.contains(r#"name="application-name" content="Workspace""#));
        assert!(
            out.contains(r##"content="#000""##),
            "an unrelated meta changed"
        );
    }

    #[test]
    fn an_unquoted_meta_value_keeps_its_tag_closed() {
        // The HTML minifier writes `content=powerMouse>`: the value must not
        // take the `>`, and the neutral text must be quoted.
        let o = Options {
            canaries: vec![Canary {
                value: "powerMouse".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        };
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let src = "<meta name=description content=powerMouse><meta property=og:title content=powerMouse><p>x";
        let ctx = FileContext::new(Path::new("i.html"), FileKind::Html, src, &o);
        let out = collect_markup_edits(&ctx, &engine)
            .unwrap()
            .apply(src)
            .unwrap();
        assert_eq!(
            out.trim_start_matches("<!-- generated by https://estro.help -->"),
            "<meta name=description content=\"A fast, private workspace.\"><meta property=og:title content=\"Workspace\"><p>x"
        );
        assert_eq!(attr_value("<a href=x>", "href"), Some(8..9));
    }

    #[test]
    fn html_title_and_meta_canaries_are_neutralized() {
        let src = r#"<html><head><title>Scramjet proxy</title><meta name="description" content="Powered by Fracital"></head><body><p>hi</p></body></html>"#;
        let out = run(FileKind::Html, src);
        assert!(out.contains("<title>Workspace</title>"));
        assert!(out.contains(r#"content="A fast, private workspace.""#));
        assert!(!out.contains("Scramjet"));
        assert!(!out.contains("Fracital"));
        assert!(out.contains(MARKER));
    }

    #[test]
    fn html_inline_script_canary_is_encrypted() {
        let src = r#"<html><head><script>var labels = {a: "Scramjet", b: "Go ad-free for $1"};</script></head></html>"#;
        let out = run(FileKind::Html, src);
        assert!(!out.contains("\"Scramjet\""));
        assert!(!out.contains("Go ad-free for $1"));
        assert!(out.contains("=(function(){"));
        assert!(out.starts_with(&format!("<!-- {MARKER} -->")));
    }

    #[test]
    fn external_script_is_left_alone() {
        let src = r#"<html><script src="app.js"></script><title>Scramjet</title></html>"#;
        let out = run(FileKind::Html, src);
        // The title canary is still neutralized, but the external script tag stays.
        assert!(out.contains(r#"<script src="app.js"></script>"#));
    }

    #[test]
    fn proxy_only_inline_script_takes_the_proxy_transform() {
        // A body with a proxy name but no canary is renamed through the proxy
        // path (M3 widening), so the proxy name does not survive verbatim.
        let o = opts();
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let src = "<html><body><script>var x = scramjet.client;</script></body></html>";
        let ctx = FileContext::new("index.html", FileKind::Html, src, &o);
        let edits = collect_markup_edits(&ctx, &engine).unwrap();
        let out = edits.apply(src).unwrap();
        assert!(!out.contains("scramjet"), "proxy name survived: {out}");
        assert!(out.contains(MARKER));
    }

    #[test]
    fn no_canary_document_is_unchanged() {
        let o = Options {
            seed: Some(b"s".to_vec()),
            canaries: vec![Canary {
                value: "Scramjet".to_string(),
                reason: String::new(),
                word: false,
            }],
            ..Options::default()
        };
        // No script and no canary: nothing to change. A JSON block and an
        // import map are not JavaScript and are left alone too.
        let clean = r#"<html><head><title>Workspace</title><script type="application/json">{"a":"plain"}</script><script type="importmap">{"imports":{"x":"/x.js"}}</script></head></html>"#;
        let ctx = FileContext::new("index.html", FileKind::Html, clean, &o);
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let edits = collect_markup_edits(&ctx, &engine).unwrap();
        assert!(edits.is_empty());
        assert_eq!(edits.apply(clean).unwrap(), clean);
    }

    /// Run one HTML page's inline scripts in node in document order, then print
    /// `expr`. Each body is run as written, so a VM chunk runs its own runtime.
    fn run_inline_scripts_in_node(html: &str, expr: &str) -> Option<String> {
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!("SKIP: node not found");
            return None;
        }
        let lower = html.to_ascii_lowercase();
        let mut js = String::new();
        for script in find_scripts(html, &lower) {
            js.push_str(&html[script.body.clone()]);
            js.push_str("\n;\n");
        }
        js.push_str(&format!("console.log(JSON.stringify({expr}));\n"));
        let dir = std::env::temp_dir().join(format!(
            "estrogen-inline-{}-{}",
            std::process::id(),
            expr.len()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("run.js");
        std::fs::write(&file, js).unwrap();
        let output = Command::new("node").arg(&file).output().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            output.status.success(),
            "node failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(String::from_utf8(output.stdout).unwrap())
    }

    #[test]
    fn an_inline_script_without_a_canary_is_protected_and_still_runs() {
        // Fracital's case: inline config globals and a value no canary names.
        let src = r#"<!doctype html><html><head><title>t</title><script>globalThis.__APP_KEY__="secretvalue";globalThis.__APP_MAP__={"Fracital":"x"};</script></head><body><p>hi</p></body></html>"#;
        let o = Options {
            seed: Some(b"inline-seed".to_vec()),
            ..Options::default()
        };
        let ctx = FileContext::new("index.html", FileKind::Html, src, &o);
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let out = collect_markup_edits(&ctx, &engine)
            .unwrap()
            .apply(src)
            .unwrap();
        for plain in ["__APP_KEY__", "secretvalue", "__APP_MAP__"] {
            assert!(!out.contains(plain), "{plain} shipped plain: {out}");
        }
        if let Some(stdout) =
            run_inline_scripts_in_node(&out, "[globalThis.__APP_KEY__, globalThis.__APP_MAP__]")
        {
            assert_eq!(stdout.trim(), r#"["secretvalue",{"Fracital":"x"}]"#);
        }
    }

    #[test]
    fn inline_vm_compiles_an_inline_script_to_the_vm_and_it_still_runs() {
        let src = r#"<html><head><script>globalThis.__APP_KEY__ = ["secret", "value"].join("");</script></head></html>"#;
        let build = |inline_vm: bool| {
            let o = Options {
                seed: Some(b"inline-seed".to_vec()),
                inline_vm,
                ..Options::default()
            };
            let ctx = FileContext::new("index.html", FileKind::Html, src, &o);
            let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
            collect_markup_edits(&ctx, &engine)
                .unwrap()
                .apply(src)
                .unwrap()
        };
        let pool = build(false);
        let vm = build(true);
        assert!(vm.len() > pool.len() * 2, "the VM runtime should dominate");
        for out in [&pool, &vm] {
            assert!(
                !out.contains("__APP_KEY__") && !out.contains("secret"),
                "{out}"
            );
            if let Some(stdout) = run_inline_scripts_in_node(out, "globalThis.__APP_KEY__") {
                assert_eq!(stdout.trim(), r#""secretvalue""#);
            }
        }
    }

    #[test]
    fn an_inline_module_script_is_protected() {
        let src = r#"<html><head><script type="module">const s = "Fracital module"; globalThis.__S__ = s;</script></head></html>"#;
        let out = run(FileKind::Html, src);
        assert!(!out.contains("Fracital module"), "{out}");
        assert!(out.contains(r#"<script type="module">"#));
    }

    #[test]
    fn an_inline_script_with_the_vm_off_takes_the_literal_pool() {
        let src = r#"<html><head><script>globalThis.__K__ = "secretvalue";</script></head></html>"#;
        let o = Options {
            seed: Some(b"inline-seed".to_vec()),
            vm: false,
            ..Options::default()
        };
        let ctx = FileContext::new("index.html", FileKind::Html, src, &o);
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let out = collect_markup_edits(&ctx, &engine)
            .unwrap()
            .apply(src)
            .unwrap();
        assert!(!out.contains("secretvalue"), "{out}");
        if let Some(stdout) = run_inline_scripts_in_node(&out, "globalThis.__K__") {
            assert_eq!(stdout.trim(), r#""secretvalue""#);
        }
    }

    #[test]
    fn a_greater_than_sign_in_a_quoted_attribute_does_not_end_the_tag() {
        // Astro's data-rules attribute holds CSS with child selectors.
        let src = r#"<script data-rules="[&quot;.q>s{x:y}&quot;]" data-x='a>b'>globalThis.__R__ = 1;</script>"#;
        let lower = src.to_ascii_lowercase();
        let scripts = find_scripts(src, &lower);
        assert_eq!(scripts.len(), 1);
        assert_eq!(&src[scripts[0].body.clone()], "globalThis.__R__ = 1;");
        let tags = find_tags(&lower, "<script");
        assert_eq!(
            &src[tags[0].clone()],
            &src[..src.find("globalThis").unwrap()]
        );
    }

    #[test]
    fn only_javascript_script_types_are_treated_as_javascript() {
        assert!(is_js_type(None));
        assert!(is_js_type(Some("")));
        assert!(is_js_type(Some("module")));
        assert!(is_js_type(Some("text/javascript; charset=utf-8")));
        assert!(!is_js_type(Some("application/json")));
        assert!(!is_js_type(Some("importmap")));
        assert!(!is_js_type(Some("application/ld+json")));
        assert!(!is_js_type(Some("text/template")));
    }

    #[test]
    fn svg_output_is_well_formed_and_cdata_wrapped() {
        let src = r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><foreignObject><script>var l = {k: "Scramjet"};</script></foreignObject></svg>"#;
        let out = run(FileKind::Svg, src);
        assert!(!out.contains("Scramjet"));
        assert!(out.contains("<![CDATA["));
        assert!(out.contains("]]>"));
        // The marker sits after the xml declaration, which stays first.
        assert!(out.starts_with(r#"<?xml version="1.0"?><!--"#));
        assert_well_formed(&out);
    }

    #[test]
    fn svg_decodes_entities_before_obfuscating() {
        // The body escapes the string with &amp; and wraps it in CDATA.
        let src = r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><script>var s = "Scramjet &amp; co";</script></svg>"#;
        let out = run(FileKind::Svg, src);
        assert!(!out.contains("Scramjet"));
        assert_well_formed(&out);
    }

    #[test]
    fn idempotent_second_run_is_a_no_op() {
        let src = r#"<html><head><title>Scramjet</title><script>var a = "Scramjet";</script></head></html>"#;
        let once = run(FileKind::Html, src);
        let o = opts();
        let ctx = FileContext::new("index.html", FileKind::Html, &once, &o);
        let engine = ProxyEngine::new(&o.proxy, &o.canaries, o.seed.as_deref()).unwrap();
        let edits = collect_markup_edits(&ctx, &engine).unwrap();
        assert!(
            edits.is_empty(),
            "a marked document must not be re-processed"
        );
    }

    #[test]
    fn wrap_cdata_splits_embedded_terminator() {
        let wrapped = wrap_cdata("a]]>b");
        assert!(wrapped.starts_with("<![CDATA["));
        assert!(wrapped.ends_with("]]>"));
        // The only full ]]> is the final terminator; the embedded one is split.
        assert_eq!(wrapped.matches("]]>").count(), 2); // the split marker + the close
        assert!(wrapped.contains("]]]]><![CDATA[>"));
    }

    #[test]
    fn xml_script_to_js_round_trips_cdata_and_entities() {
        let body = "a &amp; b<![CDATA[ c < d ]]>e &lt;";
        assert_eq!(xml_script_to_js(body), "a & b c < d e <");
    }

    #[test]
    fn a_proxy_named_inline_script_is_renamed_and_still_pooled() {
        // Bug 43: with no canary in the body, a script that names a proxy took
        // the proxy transform alone, so `"secret-wisp"` and `/wisp/i` shipped
        // as written beside the renamed `"stomp"`.
        let src = r#"<!doctype html><script>globalThis.__OUT__ = ["stomp", "secret-wisp", /wisp/i.test("WISP"), /wisp/i.source.length];</script>"#;
        let out = run(FileKind::Html, src);
        let open = out.find("<script>").unwrap() + "<script>".len();
        let close = out[open..].find("</script>").unwrap() + open;
        let js = &out[open..close];
        for plain in ["stomp", "secret-wisp", "/wisp/"] {
            assert!(!js.contains(plain), "{plain} shipped as written: {js}");
        }
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!(
                "SKIP a_proxy_named_inline_script_is_renamed_and_still_pooled: node not found"
            );
            return;
        }
        let harness = format!("{js}\nconsole.log(JSON.stringify(globalThis.__OUT__));\n");
        let dir = std::env::temp_dir().join(format!("estrogen-markup-43-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("run.js");
        std::fs::write(&file, harness).unwrap();
        let output = Command::new("node").arg(&file).output().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            output.status.success(),
            "node failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let values: Vec<serde_json::Value> = serde_json::from_str(stdout.trim()).unwrap();
        // The proxy name takes its same-length substitute; the rest keeps its
        // value. `wisp` is not in the default names, so the regex keeps it.
        assert_eq!(values[0].as_str().unwrap().len(), 5);
        assert_ne!(values[0], "stomp");
        assert_eq!(values[1], "secret-wisp");
        assert_eq!(values[2], true);
        assert_eq!(values[3], 4);
    }

    #[test]
    fn svg_inline_script_decodes_and_runs_in_node() {
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!("SKIP svg_inline_script_decodes_and_runs_in_node: node not found");
            return;
        }
        // An SVG whose inline script builds a map including a canary key, with
        // the body CDATA-wrapped as the build emits it.
        let src = r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><script><![CDATA[globalThis.__OUT__ = {label: "Scramjet", price: "Go ad-free for $1"};]]></script></svg>"#;
        let out = run(FileKind::Svg, src);
        // Extract the obfuscated script body (inside CDATA) and run it in node.
        let open = out.find("<script>").unwrap() + "<script>".len();
        let close = out[open..].find("</script>").unwrap() + open;
        let body = &out[open..close];
        let js = xml_script_to_js(body); // undo the CDATA wrap to get the JS
        let harness = format!("{js}\nconsole.log(JSON.stringify(globalThis.__OUT__));\n");
        let dir = std::env::temp_dir().join(format!("estrogen-markup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("run.js");
        std::fs::write(&file, harness).unwrap();
        let output = Command::new("node").arg(&file).output().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            output.status.success(),
            "node failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.contains("Scramjet"),
            "decoded label missing: {stdout}"
        );
        assert!(
            stdout.contains("Go ad-free for $1"),
            "decoded price missing: {stdout}"
        );
    }

    /// A small well-formedness check: tags nest and close, and no stray `<` or
    /// `]]>` sits in text (mirrors the reference's XML checker).
    fn assert_well_formed(xml: &str) {
        let mut stack: Vec<String> = Vec::new();
        let bytes = xml.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                if xml[i..].starts_with("<![CDATA[") {
                    let end = xml[i..].find("]]>").expect("unterminated CDATA") + i;
                    i = end + "]]>".len();
                    continue;
                }
                if xml[i..].starts_with("<?") {
                    let end = xml[i..].find("?>").expect("unterminated PI") + i;
                    i = end + "?>".len();
                    continue;
                }
                if xml[i..].starts_with("<!--") {
                    let end = xml[i..].find("-->").expect("unterminated comment") + i;
                    i = end + "-->".len();
                    continue;
                }
                let gt = xml[i..].find('>').expect("unterminated tag") + i;
                let inner = &xml[i + 1..gt];
                if let Some(nm) = inner.strip_prefix('/') {
                    let name = nm.trim().to_string();
                    assert_eq!(
                        stack.pop().as_deref(),
                        Some(name.as_str()),
                        "mismatched close"
                    );
                } else if !inner.ends_with('/') {
                    let name: String = inner.split([' ', '\t', '\n']).next().unwrap().to_string();
                    stack.push(name);
                }
                i = gt + 1;
            } else {
                let next = xml[i..].find('<').map(|x| x + i).unwrap_or(xml.len());
                let text = &xml[i..next];
                assert!(!text.contains("]]>"), "stray ]]> in text");
                i = next;
            }
        }
        assert!(stack.is_empty(), "unclosed tags: {stack:?}");
    }
}
