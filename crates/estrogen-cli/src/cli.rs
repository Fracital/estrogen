//! Argument parsing and option assembly for the `estrogen` binary.
//!
//! [`Cli`] is the clap-derived argument set. The flags live in [`Common`], shared
//! by the default obfuscate-only run and the `build` subcommand that vendors the
//! configured inputs into the dist first. [`Cli::build_options`] loads the config
//! file when one is given, then overlays the flags that override it (`--canary`,
//! `--names`, `--sourcemap`, `--seed`, `--jobs`, `--check`) and returns the
//! [`Options`] the run uses.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use estrogen_core::options::{load_name_map, CanaryList};
use estrogen_core::{Error, Options};

/// estrogen: a post-build web obfuscator. It rewrites a built directory in place,
/// and with `build` it vendors the configured inputs into the dist first.
#[derive(Debug, Parser)]
#[command(name = "estrogen", version, about, long_about = None)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    /// The subcommand, or none for an obfuscate-only run.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Flags for the default obfuscate-only run.
    #[command(flatten)]
    pub common: Common,
}

/// The subcommands beyond the default obfuscate-only run.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Vendor the configured `[[vendor]]` inputs into the dist roots, then
    /// obfuscate. Needs `[[vendor]]` tables in the config.
    Build {
        /// Flags for the build run.
        #[command(flatten)]
        common: Box<Common>,
    },
    /// Lint JavaScript and TypeScript files with the native OXC linter.
    Lint(LintArgs),
    /// Format source files and sort imports deterministically.
    Fmt(FmtArgs),
    /// Run repo hygiene checks (prose/slop, commit messages, and changelog fragments).
    Check(CheckArgs),
    /// Run fmt, lint, and check together in one fast pass.
    Tidy(TidyArgs),
}

/// Arguments for `estrogen lint`.
#[derive(Debug, Clone, Args)]
pub struct LintArgs {
    /// Files or directories to lint (defaults to current directory).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Apply safe auto-fixes in place.
    #[arg(long = "fix")]
    pub fix: bool,

    /// Emit machine-readable JSON output.
    #[arg(long = "json")]
    pub json: bool,

    /// Print nothing when there are no errors.
    #[arg(long = "quiet")]
    pub quiet: bool,

    /// Explicit estrogen.toml or .estrogen-tidy.toml config file.
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Option<PathBuf>,
}

/// Arguments for `estrogen fmt`.
#[derive(Debug, Clone, Args)]
pub struct FmtArgs {
    /// Files or directories to format (defaults to current directory).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Check whether files are formatted without writing changes (exits 1 if not).
    #[arg(long = "check")]
    pub check: bool,

    /// Write formatted files in place (default unless --check is set).
    #[arg(long = "write")]
    pub write: bool,

    /// Disable deterministic import sorting for this run.
    #[arg(long = "no-sort-imports")]
    pub no_sort_imports: bool,

    /// Emit machine-readable JSON output.
    #[arg(long = "json")]
    pub json: bool,

    /// Print nothing unless files need formatting or errors occur.
    #[arg(long = "quiet")]
    pub quiet: bool,

    /// Explicit estrogen.toml or .estrogen-tidy.toml config file.
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Option<PathBuf>,
}

/// Arguments for `estrogen check`.
#[derive(Debug, Clone, Args)]
pub struct CheckArgs {
    /// Files or directories to check (defaults to current directory).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Run only the prose/slop check.
    #[arg(long = "prose")]
    pub prose: bool,

    /// Run only the changelog fragment check.
    #[arg(long = "changelog")]
    pub changelog: bool,

    /// Fold validated changes/*.md fragments into CHANGELOG.md.
    #[arg(long = "changelog-fold")]
    pub changelog_fold: bool,

    /// Release heading to fold changelog fragments into (e.g. "0.6.0").
    #[arg(long = "release", value_name = "VERSION")]
    pub release: Option<String>,

    /// Show what --changelog-fold would move without writing files.
    #[arg(long = "dry-run")]
    pub dry_run: bool,

    /// Check git commit messages in `<base>..<head>` for em dashes and AI attribution.
    #[arg(long = "commits", num_args = 2, value_names = ["BASE", "HEAD"])]
    pub commits: Option<Vec<String>>,

