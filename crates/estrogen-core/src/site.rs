//! Site structure auto-detection, precompression sidecars, versioned release
//! swaps, and unified build manifest emission for holyWisp's prebake pipeline.
//!
//! [`BuildManifest`] extends the vendor manifest (`stamp` + `files`) with the
//! metadata holyWisp needs to mount and hot-swap a prebaked site with zero
//! manual Nginx/OpenResty rules: detected framework type (`astro`, `vite-spa`,
//! `static`), build timestamp and generation ID, immutable release root, hashed
//! immutable asset prefixes, clean-URL routes, SPA fallback, 404 page, and
//! per-asset SHA-256 hashes, deterministic weak ETags, content types, and
//! `.zst`/`.br`/`.gz` sidecar sizes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Serialize;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::error::{Error, Result};
use crate::options::{SiteConfig, SiteFramework, DEFAULT_VENDOR_MANIFEST};

/// Current schema version of [`BuildManifest`].
pub const MANIFEST_VERSION: u32 = 1;

/// Number of versioned release directories retained under `<out_dir>/releases/`
/// so in-flight `sendfile()` descriptors and workers never hit ENOENT.
pub const KEEP_RELEASES: usize = 2;

/// Minimum file size in bytes eligible for precompression. Smaller files rarely
/// shrink enough to justify a sidecar.
#[cfg(not(target_arch = "wasm32"))]
const MIN_PRECOMPRESS_BYTES: usize = 256;

/// Extensions eligible for `.zst`, `.br`, and `.gz` precompression sidecars.
#[cfg(not(target_arch = "wasm32"))]
const COMPRESSIBLE_EXTS: &[&str] = &[
    "html",
    "htm",
    "js",
    "mjs",
    "cjs",
    "css",
    "svg",
    "json",
    "xml",
    "txt",
    "wasm",
    "ico",
    "webmanifest",
    "csv",
    "md",
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Current Unix epoch time in seconds.
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A clean-URL route mapped to its HTML file relative to the output root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SiteRoute {
    /// Clean URL path (for example `"/"` or `"/about"`).
    pub path: String,
    /// Relative path to the HTML file under the output root (for example `"about/index.html"`).
    pub file: String,
}

/// Metadata for a precompressed `.zst`, `.br`, or `.gz` sidecar file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SidecarMeta {
    /// Relative path to the sidecar file under the output root.
    pub path: String,
    /// Compressed byte size.
    pub size: u64,
}

/// Content hash, ETag, MIME type, size, immutability, and precompressed
/// sidecars for one served asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetMeta {
    /// Lowercase hex SHA-256 digest of the uncompressed served file.
    pub sha256: String,
    /// Deterministic weak ETag derived from the content hash (`W/"<sha256[0..16]>"`).
    pub etag: String,
    /// Resolved MIME content type for manifest-served responses.
    pub content_type: String,
    /// Uncompressed byte size.
    pub size: u64,
    /// True when the asset is content-hashed and safe for immutable caching.
    /// Service workers and HTML files are never marked immutable.
    pub immutable: bool,
    /// Zstd (`.zst`) sidecar metadata, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zst: Option<SidecarMeta>,
    /// Brotli (`.br`) sidecar metadata, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub br: Option<SidecarMeta>,
    /// Gzip (`.gz`) sidecar metadata, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gz: Option<SidecarMeta>,
}

/// Unified build manifest emitted by `estrogen build` (`--manifest <path>`).
///
/// Keeps `stamp` and `files` at the top level for backward compatibility with
/// existing vendor-manifest readers while adding full site routing, generation
/// tracking, and asset metadata for holyWisp.
#[derive(Debug, Clone, Serialize)]
pub struct BuildManifest {
    /// Schema version (currently `1`).
    pub version: u32,
    /// Unix epoch seconds when this build was emitted.
    pub built_at: u64,
    /// Unique build generation identifier (`<stamp>-<built_at>`), used by
    /// holyWisp's L1 asset cache to detect a new generation in O(1).
    pub build_id: String,
    /// Per-build vendor stamp.
    pub stamp: String,
    /// Public path to served path map for vendored files, relative to root.
    pub files: BTreeMap<String, String>,
    /// Detected or configured framework layout (`"astro"`, `"vite-spa"`, `"static"`).
    pub framework: SiteFramework,
    /// Immutable output root path where the prebaked site is served from.
    pub root: String,
    /// Hashed immutable asset directory prefixes (for example `["_astro/"]`, `["assets/"]`).
    pub immutable_prefixes: Vec<String>,
    /// Clean-URL routes mapped to their HTML files.
    pub routes: Vec<SiteRoute>,
    /// SPA fallback HTML file relative to `root`, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spa_fallback: Option<String>,
    /// Custom 404 HTML file relative to `root`, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_found: Option<String>,
    /// Served assets indexed by relative forward-slash path.
    pub assets: BTreeMap<String, AssetMeta>,
}

