//! Token estimation.
//!
//! turnwise has no tokenizer dependency on purpose: it must start fast and
//! stay a single small binary. Every figure it reports is therefore an
//! *estimate* derived from bytes-per-token, and is labelled as such.

/// Default heuristic. Real tokenizers land between roughly 3 and 4 bytes per
/// token for code and logs; 4.0 slightly under-counts, so reported savings err
/// on the conservative side.
pub const DEFAULT_BYTES_PER_TOKEN: f64 = 4.0;

/// Estimate the token count of `s`.
pub fn estimate(s: &str, bytes_per_token: f64) -> usize {
    if s.is_empty() {
        return 0;
    }
    let bpt = if bytes_per_token.is_finite() && bytes_per_token >= 1.0 {
        bytes_per_token
    } else {
        DEFAULT_BYTES_PER_TOKEN
    };
    (s.len() as f64 / bpt).ceil() as usize
}

/// Format a token count compactly: `950`, `1.2k`, `3.4M`.
pub fn human(n: i64) -> String {
    let a = n.unsigned_abs() as f64;
    let sign = if n < 0 { "-" } else { "" };
    if a >= 1_000_000.0 {
        format!("{sign}{:.1}M", a / 1_000_000.0)
    } else if a >= 10_000.0 {
        format!("{sign}{:.0}k", a / 1_000.0)
    } else if a >= 1_000.0 {
        format!("{sign}{:.1}k", a / 1_000.0)
    } else {
        format!("{sign}{}", a as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_round_up() {
        assert_eq!(estimate("", 4.0), 0);
        assert_eq!(estimate("abcd", 4.0), 1);
        assert_eq!(estimate("abcde", 4.0), 2);
    }

    #[test]
    fn bad_ratio_falls_back() {
        assert_eq!(estimate("abcdefgh", 0.0), 2);
        assert_eq!(estimate("abcdefgh", f64::NAN), 2);
    }

    #[test]
    fn humanizes() {
        assert_eq!(human(950), "950");
        assert_eq!(human(1_234), "1.2k");
        assert_eq!(human(12_345), "12k");
        assert_eq!(human(3_400_000), "3.4M");
        assert_eq!(human(-1_500), "-1.5k");
    }
}