    /// Enable strict AGENTS.md slop-word scanning.
    #[arg(long = "strict-slop")]
    pub strict_slop: bool,

    /// Emit machine-readable JSON output.
    #[arg(long = "json")]
    pub json: bool,

    /// Print nothing when all checks pass.
    #[arg(long = "quiet")]
    pub quiet: bool,

    /// Explicit estrogen.toml or .estrogen-tidy.toml config file.
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Option<PathBuf>,
}

/// Arguments for `estrogen tidy`.
#[derive(Debug, Clone, Args)]
pub struct TidyArgs {
    /// Files or directories to check or fix (defaults to current directory).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Format files and apply safe lint fixes in place.
    #[arg(long = "fix")]
    pub fix: bool,

    /// Enable strict AGENTS.md slop-word scanning.
    #[arg(long = "strict-slop")]
    pub strict_slop: bool,

    /// Disable deterministic import sorting for this run.
    #[arg(long = "no-sort-imports")]
    pub no_sort_imports: bool,

    /// Emit machine-readable JSON output.
    #[arg(long = "json")]
    pub json: bool,

    /// Print nothing when all checks pass.
    #[arg(long = "quiet")]
    pub quiet: bool,

    /// Explicit estrogen.toml or .estrogen-tidy.toml config file.
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Option<PathBuf>,
}

/// The arguments shared by every run mode.
#[derive(Debug, Clone, Args)]
pub struct Common {
    /// One or more built directories to rewrite in place.
    #[arg(value_name = "DIR")]
    pub dirs: Vec<PathBuf>,

    /// Enable the live injector and select an HTML page relative to each dist.
    #[arg(long = "cloak-target", value_name = "HTML")]
    pub cloak_target: Option<PathBuf>,

    /// A frontend build directory or HTML page to load into the overlay.
    /// Repeat to list several pages. Also enables the live injector.
    #[arg(long = "cloaks", value_name = "PAGE_OR_DIR")]
    pub cloaks: Vec<PathBuf>,

    /// Keyboard shortcut for the overlay, for example Ctrl+E or Ctrl+Shift+Q.
    #[arg(long = "cloak-shortcut", value_name = "KEYS")]
    pub cloak_shortcut: Option<String>,

    /// Cover only a selected decoy region so surrounding page chrome stays visible.
    #[arg(long = "cloak-mount", value_name = "CSS_SELECTOR")]
    pub cloak_mount: Option<String>,

    /// The served directory for the overlay runtime and frontends, relative to
    /// each dist. By default a name derived from the injector config
    #[arg(long = "cloak-path", value_name = "DIR")]
    pub cloak_path: Option<String>,

    /// Expose the overlay's show, hide, toggle and select API on this global.
    /// By default no global is set
    #[arg(long = "cloak-api", value_name = "NAME")]
    pub cloak_api: Option<String>,

    /// estrogen config file (TOML): per-site names, canary list, vendor inputs.
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Option<PathBuf>,

    /// Vendor inputs as JSON: an array of objects with the fields of a
    /// `[[vendor]]` table. Repeatable; each file's inputs are added after the
    /// config's. `build` vendors them.
    #[arg(long = "vendor-file", value_name = "FILE")]
    pub vendor_files: Vec<PathBuf>,

    /// Where `build` writes the vendor manifest. A relative path lands under
    /// each dist root, an absolute one is used as is. Overrides the config's
    /// `manifest`. The default is `estrogen-vendor-manifest.json` under dist.
    #[arg(long = "manifest", value_name = "FILE", conflicts_with = "no_manifest")]
    pub manifest: Option<PathBuf>,

    /// Write no vendor manifest. Use it when the dist is served as is and the
    /// app already knows where its vendored files are.
    #[arg(long = "no-manifest")]
    pub no_manifest: bool,

    /// Canary list (JSON). Overrides the config's canaries.
    #[arg(long = "canary", value_name = "FILE")]
    pub canary: Option<PathBuf>,

    /// Match canaries without regard to ASCII case (`scramjet` also matches
    /// `Scramjet`). The default is exact case
    #[arg(long = "canary-ignore-case")]
    pub canary_ignore_case: bool,

