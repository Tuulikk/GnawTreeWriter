//! P2 MCP contract: structured get_skeleton JSON mode, rename_symbol with
//! preview/impact/expect guards, semantic_insert anchor refusal codes, and the
//! unified edit result contract on quick_replace / quick_insert / batch.

#![cfg(feature = "mcp")]

use gnawtreewriter::core::transaction_log::calculate_content_hash;
use gnawtreewriter::GnawTreeWriter;
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::sleep;

const APP: &str = "fn alpha() -> u32 { 1 }\n\nfn beta() -> u32 { 2 }\n";
const RENAME: &str = "fn alpha() -> u32 { 1 }\n\nfn caller() -> u32 { alpha() }\n";
const BAD_HASH: &str = "00000000000000000000000000000000";

fn node_hash(path: &str, node: &str) -> String {
    GnawTreeWriter::new(path)
        .unwrap()
        .node_hash(node)
        .unwrap_or_else(|| panic!("node {node} should resolve"))
}

#[tokio::test]
async fn integration_mcp_p2_skeleton_rename_and_unified_contract(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join(".git"))?;
    let app = dir.path().join("app.rs");
    let rename_file = dir.path().join("rename.rs");
    let note = dir.path().join("note.txt");
    let batch_file = dir.path().join("batch.txt");
    std::fs::write(&app, APP)?;
    std::fs::write(&rename_file, RENAME)?;
    std::fs::write(&note, "foo foo\n")?;
    std::fs::write(&batch_file, "one\n")?;
    let app_arg = app.to_string_lossy().to_string();
    let rename_arg = rename_file.to_string_lossy().to_string();
    let note_arg = note.to_string_lossy().to_string();
    let batch_arg = batch_file.to_string_lossy().to_string();

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = oneshot::channel::<()>();
    let token = Some("secret".to_string());
    let root = dir.path().to_path_buf();
    let server_handle = tokio::spawn(async move {
        let shutdown_fut = async move {
            let _ = rx.await;
        };
        gnawtreewriter::mcp::mcp_server::serve_with_shutdown_root(
            listener,
            token,
            root,
            shutdown_fut,
        )
        .await
        .unwrap();
    });

    let url = format!("http://{}/", addr);
    let client = Client::new();
    let mut ready = false;
    for _ in 0..40 {
        match client
            .post(&url)
            .json(&json!({"jsonrpc": "2.0", "method": "initialize", "id": 1}))
            .send()
            .await
        {
            Ok(_) => {
                ready = true;
                break;
            }
            Err(e) => {
                if e.is_connect() {
                    sleep(Duration::from_millis(50)).await;
                    continue;
                } else {
                    break;
                }
            }
        }
    }
    assert!(ready, "server did not become ready in time");

    macro_rules! call {
        ($id:expr, $name:expr, $arguments:expr) => {{
            let resp = client
                .post(&url)
                .header("Authorization", "Bearer secret")
                .json(&json!({
                    "jsonrpc": "2.0",
                    "method": "tools/call",
                    "id": $id,
                    "params": {"name": $name, "arguments": $arguments}
                }))
                .send()
                .await?;
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
            let v: Value = resp.json().await?;
            v.get("result").expect("tool-level result").clone()
        }};
    }

    // --- get_skeleton structured JSON mode --------------------------------
    let w = GnawTreeWriter::new(&app_arg).unwrap();
    let alpha_hash = w.node_hash("0").unwrap();
    let root_hash = calculate_content_hash(&w.analyze().content);
    let r = call!(
        4,
        "get_skeleton",
        json!({
            "file_path": app_arg,
            "json": true,
            "focus": "alpha",
            "depth": 1,
            "max_nodes": 10
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["focus_path"], json!("0"));
    assert_eq!(r["node_hash"], json!(alpha_hash));
    assert_eq!(r["depth"], json!(1));
    assert_eq!(r["max_nodes"], json!(10));
    assert_eq!(r["truncated"], json!(false));
    let nodes = r["nodes"].as_array().expect("nodes array");
    assert!(!nodes.is_empty());
    assert_eq!(r["count"], json!(nodes.len()));
    for n in nodes {
        let path = n["path"].as_str().unwrap();
        assert_eq!(
            n["node_hash"],
            json!(node_hash(&app_arg, path)),
            "per-node hash must match the stable node_hash: {n}"
        );
        assert!(n["depth"].as_u64().unwrap() <= 1);
        assert!(n["start_line"].as_u64().is_some());
        assert!(n["end_line"].as_u64().is_some());
    }

    let r = call!(
        5,
        "get_skeleton",
        json!({"file_path": app_arg, "json": true, "depth": 1, "max_nodes": 1})
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["focus_path"], json!(""));
    assert_eq!(r["node_hash"], json!(root_hash));
    assert_eq!(r["truncated"], json!(true));
    assert!(r["nodes"].as_array().unwrap().len() <= 1);

    let r = call!(
        6,
        "get_skeleton",
        json!({"file_path": app_arg, "json": true, "focus": "no_such_symbol"})
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NOT_FOUND"));

    // --- rename_symbol: preview, guards, apply, impact --------------------
    let rename_hash = node_hash(&rename_arg, "0");
    let before_rename = std::fs::read_to_string(&rename_file)?;
    let r = call!(
        7,
        "rename_symbol",
        json!({
            "file_path": rename_arg,
            "node_path": "0",
            "new_name": "omega",
            "preview": true
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["preview"], json!(true));
    assert_eq!(r["written"], json!(false));
    assert_eq!(r["node_path"], json!("0"));
    assert_eq!(r["new_node_path"], json!("0"));
    assert_eq!(r["node_hash"], json!(rename_hash));
    assert!(r["changed_lines"]["added"].as_u64().unwrap() >= 2);
    assert_eq!(r["validation"], json!("preview"));
    assert_eq!(r["transaction_id"], json!(null));
    assert_eq!(r["verified"], json!(false));
    assert_eq!(r["files_changed"], json!(1));
    assert!(r["total_changes"].as_u64().unwrap() >= 2);
    assert_eq!(
        r["changes"].as_array().unwrap().len() as u64,
        r["total_changes"].as_u64().unwrap()
    );
    assert!(r["impact"]["definition"].is_object());
    assert!(!r["impact"]["references"].as_array().unwrap().is_empty());
    assert!(r["diff"].as_str().unwrap().contains("-fn alpha"));
    assert!(r["diff"].as_str().unwrap().contains("+fn omega"));
    assert_eq!(std::fs::read_to_string(&rename_file)?, before_rename);

    let r = call!(
        8,
        "rename_symbol",
        json!({
            "file_path": rename_arg,
            "node_path": "0",
            "new_name": "omega",
            "expect_hash": BAD_HASH
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NODE_HASH_STALE"));
    assert_eq!(r["expected"], json!(BAD_HASH));
    assert_eq!(r["actual"], json!(rename_hash));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&rename_file)?, before_rename);

    let r = call!(
        9,
        "rename_symbol",
        json!({
            "file_path": rename_arg,
            "node_path": "0",
            "new_name": "omega",
            "expect_name": "alpha",
            "expect_kind": "function_item",
            "expect_hash": rename_hash
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["verified"], json!(true));
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert!(r["transaction_id"].is_string());
    assert!(!r["transaction_ids"].as_array().unwrap().is_empty());
    let renamed = std::fs::read_to_string(&rename_file)?;
    assert!(renamed.contains("fn omega()"), "{renamed}");
    assert!(renamed.contains("omega()"), "reference renamed: {renamed}");
    assert!(!renamed.contains("alpha"), "{renamed}");
    assert_eq!(r["node_hash"], json!(node_hash(&rename_arg, "0")));
    assert_ne!(r["node_hash"], json!(rename_hash));

    // --- unified contract on quick_replace / quick_insert / batch --------
    let r = call!(
        10,
        "quick_replace",
        json!({
            "file_path": note_arg,
            "old_string": "foo",
            "new_string": "bar",
            "expected_matches": 1,
            "preview": true
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_TEXT_MATCH_COUNT"));
    assert_eq!(std::fs::read_to_string(&note)?, "foo foo\n");

    let r = call!(
        11,
        "quick_replace",
        json!({
            "file_path": note_arg,
            "old_string": "foo",
            "new_string": "bar",
            "expected_matches": 2
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert!(r["validation"].is_string(), "{r:?}");
    assert_eq!(r["node_path"], json!(null));
    assert_eq!(r["node_hash"], json!(null));
    assert!(r["changed_lines"]["added"].as_u64().is_some());
    assert!(r["changed_lines"]["removed"].as_u64().is_some());
    assert!(r["transaction_id"].is_string());
    assert_eq!(r["verified"], json!(true));
    assert_eq!(std::fs::read_to_string(&note)?, "bar bar\n");

    let r = call!(
        12,
        "quick_insert",
        json!({
            "file_path": note_arg,
            "after": "bar bar",
            "content": "baz",
            "unique": true,
            "literal": true
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert!(r["validation"].is_string(), "{r:?}");
    assert_eq!(r["node_path"], json!(null));
    assert_eq!(r["node_hash"], json!(null));
    assert!(r["changed_lines"]["added"].as_u64().unwrap() >= 1);
    assert!(r["transaction_id"].is_string());
    assert_eq!(r["verified"], json!(true));
    assert!(std::fs::read_to_string(&note)?.contains("baz"));

    let batch_ops = json!([{
        "type": "replace_text",
        "file": batch_arg,
        "old_string": "one",
        "new_string": "two",
        "expected_matches": 1
    }]);
    let before_batch = std::fs::read_to_string(&batch_file)?;
    let r = call!(
        13,
        "batch",
        json!({"operations": batch_ops, "preview": true})
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["preview"], json!(true));
    assert_eq!(r["written"], json!(false));
    assert!(r["validation"].is_string());
    assert_eq!(r["node_path"], json!(null));
    assert_eq!(r["node_hash"], json!(null));
    assert!(r["changed_lines"]["added"].is_number());
    assert!(r["changed_lines"]["removed"].is_number());
    assert_eq!(r["transaction_id"], json!(null));
    assert_eq!(std::fs::read_to_string(&batch_file)?, before_batch);

    let r = call!(14, "batch", json!({"operations": batch_ops}));
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert_eq!(r["written"], json!(true));
    assert!(r["validation"].as_str().unwrap().contains("atomic"));
    assert!(r["transaction_id"].is_string());
    assert!(!r["transaction_ids"].as_array().unwrap().is_empty());
    assert!(r["changed_lines"]["added"].is_number());
    assert_eq!(std::fs::read_to_string(&batch_file)?, "two\n");

    // --- semantic_insert validates the anchor kind BEFORE model work ------
    let before_app = std::fs::read_to_string(&app)?;
    let r = call!(
        15,
        "semantic_insert",
        json!({
            "file_path": app_arg,
            "anchor_query": "the alpha function",
            "content": "fn unrelated() {}",
            "intent": "sideways"
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_DECLARED_ARGUMENTS"));
    assert_eq!(std::fs::read_to_string(&app)?, before_app);

    let _ = tx.send(());
    server_handle.await?;
    Ok(())
}
