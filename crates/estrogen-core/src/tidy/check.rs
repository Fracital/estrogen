//! Repository hygiene checks: prose/attribution scanning and changelog fragment validation/folding.

use crate::tidy::config::{
    build_glob_set, collect_files, relative_posix, Diagnostic, Severity, TidyConfig,
};
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;

/// Text file extensions checked by the prose scanner.
const TEXT_EXTS: &[&str] = &[
    "md", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "yml", "yaml", "html", "css", "txt",
];

/// Typographic curly quotes flagged when `check_curly_quotes` is enabled.
const CURLY_QUOTES: &[char] = &['\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}'];

/// Options controlling `run_check`.
#[derive(Debug, Clone)]
pub struct CheckOptions {
    /// Run prose, dash, quote, and AI attribution checks.
    pub prose: bool,
    /// Validate changelog fragments under `config.changelog.dir`.
    pub changelog: bool,
    /// Enable strict banned-phrase checking from `AGENTS.md`.
    pub strict_slop: bool,
    /// Optional git commit range `(base, head)` to check commit messages instead of files.
    pub commits: Option<(String, String)>,
    /// Explicit paths to check; when empty, checks the whole `root`.
    pub paths: Vec<PathBuf>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            prose: true,
            changelog: true,
            strict_slop: false,
            commits: None,
            paths: Vec::new(),
        }
    }
}

/// Summary of a `run_check` invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    /// Number of text files scanned for prose rules.
    pub files_checked: usize,
    /// Number of git commits scanned when `commits` is set.
    pub commits_checked: usize,
    /// Number of changelog fragment files validated.
    pub fragments_checked: usize,
    /// All diagnostics emitted across prose and changelog checks.
    pub diagnostics: Vec<Diagnostic>,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
}

/// Summary of a `fold_changelog` invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoldReport {
    /// Filenames of the fragments that were (or would be) folded.
    pub folded_fragments: Vec<String>,
    /// Target release heading line (e.g. `"## 0.6.0"`).
    pub release_heading: String,
    /// True when no files were modified on disk.
    pub dry_run: bool,
    /// Human-readable summary lines describing each section fold.
    pub summary: Vec<String>,
}

fn attribution_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)co-authored-by:.*\b(claude|anthropic|copilot|chatgpt|openai|gemini|codex|cursor)\b|generated with \[?claude|\u{1f916} generated",
        )
        .expect("valid attribution regex")
    })
}

fn slop_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let pattern = concat!(
            r"(?i)\b(",
            "delve|pivotal|crucial|seamless|robust|testament|landscape|",
            "leverage|showcase|underscore|tapestry|vibrant|foster|garner|",
            "interplay|meticulous|boasts|additionally|ensuring|highlighting|",
            "empower|unlock|elevate",
            r")\b|",
            r"(?i)(serves as|stands as|not just|not only|in summary|in conclusion|",
            r"it's important to note|worth noting|game.changer|cutting.edge)"
        );
        Regex::new(pattern).expect("valid slop regex")
    })
}

fn fragment_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]*\.md$").expect("valid fragment name regex"))
}

fn find_char_col(line: &str, needle: char) -> Option<usize> {
    line.chars().position(|ch| ch == needle).map(|idx| idx + 1)
}

fn find_any_char_col(line: &str, needles: &[char]) -> Option<usize> {
    line.chars()
        .position(|ch| needles.contains(&ch))
        .map(|idx| idx + 1)
}

fn byte_offset_to_col(line: &str, byte_offset: usize) -> usize {
    line[..byte_offset].chars().count() + 1
}

