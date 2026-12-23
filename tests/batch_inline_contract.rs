//! P1-B contract: inline batch input validation, hard caps, atomic
//! preview/apply, and compact per-operation receipts. Hermetic: every
//! fixture lives in its own tempdir with a `.git` marker so no transaction
//! log or backup touches the repository root.

use gnawtreewriter::core::batch::{
    Batch, BatchInputError, MAX_BATCH_OPERATIONS, MAX_BATCH_PAYLOAD_BYTES,
};
use serde_json::json;
use std::fs;

fn temp_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

#[test]
fn input_selectors_and_caps_fail_with_stable_codes() {
    let missing_arr = Batch::from_operations_value(&json!([])).unwrap_err();
    assert_eq!(missing_arr.code(), "E_BATCH_MISSING_INPUT");
    let missing_null = Batch::from_operations_value(&serde_json::Value::Null).unwrap_err();
    assert_eq!(missing_null.code(), "E_BATCH_MISSING_INPUT");

    let wrong_type = Batch::from_operations_value(&json!({"operations": []})).unwrap_err();
    assert_eq!(wrong_type.code(), "E_BATCH_MISSING_INPUT");

    let missing_content =
        Batch::from_operations_value(&json!([{"type": "edit", "file": "x", "path": "0"}]))
            .unwrap_err();
    assert_eq!(missing_content.code(), "E_BATCH_INVALID_INPUT");

    let too_many: Vec<serde_json::Value> = (0..=MAX_BATCH_OPERATIONS)
        .map(|_| json!({"type": "delete", "file": "x", "path": "0"}))
        .collect();
    let exceeded = Batch::from_operations_value(&json!(too_many)).unwrap_err();
    assert_eq!(exceeded.code(), "E_BATCH_LIMIT_EXCEEDED");
    assert!(matches!(
        exceeded,
        BatchInputError::TooManyOperations { count, max }
            if count == MAX_BATCH_OPERATIONS + 1 && max == MAX_BATCH_OPERATIONS
    ));

    let huge = "x".repeat(MAX_BATCH_PAYLOAD_BYTES + 1);
    let too_large = Batch::from_operations_value(&json!([{
        "type": "edit",
        "file": "x",
        "path": "0",
        "content": huge
    }]))
    .unwrap_err();
    assert_eq!(too_large.code(), "E_BATCH_LIMIT_EXCEEDED");

    assert_eq!(
        Batch::from_inline_json_checked("   ").unwrap_err().code(),
        "E_BATCH_MISSING_INPUT"
    );
    assert_eq!(
        Batch::from_inline_json_checked("null").unwrap_err().code(),
        "E_BATCH_MISSING_INPUT"
    );
    assert_eq!(
        Batch::from_inline_json_checked("[]").unwrap_err().code(),
        "E_BATCH_MISSING_INPUT"
    );
    assert_eq!(
        Batch::from_inline_json_checked("\"{}\"")
            .unwrap_err()
            .code(),
        "E_BATCH_MISSING_INPUT"
    );
    assert_eq!(
        Batch::from_inline_json_checked("{bad").unwrap_err().code(),
        "E_BATCH_INVALID_INPUT"
    );
    assert_eq!(
        Batch::from_file_checked("   ").unwrap_err().code(),
        "E_BATCH_MISSING_INPUT"
    );
    assert_eq!(
        Batch::from_file_checked("/definitely/not/a/batch.json")
            .unwrap_err()
            .code(),
        "E_BATCH_INVALID_INPUT"
    );
    assert_eq!(
        Batch::from_json_checked(r#"{"operations":[]}"#)
            .unwrap_err()
            .code(),
        "E_BATCH_MISSING_INPUT"
    );
    assert_eq!(
        BatchInputError::AmbiguousInput.code(),
        "E_BATCH_AMBIGUOUS_INPUT"
    );

    let object = Batch::from_json_checked(
        r#"{"description":"d","operations":[{"type":"delete","file":"x","path":"0"}]}"#,
    )
    .unwrap();
    assert_eq!(object.description.as_deref(), Some("d"));
    assert_eq!(object.operations.len(), 1);

    let inline = Batch::from_operations_value(&json!([{
        "type": "delete",
        "file": "x",
        "path": "0"
    }]))
    .unwrap();
    assert_eq!(inline.operations.len(), 1);
    assert_eq!(inline.description, None);
}

#[test]
fn inline_batch_preview_and_apply_emit_ordered_compact_receipts() {
    let dir = temp_project();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    fs::write(&a, "alpha\n").unwrap();
    fs::write(&b, "beta\n").unwrap();
    let a_str = a.to_string_lossy().to_string();
    let b_str = b.to_string_lossy().to_string();

    let batch = Batch::from_operations_value(&json!([
        {"type": "edit", "file": a_str, "path": "0", "content": "ALPHA\n"},
        {"type": "edit", "file": b_str, "path": "0", "content": "BETA\n"},
        {"type": "edit", "file": a_str, "path": "0", "content": "alpha2\n"}
    ]))
    .unwrap();

    let diffs = batch.preview().unwrap();
    assert_eq!(diffs.len(), 2);
    assert_eq!(fs::read_to_string(&a).unwrap(), "alpha\n");
    assert_eq!(fs::read_to_string(&b).unwrap(), "beta\n");

    let receipts = batch.op_receipts.borrow().clone();
    assert_eq!(receipts.len(), 3);
    assert_eq!(
        receipts.iter().map(|r| r.index).collect::<Vec<_>>(),
        vec![0, 1, 2],
        "receipts preserve original spec order despite per-file grouping"
    );
    assert!(receipts.iter().all(|r| r.op_type == "edit"));
    assert_eq!(receipts[0].file, a_str);
    assert_eq!(receipts[0].target.as_deref(), Some("0"));
    assert_eq!(receipts[1].file, b_str);
    assert_eq!(receipts[2].file, a_str);

    let serialized = serde_json::to_string(&receipts).unwrap();
    assert!(
        !serialized.contains("ALPHA")
            && !serialized.contains("BETA")
            && !serialized.contains("alpha2"),
        "receipt must stay compact: no operation content: {serialized}"
    );

    batch.apply().unwrap();
    assert!(fs::read_to_string(&a).unwrap().starts_with("alpha2"));
    assert!(fs::read_to_string(&b).unwrap().starts_with("BETA"));
    assert_eq!(batch.op_receipts.borrow().len(), 3);
    assert!(!batch.transaction_ids.borrow().is_empty());
}

#[test]
fn inline_batch_failure_is_atomic_and_writes_nothing() {
    let dir = temp_project();
    let target = dir.path().join("app.txt");
    fs::write(&target, "anchor\nalpha\n").unwrap();
    let before = fs::read_to_string(&target).unwrap();

    let batch = Batch::from_operations_value(&json!([
        {
            "type": "edit",
            "file": target.to_string_lossy(),
            "path": "0",
            "content": "changed\n"
        },
        {
            "type": "replace_text",
            "file": target.to_string_lossy(),
            "old_string": "missing-anchor",
            "new_string": "x"
        }
    ]))
    .unwrap();

    assert!(batch.preview().is_err(), "second op must refuse the batch");
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        before,
        "preview refusal writes nothing"
    );
    assert!(batch.apply().is_err(), "mutating apply must also refuse");
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        before,
        "failed batch leaves the file untouched"
    );
}
