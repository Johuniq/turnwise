//! cargo build / check / clippy / test.

use super::generic::{head_tail, trim_block};
use super::{Ctx, Filtered};
use std::collections::BTreeMap;

lazy_re!(
    NOISE_RE,
    r"^\s*(Compiling|Downloaded|Downloading|Fresh|Updating|Locking|Adding|Blocking|Packaging|Checking|Documenting|Building|Unpacking|Updated|Removing)\s"
);
lazy_re!(DIAG_RE, r"^(warning|error)(\[[A-Z]+\d+\])?: ");
lazy_re!(
    SUMMARY_RE,
    r"^(warning: `[^`]+`.*generated \d+ warnings?|error: could not compile|error: aborting|error: test failed|warning: build failed)"
);
lazy_re!(TEST_OK_RE, r"^test .+ \.\.\. (ok|ignored)(, .*)?$");
lazy_re!(
    TEST_NOISE_RE,
    r"^\s*(Running |Doc-tests |running \d+ tests?$|running 0 tests$)"
);
lazy_re!(
    RESULT_RE,
    r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out"
);

struct Diag {
    lines: Vec<String>,
}

impl Diag {
    fn headline(&self) -> &str {
        self.lines.first().map(String::as_str).unwrap_or("")
    }

    fn is_error(&self) -> bool {
        self.headline().starts_with("error")
    }
}

/// Split output into compiler diagnostics and everything else.
fn extract(lines: &[String]) -> (Vec<Diag>, Vec<String>) {
    let mut diags = Vec::new();
    let mut other = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = &lines[i];
        if NOISE_RE.is_match(l) {
            i += 1;
            continue;
        }
        if DIAG_RE.is_match(l) && !SUMMARY_RE.is_match(l) {
            let mut block = vec![l.clone()];
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() && !DIAG_RE.is_match(&lines[i]) {
                block.push(lines[i].clone());
                i += 1;
            }
            diags.push(Diag { lines: block });
            continue;
        }
        if !l.trim().is_empty() {
            // cargo right-aligns its status verbs; the indent carries no meaning.
            let t = l.trim_start();
            if t.starts_with("Finished ") || t.starts_with("Executable ") {
                other.push(t.to_string());
            } else {
                other.push(l.clone());
            }
        }
        i += 1;
    }
    (diags, other)
}

fn render_diags(diags: Vec<Diag>, ctx: &Ctx, out: &mut Vec<String>) -> bool {
    let mut lossy = false;
    let err_cap = ctx.by_level([30, 15, 8]);
    let err_lines = ctx.by_level([80, 40, 25]);
    let warn_distinct = ctx.by_level([12, 6, 3]);
    let warn_lines = ctx.by_level([24, 14, 8]);

    let (errors, warnings): (Vec<Diag>, Vec<Diag>) = diags.into_iter().partition(Diag::is_error);

    let n_err = errors.len();
    for d in errors.iter().take(err_cap) {
        let (b, l) = trim_block(&d.lines, err_lines, err_lines / 2);
        lossy |= l;
        out.extend(b);
        out.push(String::new());
    }
    if n_err > err_cap {
        out.push(format!("... +{} more errors", n_err - err_cap));
        lossy = true;
    }

    // Group warnings by headline.
    let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new(); // headline -> (first idx, count)
    for (i, w) in warnings.iter().enumerate() {
        let e = groups.entry(w.headline().to_string()).or_insert((i, 0));
        e.1 += 1;
    }
    let mut order: Vec<(usize, usize)> = groups.values().copied().collect();
    order.sort();
    let distinct = order.len();
    for (idx, count) in order.iter().take(warn_distinct) {
        let (b, l) = trim_block(&warnings[*idx].lines, warn_lines, warn_lines);
        lossy |= l;
        out.extend(b);
        if *count > 1 {
            out.push(format!("  (+{} more identical warnings)", count - 1));
            lossy = true;
        }
        out.push(String::new());
    }
    if distinct > warn_distinct {
        let hidden: usize = order.iter().skip(warn_distinct).map(|(_, c)| *c).sum();
        out.push(format!(
            "... +{hidden} more warnings ({} other kinds)",
            distinct - warn_distinct
        ));
        lossy = true;
    }
    lossy
}

