//! Opt-in HTML page injector. It copies selected frontend builds after the
//! obfuscation walk, then inserts a loader before the target page's first script.
//! The loader keeps each frontend in a same-origin iframe inside a closed shadow
//! root. The frame is a separate document, so CSS, fonts, ES modules and portal
//! targets work without rewiring another application's runtime.

use std::fs;
use std::path::{Component, Path, PathBuf};

use regex::{Captures, Regex};
use serde_json::json;
use walkdir::WalkDir;

use crate::error::{Error, Result};
use crate::options::InjectorConfig;

const GENERATED: &str = "_estrogen";
const SCRIPT_MARKER: &str = "data-estrogen-injector";
const RUNTIME: &str = include_str!("injector-runtime.js");

/// Copy the cloak frontends and insert the loader into one HTML page.
/// In check mode all sources and target markup are validated without writes.
/// If the injector is disabled, this does nothing.
pub fn inject_into_dist(dist: &Path, config: &InjectorConfig, check: bool) -> Result<()> {
    if !config.enabled {
        return Ok(());
    }
    if config.cloaks.is_empty() {
        return Err(config_error(
            dist,
            "enabled injector needs at least one cloaks input",
        ));
    }
    validate_shortcut(&config.shortcut, dist)?;
    if config.target.is_absolute()
        || !config
            .target
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        || !is_html(&config.target)
    {
        return Err(config_error(
            &config.target,
            "target must be a relative HTML path inside the output directory",
        ));
    }

    let dist_root = fs::canonicalize(dist).map_err(|e| Error::io(dist, e))?;
    let target = dist_root.join(&config.target);
    let target_real = fs::canonicalize(&target).map_err(|e| Error::io(&target, e))?;
    if !target_real.starts_with(&dist_root) {
        return Err(config_error(&target, "target escapes the output directory"));
    }
    let html = fs::read_to_string(&target).map_err(|e| Error::io(&target, e))?;
    let loader = format!(
        "<script {SCRIPT_MARKER} src=\"{}\"></script>",
        loader_src(&config.target),
    );
    let injected = insert_loader(&html, &loader, &target)?;

    // Validate all input paths before writing the target HTML. In particular,
    // reject a copy whose source would include the generated output directory.
    let generated = dist_root.join(GENERATED);
    let mut sources = Vec::with_capacity(config.cloaks.len());
    for input in &config.cloaks {
        let source = fs::canonicalize(input).map_err(|e| Error::io(input, e))?;
        if generated.starts_with(&source) || source.starts_with(&generated) {
            return Err(config_error(
                input,
                "cloak source overlaps the generated injector output",
            ));
        }
        if source.is_dir() && !source.join("index.html").is_file() {
            // A folder without an index.html is a collection of frontends.
            // Each immediate child page or build directory becomes one entry.
            let mut children = fs::read_dir(&source)
                .map_err(|e| Error::io(&source, e))?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()
                .map_err(|e| Error::io(&source, e))?;
            children.sort();
            let before = sources.len();
            for child in children {
                if child.is_dir() && child.join("index.html").is_file() {
                    sources.push((child.clone(), child.join("index.html"), true));
                } else if child.is_file() && is_html(&child) {
                    sources.push((source.clone(), child, false));
                }
            }
            if sources.len() == before {
                return Err(config_error(
                    &source,
                    "cloak folder needs index.html or immediate HTML pages/build folders",
                ));
            }
        } else {
            let (root, entry, folder) = if source.is_dir() {
                (source.clone(), source.join("index.html"), true)
            } else if is_html(&source) {
                (
                    source.parent().unwrap_or(&source).to_path_buf(),
                    source.clone(),
                    false,
                )
            } else {
                return Err(config_error(
                    input,
                    "cloak input must be a folder or an HTML file",
                ));
            };
            if !entry.is_file() {
                return Err(config_error(&entry, "cloak HTML page does not exist"));
            }
            sources.push((root, entry, folder));
        }
    }

    if check {
        return Ok(());
    }

    let cloak_root = generated.join("cloaks");
    fs::create_dir_all(&cloak_root).map_err(|e| Error::io(&cloak_root, e))?;
    let mut pages = Vec::with_capacity(sources.len());
    for (i, (root, entry, folder)) in sources.iter().enumerate() {
        let dest = cloak_root.join(i.to_string());
        // Stale assets from a changed frontend must not be left in the served
        // directory. Inputs overlapping this tree were rejected above.
        if dest.exists() {
            fs::remove_dir_all(&dest).map_err(|e| Error::io(&dest, e))?;
        }
        fs::create_dir_all(&dest).map_err(|e| Error::io(&dest, e))?;
        if *folder {
            copy_directory(root, &dest, root, Path::new(""))?;
        } else {
            copy_page_and_assets(root, entry, &dest)?;
        }
        pages.push(format!("cloaks/{i}/index.html"));
    }

    let runtime_path = generated.join("injector.js");
    let runtime_config =
        json!({"pages": pages, "shortcut": config.shortcut, "mount": config.mount});
    let runtime = RUNTIME.replace("__ESTROGEN_INJECTOR_CONFIG__", &runtime_config.to_string());
    fs::write(&runtime_path, runtime).map_err(|e| Error::io(&runtime_path, e))?;
    fs::write(&target, injected).map_err(|e| Error::io(&target, e))?;
    Ok(())
}

