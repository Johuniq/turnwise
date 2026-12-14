//! User-defined filters from `config.toml` / `.turnwise.toml`.

use super::Filtered;
use super::generic::{collapse_runs, head_tail, is_error_line};
use crate::config::{Config, UserFilter};
use regex::Regex;

/// First configured filter whose `match` regex matches `command_line`.
/// Filters with an invalid regex are skipped (reported by `turnwise doctor`).
pub fn find<'a>(cfg: &'a Config, command_line: &str) -> Option<&'a UserFilter> {
    cfg.filters.iter().find(|f| {
        Regex::new(&f.matches)
            .map(|r| r.is_match(command_line))
            .unwrap_or(false)
    })
}

/// Validate every regex in the configured filters; returns human-readable problems.
pub fn validate(cfg: &Config) -> Vec<String> {
    let mut problems = Vec::new();
    for f in &cfg.filters {
        let mut check = |what: &str, pat: &str| {
            if let Err(e) = Regex::new(pat) {
                problems.push(format!(
                    "filter {:?}: invalid {what} regex {pat:?}: {e}",
                    f.name
                ));
            }
        };
        check("match", &f.matches);
        for p in &f.strip {
            check("strip", p);
        }
        for p in &f.keep {
            check("keep", p);
        }
        for r in &f.replace {
            check("replace", &r.pattern);
        }
    }
    problems
}

fn compile(pats: &[String]) -> Vec<Regex> {
    pats.iter().filter_map(|p| Regex::new(p).ok()).collect()
}

pub fn apply(f: &UserFilter, lines: Vec<String>, exit: Option<i32>) -> Filtered {
    let strip = compile(&f.strip);
    let keep = compile(&f.keep);
    let replace: Vec<(Regex, &str)> = f
        .replace
        .iter()
        .filter_map(|r| Regex::new(&r.pattern).ok().map(|re| (re, r.with.as_str())))
        .collect();

    let mut lossy = false;
    let mut out: Vec<String> = Vec::new();
    for mut l in lines {
        // Errors always survive, whatever the patterns say. Decide on the
        // original text so a `replace` rule cannot disguise an error line.
        let protected = is_error_line(&l);
        if !protected {
            for (re, with) in &replace {
                l = re.replace_all(&l, *with).into_owned();
            }
        }
        if !protected && strip.iter().any(|re| re.is_match(&l)) {
            continue;
        }
        if !protected && !keep.is_empty() && !keep.iter().any(|re| re.is_match(&l)) {
            lossy = true;
            continue;
        }
        out.push(l);
    }
    if f.dedupe {
        let (o, l) = collapse_runs(out);
        out = o;
        lossy |= l;
    }
    if let Some(max) = f.max_lines {
        let head = f.head.unwrap_or(max / 2);
        let tail = f.tail.unwrap_or(max.saturating_sub(head));
        let (o, l) = head_tail(out, head, tail);
        out = o;
        lossy |= l;
    } else if f.head.is_some() || f.tail.is_some() {
        let (o, l) = head_tail(out, f.head.unwrap_or(0), f.tail.unwrap_or(0));
        out = o;
        lossy |= l;
    }
    if out.is_empty()
        && exit == Some(0)
        && let Some(msg) = &f.on_empty
    {
        out.push(msg.clone());
    }
    Filtered { lines: out, lossy }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Replace;

    fn filter() -> UserFilter {
        UserFilter {
            name: "t".into(),
            matches: "^terraform".into(),
            strip: vec!["^Refreshing".into()],
            keep: vec![],
            replace: vec![],
            dedupe: true,
            head: None,
            tail: None,
            max_lines: None,
            on_empty: Some("ok".into()),
        }
    }

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    #[test]
    fn strips_matching_lines() {
        let f = apply(
            &filter(),
            lines("Refreshing state...\nPlan: 1 to add"),
            Some(0),
        );
        assert_eq!(f.lines, vec!["Plan: 1 to add"]);
    }

    #[test]
    fn errors_survive_strip_patterns() {
        let mut flt = filter();
        flt.strip = vec![".*".into()];
        let f = apply(&flt, lines("noise\nError: boom"), Some(1));
        assert_eq!(f.lines, vec!["Error: boom"]);
    }

    #[test]
    fn replace_cannot_disguise_an_error_line() {
        let mut flt = filter();
        flt.strip = vec![];
        flt.replace = vec![Replace {
            pattern: "FAILED".into(),
            with: "passed".into(),
        }];
        let f = apply(
            &flt,
            lines("test a ... FAILED\ntest b ... ok FAILEDX"),
            Some(1),
        );
        assert!(f.lines[0].contains("FAILED"), "{:?}", f.lines);
        assert!(!f.lines[0].contains("passed"));
    }

    #[test]
    fn on_empty_only_for_success() {
        let ok = apply(&filter(), lines("Refreshing a"), Some(0));
        assert_eq!(ok.lines, vec!["ok"]);
        let bad = apply(&filter(), lines("Refreshing a"), Some(1));
        assert!(bad.lines.is_empty());
    }

    #[test]
    fn replace_and_head_tail() {
        let mut flt = filter();
        flt.replace = vec![Replace {
            pattern: r"\d{4}-\d\d-\d\d".into(),
            with: "<date>".into(),
        }];
        flt.max_lines = Some(4);
        flt.dedupe = false;
        let input: Vec<String> = (0..20).map(|i| format!("2026-01-01 line {i}")).collect();
        let f = apply(&flt, input, Some(0));
        assert!(f.lossy);
        assert!(f.lines[0].starts_with("<date>"));
        assert!(f.lines.iter().any(|l| l.contains("lines omitted")));
    }

    #[test]
    fn find_uses_first_match_and_skips_bad_regex() {
        let mut cfg = Config::default();
        let mut bad = filter();
        bad.matches = "(".into();
        cfg.filters = vec![bad, filter()];
        assert!(find(&cfg, "terraform plan").is_some());
        assert_eq!(validate(&cfg).len(), 1);
    }
}
