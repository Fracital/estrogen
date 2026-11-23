//! Error type for estrogen-core.
//!
//! estrogen fails closed. When a file cannot be fully handled, the pass returns an
//! [`Error`] that names the file and the reason, and the caller writes no
//! partial output for that file. The CLI turns any error into a nonzero exit.

use std::path::PathBuf;

/// Result alias used across estrogen-core.
pub type Result<T> = std::result::Result<T, Error>;

/// What went wrong while loading config or obfuscating a build.
///
/// Every variant that concerns one file carries that file's path, so the CLI
/// can name it in the exit message. [`Error::Engine`] marks an internal
/// invariant that should not happen on well-formed input.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file or directory could not be read or written.
    #[error("io error at {path}: {source}")]
    Io {
        /// The path estrogen was reading or writing.
        path: PathBuf,
        /// The underlying std::io error.
        source: std::io::Error,
    },

    /// A config or canary or names file did not parse.
    #[error("config error in {path}: {message}")]
    Config {
        /// The config file that failed to load.
        path: PathBuf,
        /// What the parser reported.
        message: String,
    },

    /// A JS, HTML or SVG file did not parse. estrogen never ships a file it cannot
    /// read, so a parse failure is fatal for that file.
    #[error("parse error in {path}: {message}")]
    Parse {
        /// The source file that failed to parse.
        path: PathBuf,
        /// The first parser diagnostic.
        message: String,
    },

    /// A canary literal survived in the output. The build must not ship.
    #[error("canary still present in {path}: {literal:?}")]
    Canary {
        /// The file the canary was found in.
        path: PathBuf,
        /// The plaintext literal that must not survive verbatim.
        literal: String,
    },

    /// A canary survived in the output in an encoded form (percent-encoded,
    /// base64, or inside a gzip file). The build must not ship.
    #[error("canary still present in {path} ({form}): {literal:?}")]
    CanaryEncoded {
        /// The file the canary was found in.
        path: PathBuf,
        /// The canary as listed.
        literal: String,
        /// The form it was found in, such as `base64` or `plain in gzip`.
        form: String,
    },

    /// A file could not be read for the canary scan (a broken or oversized gzip
    /// file). It is not passed unchecked.
    #[error("canary scan failed for {path}: {message}")]
    CanaryScan {
        /// The file that could not be scanned.
        path: PathBuf,
        /// Why.
        message: String,
    },

    /// Two edits from the passes cover the same bytes. The passes must produce
    /// non-overlapping byte ranges, so this is a bug in a pass, not bad input.
    #[error("overlapping edits at bytes {a_start}..{a_end} and {b_start}..{b_end}")]
    OverlappingEdits {
        /// Start of the first edit.
        a_start: usize,
        /// End of the first edit.
        a_end: usize,
        /// Start of the second edit.
        b_start: usize,
        /// End of the second edit.
        b_end: usize,
    },

    /// An edit points outside the source string. Also a pass bug.
    #[error("edit range {start}..{end} is outside the {len}-byte source")]
    EditOutOfBounds {
        /// Start byte of the bad edit.
        start: usize,
        /// End byte of the bad edit.
        end: usize,
        /// Length of the source the edit was meant for.
        len: usize,
    },

    /// An internal engine invariant failed: canary-free sampling that did not
    /// converge, or a pool entry or key of the wrong length or bad base64. It
    /// does not happen on well-formed input, so it marks a bug rather than bad
    /// input.
    #[error("engine error: {0}")]
    Engine(&'static str),

    /// A wasm module could not be walked, or mapping it would have changed its
    /// structure. estrogen fails closed on a module it cannot handle rather than
    /// ship a corrupt binary. The message names what went wrong and where.
    #[error("wasm: {message}")]
    Wasm {
        /// What went wrong, including the byte offset where the walk stopped.
        message: String,
    },

    /// The proxy transform could not rename a file: a store opened under a name
    /// not on the allow-list, a regular expression that spells a proxy name
    /// across an escape or class, or an app-shared name in an unsupported
    /// position. estrogen fails closed rather than leave a proxy name in the clear.
    #[error("{message}")]
    Proxy {
        /// What went wrong, naming the file where the caller has it.
        message: String,
    },

    /// More than one canary survived, in one file or several. Each entry is a
    /// [`Error::Canary`], [`Error::CanaryEncoded`] or [`Error::CanaryScan`],
    /// in walk order, so one run lists every hit. The run computes every
    /// file's output before it writes any, so none of the tree was written.
    #[error("{} canary hits in {} files, so no file was written:\n{}", .0.len(), count_files(.0), list_errors(.0))]
    Canaries(Vec<Error>),

    /// More than one file failed and not every failure is a canary. The run
    /// computes every file's output before it writes any, so none of the tree
    /// was written. Each error is on its own line, after a count; canary
    /// failures among them are still [`Error::Canary`] and the rest.
    #[error("{} files failed, so no file was written:\n{}", .0.len(), list_errors(.0))]
    Many(Vec<Error>),
}

/// How many distinct files the canary errors name.
fn count_files(errors: &[Error]) -> usize {
    let mut paths: Vec<&std::path::Path> = errors
        .iter()
        .filter_map(|e| match e {
            Error::Canary { path, .. }
            | Error::CanaryEncoded { path, .. }
            | Error::CanaryScan { path, .. } => Some(path.as_path()),
            _ => None,
        })
        .collect();
    paths.sort();
    paths.dedup();
    paths.len()
}

fn list_errors(errors: &[Error]) -> String {
    errors
        .iter()
        .map(|e| format!("  {e}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Error {
    /// Whether this is a canary failure: a plain or encoded canary in the
    /// output, a file that could not be scanned, or several of those.
    pub fn is_canary(&self) -> bool {
        matches!(
            self,
            Error::Canary { .. }
                | Error::CanaryEncoded { .. }
                | Error::CanaryScan { .. }
                | Error::Canaries(_)
        ) || matches!(self, Error::Many(all) if all.iter().all(Error::is_canary))
    }

    /// Build an [`Error::Io`] from a path and a std::io error.
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }
}