/// Run prose and/or changelog hygiene checks against `root`.
pub fn run_check(
    root: &Path,
    config: &TidyConfig,
    opts: &CheckOptions,
) -> Result<CheckReport, String> {
    let start = Instant::now();
    let mut diagnostics = Vec::new();
    let mut files_checked = 0usize;
    let mut commits_checked = 0usize;
    let mut fragments_checked = 0usize;

    let strict_slop = opts.strict_slop || config.prose.strict_slop;

    if opts.prose {
        if let Some((ref base, ref head)) = opts.commits {
            let (count, mut commit_diags) = check_commits(root, config, base, head, strict_slop)?;
            commits_checked = count;
            diagnostics.append(&mut commit_diags);
        } else {
            let (count, mut file_diags) = check_prose_files(root, config, &opts.paths, strict_slop);
            files_checked = count;
            diagnostics.append(&mut file_diags);
        }
    }

    if opts.changelog {
        let (count, mut frag_diags) = check_changelog_fragments(root, config);
        fragments_checked = count;
        diagnostics.append(&mut frag_diags);
    }

    diagnostics.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
            .then_with(|| a.rule.cmp(&b.rule))
    });

    Ok(CheckReport {
        files_checked,
        commits_checked,
        fragments_checked,
        diagnostics,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

fn check_commits(
    root: &Path,
    config: &TidyConfig,
    base: &str,
    head: &str,
    strict_slop: bool,
) -> Result<(usize, Vec<Diagnostic>), String> {
    let range = format!("{base}..{head}");
    let output = Command::new("git")
        .args(["log", "--format=%H%x00%B%x01", &range])
        .current_dir(root)
        .output()
        .map_err(|err| format!("failed to run git log: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git log {range} failed: {}", stderr.trim()));
    }

    let log = String::from_utf8_lossy(&output.stdout);
    let attr_re = attribution_regex();
    let slop_re = slop_regex();
    let mut commits_checked = 0usize;
    let mut diagnostics = Vec::new();

    for entry in log.split('\x01') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, '\x00');
        let sha = parts.next().unwrap_or("").trim();
        let body = parts.next().unwrap_or("");
        if sha.is_empty() {
            continue;
        }
        commits_checked += 1;
        let short_sha = PathBuf::from(&sha[..sha.len().min(7)]);

        if config.prose.check_ai_attribution && attr_re.is_match(body) {
            diagnostics.push(Diagnostic {
                file: short_sha.clone(),
                line: 0,
                col: 0,
                rule: "prose/ai-attribution".to_string(),
                severity: Severity::Error,
                message: "commit message carries AI attribution".to_string(),
                fixable: false,
            });
        }
        if config.prose.check_em_dash && body.contains('\u{2014}') {
            diagnostics.push(Diagnostic {
                file: short_sha.clone(),
                line: 0,
                col: 0,
                rule: "prose/em-dash".to_string(),
                severity: Severity::Error,
                message: "commit message contains an em dash".to_string(),
                fixable: false,
            });
        }
        if config.prose.check_en_dash && body.contains('\u{2013}') {
            diagnostics.push(Diagnostic {
                file: short_sha.clone(),
                line: 0,
                col: 0,
                rule: "prose/en-dash".to_string(),
                severity: Severity::Error,
                message: "commit message contains an en dash".to_string(),
                fixable: false,
            });
        }
        if config.prose.check_curly_quotes && body.chars().any(|c| CURLY_QUOTES.contains(&c)) {
            diagnostics.push(Diagnostic {
                file: short_sha.clone(),
                line: 0,
                col: 0,
                rule: "prose/curly-quotes".to_string(),
                severity: Severity::Error,
                message: "commit message contains curly quotes".to_string(),
                fixable: false,
            });
        }
        if strict_slop {
            if let Some(m) = slop_re.find(body) {
                diagnostics.push(Diagnostic {
                    file: short_sha,
                    line: 0,
                    col: 0,
                    rule: "prose/slop".to_string(),
                    severity: Severity::Error,
                    message: format!("commit message contains banned phrase \"{}\"", m.as_str()),
                    fixable: false,
                });
            }
        }
    }

    Ok((commits_checked, diagnostics))
}

