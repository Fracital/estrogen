//! Run options and config loading.
//!
//! [`Options`] is everything a run needs that is not the directories themselves:
//! the proxy and store name map, the canary list, where to write private source
//! maps, a test seed, the job count, and the check flag. It is built from a TOML
//! config file, or assembled directly, and the CLI overlays its own flags on top.
//!
//! Config shapes:
//! - estrogen config (`--config`, TOML): a `[names]` table, a `[[canary]]` array of
//!   `{ value, reason }`, and an `[options]` table. A canary may set `word = true`.
//! - canary list (`--canary`, JSON): `{ "canaries": [ { "value", "reason" } ] }`,
//!   the same shape as Fracital's `scripts/canary-list.json`, or a bare array.
//!   An entry is a `{ value, reason }` object, optionally `"word": true`, or a
//!   plain string. It overrides the config's canaries.
//! - names map (`--names`, JSON): a flat `{ "from": "to" }` object. It overrides
//!   the config's names.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};

/// One canary: a plaintext literal that must not survive verbatim in the output,
/// with the reason it is hidden.
///
/// The reason is documentation carried from `canary-list.json`; estrogen checks the
/// `value`. A `word` canary is not scanned as a substring. Generated identifiers
/// are still redrawn so none of their parts equals the value.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(from = "CanaryEntry")]
pub struct Canary {
    /// The literal that must not appear verbatim in a shipped file. A word
    /// canary is not scanned that way; see [`Canary::word`].
    pub value: String,
    /// Why it is on the list. Free text, for humans.
    #[serde(default)]
    pub reason: String,
    /// When true, `value` is not scanned as a substring. Generated identifiers
    /// are still redrawn so none of their parts equals it. Defaults to false, so
    /// a plain string and a `{ value, reason }` object from an older list keep
    /// the substring scan.
    #[serde(default)]
    pub word: bool,
}

/// One canary as written in a list: a plain string, or `{ value, reason }` with
/// an optional `word`.
#[derive(Deserialize)]
#[serde(untagged)]
enum CanaryEntry {
    Plain(String),
    Full {
        value: String,
        #[serde(default)]
        reason: String,
        #[serde(default)]
        word: bool,
    },
}

impl From<CanaryEntry> for Canary {
    fn from(entry: CanaryEntry) -> Self {
        match entry {
            CanaryEntry::Plain(value) => Canary {
                value,
                reason: String::new(),
                word: false,
            },
            CanaryEntry::Full {
                value,
                reason,
                word,
            } => Canary {
                value,
                reason,
                word,
            },
        }
    }
}

/// A canary list file: the `{ "canaries": [...] }` object or a bare array.
#[derive(Deserialize)]
#[serde(untagged)]
enum CanaryFile {
    Bare(Vec<Canary>),
    Object(CanaryList),
}

/// The canary list, as loaded from a JSON file.
///
/// Matches `scripts/canary-list.json`: a `canaries` array of `{ value, reason }`.
/// Extra keys such as `_README` are ignored.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CanaryList {
    /// The canaries. An entry with an empty `value` is dropped on load.
    #[serde(default)]
    pub canaries: Vec<Canary>,
    /// `"ignoreCase": true` matches every canary without regard to ASCII
    /// case. A bare array cannot set it.
    #[serde(default, rename = "ignoreCase")]
    pub ignore_case: bool,
}

impl CanaryList {
    /// Load a canary list from a JSON file.
    pub fn from_json_file(path: &Path) -> Result<CanaryList> {
        let text = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        let mut list = match serde_json::from_str::<CanaryFile>(&text) {
            Ok(CanaryFile::Object(list)) => list,
            Ok(CanaryFile::Bare(canaries)) => CanaryList {
                canaries,
                ignore_case: false,
            },
            Err(e) => {
                return Err(Error::Config {
                    path: path.to_path_buf(),
                    message: format!(
                        "expected {{ \"canaries\": [...] }} or a bare array, each entry a \
                         string or {{ \"value\", \"reason\" }}: {e}"
                    ),
                })
            }
        };
        list.canaries.retain(|c| !c.value.is_empty());
        Ok(list)
    }
}

/// The proxy and store name map: each source name mapped to its per-build
/// substitute. Ordered so reports and output are deterministic.
pub type NameMap = BTreeMap<String, String>;

/// Load a names map from a flat JSON object (`{ "from": "to" }`).
pub fn load_name_map(path: &Path) -> Result<NameMap> {
    let text = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
    serde_json::from_str(&text).map_err(|e| Error::Config {
        path: path.to_path_buf(),
        message: e.to_string(),
    })
}

