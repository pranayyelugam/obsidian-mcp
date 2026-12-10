use std::fmt::Write as _;

const MAX_DP_CELLS: usize = 2_000_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub diff: String,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Computes a bounded unified diff between `before` and `after` using pure-Rust line-based LCS
/// with common prefix/suffix trimming and a single-hunk DP fallback when `n * m > 2_000_000`.
pub fn compute_unified_diff(
    before: &str,
    after: &str,
    context_lines: usize,
    max_lines: usize,
    max_bytes: usize,
) -> DiffSummary {
    if before == after {
        return DiffSummary::default();
    }

    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    let min_len = old_lines.len().min(new_lines.len());
    let mut prefix = 0;
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    let max_suffix = (old_lines.len() - prefix).min(new_lines.len() - prefix);
    while suffix < max_suffix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    let n = old_mid.len();
    let m = new_mid.len();

    if n == 0 && m == 0 {
        return DiffSummary::default();
    }

    let pre_ctx = prefix.min(context_lines);
    let suf_ctx = suffix.min(context_lines);

    let mut ops = Vec::with_capacity(pre_ctx + n + m + suf_ctx);
    for idx in (prefix - pre_ctx)..prefix {
        ops.push(EditOp::Equal(idx, idx));
    }

    if n == 0 {
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else if m == 0 {
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
    } else if n.saturating_mul(m) > MAX_DP_CELLS {
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else {
        let cols = m + 1;
        let mut dp = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                if old_mid[i] == new_mid[j] {
                    dp[i * cols + j] = dp[(i + 1) * cols + (j + 1)] + 1;
                } else {
                    let down = dp[(i + 1) * cols + j];
                    let right = dp[i * cols + (j + 1)];
                    dp[i * cols + j] = down.max(right);
                }
            }
        }

        let mut i = 0;
        let mut j = 0;
        while i < n && j < m {
            if old_mid[i] == new_mid[j] {
                ops.push(EditOp::Equal(prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(EditOp::Delete(prefix + i));
                i += 1;
            } else {
                ops.push(EditOp::Insert(prefix + j));
                j += 1;
            }
        }
        while i < n {
            ops.push(EditOp::Delete(prefix + i));
            i += 1;
        }
        while j < m {
            ops.push(EditOp::Insert(prefix + j));
            j += 1;
        }
    }

    let old_suf_start = old_lines.len() - suffix;
    let new_suf_start = new_lines.len() - suffix;
    for k in 0..suf_ctx {
        ops.push(EditOp::Equal(old_suf_start + k, new_suf_start + k));
    }

    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    let mut positions = Vec::with_capacity(ops.len());
    let mut cur_old = prefix - pre_ctx;
    let mut cur_new = prefix - pre_ctx;
    for op in &ops {
        positions.push((cur_old, cur_new));
        match op {
            EditOp::Equal(_, _) => {
                cur_old += 1;
                cur_new += 1;
            }
            EditOp::Delete(_) => {
                lines_removed += 1;
                cur_old += 1;
            }
            EditOp::Insert(_) => {
                lines_added += 1;
                cur_new += 1;
            }
        }
    }

    if lines_added == 0 && lines_removed == 0 {
        return DiffSummary::default();
    }

    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if matches!(op, EditOp::Equal(_, _)) {
            continue;
        }
        let h_start = idx.saturating_sub(context_lines);
        let h_end = idx
            .saturating_add(1)
            .saturating_add(context_lines)
            .min(ops.len());
        if let Some(last) = hunks.last_mut()
            && last.1 >= h_start
        {
            last.1 = last.1.max(h_end);
            continue;
        }
        hunks.push((h_start, h_end));
    }

    let mut diff = String::new();
    let mut rendered_lines = 0usize;
    let mut truncated = false;
    let mut line_buf = String::new();

    'outer: for (h_start, h_end) in hunks {
        let (old_idx, new_idx) = positions[h_start];
        let hunk_ops = &ops[h_start..h_end];

        let mut old_len = 0usize;
        let mut new_len = 0usize;
        for op in hunk_ops {
            match op {
                EditOp::Equal(_, _) => {
                    old_len += 1;
                    new_len += 1;
                }
                EditOp::Delete(_) => old_len += 1,
                EditOp::Insert(_) => new_len += 1,
            }
        }

        let old_start = if old_len == 0 { old_idx } else { old_idx + 1 };
        let new_start = if new_len == 0 { new_idx } else { new_idx + 1 };

        line_buf.clear();
        let _ = write!(
            line_buf,
            "@@ -{old_start},{old_len} +{new_start},{new_len} @@"
        );
        if !push_bounded_line(
            &mut diff,
            &line_buf,
            &mut rendered_lines,
            max_lines,
            max_bytes,
        ) {
            truncated = true;
            break 'outer;
        }

        for op in hunk_ops {
            line_buf.clear();
            match op {
                EditOp::Equal(oi, _) => {
                    line_buf.push(' ');
                    line_buf.push_str(old_lines[*oi]);
                }
                EditOp::Delete(oi) => {
                    line_buf.push('-');
                    line_buf.push_str(old_lines[*oi]);
                }
                EditOp::Insert(ni) => {
                    line_buf.push('+');
                    line_buf.push_str(new_lines[*ni]);
                }
            }
            if !push_bounded_line(
                &mut diff,
                &line_buf,
                &mut rendered_lines,
                max_lines,
                max_bytes,
            ) {
                truncated = true;
                break 'outer;
            }
        }
    }

    DiffSummary {
        diff,
        lines_added,
        lines_removed,
        truncated,
    }
}

