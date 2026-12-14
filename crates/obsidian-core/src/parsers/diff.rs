use std::fmt::Write as _;

const MAX_MYERS_WORK: usize = 4_000_000;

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

fn split_lines_preserving_cr(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let stripped = text.strip_suffix('\n').unwrap_or(text);
    stripped.split('\n').collect()
}

/// Linear-space bidirectional Myers diff ($O((N + M)D)$ time, $O(N + M)$ memory)
/// emitting deletions before insertions for clean unified hunks.
fn myers_diff_mid<'a>(
    old_mid: &[&'a str],
    new_mid: &[&'a str],
    old_offset: usize,
    new_offset: usize,
    work_budget: &mut usize,
    ops: &mut Vec<EditOp>,
) {
    let mut o_start = 0;
    let mut o_end = old_mid.len();
    let mut n_start = 0;
    let mut n_end = new_mid.len();

    while o_start < o_end && n_start < n_end && old_mid[o_start] == new_mid[n_start] {
        ops.push(EditOp::Equal(old_offset + o_start, new_offset + n_start));
        o_start += 1;
        n_start += 1;
    }

    let mut tail_equals = 0usize;
    while o_start < o_end && n_start < n_end && old_mid[o_end - 1] == new_mid[n_end - 1] {
        o_end -= 1;
        n_end -= 1;
        tail_equals += 1;
    }

    let tail_start_o = o_end;
    let tail_start_n = n_end;

    let n = o_end - o_start;
    let m = n_end - n_start;

    if n == 0 {
        for j in n_start..n_end {
            ops.push(EditOp::Insert(new_offset + j));
        }
    } else if m == 0 {
        for i in o_start..o_end {
            ops.push(EditOp::Delete(old_offset + i));
        }
    } else if let Some((x_s, y_s, x_e, y_e)) = find_middle_snake(
        &old_mid[o_start..o_end],
        &new_mid[n_start..n_end],
        work_budget,
    ) {
        myers_diff_mid(
            &old_mid[o_start..o_start + x_s],
            &new_mid[n_start..n_start + y_s],
            old_offset + o_start,
            new_offset + n_start,
            work_budget,
            ops,
        );
        for d in 0..(x_e - x_s) {
            ops.push(EditOp::Equal(
                old_offset + o_start + x_s + d,
                new_offset + n_start + y_s + d,
            ));
        }
        myers_diff_mid(
            &old_mid[o_start + x_e..o_end],
            &new_mid[n_start + y_e..n_end],
            old_offset + o_start + x_e,
            new_offset + n_start + y_e,
            work_budget,
            ops,
        );
    } else {
        // Budget exhausted fallback: emit deletions then insertions for remaining span.
        for i in o_start..o_end {
            ops.push(EditOp::Delete(old_offset + i));
        }
        for j in n_start..n_end {
            ops.push(EditOp::Insert(new_offset + j));
        }
    }

    for k in 0..tail_equals {
        ops.push(EditOp::Equal(
            old_offset + tail_start_o + k,
            new_offset + tail_start_n + k,
        ));
    }
}

fn find_middle_snake(
    a: &[&str],
    b: &[&str],
    work_budget: &mut usize,
) -> Option<(usize, usize, usize, usize)> {
    let n = a.len();
    let m = b.len();
    if n == 0 || m == 0 {
        return None;
    }
    let max_d = (n + m).div_ceil(2);
    let delta = n as isize - m as isize;
    let odd = (delta & 1) != 0;
    let size = 2 * max_d + 3;
    let off = (max_d + 1) as isize;

    let mut vf = vec![0usize; size];
    let mut vb = vec![0usize; size];
    vf[(1 + off) as usize] = 0;
    vb[(1 + off) as usize] = 0;

    for d in 0..=max_d {
        let d_i = d as isize;
        // Forward step
        let mut k = -d_i;
        while k <= d_i {
            if *work_budget == 0 {
                return None;
            }
            *work_budget -= 1;

            let idx = (k + off) as usize;
            let mut x = if k == -d_i || (k != d_i && vf[idx - 1] < vf[idx + 1]) {
                vf[idx + 1]
            } else {
                vf[idx - 1] + 1
            };
            let mut y_signed = x as isize - k;
            let x_start = x;
            let y_start = y_signed;
            while x < n && y_signed >= 0 && (y_signed as usize) < m && a[x] == b[y_signed as usize]
            {
                x += 1;
                y_signed += 1;
            }
            vf[idx] = x;

            if odd
                && x <= n
                && y_signed >= 0
                && (y_signed as usize) <= m
                && (k - delta) >= -(d_i - 1)
                && (k - delta) <= (d_i - 1)
            {
                let back_idx = ((k - delta) + off) as usize;
                let back_bx = vb[back_idx];
                if back_bx <= n {
                    let back_x = n - back_bx;
                    let y = y_signed as usize;
                    let y_s = y_start.max(0) as usize;
                    if x >= back_x && (x_start < n || y_s < m) && (x > 0 || y > 0) {
                        return Some((x_start, y_s, x, y));
                    }
                }
            }
            k += 2;
        }

        // Backward step
        let mut bk = -d_i;
        while bk <= d_i {
            if *work_budget == 0 {
                return None;
            }
            *work_budget -= 1;

            let idx = (bk + off) as usize;
            let mut bx = if bk == -d_i || (bk != d_i && vb[idx - 1] < vb[idx + 1]) {
                vb[idx + 1]
            } else {
                vb[idx - 1] + 1
            };
            let mut by_signed = bx as isize - bk;
            let bx_start = bx;
            let by_start_signed = by_signed;
            while bx < n
                && by_signed >= 0
                && (by_signed as usize) < m
                && a[n - 1 - bx] == b[m - 1 - (by_signed as usize)]
            {
                bx += 1;
                by_signed += 1;
            }
            vb[idx] = bx;

            if !odd
                && bx <= n
                && by_signed >= 0
                && (by_signed as usize) <= m
                && (bk + delta) >= -d_i
                && (bk + delta) <= d_i
            {
                let fwd_idx = ((bk + delta) + off) as usize;
                let fwd_x = vf[fwd_idx];
                let rev_x = n - bx;
                let rev_y = m - (by_signed as usize);
                let rev_x_end = n.saturating_sub(bx_start);
                let rev_y_end = m.saturating_sub(by_start_signed.max(0) as usize);
                if fwd_x <= n
                    && fwd_x >= rev_x
                    && (rev_x < n || rev_y < m)
                    && (rev_x_end > 0 || rev_y_end > 0)
                {
                    return Some((rev_x, rev_y, rev_x_end, rev_y_end));
                }
            }
            bk += 2;
        }
    }
    None
}

/// Computes a bounded unified diff between `before` and `after` using pure-Rust
/// linear-space Myers diff ($O((N + M)D)$), preserving CRLF/LF and trailing-newline differences.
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

    let before_no_nl = !before.is_empty() && !before.ends_with('\n');
    let after_no_nl = !after.is_empty() && !after.ends_with('\n');

    let old_lines = split_lines_preserving_cr(before);
    let new_lines = split_lines_preserving_cr(after);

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

    let mut ops = Vec::with_capacity(n + m + context_lines * 2 + 4);
    let mut pre_ctx = prefix.min(context_lines);
    let suf_ctx = suffix.min(context_lines);

    if n == 0 && m == 0 {
        // Lines matched, only trailing newline status differs.
        if before_no_nl != after_no_nl && !old_lines.is_empty() {
            let last_o = old_lines.len() - 1;
            let last_n = new_lines.len() - 1;
            let ctx_start = last_o.saturating_sub(context_lines);
            pre_ctx = last_o - ctx_start;
            for idx in ctx_start..last_o {
                ops.push(EditOp::Equal(idx, idx));
            }
            ops.push(EditOp::Delete(last_o));
            ops.push(EditOp::Insert(last_n));
        } else {
            return DiffSummary::default();
        }
    } else {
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
        } else {
            let mut work_budget = MAX_MYERS_WORK;
            myers_diff_mid(old_mid, new_mid, prefix, prefix, &mut work_budget, &mut ops);
        }

        let old_suf_start = old_lines.len() - suffix;
        let new_suf_start = new_lines.len() - suffix;
        for k in 0..suf_ctx {
            ops.push(EditOp::Equal(old_suf_start + k, new_suf_start + k));
        }
    }

    // Canonicalize contiguous change hunks so deletions precede insertions (`-old` before `+new`).
    let mut run_idx = 0usize;
    while run_idx < ops.len() {
        if matches!(ops[run_idx], EditOp::Equal(_, _)) {
            run_idx += 1;
            continue;
        }
        let run_start = run_idx;
        while run_idx < ops.len() && !matches!(ops[run_idx], EditOp::Equal(_, _)) {
            run_idx += 1;
        }
        ops[run_start..run_idx].sort_by_key(|op| u8::from(matches!(op, EditOp::Insert(_))));
    }

    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    let mut positions = Vec::with_capacity(ops.len());
    let mut cur_old = if n == 0 && m == 0 {
        old_lines.len().saturating_sub(1 + pre_ctx)
    } else {
        prefix - pre_ctx
    };
    let mut cur_new = cur_old;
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
    let show_no_nl_markers = !before.is_empty() && !after.is_empty() && before_no_nl != after_no_nl;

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
            let emit_no_nl = match op {
                EditOp::Equal(oi, ni) => {
                    line_buf.push(' ');
                    line_buf.push_str(old_lines[*oi]);
                    show_no_nl_markers
                        && *oi + 1 == old_lines.len()
                        && before_no_nl
                        && *ni + 1 == new_lines.len()
                        && after_no_nl
                }
                EditOp::Delete(oi) => {
                    line_buf.push('-');
                    line_buf.push_str(old_lines[*oi]);
                    show_no_nl_markers && *oi + 1 == old_lines.len() && before_no_nl
                }
                EditOp::Insert(ni) => {
                    line_buf.push('+');
                    line_buf.push_str(new_lines[*ni]);
                    show_no_nl_markers && *ni + 1 == new_lines.len() && after_no_nl
                }
            };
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
            if emit_no_nl
                && !push_bounded_line(
                    &mut diff,
                    "\\ No newline at end of file",
                    &mut rendered_lines,
                    max_lines,
                    max_bytes,
                )
            {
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

    #[test]
    fn detects_crlf_and_trailing_newline_changes() {
        let crlf_diff = compute_unified_diff("a\r\nb\r\n", "a\nb\n", 1, 50, 4096);
        assert_eq!(crlf_diff.lines_removed, 2);
        assert_eq!(crlf_diff.lines_added, 2);
        assert!(crlf_diff.diff.contains("-a\r\n"));
        assert!(crlf_diff.diff.contains("+a\n"));

        let no_nl_diff = compute_unified_diff("alpha\nbeta\n", "alpha\nbeta", 1, 50, 4096);
        assert_eq!(no_nl_diff.lines_removed, 1);
        assert_eq!(no_nl_diff.lines_added, 1);
        assert!(no_nl_diff.diff.contains("\\ No newline at end of file"));
    }
}