fn config_error(path: &Path, message: &str) -> Error {
    Error::Config {
        path: path.to_path_buf(),
        message: message.to_string(),
    }
}

fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

fn validate_shortcut(shortcut: &str, path: &Path) -> Result<()> {
    let parts: Vec<_> = shortcut
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return Err(config_error(
            path,
            "shortcut needs a modifier and a key, for example Ctrl+E",
        ));
    }
    let key = parts.last().unwrap();
    if key.len() != 1 || !key.as_bytes()[0].is_ascii_alphanumeric() {
        return Err(config_error(
            path,
            "shortcut key must be one ASCII letter or digit",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for modifier in &parts[..parts.len() - 1] {
        if !matches!(modifier.as_str(), "ctrl" | "shift" | "alt" | "meta") || !seen.insert(modifier)
        {
            return Err(config_error(
                path,
                "shortcut modifiers must be unique Ctrl, Shift, Alt or Meta",
            ));
        }
    }
    Ok(())
}

fn loader_src(target: &Path) -> String {
    let dirs = target.parent().unwrap_or(Path::new(""));
    let up = dirs
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    format!("{}_estrogen/injector.js", "../".repeat(up))
}

fn insert_loader(html: &str, loader: &str, path: &Path) -> Result<String> {
    if html.contains(SCRIPT_MARKER) {
        return Ok(html.to_string());
    }
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if html[i..].starts_with("<!--") {
            let end = html[i + 4..].find("-->").ok_or_else(|| Error::Parse {
                path: path.to_path_buf(),
                message: "unclosed HTML comment".into(),
            })?;
            i += 4 + end + 3;
            continue;
        }
        if bytes[i] == b'<' && starts_with_script_tag(&bytes[i..]) {
            // Make sure the opening tag has a closing '>' outside quotes.
            let mut quote = None;
            let mut closed = false;
            for &b in &bytes[i..] {
                match (quote, b) {
                    (Some(q), c) if q == c => quote = None,
                    (None, b'"' | b'\'') => quote = Some(b),
                    (None, b'>') => {
                        closed = true;
                        break;
                    }
                    _ => {}
                }
            }
            if !closed {
                return Err(Error::Parse {
                    path: path.to_path_buf(),
                    message: "unclosed script tag".into(),
                });
            }
            return Ok(format!("{}{}{}", &html[..i], loader, &html[i..]));
        }
        i += 1;
        while i < bytes.len() && !html.is_char_boundary(i) {
            i += 1;
        }
    }
    // A script-free HTML shell still gets the loader, before the body runs.
    let lower = html.to_ascii_lowercase();
    let at = lower
        .find("</head>")
        .or_else(|| lower.find("</body>"))
        .unwrap_or(0);
    Ok(format!("{}{}{}", &html[..at], loader, &html[at..]))
}

fn starts_with_script_tag(bytes: &[u8]) -> bool {
    bytes.len() >= 8
        && bytes[..7].eq_ignore_ascii_case(b"<script")
        && (bytes[7] == b'>' || bytes[7].is_ascii_whitespace())
}

fn copy_directory(
    source: &Path,
    dest: &Path,
    frontend_root: &Path,
    relative_prefix: &Path,
) -> Result<()> {
    for entry in WalkDir::new(source).follow_links(false).into_iter() {
        let entry = entry.map_err(|err| config_error(source, &err.to_string()))?;
        let path = entry.path();
        if entry.file_type().is_symlink() {
            return Err(config_error(path, "cloak folder cannot contain symlinks"));
        }
        let relative = path.strip_prefix(source).expect("walkdir descendant");
        let target = dest.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(|e| Error::io(&target, e))?;
        } else if !path.extension().is_some_and(|x| x == "map") {
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("html" | "htm" | "css") => {
                    let text = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
                    let rewritten = rebase_absolute_assets(
                        &text,
                        frontend_root,
                        &relative_prefix.join(relative),
                    );
                    fs::write(&target, rewritten).map_err(|e| Error::io(&target, e))?;
                }
                _ => {
                    fs::copy(path, &target).map_err(|e| Error::io(&target, e))?;
                }
            }
        }
    }
    Ok(())
}