/// The `[proxy]` table: how the proxy vendor runtime is renamed.
///
/// The proxy transport code is not string-encrypted wholesale. Instead the proxy
/// names (scramjet, stomp, epoxy and the rest) are renamed by a per-build
/// same-length substitution in identifiers, whitespace-free strings and the
/// embedded wasm, so the hot path pays no decode cost. This table names the
/// tokens, which files take the proxy path, the app-shared names that must stay
/// real, and the persistent store names that keep a fixed substitution.
///
/// Every field defaults to Fracital's values, so a config that omits `[proxy]`
/// obfuscates a Fracital build as the reference script does. Another site
/// overrides the fields it needs.
///
/// [`ProxyConfig::scope`] says where the rename applies. The default,
/// [`ProxyScope::Vendor`], is the reference: only the files the `vendor` globs
/// select are renamed. [`ProxyScope::Build`] applies the same per-build map to
/// every file the run touches, so app chunks sent through the VM agree with
/// the runtime they call.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "RawProxyConfig")]
pub struct ProxyConfig {
    /// Where the rename applies: `"vendor"` (the default) or `"build"`.
    pub scope: ProxyScope,
    /// Proxy token patterns, joined into one case-insensitive alternation. Each
    /// entry is a regex fragment (for example `bare[-_]?mux`). Left out, it is
    /// Fracital's list. An empty list (`names = []`) turns the rename off: no
    /// file is renamed and no file takes the proxy path, so every script goes
    /// through the VM or the literal pool.
    pub names: Vec<String>,
    /// Globs that select the files which take the proxy path instead of full
    /// literal encryption. A JS file whose path relative to the dist root
    /// matches any glob is a proxy vendor file. A `[[vendor]]` file never is.
    /// Left out, it is `["**/vendor/**", "**/sw.js"]` in the vendor scope and
    /// empty in the build scope, where every script goes through the VM.
    pub vendor: Vec<String>,
    /// App-shared globals that must stay real at runtime. Each maps a name to the
    /// pieces it is rebuilt from, so the published global keeps its exact name
    /// while every piece ships encrypted. Each pieces list must join to the name.
    pub shared_names: BTreeMap<String, Vec<String>>,
    /// App-shared string values that keep their text (encrypted, never renamed),
    /// because app code and the vendor exchange them verbatim.
    pub shared_strings: Vec<String>,
    /// Fixed same-length substitutions for the persistent store names, keyed by
    /// the lower-cased proxy token. These stay the same every build so a browser
    /// keeps the storage it already holds.
    pub store_tokens: BTreeMap<String, String>,
    /// The persistent store names that keep their name across builds. A proxy
    /// name opened as a store but not on this list fails the build.
    pub store_names: Vec<String>,
    /// Text that keeps its letters wherever it appears, though it carries a
    /// proxy name: a relay host, or a protocol name a server outside the build
    /// checks (`"wisp-v2"`). A proxy name inside a kept span is not renamed;
    /// the rest of the string around it still is. A JS string that holds one
    /// ships encrypted. Empty by default.
    pub keep: Vec<String>,
    /// Tokens kept where a JS token is spelled exactly the same: an object
    /// key, a member name, a binding or reference, a label, a private name,
    /// or a whole string or template. `keep_keys = ["wisp"]` keeps
    /// `{ wisp: url }`, `opts.wisp` and `const { wisp } = opts`, so a caller
    /// outside the build that passes `{ wisp }` still reaches the renamed
    /// code, while `offlineWithWisp` and `"the wisp server"` are renamed as
    /// before. A wasm import or export name spelled exactly the same keeps it
    /// too. Matched with case. Empty by default.
    pub keep_keys: Vec<String>,
    /// Tokens renamed only where nothing outside a wasm module reads them:
    /// inside wasm-bindgen glue names (`__wbg_get_options_wisp_v2`) in the
    /// module and its JS glue, and anywhere in the module's data, `name`
    /// section and other custom sections. For a name an app also passes as an
    /// option key, such as `wisp` in `{ wisp: url }`, which cannot be one of
    /// `names`. Regex fragments, like `names`. Left out, it is `["wisp"]`, the
    /// reference script's relay name rule (`RELAY_NAME_RE_G`); `[]` turns it
    /// off.
    pub wasm_names: Vec<String>,
    /// Globs, relative to the dist root, for text files the build scope leaves
    /// as they are: a file type the rename does not rewrite (JSON, plain text,
    /// a license notice) that carries a proxy name but that no renamed script
    /// reads a name from. The build-scope check that fails such a file is skipped for
    /// these; the canary scan still runs. A file's own path is not covered:
    /// keep a proxy-named path with `keep`. Empty by default.
    pub keep_files: Vec<String>,
}

/// Where the `[proxy]` rename applies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyScope {
    /// Only the files the `vendor` globs select: their JS, their HTML markup and
    /// their wasm. This is the reference `isProxyVendor` split.
    #[default]
    Vendor,
    /// Every file in the run: proxy-path files, VM chunks, literal-pool chunks,
    /// HTML and SVG markup and inline scripts, and every wasm module. A served
    /// file the rename cannot reach (a stylesheet, JSON, or a file whose own
    /// name carries a proxy name) fails the build.
    Build,
}

/// The `[proxy]` table as written, so `vendor` can default by scope.
#[derive(Deserialize)]
#[serde(default)]
struct RawProxyConfig {
    scope: ProxyScope,
    names: Vec<String>,
    vendor: Option<Vec<String>>,
    shared_names: BTreeMap<String, Vec<String>>,
    shared_strings: Vec<String>,
    store_tokens: BTreeMap<String, String>,
    store_names: Vec<String>,
    keep: Vec<String>,
    keep_keys: Vec<String>,
    wasm_names: Vec<String>,
    keep_files: Vec<String>,
}

impl Default for RawProxyConfig {
    fn default() -> Self {
        let d = ProxyConfig::default();
        RawProxyConfig {
            scope: d.scope,
            names: d.names,
            vendor: None,
            shared_names: d.shared_names,
            shared_strings: d.shared_strings,
            store_tokens: d.store_tokens,
            store_names: d.store_names,
            keep: d.keep,
            keep_keys: d.keep_keys,
            wasm_names: d.wasm_names,
            keep_files: d.keep_files,
        }
    }
}

impl From<RawProxyConfig> for ProxyConfig {
    fn from(raw: RawProxyConfig) -> Self {
        let vendor = raw.vendor.unwrap_or_else(|| match raw.scope {
            ProxyScope::Vendor => ProxyConfig::default().vendor,
            ProxyScope::Build => Vec::new(),
        });
        ProxyConfig {
            scope: raw.scope,
            names: raw.names,
            vendor,
            shared_names: raw.shared_names,
            shared_strings: raw.shared_strings,
            store_tokens: raw.store_tokens,
            store_names: raw.store_names,
            keep: raw.keep,
            keep_keys: raw.keep_keys,
            wasm_names: raw.wasm_names,
            keep_files: raw.keep_files,
        }
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        let s = |v: &str| v.to_string();
        ProxyConfig {
            scope: ProxyScope::Vendor,
            names: [
                "scramjet",
                "stomp",
                "bare[-_]?mux",
                "wispurr",
                "epoxy",
                "libcurl",
                "ultraviolet",
                "titaniumnetwork",
                "uvserviceworker",
                "uvclient",
                "__uv",
            ]
            .iter()
            .map(|v| s(v))
            .collect(),
            vendor: vec![s("**/vendor/**"), s("**/sw.js")],
            shared_names: BTreeMap::from([
                (s("$scramjet"), vec![s("$"), s("scram"), s("jet")]),
                (
                    s("$scramjetController"),
                    vec![s("$"), s("scram"), s("jet"), s("Controller")],
                ),
            ]),
            shared_strings: [
                "bare-mux-path",
                "bare-mux-worker",
                "bare-mux-remote",
                "bare-mux",
            ]
            .iter()
            .map(|v| s(v))
            .collect(),
            store_tokens: BTreeMap::from([
                (s("stomp"), s("gdosx")),
                (s("scramjet"), s("ebshkqee")),
            ]),
            store_names: [
                "stompCookies",
                "stompStorage",
                "stompConfig",
                "stompServiceWorkers",
                "stompClientOrigins",
                "stompClientHints",
                "stompMediaLoads",
                "stompDeviceIds",
                "stompPermissions",
                "stompDeviceGrants",
                "stompPasskeys",
                "stomp-wisp-carrier",
                "stomp-http-cache",
                "stomp-rewrite-cache",
                "stomp-adblock",
                "stomp-document-bundles",
                "__scramjet_controller",
            ]
            .iter()
            .map(|v| s(v))
            .collect(),
            keep: Vec::new(),
            keep_keys: Vec::new(),
            wasm_names: vec![s("wisp")],
            keep_files: Vec::new(),
        }
    }
}