    /// Proxy and store name map (JSON). Overrides the config's names.
    #[arg(long = "names", value_name = "FILE")]
    pub names: Option<PathBuf>,

    /// Write private source maps here. The default is to write none.
    #[arg(long = "sourcemap", value_name = "DIR")]
    pub sourcemap: Option<PathBuf>,

    /// Deterministic seed, hex, for tests only. The default is random.
    #[arg(long = "seed", value_name = "HEX")]
    pub seed: Option<String>,

    /// How many files to process in parallel. The default is the CPU count.
    #[arg(short = 'j', long = "jobs", value_name = "N")]
    pub jobs: Option<usize>,

    /// Report only, write nothing, and exit nonzero if anything is unprotected.
    #[arg(long = "check")]
    pub check: bool,

    /// Do not compile app chunks to the bytecode VM; use the literal-pool and
    /// name passes for every app chunk instead. The VM is on by default.
    #[arg(long = "no-vm")]
    pub no_vm: bool,

    /// Rename top-level names in a classic script too, the way an ES module's
    /// already are. Off by default, since a classic script's top-level
    /// `function` or `var` can
    /// be a global another file reads by name. Set it when the chunk is
    /// self-contained and its top-level names are private.
    #[arg(long = "top-level")]
    pub top_level: bool,

    /// Emit the VM runtime once as a shared module that each ES-module VM chunk
    /// imports, instead of inlining a copy in every chunk. Off by default. It
    /// shrinks a build with many VM chunks (each otherwise carries its own
    /// runtime); a classic-script chunk keeps the inline copy.
    #[arg(long = "shared-runtime")]
    pub shared_runtime: bool,

    /// Treat matching JavaScript files as ES modules, even without import/export
    /// syntax. Repeat for multiple globs relative to the dist root. Use only
    /// when those files are loaded with type="module" or imported as ESM.
    #[arg(long = "module-glob", value_name = "GLOB")]
    pub module_globs: Vec<String>,

    /// Keep matching JavaScript files out of the bytecode VM; they take the
    /// literal-pool and name passes instead. Repeat for multiple globs relative
    /// to the dist root. Use it for code that rebuilds functions from their own
    /// source text in a way `function_source` cannot find, such as a function
    /// passed in and stringified through a parameter.
    #[arg(long = "no-vm-glob", value_name = "GLOB")]
    pub no_vm_globs: Vec<String>,

    /// Do not keep the source text of a VM function the code turns into a
    /// string (`f.toString()`, `f + ''`, `String(f)`). Such a function then
    /// reads as `[native code]`, and code that rebuilds it from its text breaks.
    #[arg(long = "no-function-source")]
    pub no_function_source: bool,

    /// Do not print the warning that lists functions the code turns into
    /// strings.
    #[arg(long = "no-function-source-warning")]
    pub no_function_source_warning: bool,

    /// Do not collapse the edit-and-splice JS output to a single line; keep the
    /// edit-preserving output and its private source map. Minification is on by
    /// default; it reprints the literal and proxy pass output as one line, with
    /// newlines only inside backtick template literals. The VM path is one line
    /// either way.
    #[arg(long = "no-minify")]
    pub no_minify: bool,

    /// Do not optimize `.svg` asset files. SVG optimization is on by default; it
    /// shrinks each plain image SVG with the SVGO default job set and replaces a
    /// site's separate `svgmin` step.
    #[arg(long = "no-optimize-svg")]
    pub no_optimize_svg: bool,

    /// Do not minify `.html` shells. HTML minification is on by default; it
    /// strips comments and collapses insignificant whitespace before the cloak
    /// pass, leaving `<pre>`, `<textarea>`, `<script>` and `<style>` intact.
    #[arg(long = "no-minify-html")]
    pub no_minify_html: bool,

    /// Do not minify `.css` stylesheets. CSS minification is on by default.
    #[arg(long = "no-minify-css")]
    pub no_minify_css: bool,

    /// Emit Brotli (`.br`) and gzip (`.gz`) precompressed sidecar files next to
    /// compressible served assets.
    #[arg(long = "precompress")]
    pub precompress: bool,

    /// Stage the build into a sibling temporary directory and atomically swap it
    /// into this output directory, leaving the input directory untouched.
    #[arg(long = "out-dir", value_name = "DIR")]
    pub out_dir: Option<PathBuf>,