fn copy_page_and_assets(source_root: &Path, page: &Path, dest: &Path) -> Result<()> {
    let html = fs::read_to_string(page).map_err(|e| Error::io(page, e))?;
    // A one-page input copies the page plus its local src/href/poster assets.
    // When a resource lives in an assets/ folder, copy that folder so its CSS
    // fonts, dynamic imports and additional chunks remain alongside the entry.
    let refs = Regex::new(r#"(?i)\b(?:src|href|poster)\s*=\s*(?:"([^"]+)"|'([^']+)')"#)
        .expect("static reference regex");
    for found in refs.captures_iter(&html) {
        let value = found.get(1).or_else(|| found.get(2)).unwrap().as_str();
        let url = value.split(['?', '#']).next().unwrap_or("");
        if url.is_empty() || url.starts_with("//") || url.contains(':') {
            continue;
        }
        let url = url.trim_start_matches('/');
        let ref_path = Path::new(url);
        if !ref_path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(config_error(
                page,
                "asset reference leaves the cloak page directory",
            ));
        }
        let src = source_root.join(ref_path);
        if !src.exists() {
            // Links to application routes are not static files.
            continue;
        }
        let real = fs::canonicalize(&src).map_err(|e| Error::io(&src, e))?;
        if !real.starts_with(source_root) {
            return Err(config_error(
                &src,
                "asset reference escapes the cloak directory",
            ));
        }
        let first = ref_path.components().find_map(|c| match c {
            Component::Normal(part) => Some(PathBuf::from(part)),
            _ => None,
        });
        if let Some(first) = first {
            let source = source_root.join(&first);
            let dest_file = dest.join(&first);
            if source.is_dir() {
                if !dest_file.exists() {
                    copy_directory(&source, &dest_file, source_root, &first)?;
                }
            } else if source.is_file() {
                fs::copy(&source, &dest_file).map_err(|e| Error::io(&dest_file, e))?;
            }
        }
    }
    let rewritten = rebase_absolute_assets(&html, source_root, Path::new("index.html"));
    fs::write(dest.join("index.html"), rewritten).map_err(|e| Error::io(dest, e))?;
    Ok(())
}

