//! Configuration, shared diagnostic types, and file discovery for `tidy`.

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Default glob patterns ignored during file discovery.
const DEFAULT_IGNORES: &[&str] = &[
    "node_modules/**",
    "target/**",
    "dist/**",
    "lib/**",
    ".git/**",
    "vendor/**",
    ".wrangler/**",
    "worktrees/**",
    ".astro/**",
    "package-lock.json",
    "**/package-lock.json",
    "Cargo.lock",
];

/// Default JavaScript/TypeScript runtime environments enabled for linting.
const DEFAULT_ENVIRONMENTS: &[&str] = &["browser", "worker", "serviceworker", "node", "es2024"];

/// Default files exempted from AI attribution checks because they document the rule.
const DEFAULT_ATTRIBUTION_IGNORES: &[&str] = &["AGENTS.md", "CLAUDE.md", "scripts/check-prose.mjs"];

/// Default canonical changelog sections, matching powerMouse's release order.
const DEFAULT_CHANGELOG_SECTIONS: &[&str] = &[
    "Build",
    "Performance",
    "Transport",
    "Demo and API",
    "CI",
    "Deployment",
    "Dependencies",
    "Security",
    "Fidelity",
    "Fixes",
    "Origin isolation",
    "Docs",
    "Known limitations",
];

/// Directories always skipped while walking the workspace tree.
const HARDCODED_SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist"];

/// Severity of a diagnostic emitted by `fmt`, `lint`, or `check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// A failure that causes the check to exit non-zero.
    Error,
    /// A non-fatal warning.
    Warn,
}

/// Configured enforcement level for a lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleLevel {
    /// Rule is disabled.
    Off,
    /// Violations are reported as warnings.
    Warn,
    /// Violations are reported as errors.
    Error,
}

/// A single diagnostic reported by `fmt`, `lint`, or `check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Path to the offending file (or short commit hash for commit checks).
    pub file: PathBuf,
    /// 1-based line number, or 0 for file-level diagnostics.
    pub line: usize,
    /// 1-based column number, or 0 when unknown.
    pub col: usize,
    /// Identifier of the rule that emitted the diagnostic.
    pub rule: String,
    /// Severity level of the diagnostic.
    pub severity: Severity,
    /// Human-readable description of the problem.
    pub message: String,
    /// Whether an automatic fix is available for this diagnostic.
    pub fixable: bool,
}

/// Rule restricting property accesses on a named object within matched files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestrictedMemberRule {
    /// Global or identifier name whose member accesses are checked (e.g. `"navigator"`).
    pub object: String,
    /// Glob patterns selecting files where this restriction applies.
    pub files: Vec<String>,
    /// Glob patterns exempted from this restriction.
    #[serde(default)]
    pub ignores: Vec<String>,
    /// Explicitly allowed member names on `object`.
    #[serde(default)]
    pub allowed: Vec<String>,
    /// Optional path to a source file from which allowed member names are extracted.
    #[serde(default)]
    pub allowed_from_file: Option<PathBuf>,
    /// Optional regex with one capture group extracting a JS/JSON array of allowed names.
    #[serde(default)]
    pub allowed_regex: Option<String>,
    /// Optional custom diagnostic message when a disallowed member is accessed.
    #[serde(default)]
    pub message: Option<String>,
}

/// Formatting options for `tidy::fmt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FmtConfig {
    /// Indent with tabs instead of spaces.
    pub use_tabs: bool,
    /// Visual width of one indentation level in spaces.
    pub tab_width: usize,
    /// Prefer single quotes over double quotes in JS/TS strings.
    pub single_quote: bool,
    /// Target maximum line width.
    pub print_width: usize,
    /// Sort ES module import declarations.
    pub sort_imports: bool,
    /// Ensure non-empty files end with a trailing newline.
    pub trailing_newline: bool,
    /// Strip trailing horizontal whitespace from lines.
    pub trim_trailing_whitespace: bool,
}

impl Default for FmtConfig {
    fn default() -> Self {
        Self {
            use_tabs: true,
            tab_width: 2,
            single_quote: true,
            print_width: 80,
            sort_imports: true,
            trailing_newline: true,
            trim_trailing_whitespace: true,
        }
    }
}