    /// Compile inline `<script>` bodies to the bytecode VM too. By default they
    /// take the literal pool, since each inline VM chunk carries its own runtime
    #[arg(long = "inline-vm")]
    pub inline_vm: bool,

    /// Insert opaque-predicate dead branches in VM bytecode, an
    /// anti-devirtualization measure. Off by default: it adds inert work and
    /// bytes to every scope body, so it trades a little speed and size for a
    /// higher reconstruction cost.
    #[arg(long = "vm-harden")]
    pub vm_harden: bool,

    /// Write no generated comment header. Decoder-backed repeat runs recognize
    /// the existing code structure instead. Cannot be combined with --marker
    #[arg(long = "no-header", conflicts_with = "marker")]
    pub no_header: bool,

    /// The header comment for each protected file, in place of `generated by
    /// https://estro.help`. An empty value is the legacy spelling of --no-header
    #[arg(long = "marker", value_name = "TEXT")]
    pub marker: Option<String>,

    /// Write a JSON report of the run to this file: each file's status and
    /// protection, the VM fallback reasons, and the error that stopped the run
    #[arg(long = "report", value_name = "FILE")]
    pub report: Option<PathBuf>,

    /// Exit 4 when any JS chunk is protected by something other than the VM
    #[arg(long = "require-vm")]
    pub require_vm: bool,

    /// Exit 5 when VM chunks turn more than N functions into strings
    #[arg(long = "max-function-source", value_name = "N")]
    pub max_function_source: Option<usize>,

    /// Watch the directories and re-run on each change until stopped.
    #[arg(long = "watch")]
    pub watch: bool,

    /// Print nothing but errors.
    #[arg(long = "quiet")]
    pub quiet: bool,

    /// Print a line per file.
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,
}

impl Cli {
    /// The active flags, from the subcommand or the top-level run.
    pub fn common(&self) -> &Common {
        match &self.command {
            Some(Command::Build { common }) => common.as_ref(),
            _ => &self.common,
        }
    }

    /// Whether this is a `build` run (vendor, then obfuscate).
    pub fn is_build(&self) -> bool {
        matches!(self.command, Some(Command::Build { .. }))
    }

    /// The directories to process.
    pub fn dirs(&self) -> Vec<PathBuf> {
        self.common().dirs.clone()
    }

    /// Assemble the run options: load the config, then overlay the flags.
    pub fn build_options(&self) -> Result<Options, Error> {
        let common = self.common();
        let mut options = match &common.config {
            Some(path) => Options::from_config(path)?,
            None => Options::default(),
        };

        for path in &common.vendor_files {
            options.vendor.extend(Options::load_vendor_json(path)?);
        }
        if common.no_manifest {
            options.manifest = None;
        } else if let Some(path) = &common.manifest {
            options.manifest = Some(path.clone());
        }
        if let Some(path) = &common.canary {
            let list = CanaryList::from_json_file(path)?;
            options.canaries = list.canaries;
            options.canary_ignore_case |= list.ignore_case;
        }
        if common.canary_ignore_case {
            options.canary_ignore_case = true;
        }
        if let Some(path) = &common.names {
            options.names = load_name_map(path)?;
        }
        if let Some(dir) = &common.sourcemap {
            options.sourcemap_dir = Some(dir.clone());
        }
        if let Some(hex) = &common.seed {
            options.seed = Some(parse_hex(hex).map_err(|message| Error::Config {
                path: PathBuf::from("--seed"),
                message,
            })?);
        }
        if let Some(jobs) = common.jobs {
            if jobs > 0 {
                options.jobs = jobs;
            }
        }
        if common.check {
            options.check = true;
        }
        if common.no_vm {
            options.vm = false;
        }
        if common.top_level {
            options.top_level_names = true;
        }
        if common.shared_runtime {
            options.shared_runtime = true;
        }
        if !common.module_globs.is_empty() {
            options.module_globs.clone_from(&common.module_globs);
        }
        if !common.no_vm_globs.is_empty() {
            options.no_vm_globs.clone_from(&common.no_vm_globs);
        }
        if common.no_function_source {
            options.function_source = false;
        }
        if common.no_function_source_warning {
            options.function_source_warning = false;
        }
        if common.no_minify {
            options.minify = false;
        }
        if common.no_optimize_svg {
            options.optimize_svg = false;
        }
        if common.no_minify_html {
            options.minify_html = false;
        }
        if common.no_minify_css {
            options.minify_css = false;
            options.css.minify = false;
        }
        if common.precompress {
            options.precompress = true;
        }
        if let Some(out_dir) = &common.out_dir {
            options.out_dir = Some(out_dir.clone());
        }
        if common.inline_vm {
            options.inline_vm = true;
        }
        if common.vm_harden {
            options.vm_harden = true;
        }
        if common.no_header {
            options.header = false;
        }
        if let Some(marker) = &common.marker {
            options.marker = Some(marker.clone());
        }
        if common.require_vm {
            options.require_vm = true;
        }
        if let Some(max) = common.max_function_source {
            options.max_function_source = Some(max);
        }

        if let Some(target) = &common.cloak_target {
            options.injector.target = target.clone();
            options.injector.enabled = true;
        }
        if !common.cloaks.is_empty() {
            options.injector.cloaks = common.cloaks.clone();
            options.injector.enabled = true;
        }
        if let Some(shortcut) = &common.cloak_shortcut {
            options.injector.shortcut.clone_from(shortcut);
            options.injector.enabled = true;
        }
        if let Some(mount) = &common.cloak_mount {
            options.injector.mount = Some(mount.clone());
            options.injector.enabled = true;
        }
        if let Some(path) = &common.cloak_path {
            options.injector.path = Some(path.clone());
        }
        if let Some(api) = &common.cloak_api {
            options.injector.api = Some(api.clone());
        }

        Ok(options)
    }
}

