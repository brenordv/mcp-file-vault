//! ADR-0002 guardrail, enforced in CI via `cargo test`: stdout is the MCP transport, so no
//! `println!`/`print!`/`dbg!` may appear in `src/`. A single stray stdout write corrupts the
//! JSON-RPC stream. (`eprintln!` is fine — it writes to stderr.)

use std::path::Path;

/// True if `needle` appears in `text` at a left word boundary, so that `eprintln!`/`eprint!` are not
/// mistaken for `println!`/`print!`.
fn contains_macro(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(i, _)| {
        i == 0
            || !text[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn scan(dir: &Path, offenders: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            scan(&path, offenders);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).expect("read source");
            for needle in ["println!", "print!", "dbg!"] {
                if contains_macro(&text, needle) {
                    offenders.push(format!("{}: contains {needle}", path.display()));
                }
            }
        }
    }
}

#[test]
fn src_has_no_stdout_macros() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    scan(&src, &mut offenders);
    assert!(
        offenders.is_empty(),
        "stdout-polluting macros found (stdout is reserved for JSON-RPC):\n{}",
        offenders.join("\n")
    );
}
