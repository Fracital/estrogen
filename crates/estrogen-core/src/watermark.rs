//! Output headers. Recognize the comment estrogen emits, not a package name
//! that happens to occur in a string or an import.

use std::borrow::Cow;
use std::sync::RwLock;

use crate::format::MARKER;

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

/// Swap estrogen's default header comments for the site's marker, or drop them
/// when the marker is empty. `None` keeps the default. Only the exact comments
/// estrogen emits are touched, in JS (`/* ... */`) and markup (`<!-- ... -->`),
/// including the ones inside protected inline scripts.
pub(crate) fn apply_marker<'a>(text: &'a str, marker: Option<&str>) -> Cow<'a, str> {
    let Some(marker) = marker else {
        return Cow::Borrowed(text);
    };
    let js = format!("/* {MARKER} */");
    let markup = format!("<!-- {MARKER} -->");
    if !text.contains(&js) && !text.contains(&markup) {
        return Cow::Borrowed(text);
    }
    let marker = marker.trim();
    let (js_to, markup_to) = if marker.is_empty() {
        (String::new(), String::new())
    } else {
        (format!("/* {marker} */"), format!("<!-- {marker} -->"))
    };
    Cow::Owned(text.replace(&js, &js_to).replace(&markup, &markup_to))
}

/// Rewrite the legacy `__FRX_OBF__` header comments in a file estrogen
/// skips as already obfuscated to estrogen's own header, which
/// [`apply_marker`] then turns into the site marker or drops. The legacy
/// header names the tool that wrote it, so it must not ship. Only header
/// positions are touched: the first comment of a JS file or a page (after a
/// BOM, a shebang or an XML declaration) and the first comment of an inline
/// `<script>` body, never the marker text inside a string. `None` when the
/// file has none.
pub(crate) fn rewrite_legacy_headers(text: &str, kind: crate::walk::FileKind) -> Option<String> {
    use crate::walk::FileKind;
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

pub(crate) fn marked_js(source: &str) -> bool {
    source[js_start(source)..]
        .trim_start()
        .strip_prefix("/*")
        .and_then(|s| s.split_once("*/"))
        .is_some_and(|(body, _)| matches_header(body))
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
    source[markup_start(source, svg)..]
        .trim_start()
        .strip_prefix("<!--")
        .and_then(|s| s.split_once("-->"))
        .is_some_and(|(body, _)| matches_header(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_headers_are_rewritten_only_where_they_are_headers() {
        use crate::walk::FileKind;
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
}
