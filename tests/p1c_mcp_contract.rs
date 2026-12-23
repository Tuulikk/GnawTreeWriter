//! P1-C MCP contract: node_hash from locate/read_node/get_skeleton and write
//! receipts, expect_hash guards (E_NODE_HASH_STALE), delete receipt parity
//! (removed identity/hash, parent, sibling anchor, transaction) and move
//! receipt parity (source/target paths, new node path/hash). Hermetic server
//! rooted at the temp project.

#![cfg(feature = "mcp")]

use gnawtreewriter::core::transaction_log::calculate_content_hash;
use gnawtreewriter::GnawTreeWriter;
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::sleep;

const APP_ONE: &str = "fn alpha() {\n    let value = 1;\n}\n";
const DEL_TWO: &str = "fn alpha() {\n    let value = 1;\n}\n\nfn beta() {\n    let other = 2;\n}\n";
const DOC: &str = "## Alpha\nAlpha body.\n\n## Beta\nBeta body.\n\n## Gamma\nGamma body.\n";
const BAD_HASH: &str = "00000000000000000000000000000000";

fn node_hash(path: &str, node: &str) -> String {
    GnawTreeWriter::new(path)
        .unwrap()
        .node_hash(node)
        .unwrap_or_else(|| panic!("node {node} should resolve"))
}

fn root_hash(path: &str) -> String {
    let w = GnawTreeWriter::new(path).unwrap();
    calculate_content_hash(&w.analyze().content)
}

