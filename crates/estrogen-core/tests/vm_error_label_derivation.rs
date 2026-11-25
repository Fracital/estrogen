//! The runtime derives the TypeError label of a call or construct the program
//! ships no label for from the bytecode, by the walk derive.rs runs at build
//! time. On real bundles from the consumer integration builds, every site's
//! derived label must be the one call_site.rs rendered from the source, and a
//! site with no label must get none. A bundle that is not present is skipped.
use std::{fs, path::PathBuf, process::Command};

use estrogen_core::vm::{error_label_case, error_label_checker};

/// Bundles under `target/consumer-integration`.
const BUNDLES: &[&str] = &[
    "regate-e4a880f/vibeos/native-dist/dusk/chunks/babel-hzFt5WO5.js",
    "estrohelp-e4a880f/native-dist/_astro/BLkjVLo2.js",
];

/// Reading a `.name` makes the chunk keep its callable names.
const KEEP_NAMES: &str = "void Error.name;\n";

fn run_node(script: &str, tag: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "estrogen-label-derivation-{}-{tag}.mjs",
        std::process::id()
    ));
    fs::write(&path, script).expect("write node script");
    let out = Command::new("node")
        .arg("--stack-size=8000")
        .arg(&path)
        .output()
        .expect("run node");
    fs::remove_file(path).ok();
    assert!(
        out.status.success(),
        "node {tag} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 output")
}

#[test]
fn derived_labels_match_call_site_rendering_on_bundles() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIP: Node unavailable");
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/consumer-integration");
    let mut checked = 0;
    for bundle in BUNDLES {
        let Ok(source) = fs::read_to_string(root.join(bundle)) else {
            eprintln!("SKIP: {bundle} not present");
            continue;
        };
        for (mode, source) in [
            ("as built", source.clone()),
            ("names kept", format!("{KEEP_NAMES}{source}")),
        ] {
            let case = error_label_case(&source, "error-label-derivation")
                .unwrap_or_else(|| panic!("{bundle} does not compile"));
            let script = format!(
                "{}const r = check({case});\nconsole.log(JSON.stringify(r));\n",
                error_label_checker()
            );
            let tag = bundle.rsplit('/').next().unwrap_or(bundle);
            let result: serde_json::Value =
                serde_json::from_str(run_node(&script, tag).trim()).expect("check output");
            eprintln!("{bundle} {mode}: {}", result["count"]);
            assert_eq!(
                result["wrong"], 0,
                "{bundle} {mode}: derived labels differ: {}",
                result["bad"]
            );
            assert!(result["count"]["d"].as_u64().unwrap_or(0) > 0);
            checked += 1;
        }
    }
    if checked == 0 {
        eprintln!("SKIP: no bundle present");
    }
}