/// Parameters for [`BuildManifest::inspect`].
pub struct InspectParams<'a> {
    /// Directory containing the built files to inspect.
    pub dist: &'a Path,
    /// Root path recorded in `manifest.root` (the immutable release dir for `--out-dir`).
    pub display_root: &'a Path,
    /// Per-build vendor stamp.
    pub stamp: &'a str,
    /// Unix epoch seconds when the build was produced.
    pub built_at: u64,
    /// Build generation identifier (`<stamp>-<built_at>`).
    pub build_id: &'a str,
    /// Vendored public-to-served path map.
    pub vendor_files: BTreeMap<String, String>,
    /// Optional `[site]` overrides from `estrogen.toml`.
    pub site_cfg: &'a SiteConfig,
    /// Relative path of the manifest file if written inside `dist`.
    pub exclude_rel: Option<&'a str>,
    /// Relative path of the injector overlay directory, if enabled.
    pub injector_dir: Option<&'a str>,
}

impl BuildManifest {
    /// Inspect `dist` and assemble the unified manifest.
    pub fn inspect(params: InspectParams<'_>) -> Result<Self> {
        let dist = params.dist;
        let site_cfg = params.site_cfg;
        let immutable_globs = compile_globs(&site_cfg.immutable_globs)?;

        let mut all_files: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
        for entry in WalkDir::new(dist).sort_by_file_name() {
            let entry = entry.map_err(|e| Error::io(dist, e.into()))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = rel_to(dist, entry.path());
            if params.exclude_rel == Some(rel.as_str()) || is_excluded_asset(&rel) {
                continue;
            }
            let size = entry
                .metadata()
                .map_err(|e| Error::io(entry.path(), e.into()))?
                .len();
            all_files.insert(rel, (entry.into_path(), size));
        }

        // Separate primary served files from `.zst`/`.br`/`.gz` precompressed sidecars.
        let mut primary_files: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
        let mut sidecar_sizes: BTreeMap<String, u64> = BTreeMap::new();
        for (rel, (path, size)) in &all_files {
            if is_sidecar(rel) {
                sidecar_sizes.insert(rel.clone(), *size);
            } else {
                primary_files.insert(rel.clone(), (path.clone(), *size));
            }
        }

        let has_astro_dir = primary_files.keys().any(|p| p.starts_with("_astro/"));
        let has_assets_dir = primary_files.keys().any(|p| p.starts_with("assets/"));
        let has_hashed_assets = primary_files
            .keys()
            .any(|p| p.starts_with("assets/") && looks_hashed_filename(p));

        let not_found = site_cfg.not_found.clone().or_else(|| {
            if primary_files.contains_key("404.html") {
                Some("404.html".to_string())
            } else if primary_files.contains_key("404/index.html") {
                Some("404/index.html".to_string())
            } else {
                None
            }
        });

        let routes = collect_routes(&primary_files, not_found.as_deref(), params.injector_dir);

        let framework = site_cfg.framework.unwrap_or_else(|| {
            detect_framework(&primary_files, has_astro_dir, has_assets_dir, routes.len())
        });

        let mut prefix_set: BTreeSet<String> = BTreeSet::new();
        if has_astro_dir {
            prefix_set.insert("_astro/".to_string());
        }
        if has_assets_dir && (framework == SiteFramework::ViteSpa || has_hashed_assets) {
            prefix_set.insert("assets/".to_string());
        }
        for p in &site_cfg.immutable_prefixes {
            let trimmed = p.trim_start_matches('/');
            if !trimmed.is_empty() {
                if trimmed.ends_with('/') {
                    prefix_set.insert(trimmed.to_string());
                } else {
                    prefix_set.insert(format!("{trimmed}/"));
                }
            }
        }
        let immutable_prefixes: Vec<String> = prefix_set.into_iter().collect();

        // `[site] spa_fallback = "none"` or `""` explicitly disables SPA fallback
        // for hybrid/SSR apps (for example Fracital or Abstract v2) so holyWisp
        // routes `/` to the app backend instead of serving a static fallback.
        let spa_fallback = match site_cfg.spa_fallback.as_deref() {
            Some(s) if s.is_empty() || s.eq_ignore_ascii_case("none") => None,
            Some(s) => Some(s.to_string()),
            None => {
                if framework == SiteFramework::ViteSpa {
                    if primary_files.contains_key("index.html") {
                        Some("index.html".to_string())
                    } else if primary_files.contains_key("200.html") {
                        Some("200.html".to_string())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };

        let mut assets = BTreeMap::new();
        for (rel, (path, size)) in &primary_files {
            let bytes = fs::read(path).map_err(|e| Error::io(path, e))?;
            let sha256 = sha256_hex(&bytes);
            let etag = format!("W/\"{}\"", &sha256[..16]);
            let content_type = content_type_for(rel).to_string();
            let immutable = is_immutable_asset(rel, &immutable_prefixes, &immutable_globs);
            let zst_path = format!("{rel}.zst");
            let br_path = format!("{rel}.br");
            let gz_path = format!("{rel}.gz");
            let zst = sidecar_sizes.get(&zst_path).map(|&s| SidecarMeta {
                path: zst_path,
                size: s,
            });
            let br = sidecar_sizes.get(&br_path).map(|&s| SidecarMeta {
                path: br_path,
                size: s,
            });
            let gz = sidecar_sizes.get(&gz_path).map(|&s| SidecarMeta {
                path: gz_path,
                size: s,
            });
            assets.insert(
                rel.clone(),
                AssetMeta {
                    sha256,
                    etag,
                    content_type,
                    size: *size,
                    immutable,
                    zst,
                    br,
                    gz,
                },
            );
        }

        let root_str = fs::canonicalize(params.display_root)
            .unwrap_or_else(|_| params.display_root.to_path_buf())
            .to_string_lossy()
            .replace('\\', "/");

        Ok(BuildManifest {
            version: MANIFEST_VERSION,
            built_at: params.built_at,
            build_id: params.build_id.to_string(),
            stamp: params.stamp.to_string(),
            files: params.vendor_files,
            framework,
            root: root_str,
            immutable_prefixes,
            routes,
            spa_fallback,
            not_found,
            assets,
        })
    }

    /// Serialize to pretty JSON with a trailing newline.
    pub fn to_json(&self) -> Result<String> {
        let mut json = serde_json::to_string_pretty(self).map_err(|e| Error::Config {
            path: PathBuf::from(DEFAULT_VENDOR_MANIFEST),
            message: format!("could not serialize the build manifest: {e}"),
        })?;
        json.push('\n');
        Ok(json)
    }

    /// Atomically write the manifest to `target` (write sibling temp + rename).
    pub fn write_atomic(&self, target: &Path) -> Result<()> {
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
        }
        let json = self.to_json()?;
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("manifest.json");
        let tmp = target.with_file_name(format!(".{name}.tmp-{}-{seq}", std::process::id()));
        fs::write(&tmp, json).map_err(|e| Error::io(&tmp, e))?;
        if let Err(e) = fs::rename(&tmp, target) {
            let _ = fs::remove_file(&tmp);
            return Err(Error::io(target, e));
        }
        Ok(())
    }
}

/// Compile user-configured `[site].immutable_globs`.
fn compile_globs(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern).map_err(|e| Error::Config {
            path: PathBuf::from("[site].immutable_globs"),
            message: format!("invalid glob {pattern:?}: {e}"),
        })?;
        builder.add(glob);
    }
    builder.build().map_err(|e| Error::Config {
        path: PathBuf::from("[site].immutable_globs"),
        message: e.to_string(),
    })
}