/// The default path for the vendor manifest, under the dist root.
pub const DEFAULT_VENDOR_MANIFEST: &str = "estrogen-vendor-manifest.json";

/// Opt-in page injection. The frontend runs in its own document inside a closed
/// shadow overlay, so its styles, scripts, fonts and application root stay intact.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct InjectorConfig {
    /// Whether the injector runs. The default is false.
    pub enabled: bool,
    /// HTML page to modify, relative to the output directory.
    pub target: PathBuf,
    /// Frontend build directories or individual HTML pages.
    #[serde(deserialize_with = "deserialize_cloaks")]
    pub cloaks: Vec<PathBuf>,
    /// Keyboard shortcut used to toggle the overlay. Default Ctrl+E.
    pub shortcut: String,
    /// CSS selector for the decoy region to cover. When absent, cover the page.
    pub mount: Option<String>,
    /// The served directory for the runtime and the copied frontends,
    /// relative to the output directory. When absent, a name derived from
    /// this config (`_` and 8 hex digits).
    pub path: Option<String>,
    /// The global the runtime exposes its `show`, `hide`, `toggle` and
    /// `select` API on. When absent, it exposes none.
    pub api: Option<String>,
}

impl Default for InjectorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            target: PathBuf::from("index.html"),
            cloaks: Vec::new(),
            shortcut: "Ctrl+E".to_string(),
            mount: None,
            path: None,
            api: None,
        }
    }
}

fn deserialize_cloaks<'de, D>(deserializer: D) -> std::result::Result<Vec<PathBuf>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMore {
        One(PathBuf),
        Many(Vec<PathBuf>),
    }
    Ok(match OneOrMore::deserialize(deserializer)? {
        OneOrMore::One(path) => vec![path],
        OneOrMore::Many(paths) => paths,
    })
}

/// Minimum browser versions for LightningCSS prefixing and syntax lowering.
/// Each field accepts a `"major"`, `"major.minor"`, or `"major.minor.patch"`
/// string (for example `"105"` or `"15.4"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CssBrowsers {
    /// Minimum Android browser version.
    pub android: Option<String>,
    /// Minimum Chrome version.
    pub chrome: Option<String>,
    /// Minimum Edge version.
    pub edge: Option<String>,
    /// Minimum Firefox version.
    pub firefox: Option<String>,
    /// Minimum Internet Explorer version.
    pub ie: Option<String>,
    /// Minimum iOS Safari version.
    pub ios_saf: Option<String>,
    /// Minimum Opera version.
    pub opera: Option<String>,
    /// Minimum Safari version.
    pub safari: Option<String>,
    /// Minimum Samsung Internet version.
    pub samsung: Option<String>,
}

/// The `[css]` table: LightningCSS optimization settings for `.css` assets.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CssConfig {
    /// Enable LightningCSS optimization for `.css` files. On by default.
    /// Mirrors `[options].minify_css` and `--no-minify-css`.
    pub minify: bool,
    /// Lower CSS nesting (`a { & b { ... } }`) to flat selectors. On by default.
    pub nesting: bool,
    /// Add and prune vendor prefixes according to `browsers`. On by default.
    pub prefix: bool,
    /// Strip empty rules, redundant declarations, and any `unused_symbols`.
    /// On by default.
    pub dead_rules: bool,
    /// Minimum browser targets for prefixing and lowering. When omitted and
    /// `prefix` is true, defaults to a modern baseline (Chrome 105, Firefox 105,
    /// Safari 15.4, Edge 105).
    pub browsers: Option<CssBrowsers>,
    /// CSS identifiers (class names, IDs, `@keyframes` names, or `--custom`
    /// properties) known to be unused and safe to strip from stylesheets.
    pub unused_symbols: Vec<String>,
}

impl Default for CssConfig {
    fn default() -> Self {
        CssConfig {
            minify: true,
            nesting: true,
            prefix: true,
            dead_rules: true,
            browsers: None,
            unused_symbols: Vec::new(),
        }
    }
}

/// Detected or configured framework layout for a built site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SiteFramework {
    /// Astro static or hybrid build (`_astro/` hashed assets and pre-rendered HTML routes).
    Astro,
    /// Vite single-page application (`index.html` + `assets/` hashed bundles).
    ViteSpa,
    /// Plain static HTML/asset directory.
    Static,
}

/// Optional `[site]` overrides for framework detection and manifest emission.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SiteConfig {
    /// Override auto-detected framework type (`"astro"`, `"vite-spa"`, or `"static"`).
    pub framework: Option<SiteFramework>,
    /// Additional immutable hashed asset prefixes (for example `["static/"]`).
    pub immutable_prefixes: Vec<String>,
    /// Additional glob patterns matching immutable hashed assets (for example
    /// `["vendor/**/*.????????.*"]`). Service workers and HTML files are never
    /// marked immutable.
    pub immutable_globs: Vec<String>,
    /// Override the detected SPA fallback file (relative to the output root).
    /// Set to `"none"` or `""` to disable SPA fallback for hybrid/SSR apps.
    pub spa_fallback: Option<String>,
    /// Override the detected 404 page (relative to the output root).
    pub not_found: Option<String>,
}

/// The `[options]` table of an estrogen config.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ConfigOptions {
    sourcemap: Option<PathBuf>,
    jobs: Option<usize>,
    check: bool,
    vm: Option<bool>,
    minify: Option<bool>,
    optimize_svg: Option<bool>,
    minify_html: Option<bool>,
    minify_css: Option<bool>,
    precompress: bool,
    out_dir: Option<PathBuf>,
    inline_vm: bool,
    vm_harden: bool,
    header: Option<bool>,
    marker: Option<String>,
    require_vm: bool,
    max_function_source: Option<usize>,
    top_level_names: Option<bool>,
    shared_runtime: Option<bool>,
    function_source: Option<bool>,
    function_source_warning: Option<bool>,
    canary_ignore_case: bool,
    /// JS files known to load as ESM even without import/export syntax.
    module_globs: Vec<String>,
    /// JS files that skip the VM and take the literal-pool path.
    no_vm_globs: Vec<String>,
    /// Where `build` writes the vendor manifest. Absent uses
    /// [`DEFAULT_VENDOR_MANIFEST`]; an empty string turns it off. A relative path
    /// lands under the dist root, an absolute path is used as is.
    manifest: Option<String>,
}

/// How a vendored input is brought into the build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VendorMode {
    /// Copy the file as is. It is still source-map stripped and canary checked,
    /// but not obfuscated, which is what a vendored transport runtime wants.
    #[default]
    Verbatim,
    /// Run the obfuscation pass over the copied file on the way in.
    Obfuscate,
}