fn push_bounded_line(
    out: &mut String,
    line: &str,
    rendered_lines: &mut usize,
    max_lines: usize,
    max_bytes: usize,
) -> bool {
    if *rendered_lines >= max_lines || out.len() >= max_bytes {
        return false;
    }

    let remaining = max_bytes - out.len();
    if line.len() < remaining {
        out.push_str(line);
        out.push('\n');
        *rendered_lines += 1;
        true
    } else {
        let mut cut = remaining;
        while cut > 0 && !line.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut > 0 {
            out.push_str(&line[..cut]);
            *rendered_lines += 1;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_text_returns_empty_summary() {
        let text = "# Title\n\nParagraph 1\nParagraph 2\n";
        let summary = compute_unified_diff(text, text, 3, 200, 16_384);
        assert_eq!(
            summary,
            DiffSummary {
                diff: String::new(),
                lines_added: 0,
                lines_removed: 0,
                truncated: false,
            }
        );
    }

    #[test]
    fn single_line_edit_formats_unified_hunk() {
        let before = "line 1\nline 2\nline 3\nline 4\nline 5\n";
        let after = "line 1\nline 2\nline THREE\nline 4\nline 5\n";
        let summary = compute_unified_diff(before, after, 1, 200, 16_384);

        assert_eq!(summary.lines_added, 1);
        assert_eq!(summary.lines_removed, 1);
        assert!(!summary.truncated);
        assert_eq!(
            summary.diff,
            "@@ -2,3 +2,3 @@\n line 2\n-line 3\n+line THREE\n line 4\n"
        );
    }

    #[test]
    fn multi_hunk_edit_splits_distant_changes() {
        let mut before_lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let mut after_lines = before_lines.clone();
        after_lines[1] = "line 2 edited".to_string();
        after_lines[17] = "line 18 edited".to_string();
        let before = before_lines.join("\n");
        let after = after_lines.join("\n");

        let summary = compute_unified_diff(&before, &after, 2, 200, 16_384);
        assert_eq!(summary.lines_added, 2);
        assert_eq!(summary.lines_removed, 2);
        assert!(!summary.truncated);
        assert_eq!(summary.diff.matches("@@ ").count(), 2);
        assert!(summary.diff.contains("@@ -1,4 +1,4 @@\n"));
        assert!(summary.diff.contains("@@ -16,5 +16,5 @@\n"));
        assert!(summary.diff.contains("-line 2\n+line 2 edited\n"));
        assert!(summary.diff.contains("-line 18\n+line 18 edited\n"));

        // Pure insertion into empty string and pure deletion to empty string
        let ins = compute_unified_diff("", "first\nsecond\n", 3, 200, 16_384);
        assert_eq!(ins.lines_added, 2);
        assert_eq!(ins.lines_removed, 0);
        assert_eq!(ins.diff, "@@ -0,0 +1,2 @@\n+first\n+second\n");

        before_lines.truncate(2);
        let del = compute_unified_diff(&before_lines.join("\n"), "", 3, 200, 16_384);
        assert_eq!(del.lines_added, 0);
        assert_eq!(del.lines_removed, 2);
        assert_eq!(del.diff, "@@ -1,2 +0,0 @@\n-line 1\n-line 2\n");
    }

    #[test]
    fn enforces_max_lines_and_max_bytes_with_utf8_boundaries() {
        let before = "alpha\nbeta\ngamma\ndelta\n";
        let after = "alpha\nBETA 🚀\nGAMMA 🚀\nDELTA 🚀\n";

        // Line cap
        let line_capped = compute_unified_diff(before, after, 1, 3, 16_384);
        assert!(line_capped.truncated);
        assert_eq!(line_capped.lines_removed, 3);
        assert_eq!(line_capped.lines_added, 3);
        assert_eq!(line_capped.diff.lines().count(), 3);

        // Byte cap landing in the middle of a 4-byte emoji UTF-8 sequence
        // Header "@@ -1,4 +1,4 @@\n" = 16 bytes
        // " alpha\n" = 7 bytes (total 23)
        // "-beta\n" = 6 bytes (total 29)
        // "-gamma\n" = 7 bytes (total 36)
        // "-delta\n" = 7 bytes (total 43)
        // "+BETA 🚀\n" = 11 bytes (🚀 is at offsets +6..+10 within line)
        // With max_bytes = 51, 43 + 8 = 51 -> slices inside 🚀, must round down to valid UTF-8!
        let byte_capped = compute_unified_diff(before, after, 1, 200, 51);
        assert!(byte_capped.truncated);
        assert!(byte_capped.diff.len() <= 51);
        assert!(byte_capped.diff.ends_with("+BETA "));
        assert_eq!(byte_capped.lines_removed, 3);
        assert_eq!(byte_capped.lines_added, 3);

        // Zero caps
        let zero_capped = compute_unified_diff(before, after, 1, 0, 100);
        assert!(zero_capped.truncated);
        assert!(zero_capped.diff.is_empty());
        assert_eq!(zero_capped.lines_removed, 3);
        assert_eq!(zero_capped.lines_added, 3);
    }

    #[test]
    fn large_dp_falls_back_to_single_hunk_cleanly() {
        // 1500 x 1500 = 2_250_000 > 2_000_000
        let before = (0..1500)
            .map(|i| format!("old-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let after = (0..1500)
            .map(|i| format!("new-{i}"))
            .collect::<Vec<_>>()
            .join("\n");

        let summary = compute_unified_diff(&before, &after, 2, 10, 4096);
        assert_eq!(summary.lines_removed, 1500);
        assert_eq!(summary.lines_added, 1500);
        assert!(summary.truncated);
        assert!(summary.diff.starts_with("@@ -1,1500 +1,1500 @@\n-old-0\n"));
    }
}
