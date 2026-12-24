//! `brief` MVP contract tests: core payload, caps/bounds, stale handling,
//! missing-store refusal, CLI JSON/text, and the MCP surface (feature mcp).

use gnawtreewriter::core::code_index::CodeIndexOptions;
use gnawtreewriter::core::{code_index_brief, code_index_db};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");

fn make_repo(dir: &Path) {
    fs::create_dir_all(dir.join("src/core")).unwrap();
    fs::create_dir_all(dir.join("src/api")).unwrap();
    fs::write(dir.join(".git"), "gitdir: nowhere\n").unwrap();
    fs::write(
        dir.join("src/main.rs"),
        "fn main() { route_users(); }\nfn route_users() -> u32 { 1 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/core/lib.rs"),
        "pub fn parse_file() -> u32 { helper() }\nfn helper() -> u32 { 2 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/api/routes.rs"),
        "pub fn list_users() -> u32 { 0 }\n",
    )
    .unwrap();
    fs::write(dir.join("src/tool.py"), "def run():\n    return 1\n").unwrap();
}

fn build_store(dir: &Path) {
    let opts = CodeIndexOptions {
        extensions: vec!["rs".to_string(), "py".to_string()],
        ..Default::default()
    };
    code_index_db::generate_with_db(dir, &opts).unwrap();
}

#[test]
fn brief_payload_is_derived_from_the_local_store() {
    let dir = tempfile::tempdir().unwrap();
    make_repo(dir.path());
    build_store(dir.path());
    let payload = code_index_brief::brief(dir.path()).unwrap();

    assert_eq!(payload["schema"], "gtw.brief.v1");
    assert_eq!(payload["index_stale"], false);
    assert!(payload["query_status"].is_object());
    assert_eq!(payload["query_status"]["index_stale"], false);
    assert!(payload["query_status"]["denominator"]
        .as_str()
        .unwrap_or("")
        .contains("files="));
    assert!(payload["stats"]["files"].as_i64().unwrap_or(0) >= 4);
    assert!(payload["stats"]["items"].as_i64().unwrap_or(0) > 0);

    let languages = payload["languages"].as_array().unwrap();
    assert!(languages
        .iter()
        .any(|l| l["language"] == "Rust" && l["files"].as_i64().unwrap_or(0) >= 3));
    assert!(languages.iter().any(|l| l["language"] == "Python"));

    let modules = payload["modules"].as_array().unwrap();
    let core = modules
        .iter()
        .find(|m| m["path"] == "src/core")
        .expect("module src/core must be present");
    assert!(core["items"].as_i64().unwrap_or(0) > 0);
    assert!(!core["top_symbols"].as_array().unwrap().is_empty());

    let key_symbols = payload["key_symbols"].as_array().unwrap();
    assert!(!key_symbols.is_empty());
    assert!(key_symbols.iter().any(|s| s["name"] == "parse_file"));
    assert!(key_symbols
        .iter()
        .all(|s| s.get("id").is_some() && s.get("node_path").is_some()));

    let entries = payload["entry_points"].as_array().unwrap();
    assert!(entries
        .iter()
        .any(|e| e["name"] == "main" && e["basis"] == "name:main"));

    let endpoints = payload["endpoints"].as_array().unwrap();
    assert!(endpoints
        .iter()
        .any(|e| e["name"] == "list_users" && e["basis"] == "route_file"));
    assert!(endpoints.iter().all(|e| e["confidence"] == "candidate"));

    let next = payload["next"].as_array().unwrap();
    assert!(!next.is_empty() && next.len() <= 8);
    assert!(next
        .iter()
        .any(|h| h["tool"] == "code_index" && h["args"]["kind"] == "items"));
    assert!(next.iter().any(|h| h["tool"] == "code_index"
        && h["args"]["kind"] == "impact"
        && h["cli"].is_string()));
    assert!(next.iter().any(|h| h["tool"] == "code_index"
        && h["args"]["kind"] == "relations"
        && h.get("cli").is_none()));
    assert!(next
        .iter()
        .any(|h| h["tool"] == "read_node" && h["cli"].is_string()));
    assert!(next.iter().any(|h| h["tool"] == "edit_node"));

    let text = code_index_brief::format_text(&payload);
    assert!(text.contains("Brief:"));
    assert!(text.contains("Key symbols:"));
    assert!(text.contains("Next:"));
}

#[test]
fn brief_caps_modules_and_reports_bounded() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".git"), "gitdir: nowhere\n").unwrap();
    for i in 0..10 {
        let d = dir.path().join(format!("src/m{i:02}"));
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("lib.rs"),
            format!("pub fn f{i}() -> u32 {{ {i} }}\n"),
        )
        .unwrap();
    }
    let opts = CodeIndexOptions {
        extensions: vec!["rs".to_string()],
        ..Default::default()
    };
    code_index_db::generate_with_db(dir.path(), &opts).unwrap();
    let payload = code_index_brief::brief(dir.path()).unwrap();
    assert_eq!(payload["modules"].as_array().unwrap().len(), 8);
    assert_eq!(payload["modules_total"], 10);
    assert_eq!(payload["query_status"]["completeness"], "bounded");
}

