//! grep / rg / ag: cap matches per file and files overall.

use super::{Ctx, Filtered};

/// Split a `path:content` match line. Requires a path-looking prefix.
fn split_match(l: &str) -> Option<(&str, &str)> {
    let (path, rest) = l.split_once(':')?;
    if path.is_empty() || path.contains(' ') || !(path.contains('/') || path.contains('.')) {
        return None;
    }
    Some((path, rest))
}

pub fn search(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let per_file = ctx.by_level([15, 8, 4]);
    let max_files = ctx.by_level([80, 40, 20]);
    let max_chars = ctx.by_level([300, 200, 140]);

    let parsed = lines.iter().filter(|l| split_match(l).is_some()).count();
    if lines.is_empty() || parsed * 2 < lines.len() {
        return Filtered::new(lines); // not plain path:line:text output
    }

    let mut lossy = false;
    let mut out: Vec<String> = Vec::new();
    let mut cur_file: Option<String> = None;
    let mut cur_count = 0usize;
    let mut cur_skipped = 0usize;
    let mut files_seen = 0usize;
    let mut hidden_files = 0usize;
    let mut hidden_matches = 0usize;

    fn close(out: &mut Vec<String>, file: &Option<String>, skipped: &mut usize) {
        if *skipped > 0 {
            if let Some(f) = file {
                out.push(format!("  ... +{skipped} more matches in {f}"));
            }
            *skipped = 0;
        }
    }

    for l in lines {
        let Some((path, _)) = split_match(&l) else {
            out.push(l);
            continue;
        };
        if cur_file.as_deref() != Some(path) {
            close(&mut out, &cur_file, &mut cur_skipped);
            cur_file = Some(path.to_string());
            cur_count = 0;
            files_seen += 1;
        }
        if files_seen > max_files {
            if cur_count == 0 {
                hidden_files += 1;
            }
            cur_count += 1;
            hidden_matches += 1;
            lossy = true;
            continue;
        }
        cur_count += 1;
        if cur_count > per_file {
            cur_skipped += 1;
            lossy = true;
            continue;
        }
        if l.chars().count() > max_chars {
            let head: String = l.chars().take(max_chars).collect();
            out.push(format!(
                "{head}... [+{} chars]",
                l.chars().count() - max_chars
            ));
            lossy = true;
        } else {
            out.push(l);
        }
    }
    close(&mut out, &cur_file, &mut cur_skipped);
    if hidden_files > 0 {
        out.push(format!(
            "... +{hidden_files} more files ({hidden_matches} matches)"
        ));
    }
    Filtered { lines: out, lossy }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn ctx(_cfg: &Config) -> Ctx {
        Ctx { level: 2 }
    }

    #[test]
    fn caps_matches_per_file() {
        let cfg = Config::default();
        let mut lines: Vec<String> = (0..20).map(|i| format!("src/a.rs:{i}:foo")).collect();
        lines.push("src/b.rs:1:foo".into());
        let f = search(lines, &ctx(&cfg));
        assert!(f.lossy);
        assert!(
            f.lines
                .contains(&"  ... +12 more matches in src/a.rs".to_string())
        );
        assert!(f.lines.contains(&"src/b.rs:1:foo".to_string()));
    }

    #[test]
    fn caps_files() {
        let cfg = Config::default();
        let lines: Vec<String> = (0..60).map(|i| format!("f{i}.txt:1:x")).collect();
        let f = search(lines, &ctx(&cfg));
        assert!(f.lines.last().unwrap().contains("+20 more files"));
    }

    #[test]
    fn non_match_output_untouched() {
        let cfg = Config::default();
        let input: Vec<String> = vec!["just some text".into(), "more text".into()];
        assert_eq!(search(input.clone(), &ctx(&cfg)).lines, input);
    }
}