/// True when `rel` is a non-served build artifact that must never be indexed
/// in the manifest or precompressed (`*.map`, `*.d.ts`, `.env*`).
pub fn is_excluded_asset(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".map") || lower.ends_with(".d.ts") {
        return true;
    }
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    name == ".env" || name.starts_with(".env.")
}

/// True when `rel` must never be marked `immutable: true` (HTML documents and
/// service worker entrypoints such as `sw.js` or `vendor/ctl.sw.js`).
fn is_never_immutable(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    lower.ends_with(".html")
        || lower.ends_with(".htm")
        || name == "sw.js"
        || name.ends_with(".sw.js")
        || name == "service-worker.js"
}

/// Decide whether a served asset is safe to mark `immutable: true`.
fn is_immutable_asset(rel: &str, prefixes: &[String], globs: &GlobSet) -> bool {
    if is_never_immutable(rel) {
        return false;
    }
    if prefixes.iter().any(|p| rel.starts_with(p)) {
        return true;
    }
    if globs.is_match(rel) {
        return true;
    }
    // Stamped/hashed vendor files (for example `vendor/scram/rt.1a2b3c4d.js`).
    rel.starts_with("vendor/") && looks_hashed_filename(rel)
}

/// Map a relative asset path to its HTTP `Content-Type` header value.
pub fn content_type_for(rel: &str) -> &'static str {
    let ext = rel
        .rsplit('/')
        .next()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") | Some("cjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("xml") => "application/xml; charset=utf-8",
        Some("txt") | Some("md") => "text/plain; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Detect framework layout from the files under `dist`.