fn check_prose_files(
    root: &Path,
    config: &TidyConfig,
    paths: &[PathBuf],
    strict_slop: bool,
) -> (usize, Vec<Diagnostic>) {
    let files = collect_files(paths, root, &config.ignores, TEXT_EXTS);
    let prose_ignores = build_glob_set(&config.prose.ignore_files);
    let attr_ignores = build_glob_set(&config.prose.attribution_ignore_files);
    let attr_re = attribution_regex();
    let slop_re = slop_regex();

    let diagnostics: Vec<Diagnostic> = files
        .par_iter()
        .flat_map(|path| {
            let Ok(text) = std::fs::read_to_string(path) else {
                return Vec::new();
            };
            let rel_str = relative_posix(path, root);
            let rel_path = PathBuf::from(&rel_str);
            let skip_prose = prose_ignores.is_match(&rel_str);
            let skip_attr = attr_ignores.is_match(&rel_str);
            let mut file_diags = Vec::new();

            for (idx, line) in text.lines().enumerate() {
                let line_no = idx + 1;
                if !skip_prose {
                    if config.prose.check_em_dash {
                        if let Some(col) = find_char_col(line, '\u{2014}') {
                            file_diags.push(Diagnostic {
                                file: rel_path.clone(),
                                line: line_no,
                                col,
                                rule: "prose/em-dash".to_string(),
                                severity: Severity::Error,
                                message: "em dash".to_string(),
                                fixable: false,
                            });
                        }
                    }
                    if config.prose.check_en_dash {
                        if let Some(col) = find_char_col(line, '\u{2013}') {
                            file_diags.push(Diagnostic {
                                file: rel_path.clone(),
                                line: line_no,
                                col,
                                rule: "prose/en-dash".to_string(),
                                severity: Severity::Error,
                                message: "en dash".to_string(),
                                fixable: false,
                            });
                        }
                    }
                    if config.prose.check_curly_quotes {
                        if let Some(col) = find_any_char_col(line, CURLY_QUOTES) {
                            file_diags.push(Diagnostic {
                                file: rel_path.clone(),
                                line: line_no,
                                col,
                                rule: "prose/curly-quotes".to_string(),
                                severity: Severity::Error,
                                message: "curly quote".to_string(),
                                fixable: false,
                            });
                        }
                    }
                    if strict_slop {
                        if let Some(m) = slop_re.find(line) {
                            file_diags.push(Diagnostic {
                                file: rel_path.clone(),
                                line: line_no,
                                col: byte_offset_to_col(line, m.start()),
                                rule: "prose/slop".to_string(),
                                severity: Severity::Error,
                                message: format!("banned phrase \"{}\"", m.as_str()),
                                fixable: false,
                            });
                        }
                    }
                }
                if !skip_attr && config.prose.check_ai_attribution {
                    if let Some(m) = attr_re.find(line) {
                        file_diags.push(Diagnostic {
                            file: rel_path.clone(),
                            line: line_no,
                            col: byte_offset_to_col(line, m.start()),
                            rule: "prose/ai-attribution".to_string(),
                            severity: Severity::Error,
                            message: "AI attribution".to_string(),
                            fixable: false,
                        });
                    }
                }
            }

            file_diags
        })
        .collect();

    (files.len(), diagnostics)
}

struct ParsedSection {
    section: String,
    lines: Vec<String>,
}

struct ParsedFragment {
    name: String,
    sections: Vec<ParsedSection>,
    diagnostics: Vec<Diagnostic>,
}

fn list_fragment_names(changes_dir: &Path) -> Vec<String> {
    let Ok(read_dir) = std::fs::read_dir(changes_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read_dir
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            if name == "README.md" {
                None
            } else {
                Some(name)
            }
        })
        .collect();
    names.sort();
    names
}

