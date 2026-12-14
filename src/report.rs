//! `turnwise gain`: net-savings accounting from the ledger.
//!
//! "Net" subtracts what the agent had to re-fetch after compression, so a
//! filter that hides too much shows up as a poor result instead of a win.
//! All token figures are estimates (see `tokens`).

use crate::store::{ENRICH_KEY, Event};
use crate::tokens::human;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Debug, Default, Clone, Serialize)]
pub struct Row {
    pub runs: u64,
    pub reduced: u64,
    pub raw_tok: u64,
    /// Tokens actually handed to the agent (includes failure context).
    pub delivered_tok: u64,
    pub context_tok: u64,
    pub recoveries: u64,
    pub recovered_tok: u64,
    pub enriched_runs: u64,
}

impl Row {
    pub fn net(&self) -> i64 {
        self.raw_tok as i64 - self.delivered_tok as i64 - self.recovered_tok as i64
    }

    pub fn net_pct(&self) -> f64 {
        if self.raw_tok == 0 {
            0.0
        } else {
            self.net() as f64 * 100.0 / self.raw_tok as f64
        }
    }

    pub fn regret_pct(&self) -> f64 {
        if self.reduced == 0 {
            0.0
        } else {
            self.recoveries as f64 * 100.0 / self.reduced as f64
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub total: Row,
    pub by_command: BTreeMap<String, Row>,
    pub enrich_followup_reads: u64,
}

pub fn aggregate(events: &[Event]) -> Report {
    let mut r = Report::default();
    for ev in events {
        match ev {
            Event::Run {
                key,
                raw_tok,
                out_tok,
                enrich_tok,
                lossy,
                enriched,
                ..
            } => {
                for row in [&mut r.total, r.by_command.entry(key.clone()).or_default()] {
                    row.runs += 1;
                    row.raw_tok += raw_tok;
                    row.delivered_tok += out_tok;
                    row.context_tok += enrich_tok;
                    if *lossy {
                        row.reduced += 1;
                    }
                    if !enriched.is_empty() {
                        row.enriched_runs += 1;
                    }
                }
            }
            Event::Recover { key, shown_tok, .. } => {
                for row in [&mut r.total, r.by_command.entry(key.clone()).or_default()] {
                    row.recoveries += 1;
                    row.recovered_tok += shown_tok;
                }
            }
            Event::EnrichMiss { .. } => r.enrich_followup_reads += 1,
        }
    }
    r.by_command.remove(ENRICH_KEY);
    r
}

pub fn render(r: &Report, days: u64, top: usize) -> String {
    let t = &r.total;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "turnwise: last {days} days (token figures are estimates)"
    );
    if t.runs == 0 {
        let _ = writeln!(
            s,
            "\n  No runs recorded yet. Run `turnwise init claude` and use your agent."
        );
        return s;
    }
    let _ = writeln!(
        s,
        "\n  commands handled     {}  ({} reduced)",
        t.runs, t.reduced
    );
    let _ = writeln!(s, "  raw output           {} tok", human(t.raw_tok as i64));
    let _ = writeln!(
        s,
        "  delivered to agent   {} tok  (incl. {} of failure context)",
        human(t.delivered_tok as i64),
        human(t.context_tok as i64)
    );
    let _ = writeln!(
        s,
        "  fetched back later   {} tok  in {} `show` calls",
        human(t.recovered_tok as i64),
        t.recoveries
    );
    let _ = writeln!(
        s,
        "  net saved            {} tok  ({:.0}%)",
        human(t.net()),
        t.net_pct()
    );
    if t.enriched_runs > 0 {
        let pct = r.enrich_followup_reads as f64 * 100.0 / t.enriched_runs as f64;
        let _ = writeln!(
            s,
            "\n  failures with source context   {}\n  later opened those files anyway {}  ({:.0}%)",
            t.enriched_runs, r.enrich_followup_reads, pct
        );
        let _ = writeln!(
            s,
            "  (heuristic: a read of an excerpted file within 10 min; lower is better)"
        );
    }

    let mut rows: Vec<(&String, &Row)> = r.by_command.iter().collect();
    rows.sort_by(|a, b| b.1.net().cmp(&a.1.net()).then(a.0.cmp(b.0)));
    let _ = writeln!(
        s,
        "\n  {:<16} {:>5} {:>9} {:>9} {:>9} {:>6} {:>7}",
        "command", "runs", "raw", "net", "net %", "fetch", "regret"
    );
    for (k, row) in rows.iter().take(top) {
        let _ = writeln!(
            s,
            "  {:<16} {:>5} {:>9} {:>9} {:>8.0}% {:>6} {:>6.0}%",
            truncate(k, 16),
            row.runs,
            human(row.raw_tok as i64),
            human(row.net()),
            row.net_pct(),
            row.recoveries,
            row.regret_pct()
        );
    }
    if rows.len() > top {
        let _ = writeln!(s, "  ... {} more (use --top N or --json)", rows.len() - top);
    }
    let _ = writeln!(
        s,
        "\n  regret = share of reduced runs whose raw output was fetched back; turnwise\n  lowers the level automatically for commands with high regret."
    );
    s
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n - 1).collect();
        format!("{t}~")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(key: &str, raw: u64, out: u64, lossy: bool) -> Event {
        Event::Run {
            ts: 1,
            id: None,
            session: None,
            key: key.into(),
            exit: 0,
            raw_tok: raw,
            out_tok: out,
            enrich_tok: 0,
            lossy,
            level: 2,
            ms: 1,
            enriched: vec![],
        }
    }

    #[test]
    fn net_subtracts_recovered_tokens() {
        let evs = vec![
            run("cargo test", 10_000, 500, true),
            Event::Recover {
                ts: 2,
                id: "a".into(),
                session: None,
                key: "cargo test".into(),
                shown_tok: 1_500,
            },
        ];
        let r = aggregate(&evs);
        assert_eq!(r.total.net(), 8_000);
        assert_eq!(r.by_command["cargo test"].recoveries, 1);
        assert!((r.total.regret_pct() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_bad_filter_can_have_negative_net() {
        let evs = vec![
            run("x", 1_000, 100, true),
            Event::Recover {
                ts: 2,
                id: "a".into(),
                session: None,
                key: "x".into(),
                shown_tok: 5_000,
            },
        ];
        assert!(aggregate(&evs).total.net() < 0);
    }

    #[test]
    fn reserved_key_is_hidden_and_render_works() {
        let evs = vec![
            run("git status", 2_000, 200, true),
            Event::EnrichMiss {
                ts: 3,
                session: None,
                file: "a.rs".into(),
            },
        ];
        let r = aggregate(&evs);
        assert_eq!(r.enrich_followup_reads, 1);
        let text = render(&r, 30, 10);
        assert!(text.contains("net saved"));
        assert!(text.contains("git status"));
    }

    #[test]
    fn empty_report_is_friendly() {
        let text = render(&aggregate(&[]), 30, 10);
        assert!(text.contains("No runs recorded yet"));
    }
}