fn detect_framework(
    primary_files: &BTreeMap<String, (PathBuf, u64)>,
    has_astro_dir: bool,
    has_assets_dir: bool,
    route_count: usize,
) -> SiteFramework {
    if has_astro_dir {
        return SiteFramework::Astro;
    }
    if let Some((index_path, _)) = primary_files.get("index.html") {
        let index_html = fs::read_to_string(index_path).unwrap_or_default();
        if index_html.contains("/_astro/") || index_html.contains("data-astro-") {
            return SiteFramework::Astro;
        }
        if route_count <= 1
            && (has_assets_dir
                || index_html.contains("/assets/")
                || index_html.contains("./assets/"))
        {
            return SiteFramework::ViteSpa;
        }
    }
    SiteFramework::Static
}

/// Collect clean-URL routes from all HTML files in `primary_files`.
fn collect_routes(
    primary_files: &BTreeMap<String, (PathBuf, u64)>,
    not_found: Option<&str>,
    injector_dir: Option<&str>,
) -> Vec<SiteRoute> {
    let mut by_path: BTreeMap<String, String> = BTreeMap::new();
    let injector_prefix = injector_dir.map(|d| format!("{}/", d.trim_matches('/')));

    // Pass 1: index.html files take precedence for directory clean URLs.
    for rel in primary_files.keys() {
        if not_found == Some(rel.as_str()) {
            continue;
        }
        if let Some(ref pfx) = injector_prefix {
            if rel.starts_with(pfx) {
                continue;
            }
        }
        if rel == "index.html" {
            by_path.insert("/".to_string(), rel.clone());
        } else if let Some(dir) = rel.strip_suffix("/index.html") {
            by_path.insert(format!("/{dir}"), rel.clone());
        }
    }

    // Pass 2: standalone *.html files (for example about.html -> /about).
    for rel in primary_files.keys() {
        if not_found == Some(rel.as_str())
            || rel == "index.html"
            || rel == "200.html"
            || rel.ends_with("/index.html")
        {
            continue;
        }
        if let Some(ref pfx) = injector_prefix {
            if rel.starts_with(pfx) {
                continue;
            }
        }
        if let Some(stem) = rel.strip_suffix(".html") {
            let route = format!("/{stem}");
            by_path.entry(route).or_insert_with(|| rel.clone());
        }
    }

    by_path
        .into_iter()
        .map(|(path, file)| SiteRoute { path, file })
        .collect()
}

/// True when `rel` is a `.zst`, `.br`, or `.gz` precompressed sidecar.
fn is_sidecar(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".zst") || lower.ends_with(".br") || lower.ends_with(".gz")
}