/// One reference rewrite applied to a vendored file's text. `{stamp}` in `to`
/// expands to the per-build stamp, so a reference can point at the stamped name.
///
/// A rewrite is a tripwire as much as a substitution. By default `required` is
/// true: if `find` never appears across the input's files, the build fails
/// instead of shipping a reshaped package with a dangling reference. This is
/// what every reference script does by hand (Fracital and abstract-v2 both
/// `throw` when a patched literal is missing). Set `required = false` for a
/// rewrite that targets an optional fallback, such as the dead
/// `new URL("epoxy.wasm")` an inline-wasm transport leaves behind. Set `count`
/// to assert the exact number of occurrences across the input.
#[derive(Debug, Clone, Deserialize)]
pub struct Rewrite {
    /// The text to find.
    pub find: String,
    /// What to replace it with. `{stamp}` expands to the build stamp.
    pub to: String,
    /// Fail the build when `find` is not present. True by default, so a package
    /// reshape that drops the patched literal is caught at build time. Set it
    /// false for a rewrite whose target may legitimately be absent.
    #[serde(default = "default_required")]
    pub required: bool,
    /// When set, `find` must appear exactly this many times across the input's
    /// files, or the build fails. `0` asserts the literal is absent. When unset,
    /// `required` governs: at least one occurrence, or none required.
    #[serde(default)]
    pub count: Option<usize>,
}

impl Default for Rewrite {
    fn default() -> Self {
        Rewrite {
            find: String::new(),
            to: String::new(),
            required: true,
            count: None,
        }
    }
}

/// The default for [`Rewrite::required`]: true. A rewrite asserts its target is
/// present unless told otherwise.
fn default_required() -> bool {
    true
}

/// One vendored input: a `[[vendor]]` table. It copies a package directory, a
/// folder, or a glob into the dist under a stamped neutral name, optionally
/// rewriting references and obfuscating on the way in. This replaces the manual
/// copy step each site keeps; the prior art is SystemYA's `prepare-stomp.mjs`.
#[derive(Debug, Clone, Deserialize)]
pub struct VendorInput {
    /// A package directory, a folder, or a glob, relative to the working dir.
    pub from: String,
    /// The destination under the dist root.
    pub to: String,
    /// Verbatim (the default) or obfuscate on the way in.
    #[serde(default)]
    pub mode: VendorMode,
    /// Insert the per-build stamp before the extension of each copied file, so
    /// no served file names its package.
    #[serde(default)]
    pub stamp: bool,
    /// Reference rewrites applied to each copied file's text.
    #[serde(default)]
    pub rewrite: Vec<Rewrite>,
    /// Compile each obfuscated JS file as an ES module. Off by default: a
    /// vendored file's kind comes from its own syntax (`import`, `export` or
    /// `import.meta` make it a module), and `module_globs` never applies to it,
    /// so a classic package script copied into `_astro/` keeps its globals.
    #[serde(default)]
    pub module: bool,
}

/// The whole estrogen config file, before it becomes [`Options`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ConfigFile {
    names: NameMap,
    canary: Vec<Canary>,
    options: ConfigOptions,
    proxy: ProxyConfig,
    css: CssConfig,
    site: SiteConfig,
    vendor: Vec<VendorInput>,
    injector: InjectorConfig,
}