/// Linting options for `tidy::lint`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LintConfig {
    /// Per-rule severity overrides keyed by rule name.
    pub rules: BTreeMap<String, RuleLevel>,
    /// Extra global identifiers treated as defined.
    pub globals: Vec<String>,
    /// Named runtime environments whose built-in globals are allowed.
    pub environments: Vec<String>,
    /// Custom restricted member access rules.
    pub restricted_members: Vec<RestrictedMemberRule>,
    /// Regex pattern for unused function parameters that should be ignored.
    pub args_ignore_pattern: String,
    /// Whether `no-constant-condition` flags constant loop conditions like `while (true)`.
    pub check_loops: bool,
}

impl Default for LintConfig {
    fn default() -> Self {
        Self {
            rules: BTreeMap::new(),
            globals: Vec::new(),
            environments: DEFAULT_ENVIRONMENTS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            restricted_members: Vec::new(),
            args_ignore_pattern: "^_".to_string(),
            check_loops: false,
        }
    }
}

/// Prose and style-hygiene options for `tidy::check`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProseConfig {
    /// Flag em-dash (`U+2014`) characters in tracked text.
    pub check_em_dash: bool,
    /// Flag en-dash (`U+2013`) characters in tracked text.
    pub check_en_dash: bool,
    /// Flag typographic curly quotes in tracked text.
    pub check_curly_quotes: bool,
    /// Flag AI co-author trailers and generated-by banners.
    pub check_ai_attribution: bool,
    /// Enable the strict banned-phrase scan from `AGENTS.md`.
    pub strict_slop: bool,
    /// Glob patterns exempted from dash, quote, and slop checks.
    pub ignore_files: Vec<String>,
    /// Glob patterns exempted from AI attribution checks.
    pub attribution_ignore_files: Vec<String>,
}

impl Default for ProseConfig {
    fn default() -> Self {
        Self {
            check_em_dash: true,
            check_en_dash: false,
            check_curly_quotes: false,
            check_ai_attribution: true,
            strict_slop: false,
            ignore_files: Vec::new(),
            attribution_ignore_files: DEFAULT_ATTRIBUTION_IGNORES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }
}

/// Changelog fragment validation and fold options for `tidy::check`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChangelogConfig {
    /// Directory containing changelog fragment files, relative to repo root.
    pub dir: PathBuf,
    /// Path to the main changelog file, relative to repo root.
    pub file: PathBuf,
    /// Allowed `### <Section>` headings in canonical release order.
    pub sections: Vec<String>,
}

impl Default for ChangelogConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("changes"),
            file: PathBuf::from("CHANGELOG.md"),
            sections: DEFAULT_CHANGELOG_SECTIONS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }
}

fn default_ignores() -> Vec<String> {
    DEFAULT_IGNORES.iter().map(|s| (*s).to_string()).collect()
}

/// Top-level configuration for the `tidy` suite (`fmt`, `lint`, and `check`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TidyConfig {
    /// Glob patterns ignored across formatting, linting, and prose checks.
    #[serde(default = "default_ignores")]
    pub ignores: Vec<String>,
    /// Formatter configuration.
    #[serde(default)]
    pub fmt: FmtConfig,
    /// Linter configuration.
    #[serde(default)]
    pub lint: LintConfig,
    /// Prose and attribution check configuration.
    #[serde(default)]
    pub prose: ProseConfig,
    /// Changelog fragment configuration.
    #[serde(default)]
    pub changelog: ChangelogConfig,
}

impl Default for TidyConfig {
    fn default() -> Self {
        Self {
            ignores: default_ignores(),
            fmt: FmtConfig::default(),
            lint: LintConfig::default(),
            prose: ProseConfig::default(),
            changelog: ChangelogConfig::default(),
        }
    }
}

impl TidyConfig {
    /// Load `TidyConfig` from `explicit`, `estrogen.toml` (`[tidy]`), or `.estrogen-tidy.toml`.
    ///
    /// Also merges patterns from `.prettierignore` in `root` into `ignores` when present.
    pub fn load(root: &Path, explicit: Option<&Path>) -> Result<Self, String> {
        let mut config = if let Some(path) = explicit {
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                root.join(path)
            };
            parse_config_file(&resolved, false)?
        } else {
            let estrogen_toml = root.join("estrogen.toml");
            let tidy_toml = root.join(".estrogen-tidy.toml");
            if estrogen_toml.is_file() {
                parse_config_file(&estrogen_toml, true)?
            } else if tidy_toml.is_file() {
                parse_config_file(&tidy_toml, false)?
            } else {
                Self::default()
            }
        };

