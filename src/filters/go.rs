//! go test.

use super::{Ctx, Filtered};

lazy_re!(
    DROP_RE,
    r"^(=== (RUN|PAUSE|CONT|NAME)\b|\s*--- PASS:|PASS$)"
);
lazy_re!(OK_RE, r"^ok\s+\S+\s+(\(cached\)|[\d.]+s)");
lazy_re!(NOTEST_RE, r"^\?\s+\S+\s+\[no test files\]");

pub fn test(lines: Vec<String>, _ctx: &Ctx) -> Filtered {
    let mut out = Vec::new();
    let mut ok = 0usize;
    let mut no_tests = 0usize;
    for l in lines {
        if DROP_RE.is_match(&l) {
            continue;
        }
        if OK_RE.is_match(&l) {
            ok += 1;
            continue;
        }
        if NOTEST_RE.is_match(&l) {
            no_tests += 1;
            continue;
        }
        out.push(l);
    }
    if ok > 0 || no_tests > 0 {
        let mut s = format!("ok: {ok} packages");
        if no_tests > 0 {
            s.push_str(&format!(" ({no_tests} without tests)"));
        }
        out.push(s);
    }
    Filtered::new(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_failures_collapses_ok() {
        let ctx = Ctx { level: 2 };
        let input = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n    b_test.go:9: expected 1 got 2\n--- FAIL: TestB (0.00s)\nFAIL\nFAIL\tx/b\t0.003s\nok  \tx/a\t0.002s\n?   \tx/c\t[no test files]";
        let f = test(input.lines().map(String::from).collect(), &ctx);
        let j = f.lines.join("\n");
        assert!(j.contains("b_test.go:9: expected 1 got 2"));
        assert!(j.contains("--- FAIL: TestB"));
        assert!(j.contains("FAIL\tx/b"));
        assert!(j.contains("ok: 1 packages (1 without tests)"));
        assert!(!j.contains("=== RUN"));
        assert!(!j.contains("--- PASS"));
    }
}