fn parse_fragment(
    changes_dir: &Path,
    rel_dir: &Path,
    name: &str,
    allowed_sections: &[String],
) -> ParsedFragment {
    let rel_file = rel_dir.join(name);
    let mut diagnostics = Vec::new();

    if !fragment_name_regex().is_match(name) {
        diagnostics.push(Diagnostic {
            file: rel_file.clone(),
            line: 0,
            col: 0,
            rule: "changelog/filename".to_string(),
            severity: Severity::Error,
            message: "name it by topic in lower case: letters, digits and hyphens, ending .md"
                .to_string(),
            fixable: false,
        });
    }

    let text = match std::fs::read_to_string(changes_dir.join(name)) {
        Ok(content) => content,
        Err(err) => {
            diagnostics.push(Diagnostic {
                file: rel_file,
                line: 0,
                col: 0,
                rule: "changelog/unreadable".to_string(),
                severity: Severity::Error,
                message: format!("unreadable: {err}"),
                fixable: false,
            });
            return ParsedFragment {
                name: name.to_string(),
                sections: Vec::new(),
                diagnostics,
            };
        }
    };

    if !text.is_empty() && !text.ends_with('\n') {
        diagnostics.push(Diagnostic {
            file: rel_file.clone(),
            line: 0,
            col: 0,
            rule: "changelog/trailing-newline".to_string(),
            severity: Severity::Error,
            message: "end the file with a newline".to_string(),
            fixable: false,
        });
    }

    let trimmed = text.trim_end_matches('\n');
    let lines: Vec<&str> = if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('\n').collect()
    };

    let mut sections: Vec<ParsedSection> = Vec::new();

    for (i, &line) in lines.iter().enumerate() {
        let line_no = i + 1;
        if let Some(col) = find_char_col(line, '\u{2014}') {
            diagnostics.push(Diagnostic {
                file: rel_file.clone(),
                line: line_no,
                col,
                rule: "changelog/em-dash".to_string(),
                severity: Severity::Error,
                message: "em dash".to_string(),
                fixable: false,
            });
        }
        if line.chars().last().is_some_and(char::is_whitespace) {
            diagnostics.push(Diagnostic {
                file: rel_file.clone(),
                line: line_no,
                col: line.chars().count(),
                rule: "changelog/trailing-whitespace".to_string(),
                severity: Severity::Error,
                message: "trailing whitespace".to_string(),
                fixable: false,
            });
        }

        if let Some(section_name) = line.strip_prefix("### ").filter(|s| !s.is_empty()) {
            if !allowed_sections.iter().any(|s| s == section_name) {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/unknown-section".to_string(),
                    severity: Severity::Error,
                    message: format!(
                        "unknown section \"{section_name}\" (one of: {})",
                        allowed_sections.join(", ")
                    ),
                    fixable: false,
                });
            } else if sections.iter().any(|s| s.section == section_name) {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/duplicate-section".to_string(),
                    severity: Severity::Error,
                    message: format!("section \"{section_name}\" twice"),
                    fixable: false,
                });
            }

            if sections.last().is_some_and(|s| s.lines.is_empty()) {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/empty-section".to_string(),
                    severity: Severity::Error,
                    message: "the section above has no entries".to_string(),
                    fixable: false,
                });
            }
            if i > 0 && !lines[i - 1].is_empty() {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/heading-spacing".to_string(),
                    severity: Severity::Error,
                    message: "a blank line goes before a heading".to_string(),
                    fixable: false,
                });
            }
            if lines.get(i + 1).is_none_or(|next| !next.is_empty()) {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/heading-spacing".to_string(),
                    severity: Severity::Error,
                    message: "a blank line goes after a heading".to_string(),
                    fixable: false,
                });
            }

            sections.push(ParsedSection {
                section: section_name.to_string(),
                lines: Vec::new(),
            });
            continue;
        }

        if line.starts_with('#') {
            diagnostics.push(Diagnostic {
                file: rel_file.clone(),
                line: line_no,
                col: 1,
                rule: "changelog/heading-level".to_string(),
                severity: Severity::Error,
                message: "only \"### <Section>\" headings".to_string(),
                fixable: false,
            });
            continue;
        }

        let Some(current) = sections.last_mut() else {
            if !line.is_empty() {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/missing-heading".to_string(),
                    severity: Severity::Error,
                    message: "start with a \"### <Section>\" heading".to_string(),
                    fixable: false,
                });
            }
            continue;
        };

        if line.is_empty() {
            let next = lines.get(i + 1);
            if !current.lines.is_empty() && next.is_some_and(|n| !n.starts_with("### ")) {
                diagnostics.push(Diagnostic {
                    file: rel_file.clone(),
                    line: line_no,
                    col: 1,
                    rule: "changelog/blank-in-list".to_string(),
                    severity: Severity::Error,
                    message: "no blank lines inside a section's list".to_string(),
                    fixable: false,
                });
            }
            continue;
        }

        if current.lines.is_empty() && !line.starts_with("- ") {
            diagnostics.push(Diagnostic {
                file: rel_file.clone(),
                line: line_no,
                col: 1,
                rule: "changelog/list-item".to_string(),
                severity: Severity::Error,
                message: "a section's entries are \"- \" list items".to_string(),
                fixable: false,
            });
        }
        current.lines.push(line.to_string());
    }

    if sections.is_empty() {
        diagnostics.push(Diagnostic {
            file: rel_file,
            line: 0,
            col: 0,
            rule: "changelog/missing-heading".to_string(),
            severity: Severity::Error,
            message: "no \"### <Section>\" heading".to_string(),
            fixable: false,
        });
    } else if sections.last().is_some_and(|s| s.lines.is_empty()) {
        diagnostics.push(Diagnostic {
            file: rel_file,
            line: 0,
            col: 0,
            rule: "changelog/empty-section".to_string(),
            severity: Severity::Error,
            message: "the last section has no entries".to_string(),
            fixable: false,
        });
    }

    ParsedFragment {
        name: name.to_string(),
        sections,
        diagnostics,
    }
}