        let prettierignore = root.join(".prettierignore");
        if prettierignore.is_file() {
            if let Ok(text) = std::fs::read_to_string(&prettierignore) {
                for pat in parse_ignore_file(&text) {
                    if !config.ignores.contains(&pat) {
                        config.ignores.push(pat);
                    }
                }
            }
        }

        Ok(config)
    }
}

/// Parse a TOML config file. When `only_tidy_table` is true, read `[tidy]` if present
/// and fall back to defaults when the file has no `[tidy]` table.
fn parse_config_file(path: &Path, only_tidy_table: bool) -> Result<TidyConfig, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let value: toml::Value =
        toml::from_str(&raw).map_err(|err| format!("failed to parse {}: {err}", path.display()))?;

    if let Some(tidy_section) = value.get("tidy") {
        return tidy_section
            .clone()
            .try_into::<TidyConfig>()
            .map_err(|err| format!("invalid [tidy] config in {}: {err}", path.display()));
    }

    if only_tidy_table {
        return Ok(TidyConfig::default());
    }

    value
        .try_into::<TidyConfig>()
        .map_err(|err| format!("invalid tidy config in {}: {err}", path.display()))
}

/// Parse a `.prettierignore`-style file into glob patterns.
fn parse_ignore_file(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let cleaned = line.trim_start_matches('/').trim_end_matches('/');
        if cleaned.is_empty() {
            continue;
        }
        out.push(cleaned.to_string());
        if !cleaned.ends_with("/**") {
            out.push(format!("{cleaned}/**"));
        }
    }
    out
}

/// Compile a slice of glob patterns into a `GlobSet`, expanding directory-like entries.
pub(crate) fn build_glob_set(patterns: &[String]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for raw in patterns {
        let pat = raw.trim().trim_start_matches("./").trim_start_matches('/');
        if pat.is_empty() {
            continue;
        }
        if let Ok(g) = Glob::new(pat) {
            builder.add(g);
        }
        if let Some(stripped) = pat.strip_suffix('/') {
            if let Ok(g) = Glob::new(stripped) {
                builder.add(g);
            }
            if let Ok(g) = Glob::new(&format!("{stripped}/**")) {
                builder.add(g);
            }
        } else if !pat.ends_with("/**") && !pat.contains('*') {
            if let Ok(g) = Glob::new(&format!("{pat}/**")) {
                builder.add(g);
            }
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

/// Normalize a path relative to `base_dir` with forward slashes for glob matching.
pub(crate) fn relative_posix(path: &Path, base_dir: &Path) -> String {
    let rel = path.strip_prefix(base_dir).unwrap_or(path);
    rel.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

/// Check whether `path` has a lowercase extension listed in `exts` (without leading dot).
fn has_matching_ext(path: &Path, exts: &[&str]) -> bool {
    if exts.is_empty() {
        return true;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    exts.iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&lower))
}

/// Walk `roots` (or `base_dir` when `roots` is empty), skipping ignored paths and
/// filtering files by lowercase extension (without leading dot).
///
/// Returns a sorted, deduplicated list of matching file paths.
pub fn collect_files(
    roots: &[PathBuf],
    base_dir: &Path,
    ignores: &[String],
    exts: &[&str],
) -> Vec<PathBuf> {
    let ignore_set = build_glob_set(ignores);
    let targets: Vec<PathBuf> = if roots.is_empty() {
        vec![base_dir.to_path_buf()]
    } else {
        roots
            .iter()
            .map(|r| {
                if r.is_absolute() {
                    r.clone()
                } else {
                    base_dir.join(r)
                }
            })
            .collect()
    };

    let mut files = Vec::new();
    for target in targets {
        if !target.exists() {
            continue;
        }
        if target.is_file() {
            let rel = relative_posix(&target, base_dir);
            if !ignore_set.is_match(&rel) && has_matching_ext(&target, exts) {
                files.push(target);
            }
            continue;
        }

        let walker = WalkDir::new(&target).into_iter().filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    if HARDCODED_SKIP_DIRS.contains(&name) {
                        return false;
                    }
                }
                let rel = relative_posix(entry.path(), base_dir);
                if ignore_set.is_match(&rel) {
                    return false;
                }
            }
            true
        });

        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let rel = relative_posix(path, base_dir);
            if ignore_set.is_match(&rel) {
                continue;
            }
            if has_matching_ext(path, exts) {
                files.push(path.to_path_buf());
            }
        }
    }

    files.sort();
    files.dedup();
    files
}
