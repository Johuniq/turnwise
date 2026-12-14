//! git: status, diff/show, log, and network operations.

use super::{Ctx, Filtered};

lazy_re!(
    ENTRY_RE,
    r"^\t(modified|new file|deleted|renamed|copied|typechange|both modified|both added|both deleted|added by us|added by them|deleted by us|deleted by them):\s+(.*)$"
);
lazy_re!(
    HINT_RE,
    r#"^\s*\(use "git .*\)$|^no changes added to commit"#
);
lazy_re!(COMMIT_RE, r"^commit ([0-9a-f]{7,40})(?:\s+\((.*)\))?\s*$");
lazy_re!(
    NET_NOISE_RE,
    r"^(remote: )?(Enumerating objects|Counting objects|Compressing objects|Writing objects|Receiving objects|Resolving deltas|Unpacking objects|Delta compression|Total \d+)|^remote:\s*$"
);

enum Item {
    Line(String),
    Section(&'static str, Vec<String>),
}

fn section_name(line: &str) -> Option<&'static str> {
    match line {
        "Changes to be committed:" => Some("staged"),
        "Changes not staged for commit:" => Some("unstaged"),
        "Untracked files:" => Some("untracked"),
        "Unmerged paths:" => Some("unmerged"),
        _ => None,
    }
}

fn status_letter(label: &str) -> Option<&'static str> {
    match label {
        "modified" => Some("M"),
        "new file" => Some("A"),
        "deleted" => Some("D"),
        "renamed" => Some("R"),
        "copied" => Some("C"),
        "typechange" => Some("T"),
        _ => None,
    }
}

/// Compact the long-form `git status` output. Short-form (`-s`) output is
/// already compact and returned untouched.
pub fn status(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let cap = ctx.by_level([60, 30, 15]);
    let mut items: Vec<Item> = Vec::new();
    let mut in_untracked = false;
    let mut found_section = false;

    for line in &lines {
        if let Some(name) = section_name(line) {
            found_section = true;
            in_untracked = name == "untracked";
            items.push(Item::Section(name, Vec::new()));
            continue;
        }
        if HINT_RE.is_match(line) || line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t')
            && let Some(Item::Section(_, entries)) = items.last_mut()
        {
            let entry = if in_untracked {
                format!("? {}", line.trim())
            } else if let Some(c) = ENTRY_RE.captures(line) {
                match status_letter(&c[1]) {
                    Some(l) => format!("{l} {}", &c[2]),
                    None => format!("U {}: {}", &c[1], &c[2]),
                }
            } else {
                line.trim().to_string()
            };
            entries.push(entry);
            continue;
        }
        in_untracked = false;
        items.push(Item::Line(line.clone()));
    }

    if !found_section {
        return Filtered::new(lines);
    }

    let mut out = Vec::new();
    let mut lossy = false;
    for item in items {
        match item {
            Item::Line(l) => out.push(l),
            Item::Section(name, entries) => {
                out.push(format!("{name} ({}):", entries.len()));
                for (i, e) in entries.iter().enumerate() {
                    if i >= cap {
                        out.push(format!("  ... +{} more", entries.len() - cap));
                        lossy = true;
                        break;
                    }
                    out.push(format!("  {e}"));
                }
            }
        }
    }
    Filtered { lines: out, lossy }
}