pub fn build(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let (diags, other) = extract(&lines);
    let mut out = Vec::new();
    let lossy = render_diags(diags, ctx, &mut out);
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.extend(other);
    Filtered { lines: out, lossy }
}

pub fn test(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let fail_start = lines.iter().position(|l| l == "failures:");
    let (pre, fail_section) = match fail_start {
        Some(i) => (&lines[..i], &lines[i..]),
        None => (&lines[..], &lines[..0]),
    };

    // Compiler output and unknown lines before the failure section.
    let (diags, other) = extract(pre);
    let mut out = Vec::new();
    let mut lossy = render_diags(diags, ctx, &mut out);
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }

    let mut results: Vec<(String, u64, u64, u64)> = Vec::new(); // (status, passed, failed, ignored)
    let mut failing_result_lines: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();

    let classify = |l: &String,
                    rest: &mut Vec<String>,
                    results: &mut Vec<(String, u64, u64, u64)>,
                    failing: &mut Vec<String>| {
        if TEST_OK_RE.is_match(l) || TEST_NOISE_RE.is_match(l) {
            return;
        }
        if let Some(c) = RESULT_RE.captures(l) {
            let p: u64 = c[2].parse().unwrap_or(0);
            let f: u64 = c[3].parse().unwrap_or(0);
            let i: u64 = c[4].parse().unwrap_or(0);
            if f > 0 || &c[1] != "ok" {
                failing.push(l.clone());
            }
            results.push((c[1].to_string(), p, f, i));
            return;
        }
        rest.push(l.clone());
    };

    for l in &other {
        classify(l, &mut rest, &mut results, &mut failing_result_lines);
    }

    // Failure section: keep it, trimming each `---- name stdout ----` block.
    let mut fail_out: Vec<String> = Vec::new();
    let block_cap = ctx.by_level([80, 40, 20]);
    let mut block: Vec<String> = Vec::new();
    let flush = |block: &mut Vec<String>, fail_out: &mut Vec<String>, lossy: &mut bool| {
        if block.is_empty() {
            return;
        }
        let (b, l) = trim_block(block, block_cap, block_cap / 2);
        *lossy |= l;
        fail_out.extend(b);
        block.clear();
    };
    for l in fail_section {
        if RESULT_RE.is_match(l) {
            flush(&mut block, &mut fail_out, &mut lossy);
            classify(l, &mut rest, &mut results, &mut failing_result_lines);
            continue;
        }
        if TEST_NOISE_RE.is_match(l) || NOISE_RE.is_match(l) {
            continue;
        }
        if l.starts_with("---- ") {
            flush(&mut block, &mut fail_out, &mut lossy);
        }
        if l.trim().is_empty() && block.is_empty() {
            continue;
        }
        block.push(l.clone());
    }
    flush(&mut block, &mut fail_out, &mut lossy);

    out.extend(rest);
    out.extend(fail_out);

    // Aggregate per-binary results.
    if !results.is_empty() {
        let passed: u64 = results.iter().map(|r| r.1).sum();
        let failed: u64 = results.iter().map(|r| r.2).sum();
        let ignored: u64 = results.iter().map(|r| r.3).sum();
        let status = if failed == 0 && results.iter().all(|r| r.0 == "ok") {
            "ok"
        } else {
            "FAILED"
        };
        if results.len() == 1 {
            // One binary: its own result line says everything already.
            out.extend(failing_result_lines);
            if status == "ok" {
                out.push(format!(
                    "test result: ok. {passed} passed; 0 failed; {ignored} ignored"
                ));
            }
        } else {
            // Several binaries: name the failing ones, then give the total.
            out.extend(failing_result_lines);
            out.push(format!(
                "test result: {status}. {passed} passed; {failed} failed; {ignored} ignored ({} test binaries)",
                results.len()
            ));
        }
    }

    // A long all-noise tail is pointless; cap what survived.
    let (out, l) = head_tail(out, 400, 120);
    Filtered {
        lines: out,
        lossy: lossy | l,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn ctx(_cfg: &Config) -> Ctx {
        Ctx { level: 2 }
    }

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    #[test]
    fn build_drops_progress_keeps_finish() {
        let cfg = Config::default();
        let f = build(
            lines(
                "   Compiling a v0.1.0\n   Compiling b v0.1.0\n    Finished `dev` profile [unoptimized] target(s) in 1.2s",
            ),
            &ctx(&cfg),
        );
        assert_eq!(
            f.lines,
            vec!["Finished `dev` profile [unoptimized] target(s) in 1.2s".to_string()]
        );
        assert!(!f.lossy);
    }

    #[test]
    fn build_keeps_errors_whole() {
        let cfg = Config::default();
        let input = "   Compiling a v0.1.0\nerror[E0425]: cannot find value `x` in this scope\n --> src/main.rs:2:5\n  |\n2 |     x;\n  |     ^ not found\n\nerror: could not compile `a` (bin \"a\") due to 1 previous error";
        let f = build(lines(input), &ctx(&cfg));
        let joined = f.lines.join("\n");
        assert!(joined.contains("error[E0425]: cannot find value `x`"));
        assert!(joined.contains("--> src/main.rs:2:5"));
        assert!(joined.contains("error: could not compile"));
        assert!(!joined.contains("Compiling"));
    }

    #[test]
    fn build_groups_identical_warnings() {
        let cfg = Config::default();
        let mut s = String::new();
        for i in 0..5 {
            s.push_str(&format!(
                "warning: unused variable: `x`\n --> src/a.rs:{i}:1\n\n"
            ));
        }
        let f = build(lines(&s), &ctx(&cfg));
        assert!(f.lossy);
        assert!(
            f.lines
                .iter()
                .any(|l| l.contains("+4 more identical warnings"))
        );
        assert_eq!(
            f.lines
                .iter()
                .filter(|l| l.starts_with("warning: unused"))
                .count(),
            1
        );
    }

    #[test]
    fn single_binary_result_line_is_not_duplicated() {
        let cfg = Config::default();
        let input = "running 1 test\ntest b ... FAILED\n\nfailures:\n\n---- b stdout ----\nthread 'b' panicked at src/lib.rs:9:5:\nboom\n\nfailures:\n    b\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let f = test(lines(input), &ctx(&cfg));
        let n = f
            .lines
            .iter()
            .filter(|l| l.starts_with("test result:"))
            .count();
        assert_eq!(n, 1, "{:?}", f.lines);
    }

    #[test]
    fn test_all_pass_collapses_to_summary() {
        let cfg = Config::default();
        let input = "   Compiling x v0.1.0\n     Running unittests src/lib.rs (target/debug/deps/x-abc)\n\nrunning 2 tests\ntest a ... ok\ntest b ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n   Doc-tests x\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let f = test(lines(input), &ctx(&cfg));
        assert_eq!(
            f.lines,
            vec!["test result: ok. 2 passed; 0 failed; 0 ignored (2 test binaries)".to_string()]
        );
    }

    #[test]
    fn test_failure_keeps_panic_and_summary() {
        let cfg = Config::default();
        let input = "running 2 tests\ntest a ... ok\ntest b ... FAILED\n\nfailures:\n\n---- b stdout ----\nthread 'b' panicked at src/lib.rs:9:5:\nassertion `left == right` failed\n  left: 1\n right: 2\n\nfailures:\n    b\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\nerror: test failed, to rerun pass `--lib`";
        let f = test(lines(input), &ctx(&cfg));
        let j = f.lines.join("\n");
        assert!(j.contains("test b ... FAILED"));
        assert!(j.contains("panicked at src/lib.rs:9:5"));
        assert!(j.contains("left: 1"));
        assert!(j.contains("test result: FAILED. 1 passed; 1 failed"));
        assert!(j.contains("error: test failed"));
        assert!(!j.contains("test a ... ok"));
    }
}
