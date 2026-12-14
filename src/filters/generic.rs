//! Kind-independent reductions: run collapsing, long-line truncation and the
//! priority-aware token budget.

use crate::tokens;

lazy_re!(
    ERROR_RE,
    r"(?i)\b(error|errors|panic|panicked|fatal|fail|failed|failure|failures|exception|traceback|assertion|segfault|aborted|abort)\b"
);
lazy_re!(WARN_RE, r"(?i)\b(warn|warning|warnings|deprecated)\b");
lazy_re!(DIGITS_RE, r"[0-9]+|0x[0-9a-fA-F]+");

pub fn is_error_line(l: &str) -> bool {
    ERROR_RE.is_match(l)
}

pub fn is_warn_line(l: &str) -> bool {
    WARN_RE.is_match(l)
}

/// Minimum run length for collapsing lines that differ only by numbers.
const MIN_SIMILAR_RUN: usize = 8;
/// Minimum words per line for near-duplicate collapsing.
const MIN_PROSE_WORDS: usize = 4;

/// Normalize a line so lines that differ only by numbers compare equal.
fn shape(l: &str) -> String {
    DIGITS_RE.replace_all(l.trim(), "#").into_owned()
}

/// Collapse runs of repeated lines.
///
/// Exact repeats become `line (xN)` and are lossless. Runs of 4+ lines that
/// differ only in numbers keep their first and last line with a marker and
/// are reported as lossy.
pub fn collapse_runs(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut lossy = false;
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        while j < lines.len() && lines[j] == lines[i] && !lines[i].trim().is_empty() {
            j += 1;
        }
        if j - i >= 2 {
            out.push(format!("{} (x{})", lines[i], j - i));
            i = j;
            continue;
        }
        // Near-identical run (same shape, different numbers). Only prose-like
        // lines qualify (progress chatter). Short lines are usually file
        // names or identifiers, which the agent needs verbatim.
        let key = shape(&lines[i]);
        let mut k = i + 1;
        while k < lines.len() && !key.is_empty() && shape(&lines[k]) == key {
            k += 1;
        }
        let prose = lines[i].split_whitespace().count() >= MIN_PROSE_WORDS;
        if k - i >= MIN_SIMILAR_RUN && prose && !is_error_line(&lines[i]) {
            out.push(lines[i].clone());
            out.push(format!("... {} similar lines ...", k - i - 2));
            out.push(lines[k - 1].clone());
            lossy = true;
            i = k;
            continue;
        }
        out.push(lines[i].clone());
        i += 1;
    }
    (out, lossy)
}

/// Truncate overlong lines (minified bundles, base64 blobs).
pub fn truncate_lines(lines: Vec<String>, max_chars: usize) -> (Vec<String>, bool) {
    let mut lossy = false;
    let out = lines
        .into_iter()
        .map(|l| {
            if l.chars().count() > max_chars {
                lossy = true;
                let head: String = l.chars().take(max_chars).collect();
                let extra = l.chars().count() - max_chars;
                format!("{head}... [+{extra} chars]")
            } else {
                l
            }
        })
        .collect();
    (out, lossy)
}

struct Picker<'a> {
    keep: Vec<bool>,
    used: usize,
    budget: usize,
    cost: &'a [usize],
}

impl Picker<'_> {
    fn take(&mut self, i: usize) {
        if i >= self.keep.len() || self.keep[i] {
            return;
        }
        if self.used + self.cost[i] <= self.budget {
            self.keep[i] = true;
            self.used += self.cost[i];
        }
    }
}

/// Reduce `lines` to roughly `budget` tokens, keeping what matters most:
/// the tail (summaries), error lines, the head, context around errors, then
/// warnings. Omitted ranges are marked so the gap is visible.
pub fn cap_by_budget(lines: Vec<String>, budget: usize, bpt: f64) -> (Vec<String>, bool) {
    let cost: Vec<usize> = lines.iter().map(|l| tokens::estimate(l, bpt) + 1).collect();
    let total: usize = cost.iter().sum();
    if total <= budget {
        return (lines, false);
    }
    let n = lines.len();
    let mut p = Picker {
        keep: vec![false; n],
        used: 0,
        budget: budget.saturating_sub(48),
        cost: &cost,
    };
    let err_idx: Vec<usize> = (0..n).filter(|&i| is_error_line(&lines[i])).collect();

    for i in n.saturating_sub(12)..n {
        p.take(i);
    }
    for &i in &err_idx {
        p.take(i);
    }
    for i in 0..n.min(6) {
        p.take(i);
    }
    for &i in &err_idx {
        if i > 0 {
            p.take(i - 1);
        }
        p.take(i + 1);
    }
    for (i, line) in lines.iter().enumerate() {
        if is_warn_line(line) {
            p.take(i);
        }
    }

    let mut out = Vec::new();
    let mut gap = 0usize;
    for (i, line) in lines.into_iter().enumerate() {
        if p.keep[i] {
            if gap > 0 {
                out.push(format!("... {gap} lines omitted ..."));
                gap = 0;
            }
            out.push(line);
        } else {
            gap += 1;
        }
    }
    if gap > 0 {
        out.push(format!("... {gap} lines omitted ..."));
    }
    (out, true)
}

