//! Lossless-in-meaning cleanup of raw terminal output.
//!
//! Removes things that carry no information for a model: ANSI escapes,
//! carriage-return progress redraws, control characters, trailing whitespace
//! and runs of blank lines.

use regex::Regex;
use std::sync::LazyLock;

#[allow(clippy::expect_used)] // constant pattern, verified by tests
static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    // CSI sequences, OSC sequences (BEL or ST terminated), and lone escapes.
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]")
        .expect("valid ANSI regex")
});

/// Clean `raw` and return text safe to hand to a model.
pub fn sanitize(raw: &str) -> String {
    let text = raw.replace("\r\n", "\n");
    let text = ANSI.replace_all(&text, "");

    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;
    for line in text.split('\n') {
        // A bare '\r' redraws the line: only the last non-empty frame matters.
        let line = if line.contains('\r') {
            line.split('\r')
                .rfind(|seg| !seg.trim().is_empty())
                .unwrap_or("")
        } else {
            line
        };
        let cleaned: String = line
            .chars()
            .filter(|c| *c == '\t' || !c.is_control())
            .collect();
        let cleaned = cleaned.trim_end();
        if cleaned.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(cleaned);
        out.push('\n');
    }
    out.trim_matches('\n').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_colors() {
        assert_eq!(sanitize("\x1b[31merror\x1b[0m: bad"), "error: bad");
    }

    #[test]
    fn strips_osc_hyperlinks() {
        let s = "\x1b]8;;http://x\x07link\x1b]8;;\x07";
        assert_eq!(sanitize(s), "link");
    }

    #[test]
    fn collapses_progress_redraws() {
        assert_eq!(sanitize("10%\r50%\r100%\ndone"), "100%\ndone");
    }

    #[test]
    fn normalizes_crlf_and_blank_runs() {
        assert_eq!(sanitize("a\r\n\r\n\r\n\r\nb  \r\n"), "a\n\nb");
    }

    #[test]
    fn drops_control_chars_but_keeps_tabs() {
        assert_eq!(sanitize("a\x00b\tc\x07"), "ab\tc");
    }

    #[test]
    fn empty_stays_empty() {
        assert_eq!(sanitize(""), "");
        assert_eq!(sanitize("\n\n"), "");
    }
}