#[tokio::test]
async fn integration_mcp_p1c_stable_handles_and_receipts() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join(".git"))?;
    let app = dir.path().join("app.rs");
    let del = dir.path().join("del.rs");
    let doc = dir.path().join("doc.md");
    std::fs::write(&app, APP_ONE)?;
    std::fs::write(&del, DEL_TWO)?;
    std::fs::write(&doc, DOC)?;
    let app_arg = app.to_string_lossy().to_string();
    let del_arg = del.to_string_lossy().to_string();
    let doc_arg = doc.to_string_lossy().to_string();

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

    let alpha_hash = node_hash(&app_arg, "0");
    assert_eq!(alpha_hash, node_hash(&del_arg, "0"));

    // --- locate / read_node / get_skeleton expose node_hash ----------------
    let r = call!(4, "locate", json!({"file_path": app_arg, "name": "alpha"}));
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["node"]["path"], json!("0"));
    assert_eq!(r["node"]["node_hash"], json!(alpha_hash));
    assert_eq!(r["node_hash"], json!(alpha_hash));

    let r = call!(
        5,
        "read_node",
        json!({"file_path": app_arg, "node_path": "0"})
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["node_hash"], json!(alpha_hash));
    assert_eq!(r["node"]["node_hash"], json!(alpha_hash));
    assert!(r["body"].as_str().unwrap().contains("let value = 1;"));

    let r = call!(
        6,
        "get_skeleton",
        json!({"file_path": app_arg, "node_path": "0", "max_depth": 1})
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["node_hash"], json!(alpha_hash));

    let expected_root = root_hash(&app_arg);
    let r = call!(
        7,
        "get_skeleton",
        json!({"file_path": app_arg, "max_depth": 1})
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["node_hash"], json!(expected_root));

    // --- edit_node expect_hash + write receipt -----------------------------
    let r = call!(
        8,
        "edit_node",
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "content": "fn alpha() {\n    let value = 2;\n}",
            "expect_hash": BAD_HASH
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NODE_HASH_STALE"));
    assert_eq!(r["node_path"], json!("0"));
    assert_eq!(r["expected"], json!(BAD_HASH));
    assert_eq!(r["actual"], json!(alpha_hash));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&app)?, APP_ONE);

    let r = call!(
        9,
        "edit_node",
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "content": "fn alpha() {\n    let value = 2;\n}",
            "expect_name": "alpha",
            "expect_kind": "function_item",
            "expect_hash": alpha_hash
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert_eq!(r["changed_lines"], json!({"added": 1, "removed": 1}));
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert_eq!(r["verified"], json!(true));
    assert!(r["transaction_id"].is_string());
    assert!(r["node_hash"].is_string());
    assert_eq!(r["node_hash"], r["node_content_hash"]);
    assert_ne!(r["node_hash"], json!(alpha_hash));
    assert_eq!(r["diff_omitted"], json!(false));
    assert_eq!(
        r["node_hash"],
        json!(node_hash(&app_arg, "0")),
        "write receipt hash equals the fresh node_hash"
    );

    // --- edit_node_patch expect_hash ---------------------------------------
    let hash_after_edit = node_hash(&app_arg, "0");
    let r = call!(
        10,
        "edit_node_patch",
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 2;",
            "replace": "let value = 3;",
            "expect_hash": BAD_HASH
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NODE_HASH_STALE"));
    assert_eq!(r["expected"], json!(BAD_HASH));
    assert_eq!(r["actual"], json!(hash_after_edit));
    assert_eq!(r["written"], json!(false));

    let r = call!(
        11,
        "edit_node_patch",
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 2;",
            "replace": "let value = 3;",
            "expect_hash": hash_after_edit
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["occurrences"], json!(1));
    assert!(r["node_hash"].is_string());
    assert!(std::fs::read_to_string(&app)?.contains("let value = 3;"));

    // --- insert_node expect_hash + receipt ---------------------------------
    let hash_after_patch = node_hash(&app_arg, "0");
    let before_insert = std::fs::read_to_string(&app)?;
    let r = call!(
        12,
        "insert_node",
        json!({
            "file_path": app_arg,
            "after_node": "0",
            "content": "fn beta() {\n    let other = 2;\n}",
            "expect_hash": BAD_HASH
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NODE_HASH_STALE"));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&app)?, before_insert);

    let r = call!(
        13,
        "insert_node",
        json!({
            "file_path": app_arg,
            "after_node": "0",
            "content": "fn beta() {\n    let other = 2;\n}",
            "expect_name": "alpha",
            "expect_kind": "function_item",
            "expect_hash": hash_after_patch
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert!(r["new_node_path"].is_string(), "{:?}", r["new_node_path"]);
    assert!(r["node_hash"].is_string(), "{:?}", r["node_hash"]);
    assert_eq!(r["node_hash"], r["node_content_hash"]);
    assert!(r["changed_lines"]["added"].as_u64().unwrap_or(0) >= 3);
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert_eq!(r["verified"], json!(true));
    assert!(r["transaction_id"].is_string());
    let beta_path = r["new_node_path"].as_str().unwrap().to_string();
    let beta_hash = r["node_hash"].as_str().unwrap().to_string();
    assert!(std::fs::read_to_string(&app)?.contains("fn beta()"));
    let r = call!(
        14,
        "read_node",
        json!({"file_path": app_arg, "node_path": beta_path})
    );
    assert_eq!(r["node_hash"], json!(beta_hash));

    // --- delete_node receipt parity + expect_hash --------------------------
    let del_alpha_hash = node_hash(&del_arg, "0");
    let del_beta_hash = node_hash(&del_arg, "1");
    let r = call!(
        15,
        "delete_node",
        json!({
            "file_path": del_arg,
            "node_path": "0",
            "expect_hash": BAD_HASH
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NODE_HASH_STALE"));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&del)?, DEL_TWO);

    let r = call!(
        16,
        "delete_node",
        json!({
            "file_path": del_arg,
            "node_path": "0",
            "expect_hash": del_alpha_hash,
            "preview": true
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["preview"], json!(true));
    assert_eq!(r["written"], json!(false));
    assert_eq!(r["deleted"], json!(false));
    assert_eq!(r["removed_name"], json!("alpha"));
    assert_eq!(r["removed_kind"], json!("function_item"));
    assert_eq!(r["removed_hash"], json!(del_alpha_hash));
    assert_eq!(r["node_hash"], json!(del_alpha_hash));
    assert_eq!(r["removed_node"]["hash"], json!(del_alpha_hash));
    assert_eq!(r["parent_path"], json!(""));
    assert_eq!(r["sibling_anchor"]["path"], json!("0"));
    assert_eq!(r["sibling_anchor"]["name"], json!("beta"));
    assert_eq!(r["sibling_anchor"]["node_type"], json!("function_item"));
    assert_eq!(r["sibling_anchor"]["relation"], json!("next"));
    assert_eq!(r["transaction_id"], json!(null));
    assert_eq!(r["verified"], json!(false));
    assert!(r["changed_lines"]["removed"].as_u64().unwrap_or(0) > 0);
    assert!(r["diff"].as_str().unwrap().contains("fn alpha"));
    assert_eq!(std::fs::read_to_string(&del)?, DEL_TWO);

    let r = call!(
        17,
        "delete_node",
        json!({
            "file_path": del_arg,
            "node_path": "0",
            "expect_hash": del_alpha_hash
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["deleted"], json!(true));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert_eq!(r["removed_name"], json!("alpha"));
    assert_eq!(r["removed_kind"], json!("function_item"));
    assert_eq!(r["removed_hash"], json!(del_alpha_hash));
    assert_eq!(r["node_hash"], json!(del_alpha_hash));
    assert_eq!(r["parent_path"], json!(""));
    assert_eq!(r["sibling_anchor"]["relation"], json!("next"));
    assert!(r["transaction_id"].is_string());
    assert_eq!(r["verified"], json!(true));
    assert!(r["bytes_changed"].as_u64().unwrap_or(0) > 0);
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert_eq!(r["diff_omitted"], json!(false));
    let after_del = std::fs::read_to_string(&del)?;
    assert!(!after_del.contains("fn alpha"), "{after_del}");
    assert!(after_del.contains("fn beta"), "{after_del}");
    let r = call!(
        18,
        "read_node",
        json!({"file_path": del_arg, "node_path": "0"})
    );
    assert_eq!(r["node_hash"], json!(del_beta_hash));
    assert_eq!(r["node"]["name"], json!("beta"));

    // --- move_node receipt parity + expect_hash ----------------------------
    let gamma_hash = node_hash(&doc_arg, "2");
    let r = call!(
        19,
        "move_node",
        json!({
            "source_file": doc_arg,
            "source_path": "2",
            "target_file": doc_arg,
            "target_path": "0",
            "expect_hash": BAD_HASH
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_NODE_HASH_STALE"));
    assert_eq!(r["expected"], json!(BAD_HASH));
    assert_eq!(r["actual"], json!(gamma_hash));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&doc)?, DOC);

    let r = call!(
        20,
        "move_node",
        json!({
            "source_file": doc_arg,
            "source_path": "2",
            "target_file": doc_arg,
            "target_path": "0",
            "expect_hash": gamma_hash
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert_eq!(r["source_file"], json!(doc_arg));
    assert_eq!(r["source_path"], json!("2"));
    assert_eq!(r["target_file"], json!(doc_arg));
    assert_eq!(r["target_path"], json!("0"));
    assert!(r["new_node_path"].is_string(), "{:?}", r["new_node_path"]);
    assert!(r["node_hash"].is_string(), "{:?}", r["node_hash"]);
    assert_eq!(r["node_hash"], r["node_content_hash"]);
    assert_eq!(r["moved_name"], json!("Gamma"));
    assert_eq!(r["moved_kind"], json!("section"));
    assert_eq!(r["removed_hash"], json!(gamma_hash));
    assert!(r["transaction_id"].is_string());
    assert_eq!(
        r["transaction_ids"].as_array().map(|a| a.len()),
        Some(2),
        "{:?}",
        r["transaction_ids"]
    );
    assert!(r["changed_lines"]["added"].as_u64().unwrap_or(0) > 0);
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert_eq!(r["verified"], json!(true));
    assert!(r["diff"].as_str().unwrap().contains("Gamma body"));
    let after_move = std::fs::read_to_string(&doc)?;
    let alpha_pos = after_move.find("## Alpha").unwrap();
    let gamma_pos = after_move.find("## Gamma").unwrap();
    let beta_pos = after_move.find("## Beta").unwrap();
    assert!(
        alpha_pos < gamma_pos && gamma_pos < beta_pos,
        "Gamma must land after Alpha and before Beta: {after_move}"
    );
    let new_path = r["new_node_path"].as_str().unwrap().to_string();
    let moved_hash = r["node_hash"].as_str().unwrap().to_string();
    let r = call!(
        21,
        "read_node",
        json!({"file_path": doc_arg, "node_path": new_path})
    );
    assert_eq!(r["node_hash"], json!(moved_hash));
    assert!(r["body"].as_str().unwrap().contains("Gamma body"));

    let _ = tx.send(());
    server_handle.await?;
    Ok(())
}
