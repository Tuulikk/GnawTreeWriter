//! Probe: the insert-position guard vs the Motor2 encoding `children.len() + 1`.

use std::fs;

fn write(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

fn probe(dir: &std::path::Path, n_children: usize, pos: usize) -> (usize, String) {
    let mut src = String::new();
    for i in 0..n_children {
        src.push_str(&format!("fn f{i}() {{}}\n\n"));
    }
    let p = write(dir, &format!("n{n_children}_p{pos}.rs"), &src);
    let w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    let out = w
        .preview_edit(gnawtreewriter::core::EditOperation::Insert {
            parent_path: String::new(),
            position: pos,
            content: "pub fn probe() {}".to_string(),
        })
        .unwrap();
    let lines: Vec<&str> = out.lines().collect();
    let probe_line = lines.iter().position(|l| l.contains("probe")).unwrap() + 1;
    let next = lines
        .iter()
        .skip(probe_line)
        .find(|l| l.trim_start().starts_with("fn "))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "(end of file)".to_string());
    (probe_line, next)
}

#[test]
fn probe_pos3_means_different_things_per_child_count() {
    let dir = tempfile::tempdir().unwrap();
    println!("DOCUMENTED: position N = insert BEFORE child N-3");
    println!("MOTOR2: send children.len() + 1 for append\n");
    for n in [2usize, 3, 5] {
        let (line, next) = probe(dir.path(), n, 3);
        println!(
            "{n} children, position 3 -> line {line}, followed by {next}  (slot semantics: before child 0)"
        );
    }
    println!();
    for n in [2usize, 3, 5] {
        let motor2 = n + 1;
        let (line, next) = probe(dir.path(), n, motor2);
        println!(
            "{n} children, Motor2 append = position {motor2} -> line {line}, followed by {next}"
        );
    }
    println!();
    for n in [5usize] {
        for pos in [6usize, 7] {
            let (line, next) = probe(dir.path(), n, pos);
            println!("{n} children, position {pos} (valid slot: before child {}) -> line {line}, followed by {next}", pos - 3);
        }
    }
}
