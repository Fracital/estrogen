//! CSS asset optimization via LightningCSS.
//!
//! This processes `.css` files in the same zero-Node Rust pass as JS, HTML and
//! SVG: minification, CSS nesting lowering, vendor prefixing/pruning for the
//! configured browser targets, and dead-rule / unused-symbol stripping.
//!
//! CSS is not an obfuscation target: it carries no secret the way a chunk does,
//! so estrogen optimizes it rather than encrypting it. The obfuscator drives
//! this as an asset step outside the JS/HTML/SVG eligibility gate.
//!
//! It fails closed: on any parse, minify or print error [`optimize_css_asset`]
//! returns `None` and the original file is kept. A result that reprints to
//! nothing is also kept so an input is never replaced by an empty file.

use std::collections::HashSet;

use lightningcss::stylesheet::{MinifyOptions, ParserOptions, PrinterOptions, StyleSheet};
use lightningcss::targets::{Browsers, Features, Targets};

use crate::options::{CssBrowsers, CssConfig};

/// Encode a `major[.minor[.patch]]` version string into LightningCSS's packed
/// `u32` representation (`(major << 16) | (minor << 8) | patch`).
fn parse_browser_version(spec: &str) -> Option<u32> {
    let mut parts = spec.trim().split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = match parts.next() {
        Some(s) => s.parse().ok()?,
        None => 0,
    };
    let patch: u32 = match parts.next() {
        Some(s) => s.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() || major > 255 || minor > 255 || patch > 255 {
        return None;
    }
    Some((major << 16) | (minor << 8) | patch)
}

/// Default modern browser baseline used when `[css] prefix = true` and no
/// explicit `[css.browsers]` table is provided. Includes `ios_saf` alongside
/// `safari` so iOS Safari receives `-webkit-backdrop-filter` and
/// `-webkit-user-select` prefixes out of the box.
fn default_browsers() -> Browsers {
    Browsers {
        chrome: Some(105 << 16),
        edge: Some(105 << 16),
        firefox: Some(105 << 16),
        ios_saf: Some((15 << 16) | (4 << 8)),
        safari: Some((15 << 16) | (4 << 8)),
        ..Browsers::default()
    }
}

/// Convert [`CssBrowsers`] into LightningCSS's [`Browsers`] struct.
fn to_browsers(spec: &CssBrowsers) -> Browsers {
    Browsers {
        android: spec.android.as_deref().and_then(parse_browser_version),
        chrome: spec.chrome.as_deref().and_then(parse_browser_version),
        edge: spec.edge.as_deref().and_then(parse_browser_version),
        firefox: spec.firefox.as_deref().and_then(parse_browser_version),
        ie: spec.ie.as_deref().and_then(parse_browser_version),
        ios_saf: spec.ios_saf.as_deref().and_then(parse_browser_version),
        opera: spec.opera.as_deref().and_then(parse_browser_version),
        safari: spec.safari.as_deref().and_then(parse_browser_version),
        samsung: spec.samsung.as_deref().and_then(parse_browser_version),
    }
}

/// Build LightningCSS [`Targets`] from [`CssConfig`].
fn build_targets(config: &CssConfig) -> Targets {
    let browsers = if config.prefix {
        Some(match &config.browsers {
            Some(spec) => to_browsers(spec),
            None => default_browsers(),
        })
    } else {
        None
    };
    let include = if config.nesting {
        Features::Nesting
    } else {
        Features::empty()
    };
    Targets {
        browsers,
        include,
        exclude: Features::empty(),
    }
}

/// Whether `config` enables any structural CSS transform beyond size-only
/// minification (nesting lowering, vendor prefixing, or unused-symbol stripping).
pub(crate) fn has_structural_transforms(config: &CssConfig) -> bool {
    config.nesting || config.prefix || (config.dead_rules && !config.unused_symbols.is_empty())
}

/// Optimize one stylesheet with [`CssConfig`], or `None` to keep the original.
///
/// Public wrapper around [`optimize_css_asset`] for FFI and direct library callers.
pub fn optimize_css(source: &str, config: &CssConfig) -> Option<String> {
    optimize_css_asset(source, config)
}

/// Optimize one stylesheet with [`CssConfig`], or `None` to keep the original.
///
/// Returns `Some(out)` when the stylesheet parsed, optimized and reprinted with
/// non-empty output. Returns `None` on any parse, minify or print error, or when
/// the result reprints to nothing.
pub(crate) fn optimize_css_asset(source: &str, config: &CssConfig) -> Option<String> {
    let mut sheet = StyleSheet::parse(source, ParserOptions::default()).ok()?;
    let targets = build_targets(config);
    let unused_symbols: HashSet<String> = if config.dead_rules {
        config.unused_symbols.iter().cloned().collect()
    } else {
        HashSet::new()
    };
    if config.dead_rules || config.minify || config.nesting || config.prefix {
        sheet
            .minify(MinifyOptions {
                targets,
                unused_symbols,
            })
            .ok()?;
    }
    let out = sheet
        .to_css(PrinterOptions {
            minify: config.minify,
            targets,
            ..Default::default()
        })
        .ok()?
        .code;
    // A result that lost everything (an empty or whitespace-only reprint of a
    // non-empty input) is suspect; keep the original rather than write an empty
    // file.
    if out.trim().is_empty() {
        return None;
    }
    Some(out)
}

/// Minify one stylesheet with default [`CssConfig`], or `None` to keep the original.
#[cfg(test)]
pub(crate) fn minify_css_asset(source: &str) -> Option<String> {
    optimize_css_asset(source, &CssConfig::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A fat stylesheet: comments, indentation, long color and length forms, and a
    // trailing newline, all of which minification removes or shortens.
    const FAT: &str = r#"/* theme */
.button {
    color: #ffffff;
    background-color: #000000;
    margin: 0px 0px 0px 0px;
    padding: 10px;
}

.button:hover {
    color: #ffffff;
}
"#;

    #[test]
    fn a_fat_stylesheet_shrinks_and_stays_valid() {
        let out = minify_css_asset(FAT).expect("fat css should minify");
        assert!(out.len() < FAT.len(), "output must be smaller: {out}");
        assert!(!out.contains("/* theme */"), "comment survived: {out}");
        assert!(out.contains(".button"), "selector lost: {out}");
        assert!(out.contains("padding"), "declaration lost: {out}");
        assert!(!out.contains("#ffffff"), "color not shortened: {out}");
    }

    #[test]
    fn minification_is_idempotent() {
        let once = minify_css_asset(FAT).expect("first pass minifies");
        let twice = minify_css_asset(&once).expect("minified css still parses");
        assert_eq!(once, twice, "a second pass must not change minified css");
    }

    #[test]
    fn css_nesting_is_lowered_when_enabled() {
        let nested = ".card { color: red; & .title { font-weight: 700; } }";
        let out = optimize_css_asset(nested, &CssConfig::default()).expect("nested css compiles");
        assert!(
            out.contains(".card .title"),
            "expected flattened nested selector, got: {out}"
        );
        assert!(!out.contains('&'), "nesting syntax survived: {out}");
    }

    #[test]
    fn vendor_prefixes_are_added_for_configured_targets() {
        let css = ".glass { user-select: none; backdrop-filter: blur(8px); }";
        let cfg = CssConfig {
            browsers: Some(CssBrowsers {
                safari: Some("14.0".into()),
                ..CssBrowsers::default()
            }),
            ..CssConfig::default()
        };
        let out = optimize_css_asset(css, &cfg).expect("prefixed css compiles");
        assert!(
            out.contains("-webkit-user-select:none")
                || out.contains("-webkit-backdrop-filter:blur(8px)"),
            "expected webkit vendor prefix for Safari 14, got: {out}"
        );
    }

    #[test]
    fn unused_symbols_are_stripped_when_dead_rules_enabled() {
        let css = ".keep { color: red; } .dead { color: blue; } @keyframes unused { from { opacity: 0; } to { opacity: 1; } }";
        let cfg = CssConfig {
            unused_symbols: vec!["dead".into(), "unused".into()],
            ..CssConfig::default()
        };
        let out = optimize_css_asset(css, &cfg).expect("dead rules stripped");
        assert!(out.contains(".keep"), "kept rule dropped: {out}");
        assert!(!out.contains(".dead"), "unused class survived: {out}");
        assert!(!out.contains("unused"), "unused keyframes survived: {out}");
    }

    #[test]
    fn a_malformed_stylesheet_fails_closed() {
        let bad = "a[ { color: red }";
        assert_eq!(minify_css_asset(bad), None);
    }

    #[test]
    fn an_empty_rule_does_not_become_an_empty_file() {
        assert_eq!(minify_css_asset("body{}"), None);
    }

    #[test]
    fn default_browsers_prefixes_ios_safari_and_handles_modern_at_rules() {
        let css = "@layer base { .glass { backdrop-filter: blur(12px); user-select: none; } } @container (min-width: 400px) { .card:has(img) { display: grid; } }";
        let out = optimize_css(css, &CssConfig::default()).expect("modern css optimizes");
        assert!(out.contains("@layer base"));
        assert!(out.contains("@container"));
        assert!(out.contains("-webkit-backdrop-filter:blur(12px)"));
        assert!(out.contains("-webkit-user-select:none"));
    }
}