/// Everything a run needs besides the input directories.
///
/// Build it from a config file with [`Options::from_config`], or take
/// [`Options::default`] and set fields. The CLI loads a config, then overlays
/// `--canary`, `--names`, `--sourcemap`, `--seed`, `--jobs` and `--check`.
#[derive(Debug, Clone)]
pub struct Options {
    /// Proxy and store names mapped to their per-build substitutes.
    pub names: NameMap,
    /// Literals that must not survive verbatim in the output. A canary with
    /// [`Canary::word`] set is not scanned; it only constrains generated names.
    pub canaries: Vec<Canary>,
    /// Match canaries without regard to ASCII case. Off by default: `scramjet`
    /// does not match `Scramjet` unless this is set. Base64 forms are always
    /// matched exactly.
    pub canary_ignore_case: bool,
    /// Where to write private source maps, or `None` to write none. The default
    /// is `None`: estrogen ships no map next to the served build.
    pub sourcemap_dir: Option<PathBuf>,
    /// A fixed seed for deterministic output, for tests only. `None` means real
    /// randomness, which production builds use. The bytes seed the per-file keys
    /// and stamped names.
    pub seed: Option<Vec<u8>>,
    /// How many files to process in parallel. Defaults to the CPU count.
    pub jobs: usize,
    /// Report only, write nothing, and exit nonzero if anything is unprotected.
    pub check: bool,
    /// How the proxy vendor runtime is renamed. Defaults to Fracital's values.
    pub proxy: ProxyConfig,
    /// Inputs to copy into the dist before obfuscating, from `[[vendor]]`. Empty
    /// by default, so a plain obfuscate run vendors nothing.
    pub vendor: Vec<VendorInput>,
    /// Where [`crate::Obfuscator::build`] writes the vendor manifest: the stamp
    /// and the map from each vendored file's public path to its stamped served
    /// path. A relative path lands under the dist root; an absolute path is used
    /// as is. `None` writes no manifest. The default is
    /// [`DEFAULT_VENDOR_MANIFEST`] under dist, so the app can locate what was
    /// renamed.
    pub manifest: Option<PathBuf>,
    /// Compile app chunks to the bytecode VM, the default transform for a
    /// non-vendor JS chunk. On by default. A chunk the VM cannot compile falls
    /// back to the literal-pool and name passes, so turning this off only
    /// changes which transform an app chunk takes, never whether it is
    /// protected. The CLI exposes `--no-vm`.
    pub vm: bool,
    /// Collapse the edit-and-splice JS output to a single line. On by default.
    /// The VM path already ships one line; this reprints the literal and proxy
    /// pass output ([`crate::minify`]) so it does too, with newlines only inside
    /// backtick template literals. It fails closed: a chunk that would not
    /// re-parse or that surfaces a canary after the reprint keeps the
    /// edit-preserving output and its private source map. The CLI exposes
    /// `--no-minify`.
    pub minify: bool,
    /// Optimize `.svg` asset files: shrink each plain image SVG with the SVGO
    /// default job set (drop metadata and comments, collapse whitespace, round
    /// path numbers, remove default attributes) and write the smaller result.
    /// On by default; it replaces a site's separate `svgmin` step. A cloak SVG
    /// (one with an inline `<script>`) is left for the markup pass, and an SVG
    /// that does not shrink is left exactly as it was. The CLI exposes
    /// `--no-optimize-svg`.
    pub optimize_svg: bool,
    /// Minify `.html` shells: strip comments and collapse insignificant
    /// whitespace before the cloak pass runs, leaving `<pre>`, `<textarea>`,
    /// `<script>` and `<style>` content intact. On by default. Fails closed on
    /// malformed markup (the original is kept). The CLI exposes
    /// `--no-minify-html`.
    pub minify_html: bool,
    /// Minify `.css` stylesheets with lightningcss. On by default. CSS is not an
    /// obfuscation target, so this only shrinks it; it fails closed on a parse
    /// error (the original is kept). The CLI exposes `--no-minify-css`.
    pub minify_css: bool,
    /// Detailed LightningCSS optimization settings from the `[css]` table.
    pub css: CssConfig,
    /// Optional site layout overrides from the `[site]` table for manifest generation.
    pub site: SiteConfig,
    /// Emit Brotli (`.br`) and gzip (`.gz`) sidecar files next to compressible
    /// served assets after processing. Off by default; exposed via `--precompress`.
    pub precompress: bool,
    /// Stage the build into a sibling temporary directory and atomically swap it
    /// into this output path, leaving the input directory untouched. Exposed via
    /// `--out-dir`.
    pub out_dir: Option<PathBuf>,
    /// Compile inline `<script>` bodies in HTML and SVG to the bytecode VM, the
    /// way external chunks are. Off by default: inline scripts take the literal
    /// pool, because each inline VM chunk carries its own runtime (about 9 KB
    /// gzip). The CLI exposes `--inline-vm`.
    pub inline_vm: bool,
    /// Insert opaque-predicate dead branches in VM bytecode, a flag-gated
    /// anti-devirtualization measure. Off by default, since it adds inert work
    /// and bytes to every scope body; the CLI exposes `--vm-harden`.
    pub vm_harden: bool,
    /// Write the generated comment header at the top of each protected file and
    /// inline script. On by default. With it off, a repeat run recognizes the
    /// generated pool decoder and the exact shared-runtime module. Decoder-less
    /// output has no non-comment recognition signal and needs a fresh build.
    /// The CLI exposes `--no-header`; `header = false` cannot be combined with a
    /// non-empty [`Options::marker`].
    pub header: bool,
    /// The header comment written in place of `generated by https://estro.help`.
    /// `None` keeps the default; an empty string is the legacy spelling of
    /// `header = false`. A second run recognizes the default, the legacy header,
    /// and any marker set in the same process. The CLI exposes `--marker`.
    pub marker: Option<String>,
    /// Fail the run when any JS chunk is protected by something other than the
    /// VM: a literal-pool fallback, `no_vm_globs`, or a proxy rename. A chunk
    /// skipped as already obfuscated fails too unless its code is VM output.
    /// Off by default. The CLI exposes `--require-vm` and exits 4.
    pub require_vm: bool,
    /// Fail the run when VM chunks turn more than this many functions into
    /// strings (see `function_source`). `None`, the default, sets no cap. The
    /// CLI exposes `--max-function-source <n>` and exits 5.
    pub max_function_source: Option<usize>,
    /// Rename top-level identifiers in a classic script too, the way an ES
    /// module's already are. Off by default. A `function` or `var` at the top of
    /// a classic
    /// script is a property of the global object, so another script can read it
    /// by name; the mangle pass keeps those names unless this flag says the chunk
    /// is self-contained. With it on, a top-level name whose every use is a direct
    /// call is renamed, while an exported or observed name is still kept. The VM
    /// shell renames every classic-script declaration, so those names are not
    /// spelled in the output. The CLI exposes `--top-level` and the web demo the
    /// top-level toggle.
    pub top_level_names: bool,
    /// Emit the bytecode VM runtime once as a shared module that each ES-module
    /// VM chunk imports, instead of inlining a copy in every chunk. Off by
    /// default. A VM chunk carries its own runtime, so a directory of many VM
    /// chunks repeats it many times; with this on, a chunk that already has
    /// `import`/`export` syntax (so it is loaded as a module) imports the runtime
    /// from one shared file written at the dist root, and only a classic-script
    /// chunk keeps the inline copy. It applies to the directory walk, not to a
    /// single in-memory chunk. The CLI exposes `--shared-runtime`.
    pub shared_runtime: bool,
    /// Glob patterns relative to the dist root for ESM scripts that have no
    /// import/export declaration to prove their module scope. Off by default.
    /// This must only match assets served with `type="module"` or imported as
    /// ESM; a classic script's top-level var is a page global.
    pub module_globs: Vec<String>,
    /// Glob patterns relative to the dist root for JS files that must not be
    /// compiled to the VM. They take the literal-pool and name passes instead,
    /// and the inventory counts them as protected fallback. Use this for code
    /// that reads its own function source, such as a controller that rebuilds
    /// functions from `fn.toString()` in another frame: a VM function's text
    /// is the VM's call wrapper, not the original source. Empty by default.
    pub no_vm_globs: Vec<String>,
    /// Keep the source text of a VM function the chunk turns into a string.
    /// The compiler finds `f.toString()`, `String(f)`, `f + ''`, `` `${f}` ``
    /// and similar on a function it can resolve to its definition, and that
    /// function's `toString` then returns its original source, so code that
    /// rebuilds it from its text in another frame or worker still runs. The
    /// function itself still runs in the VM, but its source is readable at run
    /// time. On by default; off, such a function reads as `[native code]`.
    pub function_source: bool,
    /// Print a warning that lists each stringified function, whether or not
    /// [`Options::function_source`] keeps its source. On by default.
    pub function_source_warning: bool,
    /// Opt-in HTML page overlay injector.
    pub injector: InjectorConfig,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            names: NameMap::new(),
            canaries: Vec::new(),
            canary_ignore_case: false,
            sourcemap_dir: None,
            seed: None,
            jobs: default_jobs(),
            check: false,
            proxy: ProxyConfig::default(),
            vendor: Vec::new(),
            manifest: Some(PathBuf::from(DEFAULT_VENDOR_MANIFEST)),
            vm: true,
            minify: true,
            optimize_svg: true,
            minify_html: true,
            minify_css: true,
            css: CssConfig::default(),
            site: SiteConfig::default(),
            precompress: false,
            out_dir: None,
            inline_vm: false,
            vm_harden: false,
            require_vm: false,
            max_function_source: None,
            header: true,
            marker: None,
            top_level_names: false,
            shared_runtime: false,
            module_globs: Vec::new(),
            no_vm_globs: Vec::new(),
            function_source: true,
            function_source_warning: true,
            injector: InjectorConfig::default(),
        }
    }
}