/// Trim `git diff` / `git show`: drop index lines, reduce context around
/// changes, cap very long per-file diffs.
pub fn diff(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let context = match ctx.level {
        0 | 1 => usize::MAX,
        2 => 1,
        _ => 0,
    };
    let file_cap = ctx.by_level([600, 300, 120]);

    let mut out: Vec<String> = Vec::new();
    let mut lossy = false;
    let mut in_file = false;
    let mut file_name = String::new();
    let mut file_lines = 0usize;
    let mut file_dropped = 0usize;
    let mut hunk: Vec<String> = Vec::new();

    fn flush_hunk(
        hunk: &mut Vec<String>,
        out: &mut Vec<String>,
        context: usize,
        file_cap: usize,
        file_lines: &mut usize,
        file_dropped: &mut usize,
        lossy: &mut bool,
    ) {
        if hunk.is_empty() {
            return;
        }
        let body = &hunk[1..];
        let is_change = |l: &String| l.starts_with('+') || l.starts_with('-');
        let change_idx: Vec<usize> = (0..body.len()).filter(|&i| is_change(&body[i])).collect();
        let mut kept: Vec<&String> = Vec::new();
        for (i, l) in body.iter().enumerate() {
            let keep = is_change(l)
                || context == usize::MAX
                || change_idx.iter().any(|&c| c.abs_diff(i) <= context);
            if keep {
                kept.push(l);
            } else {
                *lossy = true;
            }
        }
        let mut emit = |l: &String| {
            if *file_lines >= file_cap {
                *file_dropped += 1;
                *lossy = true;
            } else {
                out.push(l.clone());
                *file_lines += 1;
            }
        };
        emit(&hunk[0]);
        for l in kept {
            emit(l);
        }
        hunk.clear();
    }

    fn end_file(out: &mut Vec<String>, name: &str, dropped: &mut usize) {
        if *dropped > 0 {
            out.push(format!("... {dropped} more diff lines in {name}"));
            *dropped = 0;
        }
    }

    for line in lines {
        if line.starts_with("diff --git ") {
            flush_hunk(
                &mut hunk,
                &mut out,
                context,
                file_cap,
                &mut file_lines,
                &mut file_dropped,
                &mut lossy,
            );
            end_file(&mut out, &file_name, &mut file_dropped);
            in_file = true;
            file_lines = 0;
            file_name = line
                .rsplit_once(" b/")
                .map(|(_, f)| f.to_string())
                .unwrap_or_else(|| line.clone());
            out.push(line);
            continue;
        }
        if !in_file {
            out.push(line); // commit header of `git show`
            continue;
        }
        if line.starts_with("@@") {
            flush_hunk(
                &mut hunk,
                &mut out,
                context,
                file_cap,
                &mut file_lines,
                &mut file_dropped,
                &mut lossy,
            );
            hunk.push(line);
            continue;
        }
        if !hunk.is_empty() {
            if line.starts_with("\\ No newline") {
                continue;
            }
            hunk.push(line);
            continue;
        }
        if line.starts_with("index ") {
            continue;
        }
        out.push(line);
    }
    flush_hunk(
        &mut hunk,
        &mut out,
        context,
        file_cap,
        &mut file_lines,
        &mut file_dropped,
        &mut lossy,
    );
    end_file(&mut out, &file_name, &mut file_dropped);
    Filtered { lines: out, lossy }
}

struct Commit {
    short: String,
    decoration: Option<String>,
    author: String,
    date: String,
    subject: String,
    has_body: bool,
}

fn short_date(raw: &str) -> String {
    // "Mon Dec 1 10:00:00 2026 +0000" -> "Dec 1 2026"
    let p: Vec<&str> = raw.split_whitespace().collect();
    if p.len() >= 5 {
        format!("{} {} {}", p[1], p[2], p[4])
    } else {
        raw.trim().to_string()
    }
}

/// One line per commit for default-format `git log`. Anything unexpected
/// (stats, diffs, custom formats) returns the output unchanged.
pub fn log(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let cap = ctx.by_level([100, 40, 15]);
    let mut commits: Vec<Commit> = Vec::new();
    let mut cur: Option<Commit> = None;

    for line in &lines {
        if let Some(c) = COMMIT_RE.captures(line) {
            if let Some(done) = cur.take() {
                commits.push(done);
            }
            cur = Some(Commit {
                short: c[1].chars().take(7).collect(),
                decoration: c.get(2).map(|m| m.as_str().to_string()),
                author: String::new(),
                date: String::new(),
                subject: String::new(),
                has_body: false,
            });
            continue;
        }
        let Some(c) = cur.as_mut() else {
            return Filtered::new(lines);
        };
        if let Some(a) = line.strip_prefix("Author:") {
            c.author = a.split('<').next().unwrap_or(a).trim().to_string();
        } else if let Some(d) = line.strip_prefix("Date:") {
            c.date = short_date(d);
        } else if line.starts_with("Merge:") || line.trim().is_empty() {
            // ignorable
        } else if let Some(m) = line.strip_prefix("    ") {
            if c.subject.is_empty() {
                c.subject = m.trim().to_string();
            } else {
                c.has_body = true;
            }
        } else {
            return Filtered::new(lines); // stats / diff / unknown format
        }
    }
    if let Some(done) = cur.take() {
        commits.push(done);
    }
    if commits.is_empty() {
        return Filtered::new(lines);
    }

    let mut lossy = commits.iter().any(|c| c.has_body);
    let total = commits.len();
    let mut out: Vec<String> = commits
        .iter()
        .take(cap)
        .map(|c| {
            let deco = c
                .decoration
                .as_deref()
                .map(|d| format!(" ({d})"))
                .unwrap_or_default();
            format!("{}{deco} {} - {}, {}", c.short, c.subject, c.author, c.date)
        })
        .collect();
    if total > cap {
        out.push(format!("... +{} more commits", total - cap));
        lossy = true;
    }
    Filtered { lines: out, lossy }
}

