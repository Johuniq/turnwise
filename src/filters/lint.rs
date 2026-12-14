//! Diagnostic lists in `file:line[:col]: message` form (tsc, ruff, flake8,
//! mypy, go build/vet, golangci-lint, ...). Long lists are capped and the
//! overflow is summarized by rule code.

use super::{Ctx, Filtered};
use std::collections::BTreeMap;

lazy_re!(
    DIAG_RE,
    r"^(?P<file>[^\s:()]+?)(?::|\()(?P<line>\d+)(?:[:,](?P<col>\d+))?\)?[: -]+\s*(?P<msg>.+)$"
);
lazy_re!(CODE_RE, r"\b(TS\d{3,5}|[A-Z]{1,4}\d{2,5}|E\d{4})\b");

pub fn lint(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let cap = ctx.by_level([80, 40, 20]);
    let mut out: Vec<String> = Vec::new();
    let mut shown = 0usize;
    let mut skipped = 0usize;
    let mut codes: BTreeMap<String, usize> = BTreeMap::new();
    let mut marker_idx: Option<usize> = None;

    for l in lines {
        let is_diag = DIAG_RE
            .captures(&l)
            .is_some_and(|c| c["file"].contains('.') || c["file"].contains('/'));
        if !is_diag {
            out.push(l);
            continue;
        }
        if shown < cap {
            shown += 1;
            out.push(l);
        } else {
            skipped += 1;
            if marker_idx.is_none() {
                marker_idx = Some(out.len());
                out.push(String::new());
            }
            let code = CODE_RE
                .find(&l)
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| "other".to_string());
            *codes.entry(code).or_default() += 1;
        }
    }

    let lossy = skipped > 0;
    if let Some(i) = marker_idx {
        let mut top: Vec<(String, usize)> = codes.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let breakdown: Vec<String> = top
            .iter()
            .take(6)
            .map(|(c, n)| format!("{c} x{n}"))
            .collect();
        out[i] = format!("... +{skipped} more diagnostics ({})", breakdown.join(", "));
    }
    Filtered { lines: out, lossy }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_diagnostics_and_summarizes_codes() {
        let ctx = Ctx { level: 3 };
        let mut lines: Vec<String> = (1..=30)
            .map(|i| format!("src/a.ts({i},1): error TS2322: Type 'x' is not assignable"))
            .collect();
        lines.push("Found 30 errors in 1 file.".into());
        let f = lint(lines, &ctx);
        assert!(f.lossy);
        assert!(
            f.lines
                .iter()
                .any(|l| l.contains("+10 more diagnostics (TS2322 x10)"))
        );
        assert_eq!(f.lines.last().unwrap(), "Found 30 errors in 1 file.");
    }

    #[test]
    fn small_lists_untouched() {
        let ctx = Ctx { level: 2 };
        let input = vec!["a.py:1:1: F401 unused import".to_string()];
        let f = lint(input.clone(), &ctx);
        assert_eq!(f.lines, input);
        assert!(!f.lossy);
    }
}