/// Heuristic for Vite/Rollup/stamped filenames like `index-AbCd1234.js` or
/// `runtime.1a2b3c4d.js`.
fn looks_hashed_filename(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let Some((stem, _ext)) = name.rsplit_once('.') else {
        return false;
    };
    let tail = stem
        .rsplit_once('-')
        .or_else(|| stem.rsplit_once('.'))
        .map(|(_, t)| t);
    match tail {
        Some(t) if t.len() >= 6 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
            t.bytes().any(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

fn rel_to(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Emit `.zst` (Zstd), `.br` (Brotli), and `.gz` (gzip) sidecars next to
/// compressible served files under `root` in parallel. Skips files smaller than
/// 256 bytes and skips any sidecar whose compressed size is >= 95% of the
/// original size.
#[cfg(not(target_arch = "wasm32"))]
pub fn precompress_dir(root: &Path, jobs: usize, exclude_rel: Option<&str>) -> Result<usize> {
    use std::io::Write;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use rayon::prelude::*;
    use rayon::ThreadPoolBuilder;

    let mut targets: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(root).sort_by_file_name() {
        let entry = entry.map_err(|e| Error::io(root, e.into()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.into_path();
        let rel = rel_to(root, &path);
        if exclude_rel == Some(rel.as_str()) || is_sidecar(&rel) || is_excluded_asset(&rel) {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if !ext
            .as_deref()
            .is_some_and(|e| COMPRESSIBLE_EXTS.contains(&e))
        {
            continue;
        }
        targets.push(path);
    }

    let pool = ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
        .map_err(|e| Error::Config {
            path: PathBuf::from("<precompress>"),
            message: format!("could not start precompression pool: {e}"),
        })?;

    let results: Vec<Result<usize>> = pool.install(|| {
        targets
            .par_iter()
            .map(|path| {
                let raw = fs::read(path).map_err(|e| Error::io(path, e))?;
                if raw.len() < MIN_PRECOMPRESS_BYTES {
                    return Ok(0);
                }
                let mut written = 0usize;

                // Zstd level 9: fast decompression and strong ratio for Chrome/Firefox/Edge.
                let zst_buf = zstd::bulk::compress(&raw, 9).map_err(|e| Error::io(path, e))?;
                let zst_path = append_ext(path, ".zst");
                if worth_keeping(zst_buf.len(), raw.len()) {
                    fs::write(&zst_path, &zst_buf).map_err(|e| Error::io(&zst_path, e))?;
                    written += 1;
                } else {
                    let _ = fs::remove_file(&zst_path);
                }

                // Brotli quality 6, lgwin 22: fast parallel prebake for Safari + modern browsers.
                let mut br_buf = Vec::new();
                {
                    let mut writer = brotli::CompressorWriter::new(&mut br_buf, 4096, 6, 22);
                    writer.write_all(&raw).map_err(|e| Error::io(path, e))?;
                }
                let br_path = append_ext(path, ".br");
                if worth_keeping(br_buf.len(), raw.len()) {
                    fs::write(&br_path, &br_buf).map_err(|e| Error::io(&br_path, e))?;
                    written += 1;
                } else {
                    let _ = fs::remove_file(&br_path);
                }

                // Gzip best compression.
                let mut gz_encoder = GzEncoder::new(Vec::new(), Compression::best());
                gz_encoder.write_all(&raw).map_err(|e| Error::io(path, e))?;
                let gz_buf = gz_encoder.finish().map_err(|e| Error::io(path, e))?;
                let gz_path = append_ext(path, ".gz");
                if worth_keeping(gz_buf.len(), raw.len()) {
                    fs::write(&gz_path, &gz_buf).map_err(|e| Error::io(&gz_path, e))?;
                    written += 1;
                } else {
                    let _ = fs::remove_file(&gz_path);
                }

                Ok(written)
            })
            .collect()
    });

    let mut total = 0usize;
    for r in results {
        total += r?;
    }
    Ok(total)
}

/// On wasm32 precompression is not built.
#[cfg(target_arch = "wasm32")]
pub fn precompress_dir(_root: &Path, _jobs: usize, _exclude_rel: Option<&str>) -> Result<usize> {
    Ok(0)
}

/// Keep a compressed sidecar only when it achieves at least 5% savings
/// (`compressed < 95% of raw`).
#[cfg(not(target_arch = "wasm32"))]
fn worth_keeping(compressed_len: usize, raw_len: usize) -> bool {
    compressed_len.saturating_mul(100) < raw_len.saturating_mul(95)
}

#[cfg(not(target_arch = "wasm32"))]
fn append_ext(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Create a fresh immutable versioned release directory under
/// `<out_dir>/releases/<build_id>` and return `(release_dir, build_id)`.
pub fn create_release_dir(out_dir: &Path, stamp: &str, built_at: u64) -> Result<(PathBuf, String)> {
    let releases_dir = out_dir.join("releases");
    fs::create_dir_all(&releases_dir).map_err(|e| Error::io(&releases_dir, e))?;
    let base_id = format!("{stamp}-{built_at}");
    let mut candidate = releases_dir.join(&base_id);
    let mut build_id = base_id;
    while candidate.exists() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        build_id = format!("{stamp}-{built_at}-{seq}");
        candidate = releases_dir.join(&build_id);
    }
    fs::create_dir_all(&candidate).map_err(|e| Error::io(&candidate, e))?;
    Ok((candidate, build_id))
}

/// Recursively copy `src` into `dst`. Fails if `dst` is inside `src`.
pub fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    let canon_src = fs::canonicalize(src).map_err(|e| Error::io(src, e))?;
    let canon_dst = fs::canonicalize(dst).map_err(|e| Error::io(dst, e))?;
    if canon_dst.starts_with(&canon_src) {
        return Err(Error::Config {
            path: dst.to_path_buf(),
            message: "output directory cannot be inside the input directory".to_string(),
        });
    }
    for entry in WalkDir::new(src).sort_by_file_name() {
        let entry = entry.map_err(|e| Error::io(src, e.into()))?;
        let rel = entry.path().strip_prefix(src).unwrap_or(entry.path());
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(|e| Error::io(&target, e))?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
            fs::copy(entry.path(), &target).map_err(|e| Error::io(&target, e))?;
        }
    }
    Ok(())
}

/// Atomically flip `<out_dir>/current` to point at `releases/<build_id>`.
///
/// On Unix, creates a sibling temporary symlink `.current.tmp.<pid>.<seq>` and
/// atomically renames it over `current` so concurrent readers never observe
/// ENOENT. On non-Unix platforms, falls back to swapping `<out_dir>/current`.
#[cfg(unix)]
pub fn flip_current_symlink(out_dir: &Path, build_id: &str) -> Result<()> {
    use std::os::unix::fs::symlink;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_link = out_dir.join(format!(".current.tmp.{}.{seq}", std::process::id()));
    let current = out_dir.join("current");
    let target = Path::new("releases").join(build_id);
    symlink(&target, &tmp_link).map_err(|e| Error::io(&tmp_link, e))?;
    if let Err(err) = fs::rename(&tmp_link, &current) {
        let _ = fs::remove_file(&tmp_link);
        return Err(Error::io(&current, err));
    }
    Ok(())
}

/// Non-Unix fallback for [`flip_current_symlink`].
#[cfg(not(unix))]
pub fn flip_current_symlink(out_dir: &Path, build_id: &str) -> Result<()> {
    let release_dir = out_dir.join("releases").join(build_id);
    let current = out_dir.join("current");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = out_dir.join(format!(".current.tmp.{}.{seq}", std::process::id()));
    fs::create_dir_all(&tmp).map_err(|e| Error::io(&tmp, e))?;
    copy_dir_recursive(&release_dir, &tmp)?;
    if !current.exists() {
        return fs::rename(&tmp, &current).map_err(|e| Error::io(&current, e));
    }
    let backup = out_dir.join(format!(".current.old.{}.{seq}", std::process::id()));
    fs::rename(&current, &backup).map_err(|e| Error::io(&current, e))?;
    if let Err(err) = fs::rename(&tmp, &current) {
        let _ = fs::rename(&backup, &current);
        let _ = fs::remove_dir_all(&tmp);
        return Err(Error::io(&current, err));
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

/// Retain the newest `keep` release directories under `<out_dir>/releases/`
/// (always keeping `active_id`) and delete older ones.
pub fn gc_old_releases(out_dir: &Path, active_id: &str, keep: usize) -> Result<()> {
    let releases_dir = out_dir.join("releases");
    let Ok(read_dir) = fs::read_dir(&releases_dir) else {
        return Ok(());
    };
    let mut entries: Vec<(String, PathBuf, SystemTime)> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        entries.push((name, path, modified));
    }
    // Sort newest first by modification time, breaking ties by name descending.
    entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));

    let mut kept = 0usize;
    for (name, path, _) in entries {
        if name == active_id {
            kept += 1;
            continue;
        }
        if kept < keep {
            kept += 1;
            continue;
        }
        let _ = fs::remove_dir_all(&path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Obfuscator, Options};

    fn tmp_dir(tag: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "estrogen-site-test-{}-{seq}-{tag}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_file(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
    }

    #[test]
    fn detects_astro_structure_routes_etag_and_content_types() {
        let dir = tmp_dir("astro");
        write_file(&dir.join("index.html"), "<html><body>home</body></html>");
        write_file(
            &dir.join("about/index.html"),
            "<html><body>about</body></html>",
        );
        write_file(&dir.join("404.html"), "<html><body>not found</body></html>");
        write_file(&dir.join("_astro/app.1a2b3c4d.js"), "console.log(1);");
        write_file(&dir.join("_astro/style.9f8e7d6c.css"), "body{color:#fff}");
        write_file(&dir.join("core.wasm"), "\0asm");
        // Non-served files must be excluded from assets.
        write_file(&dir.join("app.js.map"), "{}");
        write_file(&dir.join("types.d.ts"), "export {};");
        write_file(&dir.join(".env.local"), "SECRET=1");

        let m = BuildManifest::inspect(InspectParams {
            dist: &dir,
            display_root: &dir,
            stamp: "stmp1234",
            built_at: 1796700000,
            build_id: "stmp1234-1796700000",
            vendor_files: BTreeMap::new(),
            site_cfg: &SiteConfig::default(),
            exclude_rel: None,
            injector_dir: None,
        })
        .unwrap();

        assert_eq!(m.version, MANIFEST_VERSION);
        assert_eq!(m.built_at, 1796700000);
        assert_eq!(m.build_id, "stmp1234-1796700000");
        assert_eq!(m.framework, SiteFramework::Astro);
        assert_eq!(m.immutable_prefixes, vec!["_astro/"]);
        assert_eq!(m.spa_fallback, None);
        assert_eq!(m.not_found.as_deref(), Some("404.html"));
        assert_eq!(
            m.routes,
            vec![
                SiteRoute {
                    path: "/".into(),
                    file: "index.html".into(),
                },
                SiteRoute {
                    path: "/about".into(),
                    file: "about/index.html".into(),
                },
            ]
        );
        assert!(m.assets["_astro/app.1a2b3c4d.js"].immutable);
        assert_eq!(
            m.assets["_astro/app.1a2b3c4d.js"].content_type,
            "application/javascript; charset=utf-8"
        );
        assert_eq!(m.assets["core.wasm"].content_type, "application/wasm");
        assert!(!m.assets["index.html"].immutable);
        assert!(m.assets["index.html"].etag.starts_with("W/\""));
        assert_eq!(m.assets["index.html"].etag.len(), 20);
        assert!(!m.assets.contains_key("app.js.map"));
        assert!(!m.assets.contains_key("types.d.ts"));
        assert!(!m.assets.contains_key(".env.local"));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_vite_spa_and_honors_spa_fallback_none_and_sw_rules() {
        let dir = tmp_dir("vite");
        write_file(
            &dir.join("index.html"),
            r#"<!doctype html><script type="module" src="/assets/index-a1b2c3d4.js"></script>"#,
        );
        write_file(&dir.join("assets/index-a1b2c3d4.js"), "console.log('hi');");
        write_file(&dir.join("sw.js"), "self.addEventListener('fetch',()=>{});");
        write_file(&dir.join("vendor/ctl.sw.js"), "self.skipWaiting();");
        write_file(
            &dir.join("vendor/scram/runtime.1a2b3c4d.js"),
            "export const x=1;",
        );
        write_file(&dir.join("libs/fixed.js"), "export const y=2;");

        let default_m = BuildManifest::inspect(InspectParams {
            dist: &dir,
            display_root: &dir,
            stamp: "stmp5678",
            built_at: 1796700001,
            build_id: "stmp5678-1796700001",
            vendor_files: BTreeMap::new(),
            site_cfg: &SiteConfig::default(),
            exclude_rel: None,
            injector_dir: None,
        })
        .unwrap();

        assert_eq!(default_m.framework, SiteFramework::ViteSpa);
        assert_eq!(default_m.spa_fallback.as_deref(), Some("index.html"));
        assert!(default_m.assets["assets/index-a1b2c3d4.js"].immutable);
        assert!(default_m.assets["vendor/scram/runtime.1a2b3c4d.js"].immutable);
        assert!(!default_m.assets["sw.js"].immutable);
        assert!(!default_m.assets["vendor/ctl.sw.js"].immutable);
        assert!(!default_m.assets["libs/fixed.js"].immutable);
        assert!(!default_m.assets["index.html"].immutable);

        // Hybrid/SSR apps disable spa_fallback via `spa_fallback = "none"`.
        let hybrid_m = BuildManifest::inspect(InspectParams {
            dist: &dir,
            display_root: &dir,
            stamp: "stmp5678",
            built_at: 1796700001,
            build_id: "stmp5678-1796700001",
            vendor_files: BTreeMap::new(),
            site_cfg: &SiteConfig {
                spa_fallback: Some("none".into()),
                ..SiteConfig::default()
            },
            exclude_rel: None,
            injector_dir: None,
        })
        .unwrap();
        assert_eq!(hybrid_m.spa_fallback, None);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_precompress_zst_br_gz_and_versioned_release_swap_with_gc() {
        let src = tmp_dir("src");
        let out = tmp_dir("out");
        let manifest_path = tmp_dir("manifest").join("holywisp-manifest.json");

        let mut big_css = String::from(".card { color: #ffffff; & .title { padding: 10px; } }\n");
        for i in 0..24 {
            big_css.push_str(&format!(
                "/* block {i} */\n.box-{i} {{ margin: 0px 0px 0px 0px; padding: {i}px; background: #000000; }}\n"
            ));
        }
        write_file(
            &src.join("index.html"),
            &format!(
                "<!doctype html><html><head><link rel=\"stylesheet\" href=\"/_astro/main.1a2b3c4d.css\"></head><body>{}</body></html>",
                "<p>hello holywisp prebake pipeline</p>".repeat(20)
            ),
        );
        write_file(&src.join("_astro/main.1a2b3c4d.css"), &big_css);

        let opts = Options {
            precompress: true,
            out_dir: Some(out.clone()),
            manifest: Some(manifest_path.clone()),
            seed: Some(b"site-test-seed".to_vec()),
            ..Options::default()
        };
        let obf = Obfuscator::new(opts).unwrap();

        // Run 3 builds to verify versioned release dir + symlink flip + GC keeping last 2.
        obf.build(&src).unwrap();
        obf.build(&src).unwrap();
        obf.build(&src).unwrap();

        let releases: Vec<_> = fs::read_dir(out.join("releases"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .collect();
        assert_eq!(
            releases.len(),
            KEEP_RELEASES,
            "expected GC to retain exactly {KEEP_RELEASES} releases"
        );

        let current = out.join("current");
        assert!(current.exists());
        let baked_css = fs::read_to_string(current.join("_astro/main.1a2b3c4d.css")).unwrap();
        assert!(baked_css.contains(".card .title"));
        assert!(!baked_css.contains("& .title"));

        // Verify .zst, .br, and .gz sidecars all exist and decompress identically.
        let zst_bytes = fs::read(current.join("_astro/main.1a2b3c4d.css.zst")).unwrap();
        let zst_decoded = zstd::stream::decode_all(zst_bytes.as_slice()).unwrap();
        assert_eq!(zst_decoded, baked_css.as_bytes());

        let br_bytes = fs::read(current.join("_astro/main.1a2b3c4d.css.br")).unwrap();
        let mut br_decoded = Vec::new();
        {
            use std::io::Read;
            let mut reader = brotli::Decompressor::new(br_bytes.as_slice(), 4096);
            reader.read_to_end(&mut br_decoded).unwrap();
        }
        assert_eq!(br_decoded, baked_css.as_bytes());

        let gz_bytes = fs::read(current.join("_astro/main.1a2b3c4d.css.gz")).unwrap();
        let mut gz_decoded = Vec::new();
        {
            use std::io::Read;
            let mut reader = flate2::read::GzDecoder::new(gz_bytes.as_slice());
            reader.read_to_end(&mut gz_decoded).unwrap();
        }
        assert_eq!(gz_decoded, baked_css.as_bytes());

        // Manifest root points to the immutable release directory and carries built_at/build_id/etag/zst.
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(v["version"], 1);
        assert!(v["built_at"].as_u64().unwrap() > 0);
        assert!(v["build_id"].as_str().unwrap().contains('-'));
        assert!(v["root"].as_str().unwrap().contains("/releases/"));
        let css_asset = &v["assets"]["_astro/main.1a2b3c4d.css"];
        assert!(css_asset["etag"].as_str().unwrap().starts_with("W/\""));
        assert_eq!(css_asset["content_type"], "text/css; charset=utf-8");
        assert!(css_asset["zst"]["size"].as_u64().unwrap() > 0);
        assert!(css_asset["br"]["size"].as_u64().unwrap() > 0);
        assert!(css_asset["gz"]["size"].as_u64().unwrap() > 0);

        fs::remove_dir_all(&src).ok();
        fs::remove_dir_all(&out).ok();
        if let Some(p) = manifest_path.parent() {
            fs::remove_dir_all(p).ok();
        }
    }
}
