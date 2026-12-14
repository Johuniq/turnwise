//! Agent hook integration (Claude Code PreToolUse for the Bash tool).
//!
//! The hook is fail-open: any problem results in "no opinion" (exit 0, empty
//! stdout), so a bug here can never block or alter the agent's command.

use crate::classify;
use crate::config::{Config, Decision};
use crate::store::{self, ENRICH_KEY, Event, Store};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::PathBuf;

/// Quote for POSIX shells unless the string is plainly safe.
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+=:@%".contains(&b));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Compute the hook's JSON answer. `None` means "no opinion".
pub fn decide(input: &Value, cfg: &Config, bin: &str) -> Option<Value> {
    if input.get("tool_name").and_then(Value::as_str) != Some("Bash") {
        return None;
    }
    let tool_input = input.get("tool_input")?.as_object()?;
    let command = tool_input.get("command")?.as_str()?;
    if tool_input
        .get("run_in_background")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let session_env = input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| store::valid_session(s))
        .map(|s| format!("TURNWISE_SESSION={s} "))
        .unwrap_or_default();
    let prefix = format!("{session_env}{} run", shell_quote(bin));
    let rewritten = classify::rewrite(command, &prefix, &cfg.wrap)?;

    let mut updated: Map<String, Value> = tool_input.clone();
    updated.insert("command".into(), Value::String(rewritten));

    let mut out = Map::new();
    out.insert("hookEventName".into(), json!("PreToolUse"));
    match cfg.hook.decision {
        Decision::None => {}
        Decision::Ask => {
            out.insert("permissionDecision".into(), json!("ask"));
            out.insert(
                "permissionDecisionReason".into(),
                json!("turnwise wrapped this command to condense its output"),
            );
        }
        Decision::Allow => {
            out.insert("permissionDecision".into(), json!("allow"));
            out.insert(
                "permissionDecisionReason".into(),
                json!("turnwise wrapped this command to condense its output"),
            );
        }
    }
    out.insert("updatedInput".into(), Value::Object(updated));
    Some(json!({ "hookSpecificOutput": Value::Object(out) }))
}

/// If the agent is about to read a file we just showed it a snippet of,
/// record that the snippet did not spare it the read.
fn note_reads(input: &Value, cwd: &std::path::Path) {
    let Some(session) = input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| store::valid_session(s))
    else {
        return;
    };
    let Some(command) = input
        .get("tool_input")
        .and_then(|t| t.get("command"))
        .and_then(Value::as_str)
    else {
        return;
    };
    let reads = classify::read_like_paths(command);
    if reads.is_empty() {
        return;
    }
    let Ok(store) = Store::open() else {
        return;
    };
    let Ok(hits) = store.session_take_reads(session, cwd, &reads) else {
        return;
    };
    for file in hits {
        let _ = store.record(
            &Event::EnrichMiss {
                ts: store::now_secs(),
                session: Some(session.to_string()),
                file,
            },
            ENRICH_KEY,
        );
    }
}

/// Entry point for `turnwise hook claude`. Always returns normally.
pub fn run_claude() {
    let mut buf = String::new();
    if std::io::stdin()
        .take(4 * 1024 * 1024)
        .read_to_string(&mut buf)
        .is_err()
    {
        return;
    }
    let Ok(input) = serde_json::from_str::<Value>(&buf) else {
        return;
    };
    if std::env::var_os("TURNWISE_ACTIVE").is_some() {
        return;
    }
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let cfg = Config::load(&cwd).config;

    note_reads(&input, &cwd);

    let bin = cfg.hook.binary.clone().unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(String::from))
            .unwrap_or_else(|| "turnwise".to_string())
    });
    if let Some(out) = decide(&input, &cfg, &bin)
        && let Ok(s) = serde_json::to_string(&out)
    {
        println!("{s}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(cmd: &str) -> Value {
        json!({
            "session_id": "abc-123",
            "cwd": "/tmp",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": cmd, "description": "d", "timeout": 5000}
        })
    }

    #[test]
    fn rewrites_and_preserves_other_fields() {
        let cfg = Config::default();
        let out = decide(&input("cargo test"), &cfg, "/usr/bin/turnwise").unwrap();
        let h = &out["hookSpecificOutput"];
        assert_eq!(h["hookEventName"], "PreToolUse");
        assert!(h.get("permissionDecision").is_none());
        let ui = &h["updatedInput"];
        assert_eq!(
            ui["command"],
            "TURNWISE_SESSION=abc-123 /usr/bin/turnwise run -- cargo test"
        );
        assert_eq!(ui["description"], "d");
        assert_eq!(ui["timeout"], 5000);
    }

    #[test]
    fn decision_modes() {
        let mut cfg = Config::default();
        cfg.hook.decision = Decision::Ask;
        let out = decide(&input("git status"), &cfg, "turnwise").unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "ask");
        cfg.hook.decision = Decision::Allow;
        let out = decide(&input("git status"), &cfg, "turnwise").unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "allow");
    }

    #[test]
    fn no_opinion_cases() {
        let cfg = Config::default();
        assert!(decide(&input("cat Cargo.toml"), &cfg, "tw").is_none());
        assert!(decide(&input("git log | head"), &cfg, "tw").is_none());
        let mut other = input("cargo test");
        other["tool_name"] = json!("Read");
        assert!(decide(&other, &cfg, "tw").is_none());
        let mut bg = input("cargo test");
        bg["tool_input"]["run_in_background"] = json!(true);
        assert!(decide(&bg, &cfg, "tw").is_none());
        assert!(decide(&json!({}), &cfg, "tw").is_none());
    }

    #[test]
    fn bad_session_id_is_not_interpolated() {
        let cfg = Config::default();
        let mut i = input("cargo test");
        i["session_id"] = json!("x; rm -rf /");
        let out = decide(&i, &cfg, "tw").unwrap();
        assert_eq!(
            out["hookSpecificOutput"]["updatedInput"]["command"],
            "tw run -- cargo test"
        );
    }

    #[test]
    fn binary_path_is_quoted() {
        assert_eq!(shell_quote("/usr/bin/turnwise"), "/usr/bin/turnwise");
        assert_eq!(shell_quote("/My Apps/tw"), "'/My Apps/tw'");
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
    }
}
