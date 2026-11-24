use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use estrogen_core::{obfuscate_js, Canary, Error, FileStatus, Obfuscator, Options, SkipReason};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "estrogen-header-recognition-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn options(seed: &[u8]) -> Options {
    Options {
        seed: Some(seed.to_vec()),
        jobs: 1,
        header: false,
        vm: false,
        minify: false,
        minify_html: false,
        optimize_svg: false,
        ..Options::default()
    }
}

fn headerless_chunk(seed: &[u8], plaintext: &str) -> String {
    let output = obfuscate_js(
        &format!("globalThis.message = '{plaintext}';"),
        &options(seed),
    )
    .unwrap();
    assert!(!output.code.contains("estro.help"));
    assert!(output.code.contains("=(function(){"));
    output.code
}

#[test]
fn decoder_text_in_strings_does_not_skip_javascript_or_inline_scripts() {
    let dir = TestDir::new();
    let embedded = headerless_chunk(b"embedded-decoder", "donor plaintext");
    let js = dir.path().join("outer.cjs");
    fs::write(
        &js,
        format!("const copied = `{embedded}`;\nglobalThis.result = 'outer plaintext';"),
    )
    .unwrap();
    let html = dir.path().join("index.html");
    fs::write(
        &html,
        format!(
            "<!doctype html><script>const copied = `{embedded}`;globalThis.result = 'html plaintext';</script>"
        ),
    )
    .unwrap();
    let svg = dir.path().join("cloak.svg");
    fs::write(
        &svg,
        format!(
            "<svg><script>const copied = `{embedded}`;globalThis.result = 'svg plaintext';</script></svg>"
        ),
    )
    .unwrap();

    let run_options = options(b"outer-code");
    let report = Obfuscator::new(run_options.clone())
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert!(
        report
            .files
            .iter()
            .all(|file| file.status == FileStatus::Obfuscated),
        "{:#?}",
        report.files
    );
    for (path, plaintext) in [
        (&js, "outer plaintext"),
        (&html, "html plaintext"),
        (&svg, "svg plaintext"),
    ] {
        let output = fs::read_to_string(path).unwrap();
        assert!(!output.contains(plaintext), "{path:?}: {output}");
        assert!(!output.contains("donor plaintext"), "{path:?}: {output}");
    }

    let repeat = Obfuscator::new(run_options)
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert!(
        repeat.files.iter().all(|file| matches!(
            file.status,
            FileStatus::Skipped(SkipReason::AlreadyProcessed)
        )),
        "{:#?}",
        repeat.files
    );
}

#[test]
fn legacy_decoder_names_stay_skipped_and_canary_scanned_on_repeat_runs() {
    let dir = TestDir::new();
    let path = dir.path().join("legacy.cjs");
    let modern = headerless_chunk(b"legacy-decoder", "legacy body plaintext");
    let equals = modern.find("=(function(){").unwrap();
    let modern_name = &modern["var ".len()..equals];
    assert_eq!(modern_name.len(), 5);
    assert!(modern_name.starts_with('$'));
    let legacy = modern.replace(modern_name, "__frx$abc123");
    fs::write(&path, format!("/* __FRX_OBF__ */{legacy}")).unwrap();

    let run_options = options(b"legacy-repeat");
    let first = Obfuscator::new(run_options.clone())
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert!(matches!(
        first.files[0].status,
        FileStatus::Skipped(SkipReason::AlreadyProcessed)
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);

    let second = Obfuscator::new(run_options.clone())
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert!(matches!(
        second.files[0].status,
        FileStatus::Skipped(SkipReason::AlreadyProcessed)
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
    assert_eq!(legacy.matches("=(function(){").count(), 1);

    let with_canary = format!("{legacy}\nglobalThis.leak = 'late legacy canary';");
    fs::write(&path, &with_canary).unwrap();
    let error = Obfuscator::new(Options {
        canaries: vec![Canary {
            value: "late legacy canary".to_string(),
            reason: String::new(),
            word: false,
        }],
        ..run_options
    })
    .unwrap()
    .obfuscate_dir(dir.path())
    .unwrap_err();
    assert!(
        matches!(error, Error::Canary { ref literal, .. } if literal == "late legacy canary"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), with_canary);
}

#[test]
fn headerless_vm_output_is_recognized_on_a_repeat_run() {
    let dir = TestDir::new();
    let path = dir.path().join("app.cjs");
    fs::write(&path, "globalThis.value = 'VM plaintext';").unwrap();
    let run_options = Options {
        seed: Some(b"headerless-vm".to_vec()),
        jobs: 1,
        header: false,
        ..Options::default()
    };
    let first = Obfuscator::new(run_options.clone())
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert_eq!(first.files[0].status, FileStatus::Obfuscated);
    let once = fs::read_to_string(&path).unwrap();
    assert!(once.starts_with("(()=>{"), "{once}");
    assert!(!once.contains("estro.help"));

    let second = Obfuscator::new(run_options)
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert!(matches!(
        second.files[0].status,
        FileStatus::Skipped(SkipReason::AlreadyProcessed)
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), once);
}