fn check_changelog_fragments(root: &Path, config: &TidyConfig) -> (usize, Vec<Diagnostic>) {
    let changes_dir = root.join(&config.changelog.dir);
    if !changes_dir.is_dir() {
        return (0, Vec::new());
    }
    let names = list_fragment_names(&changes_dir);
    let mut diagnostics = Vec::new();
    for name in &names {
        let parsed = parse_fragment(
            &changes_dir,
            &config.changelog.dir,
            name,
            &config.changelog.sections,
        );
        diagnostics.extend(parsed.diagnostics);
    }
    (names.len(), diagnostics)
}

/// Return the unix timestamp of the commit that added a fragment, or `u64::MAX` if uncommitted.
fn fragment_added_at(root: &Path, rel_dir: &Path, name: &str) -> u64 {
    let rel_path = rel_dir.join(name);
    let rel_str = rel_path.to_string_lossy().replace('\\', "/");
    let output = Command::new("git")
        .args([
            "log",
            "--diff-filter=A",
            "--format=%ct",
            "-1",
            "--",
            &rel_str,
        ])
        .current_dir(root)
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_string();
            trimmed.parse::<u64>().unwrap_or(u64::MAX)
        }
        _ => u64::MAX,
    }
}

/// Fold all validated changelog fragments under `config.changelog.dir` into `config.changelog.file`.
///
/// Entries land newest fragment first at the top of each matching section. When `dry_run` is
/// false, the updated changelog is written and the folded fragment files are deleted.
pub fn fold_changelog(
    root: &Path,
    config: &TidyConfig,
    release: Option<&str>,
    dry_run: bool,
) -> Result<FoldReport, String> {
    if let Some(rel) = release {
        if rel.is_empty() || rel.starts_with("--") || rel.chars().any(char::is_whitespace) {
            return Err(format!("invalid release version: \"{rel}\""));
        }
    }

    let changes_dir = root.join(&config.changelog.dir);
    let names = list_fragment_names(&changes_dir);
    let fragments: Vec<ParsedFragment> = names
        .iter()
        .map(|name| {
            parse_fragment(
                &changes_dir,
                &config.changelog.dir,
                name,
                &config.changelog.sections,
            )
        })
        .collect();

    let errors: Vec<String> = fragments
        .iter()
        .flat_map(|f| {
            f.diagnostics.iter().map(|d| {
                if d.line > 0 {
                    format!("{}: line {}: {}", d.file.display(), d.line, d.message)
                } else {
                    format!("{}: {}", d.file.display(), d.message)
                }
            })
        })
        .collect();

    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }

    if fragments.is_empty() {
        return Ok(FoldReport {
            folded_fragments: Vec::new(),
            release_heading: String::new(),
            dry_run,
            summary: vec![format!(
                "no fragments in {}/",
                config.changelog.dir.display()
            )],
        });
    }

    let mut ranked: Vec<(u64, ParsedFragment)> = fragments
        .into_iter()
        .map(|frag| {
            let at = fragment_added_at(root, &config.changelog.dir, &frag.name);
            (at, frag)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let fragments: Vec<ParsedFragment> = ranked.into_iter().map(|(_, f)| f).collect();

    let changelog_path = root.join(&config.changelog.file);
    let raw_changelog = std::fs::read_to_string(&changelog_path)
        .map_err(|err| format!("failed to read {}: {err}", changelog_path.display()))?;
    let mut lines: Vec<String> = raw_changelog.split('\n').map(str::to_string).collect();

    let releases: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| l.starts_with("## ").then_some(i))
        .collect();

    let mut summary = Vec::new();
    let start = if let Some(rel) = release {
        let target = format!("## {rel}");
        if let Some(pos) = lines.iter().position(|l| l == &target) {
            pos
        } else {
            let insert_at = releases.first().copied().unwrap_or(lines.len());
            lines.splice(insert_at..insert_at, [target.clone(), String::new()]);
            summary.push(format!("new release heading: {target}"));
            insert_at
        }
    } else if let Some(&first) = releases.first() {
        first
    } else {
        return Err(format!(
            "{} has no \"## \" release heading; name one with --release",
            config.changelog.file.display()
        ));
    };

    let heading = lines[start].clone();

    for (sec_idx, section) in config.changelog.sections.iter().enumerate() {
        let mut matched_names = Vec::new();
        let mut add_lines = Vec::new();
        for frag in &fragments {
            for s in &frag.sections {
                if s.section == *section {
                    matched_names.push(frag.name.as_str());
                    add_lines.extend(s.lines.iter().cloned());
                }
            }
        }
        if matched_names.is_empty() {
            continue;
        }

        let end = lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .find_map(|(i, l)| l.starts_with("## ").then_some(i))
            .unwrap_or(lines.len());

        let section_heading = format!("### {section}");
        let existing_at = lines
            .iter()
            .enumerate()
            .take(end)
            .skip(start + 1)
            .find_map(|(i, l)| (l == &section_heading).then_some(i));

        if let Some(at) = existing_at {
            let insert_at = (at + 2).min(lines.len());
            lines.splice(insert_at..insert_at, add_lines);
        } else {
            let later = &config.changelog.sections[sec_idx + 1..];
            let later_at = lines
                .iter()
                .enumerate()
                .take(end)
                .skip(start + 1)
                .find_map(|(i, l)| {
                    later
                        .iter()
                        .any(|s| l.starts_with(&format!("### {s}")))
                        .then_some(i)
                });

            if let Some(at) = later_at {
                let mut block = Vec::with_capacity(add_lines.len() + 3);
                block.push(section_heading);
                block.push(String::new());
                block.extend(add_lines);
                block.push(String::new());
                lines.splice(at..at, block);
            } else {
                let mut at = end;
                while at > start + 1 && lines[at - 1].is_empty() {
                    at -= 1;
                }
                let mut block = Vec::with_capacity(add_lines.len() + 3);
                block.push(String::new());
                block.push(section_heading);
                block.push(String::new());
                block.extend(add_lines);
                lines.splice(at..at, block);
            }
        }

        summary.push(format!(
            "{heading} / {section}: {}",
            matched_names.join(", ")
        ));
    }

    let folded_fragments: Vec<String> = fragments.iter().map(|f| f.name.clone()).collect();

    if !dry_run {
        std::fs::write(&changelog_path, lines.join("\n"))
            .map_err(|err| format!("failed to write {}: {err}", changelog_path.display()))?;
        for name in &folded_fragments {
            std::fs::remove_file(changes_dir.join(name))
                .map_err(|err| format!("failed to remove fragment {name}: {err}"))?;
        }
    }

    Ok(FoldReport {
        folded_fragments,
        release_heading: heading,
        dry_run,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("estrogen-tidy-{label}-{pid}-{id}"));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, rel: &str, content: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(full, content).expect("write test file");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn prose_detects_em_dash_and_ai_attribution() {
        let dir = TempDir::new("prose-basic");
        dir.write("README.md", "plain text\nwith an \u{2014} em dash\n");
        dir.write(
            "docs/note.md",
            "hello\nCo-Authored-By: Claude <noreply@anthropic.com>\n",
        );
        dir.write(
            "AGENTS.md",
            "Rule example: Co-Authored-By: Claude <noreply@anthropic.com>\n",
        );

        let cfg = TidyConfig::default();
        let report = run_check(
            &dir.path,
            &cfg,
            &CheckOptions {
                prose: true,
                changelog: false,
                strict_slop: false,
                commits: None,
                paths: Vec::new(),
            },
        )
        .expect("run_check");

        assert_eq!(report.files_checked, 3);
        assert_eq!(report.diagnostics.len(), 2);
        assert_eq!(report.diagnostics[0].file, PathBuf::from("README.md"));
        assert_eq!(report.diagnostics[0].line, 2);
        assert_eq!(report.diagnostics[0].rule, "prose/em-dash");
        assert_eq!(report.diagnostics[1].file, PathBuf::from("docs/note.md"));
        assert_eq!(report.diagnostics[1].line, 2);
        assert_eq!(report.diagnostics[1].rule, "prose/ai-attribution");
    }

    #[test]
    fn prose_strict_slop_flags_banned_words() {
        let dir = TempDir::new("prose-slop");
        dir.write(
            "docs/guide.md",
            "This change uses a robust pipeline.\nIt is not just fast.\n",
        );

        let cfg = TidyConfig::default();
        let relaxed = run_check(
            &dir.path,
            &cfg,
            &CheckOptions {
                prose: true,
                changelog: false,
                strict_slop: false,
                commits: None,
                paths: Vec::new(),
            },
        )
        .expect("relaxed check");
        assert!(relaxed.diagnostics.is_empty());

        let strict = run_check(
            &dir.path,
            &cfg,
            &CheckOptions {
                prose: true,
                changelog: false,
                strict_slop: true,
                commits: None,
                paths: Vec::new(),
            },
        )
        .expect("strict check");
        assert_eq!(strict.diagnostics.len(), 2);
        assert_eq!(strict.diagnostics[0].rule, "prose/slop");
        assert_eq!(strict.diagnostics[0].line, 1);
        assert_eq!(strict.diagnostics[1].rule, "prose/slop");
        assert_eq!(strict.diagnostics[1].line, 2);
    }

    #[test]
    fn changelog_validates_valid_and_invalid_fragments() {
        let dir = TempDir::new("changelog-check");
        dir.write("changes/README.md", "ignored readme\n");
        dir.write(
            "changes/good-fix.md",
            "### Fixes\n\n- Fixed header parsing.\n  Continuation line.\n",
        );
        dir.write(
            "changes/Bad_Name.md",
            "### Unknown\n- missing blank after heading\n\n- blank inside list  ",
        );

        let cfg = TidyConfig::default();
        let report = run_check(
            &dir.path,
            &cfg,
            &CheckOptions {
                prose: false,
                changelog: true,
                strict_slop: false,
                commits: None,
                paths: Vec::new(),
            },
        )
        .expect("changelog check");

        assert_eq!(report.fragments_checked, 2);
        let rules: Vec<&str> = report.diagnostics.iter().map(|d| d.rule.as_str()).collect();
        assert!(rules.contains(&"changelog/filename"));
        assert!(rules.contains(&"changelog/trailing-newline"));
        assert!(rules.contains(&"changelog/unknown-section"));
        assert!(rules.contains(&"changelog/heading-spacing"));
        assert!(rules.contains(&"changelog/blank-in-list"));
        assert!(rules.contains(&"changelog/trailing-whitespace"));
        assert!(!report
            .diagnostics
            .iter()
            .any(|d| d.file == Path::new("changes/good-fix.md")));
    }

    #[test]
    fn changelog_fold_dry_run_and_write() {
        let dir = TempDir::new("changelog-fold");
        let initial = "# Changelog\n\n## 0.6.0\n\n### Fixes\n\n- Older fix.\n";
        dir.write("CHANGELOG.md", initial);
        dir.write(
            "changes/alpha-build.md",
            "### Build\n\n- Added native tidy build step.\n",
        );
        dir.write(
            "changes/beta-fix.md",
            "### Fixes\n\n- Fixed panic on empty input.\n",
        );

        let cfg = TidyConfig::default();

        let dry = fold_changelog(&dir.path, &cfg, None, true).expect("dry run fold");
        assert!(dry.dry_run);
        assert_eq!(dry.release_heading, "## 0.6.0");
        assert_eq!(dry.folded_fragments.len(), 2);
        assert_eq!(
            std::fs::read_to_string(dir.path.join("CHANGELOG.md")).unwrap(),
            initial
        );
        assert!(dir.path.join("changes/alpha-build.md").exists());
        assert!(dir.path.join("changes/beta-fix.md").exists());

        let applied = fold_changelog(&dir.path, &cfg, None, false).expect("write fold");
        assert!(!applied.dry_run);
        assert_eq!(applied.release_heading, "## 0.6.0");
        assert!(!dir.path.join("changes/alpha-build.md").exists());
        assert!(!dir.path.join("changes/beta-fix.md").exists());

        let updated = std::fs::read_to_string(dir.path.join("CHANGELOG.md")).unwrap();
        let build_pos = updated.find("### Build").expect("Build section added");
        let fixes_pos = updated.find("### Fixes").expect("Fixes section kept");
        assert!(build_pos < fixes_pos, "Build must appear before Fixes");
        let new_fix_pos = updated
            .find("- Fixed panic on empty input.")
            .expect("new fix inserted");
        let old_fix_pos = updated.find("- Older fix.").expect("old fix kept");
        assert!(
            new_fix_pos < old_fix_pos,
            "new fix must appear above older fix"
        );
    }

    #[test]
    fn changelog_fold_creates_new_release_heading() {
        let dir = TempDir::new("changelog-new-rel");
        dir.write(
            "CHANGELOG.md",
            "# Changelog\n\n## 0.5.0\n\n### Fixes\n\n- Old release fix.\n",
        );
        dir.write(
            "changes/perf-win.md",
            "### Performance\n\n- Faster file walk.\n",
        );

        let cfg = TidyConfig::default();
        let report =
            fold_changelog(&dir.path, &cfg, Some("0.6.0"), false).expect("fold new release");
        assert_eq!(report.release_heading, "## 0.6.0");
        let updated = std::fs::read_to_string(dir.path.join("CHANGELOG.md")).unwrap();
        let r06 = updated.find("## 0.6.0").expect("0.6.0 heading");
        let r05 = updated.find("## 0.5.0").expect("0.5.0 heading");
        assert!(r06 < r05);
        assert!(updated.contains("### Performance\n\n- Faster file walk."));
    }
}
