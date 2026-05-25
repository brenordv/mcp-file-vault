//! A small, dependency-free line diff used to build the [`crate::error::DiffHint`] attached to
//! conflicts. It is intentionally simple (LCS over whole lines, no fuzz, no hunk headers). Its job
//! is to let the assistant see *what changed* between the version it read and the current one, not
//! to be a production diff tool.

/// Produce a unified-style, line-oriented diff from `base` to `current`.
///
/// Lines are prefixed `-` (only in base), `+` (only in current), or a single space (common). The
/// output is bounded to `max_lines` to keep conflict payloads small; truncation is marked.
#[must_use]
pub fn line_diff(base: &str, current: &str, max_lines: usize) -> String {
    let a: Vec<&str> = base.lines().collect();
    let b: Vec<&str> = current.lines().collect();

    // Classic LCS length table over lines.
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }

    // Walk the table to emit the diff.
    let mut out: Vec<String> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(format!(" {}", a[i]));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            out.push(format!("-{}", a[i]));
            i += 1;
        } else {
            out.push(format!("+{}", b[j]));
            j += 1;
        }
    }
    while i < n {
        out.push(format!("-{}", a[i]));
        i += 1;
    }
    while j < m {
        out.push(format!("+{}", b[j]));
        j += 1;
    }

    if out.len() > max_lines {
        let omitted = out.len() - max_lines;
        out.truncate(max_lines);
        out.push(format!("… ({omitted} more diff lines omitted)"));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_added_removed_and_common_lines() {
        let d = line_diff("a\nb\nc", "a\nB\nc", 100);
        assert!(d.contains(" a"));
        assert!(d.contains("-b"));
        assert!(d.contains("+B"));
        assert!(d.contains(" c"));
    }

    #[test]
    fn truncates_long_diffs() {
        let base = (0..100)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let d = line_diff(&base, "", 10);
        assert!(d.contains("more diff lines omitted"));
    }
}