#[test]
fn brief_reports_stale_and_puts_refresh_first() {
    let dir = tempfile::tempdir().unwrap();
    make_repo(dir.path());
    build_store(dir.path());
    let conn = code_index_db::open_existing(dir.path()).unwrap();
    conn.execute(
        "UPDATE meta SET value = 'old-rev' WHERE key = 'last_refresh_rev'",
        [],
    )
    .unwrap();
    drop(conn);

    let payload = code_index_brief::brief(dir.path()).unwrap();
    assert_eq!(payload["index_stale"], true);
    assert_eq!(payload["query_status"]["index_stale"], true);
    assert!(!payload["query_status"]["next_checks"]
        .as_array()
        .unwrap()
        .is_empty());
    let first = &payload["next"].as_array().unwrap()[0];
    assert_eq!(first["tool"], "code_index");
    assert_eq!(first["args"]["mode"], "refresh");
    assert_eq!(payload["query_status"]["completeness"], "complete");
}

#[test]
fn brief_missing_store_refuses_with_refresh_hint() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".git"), "gitdir: nowhere\n").unwrap();
    let err = code_index_brief::brief(dir.path()).unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("no code-index store"), "got: {text}");
    assert!(text.contains("refresh"), "got: {text}");
}

#[test]
fn brief_cli_json_and_text_smoke() {
    let dir = tempfile::tempdir().unwrap();
    make_repo(dir.path());
    build_store(dir.path());
    let root = dir.path().to_string_lossy().to_string();

    let out = Command::new(BIN)
        .args(["brief", &root, "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cli --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["schema"], "gtw.brief.v1");
    assert!(!payload["next"].as_array().unwrap().is_empty());

    let out_text = Command::new(BIN).args(["brief", &root]).output().unwrap();
    assert!(
        out_text.status.success(),
        "cli text failed: {}",
        String::from_utf8_lossy(&out_text.stderr)
    );
    let text = String::from_utf8_lossy(&out_text.stdout);
    assert!(text.contains("Brief:"));
    assert!(text.contains("Languages:"));
    assert!(text.contains("Next:"));
    assert!(text.contains("edit_node"));
}

#[cfg(feature = "mcp")]
mod mcp_contract {
    use super::*;
    use reqwest::Client;
    use serde_json::json;
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio::time::sleep;

    async fn call_tool(url: &str, client: &Client, name: &str, arguments: Value) -> Value {
        let resp = client
            .post(url)
            .header("Authorization", "Bearer secret")
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": 42,
                "params": {"name": name, "arguments": arguments}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        resp.json().await.unwrap()
    }

    #[tokio::test]
    async fn brief_mcp_returns_payload_and_is_dispatched() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        make_repo(dir.path());
        build_store(dir.path());
        let root_str = dir.path().to_string_lossy().to_string();
        let root = PathBuf::from(&root_str);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = oneshot::channel::<()>();
        let token = Some("secret".to_string());
        let server_handle = tokio::spawn(async move {
            let shutdown = async move {
                let _ = rx.await;
            };
            gnawtreewriter::mcp::mcp_server::serve_with_shutdown_root(
                listener, token, root, shutdown,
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
                .json(&json!({"jsonrpc":"2.0","method":"initialize","id":1}))
                .send()
                .await
            {
                Ok(_) => {
                    ready = true;
                    break;
                }
                Err(e) if e.is_connect() => {
                    sleep(Duration::from_millis(50)).await;
                }
                Err(_) => break,
            }
        }
        assert!(ready, "server did not become ready in time");

        // tools/list advertises brief
        let list_resp = client
            .post(&url)
            .header("Authorization", "Bearer secret")
            .json(&json!({"jsonrpc":"2.0","method":"tools/list","id":2}))
            .send()
            .await?
            .json::<Value>()
            .await?;
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "brief"));

        // tools/call brief
        let resp = call_tool(&url, &client, "brief", json!({"root": root_str})).await;
        let result = resp
            .get("result")
            .ok_or_else(|| format!("no result: {resp}"))?;
        assert!(!result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false));
        let text = result["content"][0]["text"].as_str().unwrap_or("");
        let payload: Value = serde_json::from_str(text)?;
        assert_eq!(payload["schema"], "gtw.brief.v1");
        assert!(payload["query_status"]["index_stale"].is_boolean());
        assert!(!payload["modules"].as_array().unwrap().is_empty());
        assert!(!payload["next"].as_array().unwrap().is_empty());
        assert!(payload["next"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["tool"] == "code_index" && h["args"]["kind"] == "impact"));
        assert!(payload["next"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["tool"] == "edit_node"));

        let _ = tx.send(());
        server_handle.await?;
        Ok(())
    }
}