// Built frontends often refer to /assets/app.js in index.html. Rebase static
// references that resolve to files in the frontend, so the copied app can live
// below _estrogen/cloaks/N. Other root paths (API calls, router routes) remain
// untouched. Build tools should still use a relative public base for dynamic
// imports and runtime-generated URLs.
fn rebase_absolute_assets(text: &str, root: &Path, relative: &Path) -> String {
    let html = Regex::new(r#"(?i)\b(?:src|href|poster)\s*=\s*(?:"(/[^"]+)"|'(/[^']+)')"#)
        .expect("static HTML attribute regex");
    let css =
        Regex::new(r#"(?i)url\(\s*['"]?(/[^)'"\s]+)['"]?\s*\)"#).expect("static CSS url regex");
    let rewrite = |caps: &Captures<'_>| {
        let value = caps.get(1).or_else(|| caps.get(2)).unwrap().as_str();
        let uri_path = value.split(['?', '#']).next().unwrap_or("");
        if uri_path.starts_with("//") {
            return caps[0].to_string();
        }
        let asset_path = Path::new(uri_path.trim_start_matches('/'));
        if !asset_path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            || !root.join(asset_path).is_file()
        {
            return caps[0].to_string();
        }
        let up = relative
            .parent()
            .unwrap_or(Path::new(""))
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .count();
        let rebased = format!("{}{}", "../".repeat(up), &value[1..]);
        let rebased = if up == 0 {
            format!("./{rebased}")
        } else {
            rebased
        };
        caps[0].replacen(value, &rebased, 1)
    };
    let html_rebased = html.replace_all(text, &rewrite).into_owned();
    css.replace_all(&html_rebased, rewrite).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_before_first_real_script_and_fallback() {
        let page = Path::new("index.html");
        let a = insert_loader(
            "<html><!-- <script> --><script src='main.js'></script></html>",
            "INJECT",
            page,
        )
        .unwrap();
        assert!(!a.contains("--><script"));
        assert!(a.contains("-->INJECT<script src='main.js'>"));
        let b = insert_loader("<html><head></head><body>Hi</body></html>", "INJECT", page).unwrap();
        assert!(b.contains("<head>INJECT</head>"));
        assert!(insert_loader("<script src='broken", "INJECT", page).is_err());
        assert_eq!(
            loader_src(Path::new("a/b/index.html")),
            "../../_estrogen/injector.js"
        );
    }

    #[test]
    fn invalid_shortcuts_and_target_paths() {
        assert!(validate_shortcut("Ctrl+E", Path::new("test")).is_ok());
        assert!(validate_shortcut("Alt+Shift+Q", Path::new("test")).is_ok());
        assert!(validate_shortcut("E", Path::new("test")).is_err());
        assert!(validate_shortcut("Ctrl+Ctrl+E", Path::new("test")).is_err());
        assert!(validate_shortcut("Control+E", Path::new("test")).is_err());
    }

    #[test]
    fn writes_only_selected_html_and_frontend_assets() {
        let temp = std::env::temp_dir().join(format!("estrogen-injector-{}", std::process::id()));
        fs::remove_dir_all(&temp).ok();
        let dist = temp.join("dist");
        let frontend = temp.join("cloak app");
        fs::create_dir_all(dist.join("nested")).unwrap();
        fs::create_dir_all(frontend.join("assets")).unwrap();
        fs::write(
            dist.join("nested/index.html"),
            "<html><head><script src='main.js'></script></head></html>",
        )
        .unwrap();
        fs::write(dist.join("other.html"), "no changes").unwrap();
        fs::write(
            frontend.join("index.html"),
            "<html><script type='module' src='/assets/app.js'></script></html>",
        )
        .unwrap();
        fs::write(
            frontend.join("assets/app.js"),
            "document.body.textContent='hello'",
        )
        .unwrap();
        let conf = InjectorConfig {
            enabled: true,
            target: PathBuf::from("nested/index.html"),
            cloaks: vec![frontend.clone()],
            shortcut: "Ctrl+E".into(),
            mount: None,
        };
        inject_into_dist(&dist, &conf, true).unwrap();
        assert!(!dist.join("_estrogen").exists());
        inject_into_dist(&dist, &conf, false).unwrap();
        let html = fs::read_to_string(dist.join("nested/index.html")).unwrap();
        assert!(html.contains("data-estrogen-injector src=\"../_estrogen/injector.js\""));
        assert_eq!(html.matches(SCRIPT_MARKER).count(), 1);
        assert_eq!(
            fs::read_to_string(dist.join("other.html")).unwrap(),
            "no changes"
        );
        assert!(dist.join("_estrogen/cloaks/0/assets/app.js").exists());
        assert!(
            fs::read_to_string(dist.join("_estrogen/cloaks/0/index.html"))
                .unwrap()
                .contains("src='./assets/app.js'")
        );
        let runtime = fs::read_to_string(dist.join("_estrogen/injector.js")).unwrap();
        assert!(runtime.contains("cloaks/0/index.html"));
        inject_into_dist(&dist, &conf, false).unwrap();
        assert_eq!(
            fs::read_to_string(dist.join("nested/index.html"))
                .unwrap()
                .matches(SCRIPT_MARKER)
                .count(),
            1
        );
        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn one_page_and_missing_source() {
        let temp =
            std::env::temp_dir().join(format!("estrogen-single-cloak-{}", std::process::id()));
        fs::remove_dir_all(&temp).ok();
        let dist = temp.join("dist");
        let source = temp.join("page with spaces");
        fs::create_dir_all(&dist).unwrap();
        fs::create_dir_all(source.join("assets")).unwrap();
        fs::write(
            dist.join("index.html"),
            "<html><head></head><body></body></html>",
        )
        .unwrap();
        fs::write(source.join("other.html"), "unused").unwrap();
        fs::write(
            source.join("cover.html"),
            "<script src='assets/app.js'></script>",
        )
        .unwrap();
        fs::write(source.join("assets/app.js"), "hello").unwrap();
        let conf = InjectorConfig {
            enabled: true,
            cloaks: vec![source.join("cover.html")],
            ..Default::default()
        };
        inject_into_dist(&dist, &conf, false).unwrap();
        assert!(dist.join("_estrogen/cloaks/0/assets/app.js").exists());
        assert!(!dist.join("_estrogen/cloaks/0/other.html").exists());
        assert!(fs::read_to_string(dist.join("index.html"))
            .unwrap()
            .contains("data-estrogen-injector"));
        let bad = InjectorConfig {
            cloaks: vec![source.join("missing.html")],
            ..conf
        };
        assert!(inject_into_dist(&dist, &bad, false).is_err());
        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn collection_folder_finds_pages_and_subfolder_builds() {
        let temp = std::env::temp_dir().join(format!("estrogen-collection-{}", std::process::id()));
        fs::remove_dir_all(&temp).ok();
        let dist = temp.join("dist");
        let source = temp.join("cloaks");
        fs::create_dir_all(&dist).unwrap();
        fs::create_dir_all(source.join("app build")).unwrap();
        fs::write(dist.join("index.html"), "<html><body></body></html>").unwrap();
        fs::write(source.join("a.html"), "<html>first</html>").unwrap();
        fs::write(source.join("app build/index.html"), "<html>second</html>").unwrap();
        let conf = InjectorConfig {
            enabled: true,
            cloaks: vec![source],
            ..Default::default()
        };
        inject_into_dist(&dist, &conf, false).unwrap();
        assert_eq!(
            fs::read_to_string(dist.join("_estrogen/cloaks/0/index.html")).unwrap(),
            "<html>first</html>"
        );
        assert_eq!(
            fs::read_to_string(dist.join("_estrogen/cloaks/1/index.html")).unwrap(),
            "<html>second</html>"
        );
        assert!(fs::read_to_string(dist.join("_estrogen/injector.js"))
            .unwrap()
            .contains("cloaks/1/index.html"));
        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn css_root_asset_urls_rebase_to_local_assets() {
        let root = Path::new("/site/first");
        let result = rebase_absolute_assets(
            "body{background:url('/assets/pic.svg')} @font-face{src:url(/assets/fonts/a.woff2)}",
            root,
            Path::new("assets/main.css"),
        );
        // These assets do not exist, so external or application references
        // are left untouched rather than guessed.
        assert!(result.contains("url('/assets/pic.svg')"));
    }
}