/// Keep the first `head` and last `tail` lines with an omission marker.
pub fn head_tail(lines: Vec<String>, head: usize, tail: usize) -> (Vec<String>, bool) {
    if lines.len() <= head + tail + 1 {
        return (lines, false);
    }
    let omitted = lines.len() - head - tail;
    let mut out: Vec<String> = lines[..head].to_vec();
    out.push(format!("... {omitted} lines omitted ..."));
    out.extend_from_slice(&lines[lines.len() - tail..]);
    (out, true)
}

/// Keep at most `cap` lines of a block: the first `lead` lines and the rest
/// from the end (assertion messages usually sit at the bottom).
pub fn trim_block(block: &[String], cap: usize, lead: usize) -> (Vec<String>, bool) {
    if block.len() <= cap {
        return (block.to_vec(), false);
    }
    let lead = lead.min(cap);
    let tail = cap - lead;
    let omitted = block.len() - cap;
    let mut out: Vec<String> = block[..lead].to_vec();
    out.push(format!("... {omitted} lines omitted ..."));
    out.extend_from_slice(&block[block.len() - tail..]);
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn collapses_exact_repeats() {
        let (out, lossy) = collapse_runs(v(&["a", "a", "a", "b"]));
        assert_eq!(out, v(&["a (x3)", "b"]));
        assert!(!lossy);
    }

    #[test]
    fn collapses_similar_runs_lossy() {
        let input: Vec<String> = (1..=10)
            .map(|i| format!("downloaded chunk {i} of 10"))
            .collect();
        let (out, lossy) = collapse_runs(input);
        assert!(lossy);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], "downloaded chunk 1 of 10");
        assert_eq!(out[2], "downloaded chunk 10 of 10");
    }

    #[test]
    fn never_collapses_file_lists_or_short_runs() {
        let files: Vec<String> = (1..=40).map(|i| format!("  M f{i}.txt")).collect();
        let (out, lossy) = collapse_runs(files.clone());
        assert_eq!(out, files);
        assert!(!lossy);

        let few: Vec<String> = (1..=5)
            .map(|i| format!("downloaded chunk {i} of 5 total"))
            .collect();
        assert_eq!(collapse_runs(few.clone()).0, few);
    }

    #[test]
    fn never_collapses_error_runs() {
        let input: Vec<String> = (1..=6).map(|i| format!("error: bad thing {i}")).collect();
        let (out, lossy) = collapse_runs(input.clone());
        assert_eq!(out, input);
        assert!(!lossy);
    }

    #[test]
    fn truncates_long_lines() {
        let (out, lossy) = truncate_lines(vec!["x".repeat(50)], 10);
        assert!(lossy);
        assert!(out[0].starts_with("xxxxxxxxxx... [+40 chars]"));
    }

    #[test]
    fn budget_keeps_errors_and_tail() {
        let mut lines: Vec<String> = (0..2000)
            .map(|i| format!("noise line number {i} padding padding"))
            .collect();
        lines[900] = "error: the important failure".into();
        lines.push("summary: 1 failed".into());
        let (out, lossy) = cap_by_budget(lines, 400, 4.0);
        assert!(lossy);
        assert!(out.iter().any(|l| l == "error: the important failure"));
        assert_eq!(out.last().unwrap(), "summary: 1 failed");
        assert!(out.iter().any(|l| l.contains("lines omitted")));
        assert!(out.len() < 100);
    }

    #[test]
    fn budget_is_noop_when_small() {
        let (out, lossy) = cap_by_budget(v(&["a", "b"]), 400, 4.0);
        assert_eq!(out, v(&["a", "b"]));
        assert!(!lossy);
    }

    #[test]
    fn head_tail_marks_gap() {
        let lines: Vec<String> = (0..100).map(|i| i.to_string()).collect();
        let (out, lossy) = head_tail(lines, 3, 2);
        assert!(lossy);
        assert_eq!(
            out,
            v(&["0", "1", "2", "... 95 lines omitted ...", "98", "99"])
        );
    }

    #[test]
    fn trim_block_keeps_tail() {
        let block: Vec<String> = (0..50).map(|i| format!("l{i}")).collect();
        let (out, lossy) = trim_block(&block, 10, 3);
        assert!(lossy);
        assert_eq!(out.len(), 11);
        assert_eq!(out.last().unwrap(), "l49");
        assert_eq!(out[0], "l0");
    }
}
