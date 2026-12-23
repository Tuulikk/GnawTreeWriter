//! P2 structured `get_skeleton` JSON mode (CLI side): focus, depth,
//! max_nodes, stable content-derived node_hash per node.

use gnawtreewriter::core::transaction_log::calculate_content_hash;
use gnawtreewriter::GnawTreeWriter;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");
const APP: &str = "fn alpha() -> u32 { 1 }\n\nfn beta() -> u32 { 2 }\n";

fn run_json(args: &[&str], cwd: &std::path::Path) -> serde_json::Value {
    let out = Command::new(BIN)
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("stdout must be JSON")
}

#[test]
fn skeleton_json_focus_depth_max_nodes_and_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.rs");
    std::fs::write(&path, APP).unwrap();
    let path_str = path.to_string_lossy().to_string();
    let w = GnawTreeWriter::new(&path_str).unwrap();
    let alpha_hash = w.node_hash("0").unwrap();
    let root_hash = calculate_content_hash(&w.analyze().content);

    // Focus by declaration name, depth 1, roomy cap.
    let v = run_json(
        &[
            "--json",
            "skeleton",
            "app.rs",
            "--focus",
            "alpha",
            "--depth",
            "1",
            "--max-nodes",
            "10",
        ],
        dir.path(),
    );
    assert_eq!(v["focus_path"], serde_json::json!("0"));
    assert_eq!(v["node_hash"], serde_json::json!(alpha_hash));
    assert_eq!(v["depth"], serde_json::json!(1));
    assert_eq!(v["max_nodes"], serde_json::json!(10));
    assert_eq!(v["truncated"], serde_json::json!(false));
    let nodes = v["nodes"].as_array().expect("nodes array");
    assert!(!nodes.is_empty());
    assert_eq!(v["count"], serde_json::json!(nodes.len()));
    assert_eq!(nodes[0]["path"], serde_json::json!("0"));
    assert_eq!(nodes[0]["node_hash"], serde_json::json!(alpha_hash));
    assert_eq!(nodes[0]["depth"], serde_json::json!(0));
    for n in nodes {
        let p = n["path"].as_str().unwrap();
        assert_eq!(
            n["node_hash"],
            serde_json::json!(w.node_hash(p).unwrap()),
            "each node hash must be the content-derived node_hash: {n}"
        );
        assert!(n["depth"].as_u64().unwrap() <= 1);
        assert!(n.get("node_type").is_some());
        assert!(n.get("start_line").is_some());
        assert!(n.get("end_line").is_some());
    }

    // Unscoped root + tiny cap -> truncated and count never exceeds max_nodes.
    let v = run_json(
        &[
            "--json",
            "skeleton",
            "app.rs",
            "--depth",
            "1",
            "--max-nodes",
            "2",
        ],
        dir.path(),
    );
    assert_eq!(v["focus_path"], serde_json::json!(""));
    assert_eq!(v["node_hash"], serde_json::json!(root_hash));
    assert_eq!(v["max_nodes"], serde_json::json!(2));
    assert_eq!(v["truncated"], serde_json::json!(true));
    assert!(v["nodes"].as_array().unwrap().len() <= 2);

    // Unknown focus is a loud named error, never a silent whole-file dump.
    let out = Command::new(BIN)
        .args([
            "--json",
            "skeleton",
            "app.rs",
            "--focus",
            "definitely_missing",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E_NOT_FOUND") || stderr.contains("did not resolve"),
        "stderr: {stderr}"
    );
}
