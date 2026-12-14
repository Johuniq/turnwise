//! The output pipeline: sanitize -> filter -> cap -> enrich -> footer.

use crate::classify::{CommandInfo, Kind};
use crate::config::Config;
use crate::enrich::{self, Snippet};
use crate::filters::{self, Ctx, generic, user};
use crate::sanitize::sanitize;
use crate::tokens;
use std::path::Path;

pub struct Params<'a> {
    pub cmd_line: &'a str,
    pub info: &'a CommandInfo,
    pub raw: &'a str,
    pub exit: Option<i32>,
    pub level: u8,
    pub cfg: &'a Config,
    pub cwd: &'a Path,
    pub project_root: &'a Path,
    pub enrich: bool,
    /// Multiplier applied to enrichment context (adaptive).
    pub enrich_scale: usize,
}

pub struct Processed {
    /// Filtered body, without context block or footer.
    pub body: String,
    pub context: String,
    pub snippets: Vec<Snippet>,
    pub lossy: bool,
    pub raw_tokens: usize,
    pub context_tokens: usize,
}

fn lines_of(s: &str) -> Vec<String> {
    s.lines().map(String::from).collect()
}

pub fn process(p: &Params) -> Processed {
    let bpt = p.cfg.bytes_per_token;
    let raw_tokens = tokens::estimate(p.raw, bpt);
    let clean = sanitize(p.raw);
    let clean_tokens = tokens::estimate(&clean, bpt);

    let passthrough = p.level == 0
        || p.info.kind == Kind::Passthrough
        || p.cfg.passthrough.iter().any(|x| x == &p.info.key);
    let small = clean_tokens < p.cfg.min_tokens;

    let mut lossy = false;
    let mut body = clean.clone();

    if !passthrough && !small {
        let ctx = Ctx { level: p.level };
        let lines = lines_of(&clean);
        let mut f = match user::find(p.cfg, p.cmd_line) {
            Some(uf) => user::apply(uf, lines, p.exit),
            None => filters::builtin(p.info.kind, lines, &ctx),
        };
        let (l, l1) = generic::collapse_runs(f.lines);
        let (l, l2) = generic::truncate_lines(l, 600);
        let (l, l3) = generic::cap_by_budget(l, p.cfg.budget_for(p.level), bpt);
        f.lines = l;
        f.lossy |= l1 | l2 | l3;

        if f.lines.is_empty() && !clean.is_empty() {
            if p.exit == Some(0) {
                f.lines = vec!["(no notable output)".to_string()];
                f.lossy = true;
            } else {
                // Never swallow a failure: fall back to a budgeted raw view.
                let (l, _) =
                    generic::cap_by_budget(lines_of(&clean), p.cfg.budget_for(p.level), bpt);
                f.lines = l;
                f.lossy = true;
            }
        }
        let candidate = f.lines.join("\n");
        // A lossy reduction that saves under 10% is not worth the footer.
        if f.lossy && tokens::estimate(&candidate, bpt) * 10 >= clean_tokens * 9 {
            body = clean.clone();
        } else {
            body = candidate;
            lossy = f.lossy;
        }
    }

    // Enrichment is independent of compression: small failures benefit too.
    let mut snippets = Vec::new();
    let failed = matches!(p.exit, Some(c) if c != 0);
    if p.enrich && p.cfg.enrich && failed && p.level > 0 {
        let locs = enrich::extract_locations(&clean);
        if !locs.is_empty() {
            let opts = enrich::Options {
                max_snippets: p.cfg.enrich_max_snippets,
                context_lines: p.cfg.enrich_context_lines * p.enrich_scale.max(1),
                max_bytes: p.cfg.enrich_max_bytes * p.enrich_scale.max(1),
            };
            snippets = enrich::build_snippets(&locs, p.cwd, p.project_root, &opts);
        }
    }
    let context = enrich::render(&snippets);

    Processed {
        context_tokens: tokens::estimate(&context, bpt),
        body,
        context,
        snippets,
        lossy,
        raw_tokens,
    }
}

impl Processed {
    /// Drop snippets the agent already saw, keeping accounting consistent.
    pub fn retain_snippets(&mut self, keep: &[bool], bpt: f64) {
        let mut i = 0;
        self.snippets.retain(|_| {
            let k = keep.get(i).copied().unwrap_or(true);
            i += 1;
            k
        });
        self.context = enrich::render(&self.snippets);
        self.context_tokens = tokens::estimate(&self.context, bpt);
    }

