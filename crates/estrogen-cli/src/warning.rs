//! The function source warning.
//!
//! A VM chunk that turns one of its own functions into a string (`f.toString()`,
//! `f + ''`, `String(f)`) gets that function's source kept as its `toString`
//! text, so code that rebuilds it elsewhere still runs. That text is readable,
//! so the run lists each such function on stderr. With `function_source` off,
//! the list says the functions read as `[native code]` instead. Both
//! `function_source_warning = false` and `--no-function-source-warning` hide it.
//! It is yellow on a terminal or with `FORCE_COLOR`, and plain with `NO_COLOR`.

use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::Path;

use estrogen_core::vm::StringifiedFunction;
use estrogen_core::Report;

const YELLOW: &str = "\x1b[33m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

/// Print the warning to stderr when the report has any stringified function.
pub fn print(report: &Report) {
    // Color on a terminal, or when a parent that owns one asks with
    // FORCE_COLOR (the npm wrapper does, since the binary then sees a pipe).
    let forced = std::env::var_os("FORCE_COLOR").is_some_and(|value| value != "0");
    let color =
        std::env::var_os("NO_COLOR").is_none() && (forced || std::io::stderr().is_terminal());
    let cwd = std::env::current_dir().ok();
    if let Some(text) = render(report, color, cwd.as_deref()) {
        eprint!("{text}");
    }
}

/// The warning text, or `None` when no file turns a function into a string.
/// A path under `cwd` prints relative to it.
pub fn render(report: &Report, color: bool, cwd: Option<&Path>) -> Option<String> {
    let files: Vec<(&Path, &[StringifiedFunction])> = report
        .files
        .iter()
        .filter(|file| !file.stringified.is_empty())
        .map(|file| (file.path.as_path(), file.stringified.as_slice()))
        .collect();
    if files.is_empty() {
        return None;
    }
    let paint = |code: &'static str| if color { code } else { "" };
    let (yellow, bold, dim, reset) = (paint(YELLOW), paint(BOLD), paint(DIM), paint(RESET));

    let count: usize = files.iter().map(|(_, functions)| functions.len()).sum();
    let kept = files
        .iter()
        .flat_map(|(_, functions)| functions.iter())
        .any(|function| function.kept);
    let one = count == 1;
    let pick = |single: &'static str, plural: &'static str| if one { single } else { plural };
    let (function, it, its, a_string) = (
        pick("function", "functions"),
        pick("it", "them"),
        pick("its", "their"),
        pick("a string", "strings"),
    );
    let headline = if kept {
        format!(
            "{count} {function} {} {its} source text, because the code turns {it} into {a_string}",
            pick("keeps", "keep"),
        )
    } else {
        format!(
            "{count} {function} the code turns into {a_string} {} as [native code]",
            pick("reads", "read"),
        )
    };
    let detail = if kept {
        "That text is not obfuscated: f.toString() returns it as written.".to_string()
    } else {
        format!("Code that rebuilds {it} from {its} text will break.")
    };

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{yellow}{bold}⚠ estrogen:{reset}{bold} {headline}{reset}"
    );
    let _ = writeln!(out, "{dim}│{reset} {detail}");
    for (path, functions) in &files {
        let shown = cwd
            .and_then(|cwd| path.strip_prefix(cwd).ok())
            .unwrap_or(path);
        let _ = writeln!(out, "{dim}├─{reset} {}", shown.display());
        let at: Vec<String> = functions
            .iter()
            .map(|function| format!("{}:{}", function.line, function.column))
            .collect();
        let at_width = at.iter().map(String::len).max().unwrap_or(0);
        let name_width = functions
            .iter()
            .map(|function| function.name.chars().count())
            .max()
            .unwrap_or(0);
        for (index, (function, at)) in functions.iter().zip(&at).enumerate() {
            let branch = if index + 1 == functions.len() {
                "└─"
            } else {
                "├─"
            };
            let _ = writeln!(
                out,
                "{dim}│  {branch}{reset} {at:<at_width$}  {bold}{name:<name_width$}{reset}  {dim}via{reset} {via}",
                name = function.name,
                via = function.via,
            );
        }
    }
    if kept {
        let _ = writeln!(
            out,
            "{dim}└─{reset} To read {it} as [native code] instead: function_source = false or --no-function-source"
        );
    } else {
        let _ = writeln!(
            out,
            "{dim}└─{reset} To keep {its} source: drop function_source = false and --no-function-source"
        );
    }
    let _ = writeln!(
        out,
        "   {dim}Hide this warning: function_source_warning = false or --no-function-source-warning{reset}"
    );
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use estrogen_core::{FileKind, FileReport};

    fn function(
        name: &str,
        line: usize,
        column: usize,
        via: &str,
        kept: bool,
    ) -> StringifiedFunction {
        StringifiedFunction {
            name: name.into(),
            line,
            column,
            via: via.into(),
            kept,
        }
    }

    fn report(functions: Vec<StringifiedFunction>) -> Report {
        let mut report = Report::new(vec!["dist".into()]);
        let mut file = FileReport::obfuscated("/work/dist/ctl.js", FileKind::Js);
        file.stringified = functions;
        report.push(file);
        report.push(FileReport::obfuscated("dist/app.js", FileKind::Js));
        report
    }

    #[test]
    fn nothing_stringified_prints_nothing() {
        assert_eq!(render(&report(Vec::new()), false, None), None);
    }

    #[test]
    fn lists_each_kept_function_as_a_tree() {
        let text = render(
            &report(vec![
                function("getInjectScripts", 1, 4821, "e.toString()", true),
                function("encode", 1, 12, "String(i.toString())", true),
            ]),
            false,
            Some(Path::new("/work")),
        )
        .expect("warning");
        assert_eq!(
            text,
            "⚠ estrogen: 2 functions keep their source text, because the code turns them into strings\n\
             │ That text is not obfuscated: f.toString() returns it as written.\n\
             ├─ dist/ctl.js\n\
             │  ├─ 1:4821  getInjectScripts  via e.toString()\n\
             │  └─ 1:12    encode            via String(i.toString())\n\
             └─ To read them as [native code] instead: function_source = false or --no-function-source\n   \
             Hide this warning: function_source_warning = false or --no-function-source-warning\n"
        );
    }

    #[test]
    fn says_native_code_when_source_is_off() {
        let text = render(
            &report(vec![function("f", 2, 3, "f+''", false)]),
            false,
            None,
        )
        .expect("warning");
        assert!(text.starts_with(
            "⚠ estrogen: 1 function the code turns into a string reads as [native code]\n"
        ));
        assert!(text.contains("Code that rebuilds it from its text will break."));
    }

    #[test]
    fn colors_only_when_asked() {
        let functions = vec![function("f", 1, 1, "f+''", true)];
        assert!(render(&report(functions.clone()), true, None)
            .expect("warning")
            .contains(YELLOW));
        assert!(!render(&report(functions), false, None)
            .expect("warning")
            .contains('\x1b'));
    }
}