/// push / pull / fetch / clone: drop transfer progress.
pub fn net(lines: Vec<String>) -> Filtered {
    Filtered::new(
        lines
            .into_iter()
            .filter(|l| !NET_NOISE_RE.is_match(l))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn ctx(_cfg: &Config, level: u8) -> Ctx {
        Ctx { level }
    }

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    #[test]
    fn status_is_compacted() {
        let cfg = Config::default();
        let input = "On branch main\nYour branch is up to date with 'origin/main'.\n\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n\tmodified:   src/main.rs\n\tdeleted:    old.txt\n\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n\tnew.txt\n\nno changes added to commit (use \"git add\" and/or \"git commit -a\")";
        let f = status(lines(input), &ctx(&cfg, 2));
        assert!(!f.lossy);
        assert_eq!(
            f.lines,
            vec![
                "On branch main",
                "Your branch is up to date with 'origin/main'.",
                "unstaged (2):",
                "  M src/main.rs",
                "  D old.txt",
                "untracked (1):",
                "  ? new.txt",
            ]
        );
    }

    #[test]
    fn status_caps_long_sections() {
        let cfg = Config::default();
        let mut s = String::from("Untracked files:\n");
        for i in 0..100 {
            s.push_str(&format!("\tf{i}.txt\n"));
        }
        let f = status(lines(&s), &ctx(&cfg, 2));
        assert!(f.lossy);
        assert!(f.lines.iter().any(|l| l.contains("+70 more")));
    }

    #[test]
    fn short_status_untouched() {
        let cfg = Config::default();
        let input = lines(" M src/main.rs\n?? new.txt");
        assert_eq!(status(input.clone(), &ctx(&cfg, 2)).lines, input);
    }

    const DIFF: &str = "diff --git a/a.txt b/a.txt\nindex 111..222 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,9 +1,9 @@ fn x\n c1\n c2\n c3\n c4\n-old\n+new\n c5\n c6\n c7\n c8";

    #[test]
    fn diff_drops_index_and_trims_context() {
        let cfg = Config::default();
        let f = diff(lines(DIFF), &ctx(&cfg, 2));
        assert!(f.lossy);
        assert!(!f.lines.iter().any(|l| l.starts_with("index ")));
        assert!(f.lines.contains(&"-old".to_string()));
        assert!(f.lines.contains(&"+new".to_string()));
        assert!(f.lines.contains(&" c4".to_string()));
        assert!(f.lines.contains(&" c5".to_string()));
        assert!(!f.lines.contains(&" c1".to_string()));
        assert!(!f.lines.contains(&" c8".to_string()));
    }

    #[test]
    fn diff_level_one_keeps_context() {
        let cfg = Config::default();
        let f = diff(lines(DIFF), &ctx(&cfg, 1));
        assert!(f.lines.contains(&" c1".to_string()));
        assert!(!f.lines.iter().any(|l| l.starts_with("index ")));
    }

    #[test]
    fn diff_caps_huge_files() {
        let cfg = Config::default();
        let mut s =
            String::from("diff --git a/big b/big\n--- a/big\n+++ b/big\n@@ -0,0 +1,1000 @@\n");
        for i in 0..1000 {
            s.push_str(&format!("+line {i}\n"));
        }
        let f = diff(lines(&s), &ctx(&cfg, 2));
        assert!(f.lossy);
        assert!(f.lines.last().unwrap().contains("more diff lines in big"));
    }

    #[test]
    fn log_becomes_one_line_per_commit() {
        let cfg = Config::default();
        let input = "commit 1234567890abcdef1234567890abcdef12345678 (HEAD -> main)\nAuthor: Ann <ann@x.io>\nDate:   Mon Dec 1 10:00:00 2026 +0000\n\n    Fix the thing\n\ncommit abcdef1234567890abcdef1234567890abcdef12\nAuthor: Bob <bob@x.io>\nDate:   Sun Nov 30 09:00:00 2026 +0000\n\n    Add feature\n\n    Longer body text.";
        let f = log(lines(input), &ctx(&cfg, 2));
        assert_eq!(
            f.lines[0],
            "1234567 (HEAD -> main) Fix the thing - Ann, Dec 1 2026"
        );
        assert_eq!(f.lines[1], "abcdef1 Add feature - Bob, Nov 30 2026");
        assert!(f.lossy, "dropped a commit body");
    }

    #[test]
    fn log_with_stat_is_left_alone() {
        let cfg = Config::default();
        let input = lines(
            "commit 1234567890abcdef1234567890abcdef12345678\nAuthor: A <a@b>\nDate:   Mon Dec 1 10:00:00 2026 +0000\n\n    msg\n\n a.txt | 2 +-",
        );
        assert_eq!(log(input.clone(), &ctx(&cfg, 2)).lines, input);
    }

    #[test]
    fn oneline_log_is_left_alone() {
        let cfg = Config::default();
        let input = lines("1234567 Fix\nabcdef1 Add");
        assert_eq!(log(input.clone(), &ctx(&cfg, 2)).lines, input);
    }

    #[test]
    fn net_drops_progress_only() {
        let f = net(lines(
            "Enumerating objects: 5, done.\nCounting objects: 100% (5/5), done.\nWriting objects: 100% (3/3), 300 bytes | 300.00 KiB/s, done.\nremote: \nTo github.com:x/y.git\n   abc..def  main -> main",
        ));
        assert_eq!(
            f.lines,
            vec!["To github.com:x/y.git", "   abc..def  main -> main"]
        );
        assert!(!f.lossy);
    }
}