    /// Assemble the final text. `id` is the tee id when raw output was saved.
    pub fn compose(&self, id: Option<&str>, bpt: f64) -> String {
        let mut out = self.body.clone();
        if !self.context.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&self.context);
        }
        if self.lossy {
            let shown = tokens::estimate(&out, bpt);
            let footer = match id {
                Some(id) => format!(
                    "[turnwise: ~{}->{} tok; raw output: turnwise show {id} --grep <regex>]",
                    tokens::human(self.raw_tokens as i64),
                    tokens::human(shown as i64)
                ),
                None => format!(
                    "[turnwise: output reduced, ~{}->{} tok]",
                    tokens::human(self.raw_tokens as i64),
                    tokens::human(shown as i64)
                ),
            };
            out.push_str("\n\n");
            out.push_str(&footer);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::classify_line;

    fn params<'a>(
        cfg: &'a Config,
        info: &'a CommandInfo,
        raw: &'a str,
        exit: i32,
        dir: &'a Path,
    ) -> Params<'a> {
        Params {
            cmd_line: "cmd",
            info,
            raw,
            exit: Some(exit),
            level: 2,
            cfg,
            cwd: dir,
            project_root: dir,
            enrich: true,
            enrich_scale: 1,
        }
    }

    #[test]
    fn small_output_is_only_sanitized() {
        let cfg = Config::default();
        let info = classify_line("cargo test", &[]);
        let dir = tempfile::tempdir().unwrap();
        let p = process(&params(&cfg, &info, "\x1b[32mok\x1b[0m", 0, dir.path()));
        assert_eq!(p.body, "ok");
        assert!(!p.lossy);
    }

    #[test]
    fn large_noisy_output_is_reduced_and_footed() {
        let cfg = Config::default();
        let info = classify_line("make", &["make".to_string()]);
        let dir = tempfile::tempdir().unwrap();
        let mut raw = String::new();
        for i in 0..3000 {
            raw.push_str(&format!(
                "building object file number {i} with some flags set\n"
            ));
        }
        raw.push_str("error: linking failed\n");
        let p = process(&params(&cfg, &info, &raw, 2, dir.path()));
        assert!(p.lossy);
        assert!(p.body.contains("error: linking failed"));
        let out = p.compose(Some("abc1234"), 4.0);
        assert!(out.contains("turnwise show abc1234"));
        assert!(tokens::estimate(&out, 4.0) < p.raw_tokens / 4);
    }

    #[test]
    fn failure_is_never_swallowed() {
        let cfg = Config::default();
        let info = classify_line("git push", &[]);
        let dir = tempfile::tempdir().unwrap();
        // Everything here is "noise" for the git net filter.
        let raw: String = (0..400)
            .map(|i| format!("Counting objects: {i}% ({i}/400)\n"))
            .collect();
        let p = process(&params(&cfg, &info, &raw, 1, dir.path()));
        assert!(!p.body.is_empty());
    }

    #[test]
    fn enrichment_only_on_failure() {
        let cfg = Config::default();
        let info = classify_line("cargo build", &[]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "fn a() {\n  let x = 1;\n}\n").unwrap();
        let raw = "error[E0425]: nope\n --> src/a.rs:2:7\n";
        let fail = process(&params(&cfg, &info, raw, 101, dir.path()));
        assert_eq!(fail.snippets.len(), 1);
        assert!(fail.compose(None, 4.0).contains("[context]"));
        let ok = process(&params(&cfg, &info, raw, 0, dir.path()));
        assert!(ok.snippets.is_empty());
    }

    #[test]
    fn level_zero_is_raw() {
        let cfg = Config::default();
        let info = classify_line("cargo test", &[]);
        let dir = tempfile::tempdir().unwrap();
        let raw = "x\n".repeat(5000);
        let mut p = params(&cfg, &info, &raw, 0, dir.path());
        p.level = 0;
        let out = process(&p);
        assert!(!out.lossy);
        assert_eq!(out.body.lines().count(), 5000 - 4999 + 4999); // 5000 identical lines survive
    }
}
