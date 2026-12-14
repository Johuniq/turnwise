//! jest / vitest / mocha (and `npm test` wrappers around them).

use super::{Ctx, Filtered};

lazy_re!(PASS_RE, r"^\s*(✓|√|✔|PASS\b)");
lazy_re!(NPM_NOISE_RE, r"^(> .*|npm (notice|warn exec).*)$");

pub fn test(lines: Vec<String>, _ctx: &Ctx) -> Filtered {
    let out: Vec<String> = lines
        .into_iter()
        .filter(|l| !PASS_RE.is_match(l) && !NPM_NOISE_RE.is_match(l) && !l.trim().is_empty())
        .collect();
    Filtered::new(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_passes_keeps_failures() {
        let ctx = Ctx { level: 2 };
        let input = "> pkg@1.0.0 test\n> jest\n\nPASS src/a.test.js\n  ✓ adds (2 ms)\nFAIL src/b.test.js\n  ● b › fails\n\n    expect(received).toBe(expected)\n\nTests:       1 failed, 1 passed, 2 total";
        let f = test(input.lines().map(String::from).collect(), &ctx);
        let j = f.lines.join("\n");
        assert!(j.contains("FAIL src/b.test.js"));
        assert!(j.contains("● b › fails"));
        assert!(j.contains("Tests:       1 failed"));
        assert!(!j.contains("✓ adds"));
        assert!(!j.contains("PASS src/a.test.js"));
    }
}
