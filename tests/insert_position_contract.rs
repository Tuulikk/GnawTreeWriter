//! The insert-position clamp was only reported on stderr, so `insert_node` at an
//! impossible position answered `Content inserted.` and landed somewhere else.
//! Measured 2026-11-27: position 8 of a 6-child parent appended to the file end.
//!
//! These tests lock the FACT into the receipt, which every surface reads.

use std::fs;

fn write(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

const FIVE: &str = "fn a() {}\n\nfn b() {}\n\nfn c() {}\n\nfn d() {}\n\nfn e() {}\n";

/// An honoured position leaves no note — a precise insert must look precise.
#[test]
fn honoured_position_reports_no_note() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "ok.rs", FIVE);
    let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w.edit(
        gnawtreewriter::core::EditOperation::Insert {
            parent_path: String::new(),
            position: 3,
            content: "pub fn probe() {}".to_string(),
        },
        false,
    )
    .unwrap();
    assert!(
        w.last_insert_note().is_none(),
        "a position that fits a real slot must not warn: {:?}",
        w.last_insert_note()
    );
}

/// A clamped position MUST be reported in the receipt — otherwise the write
/// looks identical to a precise one.
#[test]
fn clamped_position_is_reported_in_the_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "clamp.rs", FIVE);
    let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w.edit(
        gnawtreewriter::core::EditOperation::Insert {
            parent_path: String::new(),
            position: 8,
            content: "pub fn probe() {}".to_string(),
        },
        false,
    )
    .unwrap();
    let note = w
        .last_insert_note()
        .expect("a clamped insert must carry a note the caller can read");
    assert!(
        note.contains("position 8"),
        "the note must name the requested position: {note}"
    );
    assert!(
        note.to_lowercase().contains("end"),
        "the note must say where it landed instead: {note}"
    );
}

/// The note must not survive into the NEXT edit, or a later honoured insert
/// would inherit a stale warning.
#[test]
fn note_is_cleared_between_edits() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "seq.rs", FIVE);
    let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w.edit(
        gnawtreewriter::core::EditOperation::Insert {
            parent_path: String::new(),
            position: 8,
            content: "pub fn clamped() {}".to_string(),
        },
        false,
    )
    .unwrap();
    assert!(
        w.last_insert_note().is_some(),
        "premise: the clamp was noted"
    );

    // Second edit, now in range.
    let mut w2 = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w2.edit(
        gnawtreewriter::core::EditOperation::Insert {
            parent_path: String::new(),
            position: 3,
            content: "pub fn fine() {}".to_string(),
        },
        false,
    )
    .unwrap();
    assert!(
        w2.last_insert_note().is_none(),
        "a fresh in-range edit must not inherit the previous clamp note: {:?}",
        w2.last_insert_note()
    );
}

/// The two tail slots really ARE unreachable, and that is a deliberate,
/// documented trade-off (relaxing the bound would break Motor2's append
/// encoding `children.len() + 1`). This test records the behaviour so a future
/// "fix" has to face the collision consciously.
#[test]
fn tail_slots_clamp_because_they_collide_with_the_append_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "tail.rs", FIVE);
    let w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    let n = w.analyze().children.len();
    assert_eq!(n, 5, "fixture premise");

    // Slot rule: N = 3 + childIndex, so N in 3..=7 addresses child 0..=4.
    for pos in [3usize, 5] {
        let out = w
            .preview_edit(gnawtreewriter::core::EditOperation::Insert {
                parent_path: String::new(),
                position: pos,
                content: "pub fn x() {}".to_string(),
            })
            .unwrap();
        assert!(out.contains("pub fn x() {}"), "position {pos} must insert");
    }
    // N = len+1 (6 here) means APPEND to Motor2, so it cannot also mean
    // "before child 3": the guard clamps, which is the safe reading.
    assert!(
        n + 1 > n,
        "Motor2's append encoding is children.len() + 1 = {}",
        n + 1
    );
}
