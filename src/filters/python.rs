//! pytest.

use super::generic::{head_tail, trim_block};
use super::{Ctx, Filtered};

lazy_re!(SECTION_RE, r"^={3,}\s*(.+?)\s*={3,}$");
lazy_re!(BLOCK_RE, r"^_{3,}\s*(.+?)\s*_{3,}$");
lazy_re!(PROGRESS_RE, r"^(\S+\.py\s+)?[.FEsxX]+\s*(\[\s*\d+%\])?$");

#[derive(PartialEq, Clone, Copy)]
enum Sec {
    None,
    Header,
    Failures,
    Errors,
    Warnings,
    Short,
    Final,
    Other,
}

pub fn pytest(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let block_cap = ctx.by_level([90, 50, 28]);
    let warn_cap = ctx.by_level([20, 8, 4]);

    let mut sec = Sec::None;
    let mut lossy = false;
    let mut loose: Vec<String> = Vec::new(); // lines outside any section
    let mut failures: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut short: Vec<String> = Vec::new();
    let mut finals: Vec<String> = Vec::new();
    let mut block: Vec<String> = Vec::new();

    fn flush(block: &mut Vec<String>, target: &mut Vec<String>, cap: usize, lossy: &mut bool) {
        if block.is_empty() {
            return;
        }
        let (b, l) = trim_block(block, cap, 4);
        *lossy |= l;
        target.extend(b);
        block.clear();
    }

    for l in &lines {
        if let Some(c) = SECTION_RE.captures(l) {
            // Close any open block.
            match sec {
                Sec::Failures => flush(&mut block, &mut failures, block_cap, &mut lossy),
                Sec::Errors => flush(&mut block, &mut errors, block_cap, &mut lossy),
                _ => block.clear(),
            }
            let title = c[1].to_lowercase();
            sec = if title.starts_with("test session starts") {
                Sec::Header
            } else if title == "failures" {
                Sec::Failures
            } else if title == "errors" {
                Sec::Errors
            } else if title.starts_with("warnings summary") {
                Sec::Warnings
            } else if title.starts_with("short test summary") {
                Sec::Short
            } else if title.contains("passed")
                || title.contains("failed")
                || title.contains("error")
                || title.contains("no tests ran")
                || title.contains("skipped")
                || title.contains("deselected")
            {
                finals.push(l.clone());
                Sec::Final
            } else {
                Sec::Other
            };
            continue;
        }
        match sec {
            Sec::Header => {}
            Sec::None => {
                if !PROGRESS_RE.is_match(l) && !l.trim().is_empty() {
                    loose.push(l.clone());
                }
            }
            Sec::Failures | Sec::Errors => {
                if BLOCK_RE.is_match(l) {
                    let target = if sec == Sec::Failures {
                        &mut failures
                    } else {
                        &mut errors
                    };
                    flush(&mut block, target, block_cap, &mut lossy);
                }
                if !(block.is_empty() && l.trim().is_empty()) {
                    block.push(l.clone());
                }
            }
            Sec::Warnings => warnings.push(l.clone()),
            Sec::Short => short.push(l.clone()),
            Sec::Final => finals.push(l.clone()),
            Sec::Other => loose.push(l.clone()),
        }
    }
    match sec {
        Sec::Failures => flush(&mut block, &mut failures, block_cap, &mut lossy),
        Sec::Errors => flush(&mut block, &mut errors, block_cap, &mut lossy),
        _ => {}
    }

    let mut out = Vec::new();
    out.extend(loose);
    out.extend(failures);
    out.extend(errors);
    out.extend(short);
    if !warnings.is_empty() {
        let (w, l) = head_tail(warnings, warn_cap, 2);
        lossy |= l;
        out.extend(w);
    }
    out.extend(finals);
    Filtered { lines: out, lossy }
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
    fn all_pass_is_one_line() {
        let cfg = Config::default();
        let input = "============================= test session starts ==============================\nplatform linux -- Python 3.12\nrootdir: /x\ncollected 3 items\n\ntests/test_a.py ...                                                      [100%]\n\n============================== 3 passed in 0.01s ===============================";
        let f = pytest(lines(input), &ctx(&cfg));
        assert_eq!(
            f.lines,
            vec![
                "============================== 3 passed in 0.01s ==============================="
            ]
        );
        assert!(!f.lossy);
    }

    #[test]
    fn failures_are_kept_with_assertion_detail() {
        let cfg = Config::default();
        let input = "============================= test session starts ==============================\ncollected 2 items\n\ntests/test_a.py .F                                                       [100%]\n\n=================================== FAILURES ===================================\n__________________________________ test_bad ____________________________________\n\n    def test_bad():\n>       assert 1 == 2\nE       assert 1 == 2\n\ntests/test_a.py:5: AssertionError\n=========================== short test summary info ============================\nFAILED tests/test_a.py::test_bad - assert 1 == 2\n========================= 1 failed, 1 passed in 0.02s ==========================";
        let f = pytest(lines(input), &ctx(&cfg));
        let j = f.lines.join("\n");
        assert!(j.contains("test_bad"));
        assert!(j.contains("E       assert 1 == 2"));
        assert!(j.contains("tests/test_a.py:5: AssertionError"));
        assert!(j.contains("FAILED tests/test_a.py::test_bad"));
        assert!(j.contains("1 failed, 1 passed"));
        assert!(!j.contains("platform"));
    }

    #[test]
    fn quiet_mode_drops_progress() {
        let cfg = Config::default();
        let f = pytest(lines("..F.\n1 failed, 3 passed in 0.1s"), &ctx(&cfg));
        assert_eq!(f.lines, vec!["1 failed, 3 passed in 0.1s"]);
    }
}