/// Parse a hex string into bytes. The seed is tests-only, so the only rules are
/// an even length and hex digits.
fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let s = input.strip_prefix("0x").unwrap_or(input);
    if s.is_empty() {
        return Err("seed is empty".to_string());
    }
    if !s.len().is_multiple_of(2) {
        return Err(format!(
            "seed has an odd number of hex digits ({})",
            s.len()
        ));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| format!("seed has a non-hex digit near {:?}", &s[i..i + 2]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).unwrap()
    }

    #[test]
    fn minimal_args_take_one_dir() {
        let cli = parse(&["estrogen", "dist"]);
        assert_eq!(cli.dirs(), vec![PathBuf::from("dist")]);
        assert!(!cli.is_build());
        assert!(!cli.common().check);
        assert!(!cli.common().quiet);
        assert!(!cli.common().verbose);
    }

    #[test]
    fn several_dirs_are_accepted() {
        let cli = parse(&["estrogen", "dist", "aws/dist", "svg/jsdelivr"]);
        assert_eq!(cli.dirs().len(), 3);
    }

    #[test]
    fn no_dir_parses_with_an_empty_list() {
        // dirs is validated in the front end, not by clap, so both run modes can
        // share the flag set. An empty list is rejected at run time.
        let cli = parse(&["estrogen"]);
        assert!(cli.dirs().is_empty());
    }

    #[test]
    fn build_subcommand_takes_dirs_and_flags() {
        let cli = parse(&["estrogen", "build", "-c", "estrogen.toml", "dist"]);
        assert!(cli.is_build());
        assert_eq!(cli.dirs(), vec![PathBuf::from("dist")]);
        assert_eq!(cli.common().config, Some(PathBuf::from("estrogen.toml")));
    }

    #[test]
    fn watch_flag_parses() {
        let cli = parse(&["estrogen", "--watch", "dist"]);
        assert!(cli.common().watch);
        assert!(!parse(&["estrogen", "dist"]).common().watch);
    }

    #[test]
    fn short_and_long_flags_parse() {
        let cli = parse(&[
            "estrogen",
            "-c",
            "estrogen.toml",
            "--canary",
            "canary.json",
            "--names",
            "names.json",
            "--sourcemap",
            "maps",
            "--seed",
            "00ff",
            "-j",
            "4",
            "--check",
            "-v",
            "dist",
        ]);
        let c = cli.common();
        assert_eq!(c.config, Some(PathBuf::from("estrogen.toml")));
        assert_eq!(c.canary, Some(PathBuf::from("canary.json")));
        assert_eq!(c.names, Some(PathBuf::from("names.json")));
        assert_eq!(c.sourcemap, Some(PathBuf::from("maps")));
        assert_eq!(c.seed.as_deref(), Some("00ff"));
        assert_eq!(c.jobs, Some(4));
        assert!(c.check);
        assert!(c.verbose);
    }

    #[test]
    fn seed_overlays_into_options() {
        let cli = parse(&["estrogen", "--seed", "0xdeadbeef", "dist"]);
        let opts = cli.build_options().unwrap();
        assert_eq!(opts.seed, Some(vec![0xde, 0xad, 0xbe, 0xef]));
    }

    #[test]
    fn default_options_without_config() {
        let cli = parse(&["estrogen", "dist"]);
        let opts = cli.build_options().unwrap();
        assert!(opts.names.is_empty());
        assert!(opts.canaries.is_empty());
        assert!(opts.seed.is_none());
        assert!(!opts.check);
        assert!(opts.vendor.is_empty());
        assert!(opts.module_globs.is_empty());
    }

    #[test]
    fn explicit_module_globs_preserve_cli_patterns() {
        let opts = parse(&[
            "estrogen",
            "--module-glob",
            "_astro/*.js",
            "--module-glob",
            "assets/es modules/*.js",
            "dist",
        ])
        .build_options()
        .unwrap();
        assert_eq!(
            opts.module_globs,
            vec!["_astro/*.js", "assets/es modules/*.js"]
        );
    }

    #[test]
    fn check_flag_sets_option() {
        let cli = parse(&["estrogen", "--check", "dist"]);
        let opts = cli.build_options().unwrap();
        assert!(opts.check);
    }

    #[test]
    fn asset_optimization_is_on_by_default_and_flags_turn_it_off() {
        let on = parse(&["estrogen", "dist"]).build_options().unwrap();
        assert!(on.optimize_svg && on.minify_html && on.minify_css);
        let off = parse(&[
            "estrogen",
            "--no-optimize-svg",
            "--no-minify-html",
            "--no-minify-css",
            "dist",
        ])
        .build_options()
        .unwrap();
        assert!(!off.optimize_svg && !off.minify_html && !off.minify_css);
    }

    #[test]
    fn minify_is_on_by_default_and_the_flag_turns_it_off() {
        assert!(parse(&["estrogen", "dist"]).build_options().unwrap().minify);
        let off = parse(&["estrogen", "--no-minify", "dist"])
            .build_options()
            .unwrap();
        assert!(!off.minify);
    }

    #[test]
    fn vendor_files_add_inputs_after_the_config() {
        let path =
            std::env::temp_dir().join(format!("estrogen-cli-vendor-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"[{"from":"a","to":"x"},{"from":"b","to":"y","mode":"obfuscate"}]"#,
        )
        .unwrap();
        let file = path.display().to_string();
        let options = parse(&["estrogen", "build", "--vendor-file", &file, "dist"])
            .build_options()
            .unwrap();
        std::fs::remove_file(&path).ok();
        let to: Vec<&str> = options.vendor.iter().map(|v| v.to.as_str()).collect();
        assert_eq!(to, ["x", "y"]);
    }

    #[test]
    fn manifest_flags_move_or_drop_the_vendor_manifest() {
        let default = parse(&["estrogen", "build", "dist"])
            .build_options()
            .unwrap();
        assert_eq!(
            default.manifest,
            Some(PathBuf::from("estrogen-vendor-manifest.json"))
        );
        let moved = parse(&["estrogen", "build", "--manifest", "../vendor.json", "dist"])
            .build_options()
            .unwrap();
        assert_eq!(moved.manifest, Some(PathBuf::from("../vendor.json")));
        let none = parse(&["estrogen", "build", "--no-manifest", "dist"])
            .build_options()
            .unwrap();
        assert_eq!(none.manifest, None);
        assert!(Cli::try_parse_from([
            "estrogen",
            "build",
            "--manifest",
            "a.json",
            "--no-manifest",
            "dist"
        ])
        .is_err());
    }

    #[test]
    fn header_is_on_by_default_and_no_header_conflicts_with_marker() {
        let on = parse(&["estrogen", "dist"]).build_options().unwrap();
        assert!(on.header);
        assert_eq!(on.marker, None);
        let off = parse(&["estrogen", "--no-header", "dist"])
            .build_options()
            .unwrap();
        assert!(!off.header);
        assert!(
            Cli::try_parse_from(["estrogen", "--no-header", "--marker", "build 7", "dist"])
                .is_err()
        );
    }

    #[test]
    fn function_source_and_its_warning_turn_off_apart() {
        let on = parse(&["estrogen", "dist"]).build_options().unwrap();
        assert!(on.function_source && on.function_source_warning);
        let quiet = parse(&["estrogen", "--no-function-source-warning", "dist"])
            .build_options()
            .unwrap();
        assert!(quiet.function_source && !quiet.function_source_warning);
        let off = parse(&["estrogen", "--no-function-source", "dist"])
            .build_options()
            .unwrap();
        assert!(!off.function_source && off.function_source_warning);
    }

    #[test]
    fn jobs_overlays_into_options() {
        let cli = parse(&["estrogen", "-j", "2", "dist"]);
        let opts = cli.build_options().unwrap();
        assert_eq!(opts.jobs, 2);
    }

    #[test]
    fn bad_seed_is_rejected() {
        let cli = parse(&["estrogen", "--seed", "xyz", "dist"]);
        assert!(cli.build_options().is_err());
    }

    #[test]
    fn odd_length_seed_is_rejected() {
        assert!(parse_hex("abc").is_err());
    }

    #[test]
    fn good_hex_parses() {
        assert_eq!(parse_hex("00ff10").unwrap(), vec![0x00, 0xff, 0x10]);
    }

    #[test]
    fn cloak_flags_enable_injector_and_preserve_paths() {
        let cli = parse(&[
            "estrogen",
            "--cloak-target",
            "nested/index.html",
            "--cloaks",
            "cloak builds/first page.html",
            "--cloaks",
            "cloak builds/second",
            "--cloak-shortcut",
            "Ctrl+Shift+Q",
            "--cloak-mount",
            "#decoy",
            "dist",
        ]);
        let opts = cli.build_options().unwrap();
        assert!(opts.injector.enabled);
        assert_eq!(opts.injector.target, PathBuf::from("nested/index.html"));
        assert_eq!(opts.injector.cloaks.len(), 2);
        assert_eq!(
            opts.injector.cloaks[0],
            PathBuf::from("cloak builds/first page.html")
        );
        assert_eq!(opts.injector.shortcut, "Ctrl+Shift+Q");
        assert_eq!(opts.injector.mount.as_deref(), Some("#decoy"));
        assert!(
            !parse(&["estrogen", "dist"])
                .build_options()
                .unwrap()
                .injector
                .enabled
        );
    }

    #[test]
    fn report_and_vm_gates_parse() {
        let cli = parse(&[
            "estrogen",
            "--report",
            "out.json",
            "--require-vm",
            "--vm-harden",
            "--max-function-source",
            "5",
            "dist",
        ]);
        assert_eq!(cli.common().report, Some(PathBuf::from("out.json")));
        let opts = cli.build_options().unwrap();
        assert!(opts.require_vm);
        assert!(opts.vm_harden);
        assert_eq!(opts.max_function_source, Some(5));
        let off = parse(&["estrogen", "dist"]).build_options().unwrap();
        assert!(!off.require_vm);
        assert!(!off.vm_harden);
        assert_eq!(off.max_function_source, None);
    }

    #[test]
    fn precompress_and_out_dir_flags_overlay_into_options() {
        let cli = parse(&[
            "estrogen",
            "build",
            "--precompress",
            "--out-dir",
            "/srv/prebaked",
            "--manifest",
            "/srv/manifest.json",
            "dist",
        ]);
        let opts = cli.build_options().unwrap();
        assert!(opts.precompress);
        assert_eq!(opts.out_dir, Some(PathBuf::from("/srv/prebaked")));
        assert_eq!(opts.manifest, Some(PathBuf::from("/srv/manifest.json")));

        let default = parse(&["estrogen", "dist"]).build_options().unwrap();
        assert!(!default.precompress);
        assert_eq!(default.out_dir, None);
    }
}
