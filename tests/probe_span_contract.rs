//! Probe: measure the read-span / write-span contract in Markdown, in bytes.

use std::fs;

fn write(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

const DOC: &str = "# Plan\n\n## Alpha\n\nAlpha body.\n\n---\n\n## Beta\n\nBeta body.\n\n---\n\n## Gamma\n\nGamma body.\n";

fn show(p: &str, node: &str, raw: bool) -> String {
    let w = gnawtreewriter::GnawTreeWriter::new(p).unwrap();
    if raw {
        w.show_node_raw(node).unwrap()
    } else {
        w.show_node(node).unwrap()
    }
}

#[test]
fn probe_span_contract() {
    let dir = tempfile::tempdir().unwrap();

    // 1. RAW vs TRIMMED span for each section.
    let p = write(dir.path(), "a.md", DOC);
    for n in ["0.0", "0.1", "0.2", "0.3"] {
        let raw = show(&p, n, true);
        let trimmed = show(&p, n, false);
        println!("{n} RAW     = {:?}", raw);
        println!("{n} TRIMMED = {:?}", trimmed);
        println!("{n} differ  = {}", raw != trimmed);
    }

    // 2. delete_node: what remains at each position?
    for (label, n) in [("FIRST", "0.1"), ("MIDDLE", "0.2"), ("LAST", "0.3")] {
        let p = write(dir.path(), &format!("del_{label}.md"), DOC);
        let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
        w.edit(
            gnawtreewriter::core::EditOperation::Delete {
                node_path: n.to_string(),
            },
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&p).unwrap();
        println!("DELETE {label} ({n}) => {:?}", after);
    }

    // 3. edit_node round-trip per section (read span -> write same span).
    for n in ["0.1", "0.2", "0.3"] {
        let p = write(dir.path(), &format!("rt_{n}.md"), DOC);
        let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
        let s = w.show_node(n).unwrap();
        w.edit(
            gnawtreewriter::core::EditOperation::Edit {
                node_path: n.to_string(),
                content: s,
            },
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&p).unwrap();
        println!("ROUND-TRIP {n} identical = {}", after == DOC);
        if after != DOC {
            println!("   got = {:?}", after);
        }
    }
}
