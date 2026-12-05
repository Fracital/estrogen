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

/// A chunk with Fracital's `__frx$` decoder name in place of estrogen's own,
/// the shape Fracital's `obfuscate-build.mjs` writes.
fn fracital_chunk(seed: &[u8], plaintext: &str) -> String {
    let modern = headerless_chunk(seed, plaintext);
    let equals = modern.find("=(function(){").unwrap();
    let modern_name = &modern["var ".len()..equals];
    assert_eq!(modern_name.len(), 5);
    assert!(modern_name.starts_with('$'));
    modern.replace(modern_name, "__frx$abc123")
}

fn has_node() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn node_globals(path: &Path) -> String {
    let out = std::process::Command::new("node")
        .arg("-e")
        .arg(
            "require(process.argv[1]);\
             console.log(JSON.stringify([globalThis.message, globalThis.plain]))",
        )
        .arg(path)
        .output()
        .expect("node runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_fracital_decoder_without_a_header_is_input_and_goes_into_the_vm() {
    // Fracital's pipeline runs its own literal pass first, which leaves an
    // `__frx$` decoder and no header, and some literals plain. estrogen must
    // compile that file to the VM, not skip it as its own earlier output.
    let dir = TestDir::new();
    let path = dir.path().join("vendor.cjs");
    let source = format!(
        "{}\nglobalThis.plain = 'BareClient';\n",
        fracital_chunk(b"fracital-pass", "hidden by fracital")
    );
    fs::write(&path, &source).unwrap();
    let native = has_node().then(|| {
        let out = node_globals(&path);
        assert_eq!(out.trim(), r#"["hidden by fracital","BareClient"]"#);
        out
    });

    let report = Obfuscator::new(Options {
        vm: true,
        require_vm: true,
        canaries: vec![Canary {
            value: "BareClient".to_string(),
            reason: String::new(),
            word: false,
        }],
        ..options(b"fracital-vm")
    })
    .unwrap()
    .obfuscate_dir(dir.path())
    .unwrap();
    let file = &report.files[0];
    assert_eq!(file.status, FileStatus::Obfuscated, "{file:#?}");
    assert!(
        file.protection.as_ref().is_some_and(|p| p.is_vm()),
        "{file:#?}"
    );
    assert!(report.not_vm().is_empty());
    let output = fs::read_to_string(&path).unwrap();
    assert!(!output.contains("BareClient"));
    assert!(!output.contains("hidden by fracital"));
    if let Some(native) = native {
        assert_eq!(node_globals(&path), native);
    }
}

#[test]
fn legacy_output_is_skipped_while_its_header_is_there() {
    let dir = TestDir::new();
    let path = dir.path().join("legacy.cjs");
    let legacy = fracital_chunk(b"legacy-decoder", "legacy body plaintext");
    fs::write(&path, format!("/* __FRX_OBF__ */{legacy}")).unwrap();

    // The legacy header marks finished output. A no-header run skips the file
    // and drops the header, which names the tool that wrote it.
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

    // With the header gone the file is a plain `__frx$` chunk, which is what
    // Fracital's pipeline hands estrogen, so the next run protects it once
    // more. The result is estrogen's own and stays skipped from then on.
    let second = Obfuscator::new(run_options.clone())
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert_eq!(second.files[0].status, FileStatus::Obfuscated);
    let rewrapped = fs::read_to_string(&path).unwrap();
    assert_ne!(rewrapped, legacy);
    let third = Obfuscator::new(run_options.clone())
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
    assert!(matches!(
        third.files[0].status,
        FileStatus::Skipped(SkipReason::AlreadyProcessed)
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), rewrapped);

    // A skipped file is still scanned for canaries.
    let with_canary = format!("/* __FRX_OBF__ */{legacy}\nglobalThis.leak = 'late legacy canary';");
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

#[test]
fn require_vm_reads_what_an_earlier_run_left_in_a_skipped_file() {
    let dir = TestDir::new();
    let vm_path = dir.path().join("vm.cjs");
    let pool_path = dir.path().join("pool.cjs");
    fs::write(&vm_path, "globalThis.value = 'VM plaintext';").unwrap();
    fs::write(&pool_path, "globalThis.value = 'pool plaintext';").unwrap();
    let first = Obfuscator::new(Options {
        seed: Some(b"earlier-vm".to_vec()),
        jobs: 1,
        header: false,
        no_vm_globs: vec!["pool.cjs".to_string()],
        ..Options::default()
    })
    .unwrap()
    .obfuscate_dir(dir.path())
    .unwrap();
    let not_vm: Vec<_> = first.not_vm().iter().map(|f| f.path.clone()).collect();
    assert_eq!(not_vm, std::slice::from_ref(&pool_path));

    // The repeat run skips both. The gate still fails the literal pool, and
    // only that, whether or not the file names a glob this time.
    for no_vm_globs in [vec![], vec!["pool.cjs".to_string()]] {
        let repeat = Obfuscator::new(Options {
            seed: Some(b"earlier-vm".to_vec()),
            jobs: 1,
            header: false,
            require_vm: true,
            no_vm_globs,
            ..Options::default()
        })
        .unwrap()
        .obfuscate_dir(dir.path())
        .unwrap();
        assert!(repeat
            .files
            .iter()
            .all(|f| matches!(f.status, FileStatus::Skipped(SkipReason::AlreadyProcessed))));
        let not_vm: Vec<_> = repeat.not_vm().iter().map(|f| f.path.clone()).collect();
        assert_eq!(not_vm, std::slice::from_ref(&pool_path));
    }
}