impl Options {
    /// Read vendor inputs from a JSON file: an array of objects with the same
    /// fields as a `[[vendor]]` table. A relative `from` resolves against the
    /// working directory, as it does in the config. The CLI's `--vendor-file`
    /// appends these to [`Options::vendor`].
    pub fn load_vendor_json(path: &Path) -> Result<Vec<VendorInput>> {
        let text = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        serde_json::from_str(&text).map_err(|e| Error::Config {
            path: path.to_path_buf(),
            message: e.to_string(),
        })
    }

    /// Load options from a TOML config file.
    ///
    /// The file may set `[names]`, `[[canary]]` and `[options]`; any table left
    /// out takes its default. `--canary` and `--names` on the CLI override what
    /// this returns.
    pub fn from_config(path: &Path) -> Result<Options> {
        let text = fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        let file: ConfigFile = toml::from_str(&text).map_err(|e| Error::Config {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        let mut opts = Options {
            names: file.names,
            canaries: file.canary,
            canary_ignore_case: file.options.canary_ignore_case,
            sourcemap_dir: file.options.sourcemap,
            seed: None,
            jobs: file.options.jobs.unwrap_or_else(default_jobs),
            check: file.options.check,
            proxy: file.proxy,
            vendor: file.vendor,
            manifest: resolve_manifest(file.options.manifest),
            vm: file.options.vm.unwrap_or(true),
            minify: file.options.minify.unwrap_or(true),
            optimize_svg: file.options.optimize_svg.unwrap_or(true),
            minify_html: file.options.minify_html.unwrap_or(true),
            minify_css: file.options.minify_css.unwrap_or(file.css.minify),
            css: file.css,
            site: file.site,
            precompress: file.options.precompress,
            out_dir: file.options.out_dir,
            inline_vm: file.options.inline_vm,
            vm_harden: file.options.vm_harden,
            require_vm: file.options.require_vm,
            max_function_source: file.options.max_function_source,
            header: file.options.header.unwrap_or(true),
            marker: file.options.marker,
            top_level_names: file.options.top_level_names.unwrap_or(false),
            shared_runtime: file.options.shared_runtime.unwrap_or(false),
            module_globs: file.options.module_globs,
            no_vm_globs: file.options.no_vm_globs,
            function_source: file.options.function_source.unwrap_or(true),
            function_source_warning: file.options.function_source_warning.unwrap_or(true),
            injector: file.injector,
        };
        // Config paths are relative to their TOML file. Command-line paths are
        // interpreted in the caller's working directory instead.
        let base = path.parent().unwrap_or(Path::new("."));
        for cloak in &mut opts.injector.cloaks {
            if cloak.is_relative() {
                *cloak = base.join(&*cloak);
            }
        }
        opts.canaries.retain(|c| !c.value.is_empty());
        if opts.jobs == 0 {
            opts.jobs = default_jobs();
        }
        Ok(opts)
    }
}

/// Resolve the config's `manifest` setting to a path. Absent takes
/// [`DEFAULT_VENDOR_MANIFEST`], an empty string turns it off, any other string is
/// the path.
fn resolve_manifest(setting: Option<String>) -> Option<PathBuf> {
    match setting {
        None => Some(PathBuf::from(DEFAULT_VENDOR_MANIFEST)),
        Some(s) if s.is_empty() => None,
        Some(s) => Some(PathBuf::from(s)),
    }
}

/// The default job count: the number of CPUs, or 1 when that cannot be read.
pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp_file(name: &str, body: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "estrogen-test-{}-{}-{name}",
            std::process::id(),
            // A per-call counter keeps parallel tests from colliding.
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
        path
    }

    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    #[test]
    fn a_canary_list_loads_in_every_accepted_shape() {
        for body in [
            r#"{ "_README": "x", "canaries": [{ "value": "Fracital", "reason": "r" }, "wisp"] }"#,
            r#"["Fracital", { "value": "wisp" }]"#,
        ] {
            let list = CanaryList::from_json_file(&tmp_file("c.json", body)).unwrap();
            let values: Vec<_> = list.canaries.iter().map(|c| c.value.as_str()).collect();
            assert_eq!(values, ["Fracital", "wisp"], "{body}");
        }
    }

    #[test]
    fn a_bad_canary_list_names_the_accepted_shapes() {
        let err = CanaryList::from_json_file(&tmp_file("c.json", "[1]")).unwrap_err();
        assert!(err.to_string().contains("bare array"), "{err}");
    }

    #[test]
    fn proxy_scope_defaults_to_vendor_with_the_reference_globs() {
        let path = tmp_file("scope-default.toml", "[proxy]\nnames = [\"stomp\"]\n");
        let o = Options::from_config(&path).unwrap();
        assert_eq!(o.proxy.scope, ProxyScope::Vendor);
        assert_eq!(o.proxy.vendor, ["**/vendor/**", "**/sw.js"]);
        assert!(o.proxy.keep.is_empty());
        fs::remove_file(path).ok();
    }

    #[test]
    fn build_scope_sends_every_script_to_the_vm_unless_vendor_is_set() {
        let path = tmp_file(
            "scope-build.toml",
            "[proxy]\nscope = \"build\"\nnames = [\"stomp\"]\nkeep = [\"wisp-v2\"]\n",
        );
        let o = Options::from_config(&path).unwrap();
        assert_eq!(o.proxy.scope, ProxyScope::Build);
        assert!(
            o.proxy.vendor.is_empty(),
            "build scope keeps no file out of the VM"
        );
        assert_eq!(o.proxy.keep, ["wisp-v2"]);
        // The other fields keep their defaults.
        assert_eq!(o.proxy.store_tokens.get("stomp").unwrap(), "gdosx");
        fs::remove_file(path).ok();

        let path = tmp_file(
            "scope-build-vendor.toml",
            "[proxy]\nscope = \"build\"\nvendor = [\"sw.js\"]\n",
        );
        let o = Options::from_config(&path).unwrap();
        assert_eq!(o.proxy.vendor, ["sw.js"]);
        fs::remove_file(path).ok();
    }

    #[test]
    fn an_empty_names_list_is_kept_and_wasm_names_load() {
        let path = tmp_file(
            "proxy-off.toml",
            "[proxy]\nnames = []\nwasm_names = []\nkeep_keys = [\"wisp\"]\n",
        );
        let o = Options::from_config(&path).unwrap();
        assert!(
            o.proxy.names.is_empty(),
            "names = [] must not fall back to the defaults"
        );
        assert!(
            o.proxy.wasm_names.is_empty(),
            "wasm_names = [] must not fall back to the defaults"
        );
        assert_eq!(o.proxy.keep_keys, ["wisp"]);
        fs::remove_file(path).ok();

        // Left out, names is Fracital's list and wasm_names is its relay name.
        let path = tmp_file("proxy-default.toml", "[proxy]\nscope = \"vendor\"\n");
        let o = Options::from_config(&path).unwrap();
        assert!(o.proxy.names.iter().any(|n| n == "scramjet"));
        assert_eq!(o.proxy.wasm_names, ["wisp"]);
        assert!(o.proxy.keep_keys.is_empty());
        fs::remove_file(path).ok();
    }

    #[test]
    fn an_unknown_proxy_scope_is_a_config_error() {
        let path = tmp_file("scope-bad.toml", "[proxy]\nscope = \"everything\"\n");
        assert!(matches!(
            Options::from_config(&path),
            Err(Error::Config { .. })
        ));
        fs::remove_file(path).ok();
    }

    #[test]
    fn default_options_are_empty_and_write_no_map() {
        let o = Options::default();
        assert!(o.names.is_empty());
        assert!(o.canaries.is_empty());
        assert!(o.sourcemap_dir.is_none());
        assert!(o.seed.is_none());
        assert!(!o.check);
        assert!(o.jobs >= 1);
    }

    #[test]
    fn config_loads_names_canaries_and_options() {
        let path = tmp_file(
            "config.toml",
            r#"
[names]
scramjet = "x9"
Scramjet = "X9"

[[canary]]
value = "Fracital"
reason = "brand name"

[[canary]]
value = "scramjet"
reason = "proxy engine"

[options]
jobs = 4
check = true
sourcemap = "/tmp/private-maps"
"#,
        );
        let o = Options::from_config(&path).unwrap();
        assert_eq!(o.names.get("scramjet").map(String::as_str), Some("x9"));
        assert_eq!(o.names.get("Scramjet").map(String::as_str), Some("X9"));
        assert_eq!(o.canaries.len(), 2);
        assert_eq!(o.canaries[0].value, "Fracital");
        assert_eq!(o.jobs, 4);
        assert!(o.check);
        assert_eq!(o.sourcemap_dir, Some(PathBuf::from("/tmp/private-maps")));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn empty_config_takes_defaults() {
        let path = tmp_file("empty.toml", "");
        let o = Options::from_config(&path).unwrap();
        assert!(o.names.is_empty());
        assert!(o.canaries.is_empty());
        assert!(o.jobs >= 1);
        assert!(!o.check);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn module_globs_are_opt_in_and_accept_paths_with_spaces() {
        assert!(Options::default().module_globs.is_empty());
        let path = tmp_file(
            "known-modules.toml",
            "[options]\nmodule_globs = ['_astro/*.js', 'assets/ES modules/*.mjs']\n",
        );
        let options = Options::from_config(&path).unwrap();
        assert_eq!(
            options.module_globs,
            vec!["_astro/*.js", "assets/ES modules/*.mjs"]
        );
        fs::remove_file(path).ok();
    }

    #[test]
    fn no_vm_globs_are_opt_in() {
        assert!(Options::default().no_vm_globs.is_empty());
        let path = tmp_file(
            "no-vm.toml",
            "[options]\nno_vm_globs = ['vendor/ctl*.js']\n",
        );
        let options = Options::from_config(&path).unwrap();
        assert_eq!(options.no_vm_globs, vec!["vendor/ctl*.js"]);
        fs::remove_file(path).ok();
    }

    #[test]
    fn injector_config_resolves_cloak_inputs_relative_to_config() {
        let path = tmp_file(
            "injector.toml",
            "[injector]\nenabled = true\ntarget = 'nested/index.html'\ncloaks = ['cloaks/my page.html', 'cloaks/second']\nshortcut = 'Alt+Shift+Q'\n",
        );
        let options = Options::from_config(&path).unwrap();
        assert!(options.injector.enabled);
        assert_eq!(options.injector.target, PathBuf::from("nested/index.html"));
        assert_eq!(
            options.injector.cloaks[0],
            path.parent().unwrap().join("cloaks/my page.html")
        );
        assert_eq!(options.injector.shortcut, "Alt+Shift+Q");
        fs::remove_file(&path).ok();

        let one = tmp_file(
            "injector-one.toml",
            "[injector]\nenabled = true\ncloaks = 'one.html'\n",
        );
        let options = Options::from_config(&one).unwrap();
        assert_eq!(
            options.injector.cloaks,
            vec![one.parent().unwrap().join("one.html")]
        );
        fs::remove_file(one).ok();
    }

    #[test]
    fn a_word_canary_is_stored_and_a_plain_string_stays_false() {
        let path = tmp_file(
            "word-canary.json",
            r#"{ "canaries": [
                { "value": "uv", "word": true, "reason": "short word" },
                { "value": "scramjet", "reason": "proxy" },
                "wisp"
            ] }"#,
        );
        let list = CanaryList::from_json_file(&path).unwrap();
        assert_eq!(list.canaries[0].value, "uv");
        assert!(list.canaries[0].word);
        assert_eq!(list.canaries[0].reason, "short word");
        assert!(!list.canaries[1].word);
        assert!(!list.canaries[2].word);
        fs::remove_file(&path).ok();

        let config = tmp_file(
            "word-canary.toml",
            "[[canary]]\nvalue = \"uv\"\nword = true\nreason = \"short word\"\n\n[[canary]]\nvalue = \"scramjet\"\n",
        );
        let options = Options::from_config(&config).unwrap();
        assert!(options.canaries[0].word);
        assert_eq!(options.canaries[0].value, "uv");
        assert!(!options.canaries[1].word);
        fs::remove_file(config).ok();
    }

    #[test]
    fn canary_list_json_parses_and_drops_empty_values() {
        let path = tmp_file(
            "canary.json",
            r#"{ "_README": "ignore me",
                "canaries": [
                  { "value": "Fracital", "reason": "brand" },
                  { "value": "", "reason": "blank, dropped" },
                  { "value": "scramjet" }
                ] }"#,
        );
        let list = CanaryList::from_json_file(&path).unwrap();
        assert_eq!(list.canaries.len(), 2);
        assert_eq!(list.canaries[0].value, "Fracital");
        assert_eq!(list.canaries[1].value, "scramjet");
        assert_eq!(list.canaries[1].reason, "");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn name_map_json_parses() {
        let path = tmp_file("names.json", r#"{ "scramjet": "x9", "stomp": "q2" }"#);
        let m = load_name_map(&path).unwrap();
        assert_eq!(m.get("scramjet").map(String::as_str), Some("x9"));
        assert_eq!(m.get("stomp").map(String::as_str), Some("q2"));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn bad_toml_is_a_config_error() {
        let path = tmp_file("broken.toml", "this = = not toml");
        let err = Options::from_config(&path).unwrap_err();
        assert!(matches!(err, Error::Config { .. }));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn manifest_defaults_on_and_is_configurable() {
        // Absent: the default path under dist.
        let a = tmp_file("a.toml", "");
        assert_eq!(
            Options::from_config(&a).unwrap().manifest,
            Some(PathBuf::from(DEFAULT_VENDOR_MANIFEST))
        );
        fs::remove_file(&a).ok();

        // A custom path.
        let b = tmp_file("b.toml", "[options]\nmanifest = \"map/vendor.json\"\n");
        assert_eq!(
            Options::from_config(&b).unwrap().manifest,
            Some(PathBuf::from("map/vendor.json"))
        );
        fs::remove_file(&b).ok();

        // Empty turns it off.
        let c = tmp_file("c.toml", "[options]\nmanifest = \"\"\n");
        assert_eq!(Options::from_config(&c).unwrap().manifest, None);
        fs::remove_file(&c).ok();
    }

    #[test]
    fn asset_optimization_defaults_on_and_is_configurable() {
        // All three default on.
        let d = Options::default();
        assert!(d.optimize_svg && d.minify_html && d.minify_css);
        // A config that omits them stays on.
        let a = tmp_file("osa.toml", "");
        let oa = Options::from_config(&a).unwrap();
        assert!(oa.optimize_svg && oa.minify_html && oa.minify_css);
        fs::remove_file(&a).ok();
        // A config can turn each off independently.
        let b = tmp_file(
            "osb.toml",
            "[options]\noptimize_svg = false\nminify_html = false\nminify_css = false\n",
        );
        let ob = Options::from_config(&b).unwrap();
        assert!(!ob.optimize_svg && !ob.minify_html && !ob.minify_css);
        fs::remove_file(&b).ok();
    }

    #[test]
    fn minify_defaults_on_and_is_configurable() {
        // Default on, and a config that omits it stays on.
        assert!(Options::default().minify);
        let a = tmp_file("mina.toml", "");
        assert!(Options::from_config(&a).unwrap().minify);
        fs::remove_file(&a).ok();
        // A config can turn it off.
        let b = tmp_file("minb.toml", "[options]\nminify = false\n");
        assert!(!Options::from_config(&b).unwrap().minify);
        fs::remove_file(&b).ok();
    }

    #[test]
    fn header_defaults_on_and_config_turns_it_off() {
        assert!(Options::default().header);
        let on = tmp_file("header-on.toml", "");
        assert!(Options::from_config(&on).unwrap().header);
        fs::remove_file(on).ok();
        let off = tmp_file("header-off.toml", "[options]\nheader = false\n");
        assert!(!Options::from_config(&off).unwrap().header);
        fs::remove_file(off).ok();
    }

    #[test]
    fn function_source_and_its_warning_default_on_and_toggle_apart() {
        let defaults = Options::default();
        assert!(defaults.function_source && defaults.function_source_warning);
        let path = tmp_file(
            "fns.toml",
            "[options]\nfunction_source = false\nfunction_source_warning = true\n",
        );
        let options = Options::from_config(&path).unwrap();
        assert!(!options.function_source && options.function_source_warning);
        fs::remove_file(&path).ok();
        let path = tmp_file("fnw.toml", "[options]\nfunction_source_warning = false\n");
        let options = Options::from_config(&path).unwrap();
        assert!(options.function_source && !options.function_source_warning);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn shared_runtime_defaults_off_and_is_configurable() {
        // Default off, and a config that omits it stays off.
        assert!(!Options::default().shared_runtime);
        let a = tmp_file("sra.toml", "");
        assert!(!Options::from_config(&a).unwrap().shared_runtime);
        fs::remove_file(&a).ok();
        // A config can turn it on.
        let b = tmp_file("srb.toml", "[options]\nshared_runtime = true\n");
        assert!(Options::from_config(&b).unwrap().shared_runtime);
        fs::remove_file(&b).ok();
    }

    #[test]
    fn rewrite_required_defaults_true_and_count_parses() {
        let path = tmp_file(
            "rw.toml",
            r#"
[[vendor]]
from = "node_modules/epoxy"
to = "assets/epoxy"

[[vendor.rewrite]]
find = "epoxy.wasm"
to = "ln.{stamp}.wasm"

[[vendor.rewrite]]
find = "dead.wasm"
to = "x"
required = false

[[vendor.rewrite]]
find = "libcurl"
to = "xxxxxxx"
count = 2
"#,
        );
        let o = Options::from_config(&path).unwrap();
        let rw = &o.vendor[0].rewrite;
        assert_eq!(rw.len(), 3);
        assert!(rw[0].required, "required defaults to true");
        assert_eq!(rw[0].count, None);
        assert!(!rw[1].required);
        assert_eq!(rw[2].count, Some(2));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn vendor_json_takes_the_table_fields_and_module_defaults_off() {
        let path = tmp_file(
            "vendor.json",
            r#"[{"from":"node_modules/uv","to":"_astro","mode":"obfuscate"},
                {"from":"lib/esm","to":"m","module":true,
                 "rewrite":[{"find":"a","to":"b","required":false}]}]"#,
        );
        let inputs = Options::load_vendor_json(&path).unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].mode, VendorMode::Obfuscate);
        assert!(!inputs[0].module);
        assert!(inputs[1].module);
        assert!(!inputs[1].rewrite[0].required);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn css_site_precompress_and_out_dir_parse_from_toml() {
        let path = tmp_file(
            "prebake.toml",
            r#"
[options]
precompress = true
out_dir = "dist-baked"

[css]
minify = true
nesting = true
prefix = true
dead_rules = true
unused_symbols = ["legacy-banner", "fadeOld"]

[css.browsers]
chrome = "100"
safari = "15.4"

[site]
framework = "vite-spa"
immutable_prefixes = ["static/"]
spa_fallback = "200.html"
not_found = "404.html"
"#,
        );
        let o = Options::from_config(&path).unwrap();
        assert!(o.precompress);
        assert_eq!(o.out_dir, Some(PathBuf::from("dist-baked")));
        assert!(o.minify_css && o.css.minify && o.css.nesting && o.css.prefix && o.css.dead_rules);
        assert_eq!(o.css.unused_symbols, vec!["legacy-banner", "fadeOld"]);
        let b = o.css.browsers.as_ref().unwrap();
        assert_eq!(b.chrome.as_deref(), Some("100"));
        assert_eq!(b.safari.as_deref(), Some("15.4"));
        assert_eq!(o.site.framework, Some(SiteFramework::ViteSpa));
        assert_eq!(o.site.immutable_prefixes, vec!["static/"]);
        assert_eq!(o.site.spa_fallback.as_deref(), Some("200.html"));
        assert_eq!(o.site.not_found.as_deref(), Some("404.html"));
        fs::remove_file(&path).ok();
    }
}
