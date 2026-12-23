//! P1-A MCP contract for node-scoped patching (`edit_node_patch`): scoped
//! literal replace, explicit expected_matches default 1, preview, receipt
//! family, and coded refusals. Hermetic server rooted at the temp project.

#![cfg(feature = "mcp")]

use reqwest::Client;
use serde_json::json;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::sleep;

const APP: &str = "fn alpha() {\n    let value = 1;\n}\n\nfn beta() {\n    let other = 2;\n}\n";
const MULTI: &str = "fn alpha() {\n    let x = 1;\n    let x = 1;\n}\n";

#[tokio::test]
async fn integration_mcp_tools_call_edit_node_patch() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join(".git"))?;
    let app = dir.path().join("app.rs");
    let multi = dir.path().join("multi.rs");
    std::fs::write(&app, APP)?;
    std::fs::write(&multi, MULTI)?;
    let app_arg = app.to_string_lossy().to_string();
    let multi_arg = multi.to_string_lossy().to_string();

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

    macro_rules! patch_call {
        ($id:expr, $arguments:expr) => {{
            let resp = client
                .post(&url)
                .header("Authorization", "Bearer secret")
                .json(&json!({
                    "jsonrpc": "2.0",
                    "method": "tools/call",
                    "id": $id,
                    "params": {"name": "edit_node_patch", "arguments": $arguments}
                }))
                .send()
                .await?;
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
            let v: serde_json::Value = resp.json().await?;
            v.get("result").expect("tool-level result").clone()
        }};
    }

    // Preview: strict gates, receipt fields, nothing written.
    let r = patch_call!(
        4,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 1;",
            "replace": "let value = 2;",
            "preview": true
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{:?}", r["content"]);
    assert_eq!(r["written"], json!(false));
    assert_eq!(r["preview"], json!(true));
    assert_eq!(r["occurrences"], json!(1));
    assert_eq!(r["node_path"], json!("0"));
    assert_eq!(r["validation"], json!("preview"));
    assert_eq!(r["changed_lines"], json!({"added": 1, "removed": 1}));
    assert_eq!(r["diff_omitted"], json!(false));
    assert_eq!(r["transaction_id"], json!(null));
    assert_eq!(r["node_hash"], json!(null));
    assert!(
        r["diff"].as_str().unwrap().contains("let value = 2;"),
        "{:?}",
        r["diff"]
    );
    assert_eq!(std::fs::read_to_string(&app)?, APP);

    // Preview with include_diff false: diff omitted, still nothing written.
    let r = patch_call!(
        5,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 1;",
            "replace": "let value = 2;",
            "preview": true,
            "include_diff": false
        })
    );
    assert_eq!(r["diff"], json!(null));
    assert_eq!(r["diff_omitted"], json!(true));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&app)?, APP);

    // Outside occurrence: refused with E_PATCH_OUTSIDE_NODE and counts.
    let r = patch_call!(
        6,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let other = 2;",
            "replace": "let other = 3;"
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_PATCH_OUTSIDE_NODE"));
    assert_eq!(r["written"], json!(false));
    assert_eq!(r["inside_occurrences"], json!(0));
    assert_eq!(r["outside_occurrences"], json!(1));
    assert_eq!(r["node_path"], json!("0"));
    assert_eq!(std::fs::read_to_string(&app)?, APP);

    // Default expected_matches=1: two inside occurrences mismatch.
    let r = patch_call!(
        7,
        json!({
            "file_path": multi_arg,
            "node_path": "0",
            "find": "let x = 1;",
            "replace": "let x = 2;"
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_TEXT_MATCH_COUNT"));
    assert_eq!(r["expected"], json!(1));
    assert_eq!(r["actual"], json!(2));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&multi)?, MULTI);

    // Explicit expected_matches=2 applies and returns the receipt family.
    let r = patch_call!(
        8,
        json!({
            "file_path": multi_arg,
            "node_path": "0",
            "find": "let x = 1;",
            "replace": "let x = 2;",
            "expected_matches": 2
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{:?}", r["content"]);
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["preview"], json!(false));
    assert_eq!(r["occurrences"], json!(2));
    assert_eq!(r["expected_matches"], json!(2));
    assert_eq!(r["node_path"], json!("0"));
    assert_eq!(r["new_node_path"], json!("0"));
    assert_eq!(r["changed_lines"], json!({"added": 2, "removed": 2}));
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert_eq!(r["verified"], json!(true));
    assert!(r["node_hash"].is_string(), "{:?}", r["node_hash"]);
    assert_eq!(r["node_hash"], r["node_content_hash"]);
    assert!(r["transaction_id"].is_string(), "{:?}", r["transaction_id"]);
    assert!(r["bytes_changed"].as_u64().unwrap_or(0) > 0);
    assert!(r["preexisting_duplicates"].is_array());
    let after_multi = std::fs::read_to_string(&multi)?;
    assert_eq!(
        after_multi.matches("let x = 2;").count(),
        2,
        "{after_multi}"
    );
    assert!(!after_multi.contains("let x = 1;"), "{after_multi}");

    // Stale-path guard.
    let r = patch_call!(
        9,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 1;",
            "replace": "let value = 2;",
            "expect_name": "not_alpha"
        })
    );
    assert_eq!(r.get("isError"), Some(&json!(true)), "{r:?}");
    assert_eq!(r["code"], json!("E_PATH_STALE"));
    assert_eq!(r["written"], json!(false));
    assert_eq!(std::fs::read_to_string(&app)?, APP);

    // Identical patch, empty find and wrong-type expected_matches.
    let r = patch_call!(
        10,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 1;",
            "replace": "let value = 1;"
        })
    );
    assert_eq!(r["code"], json!("E_TEXT_IDENTICAL_REPLACEMENT"));
    assert_eq!(r["written"], json!(false));

    let r = patch_call!(
        11,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "",
            "replace": "x"
        })
    );
    assert_eq!(r["code"], json!("E_DECLARED_ARGUMENTS"));

    let r = patch_call!(
        12,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 1;",
            "replace": "let value = 2;",
            "expected_matches": "2"
        })
    );
    assert_eq!(r["code"], json!("E_DECLARED_ARGUMENTS"));
    assert_eq!(std::fs::read_to_string(&app)?, APP);

    // Apply on the simple fixture: file changed, beta untouched.
    let r = patch_call!(
        13,
        json!({
            "file_path": app_arg,
            "node_path": "0",
            "find": "let value = 1;",
            "replace": "let value = 2;"
        })
    );
    assert_ne!(r.get("isError"), Some(&json!(true)), "{:?}", r["content"]);
    assert_eq!(r["written"], json!(true));
    assert_eq!(r["occurrences"], json!(1));
    assert_eq!(r["changed_lines"], json!({"added": 1, "removed": 1}));
    assert!(r["node_hash"].is_string());
    assert!(r["transaction_id"].is_string());
    assert_eq!(r["validation"], json!("ast+duplicate_definitions"));
    assert_eq!(r["verified"], json!(true));
    let after = std::fs::read_to_string(&app)?;
    assert!(after.contains("let value = 2;"), "{after}");
    assert!(after.contains("let other = 2;"), "{after}");

    let _ = tx.send(());
    server_handle.await?;
    Ok(())
}
