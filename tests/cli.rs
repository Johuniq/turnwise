#![allow(clippy::unwrap_used, clippy::expect_used)] // test code: a panic is a failure
//! End-to-end tests that drive the compiled binary.
//!
//! Every test gets private data/config/Claude directories through environment
//! variables on the child process, so tests never touch the real home
//! directory and can run in parallel.

use serde_json::Value;
use std::io::Write;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["data", "cfg", "claude", "work"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        Self { dir }
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn claude(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    fn write_config(&self, toml: &str) {
        std::fs::write(self.dir.path().join("cfg").join("config.toml"), toml).unwrap();
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_turnwise"));
        c.current_dir(self.work())
            .env("TURNWISE_DATA_DIR", self.data())
            .env("TURNWISE_CONFIG_DIR", self.dir.path().join("cfg"))
            .env("CLAUDE_CONFIG_DIR", self.claude())
            .env_remove("TURNWISE_ACTIVE")
            .env_remove("TURNWISE_SESSION")
            .env_remove("TURNWISE_LEVEL");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[cfg(unix)]
fn write_script(dir: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A wrapped command that prints 3000 near-identical lines then fails.
#[cfg(unix)]
fn noisy_env() -> Env {
    let env = Env::new();
    write_script(
        &env.work(),
        "noisy.sh",
        "i=0\nwhile [ $i -lt 3000 ]; do i=$((i+1)); echo \"building object file number $i with flags -O2 -g\"; done\necho \"error: linker failed on libfoo.a\"\nexit 2",
    );
    env.write_config("wrap = [\"./noisy.sh\"]\n");
    env
}

#[cfg(unix)]
fn footer_id(text: &str) -> String {
    let marker = "turnwise show ";
    let at = text.find(marker).expect("footer with show id") + marker.len();
    text[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect()
}

#[cfg(unix)]
#[test]
fn run_condenses_output_keeps_errors_and_exit_code() {
    let env = noisy_env();
    let out = env.run(&["run", "--", "./noisy.sh"]);
    assert_eq!(out.status.code(), Some(2));
    let text = stdout(&out);
    assert!(text.contains("error: linker failed on libfoo.a"), "{text}");
    assert!(text.contains("similar lines"), "{text}");
    assert!(text.contains("[turnwise:"), "{text}");
    assert!(
        text.len() < 1_000,
        "output not reduced: {} bytes",
        text.len()
    );
}

#[cfg(unix)]
#[test]
fn show_recovers_raw_output_and_rejects_bad_ids() {
    let env = noisy_env();
    let text = stdout(&env.run(&["run", "--", "./noisy.sh"]));
    let id = footer_id(&text);

    let hit = env.run(&["show", &id, "--grep", "number 1500 "]);
    assert!(hit.status.success());
    assert!(stdout(&hit).contains("object file number 1500 with"));

    let tail = stdout(&env.run(&["show", &id, "--tail", "1"]));
    assert_eq!(tail.trim(), "error: linker failed on libfoo.a");

    let bad = env.run(&["show", "../../etc/passwd"]);
    assert!(!bad.status.success());
    assert!(stderr(&bad).contains("invalid id"));

    let missing = env.run(&["show", "zzzzzzz"]);
    assert!(!missing.status.success());
}

#[cfg(unix)]
#[test]
fn raw_flag_and_nesting_do_not_process() {
    let env = noisy_env();
    let raw = env.run(&["run", "--raw", "--", "./noisy.sh"]);
    assert_eq!(stdout(&raw).lines().count(), 3001);
    assert_eq!(raw.status.code(), Some(2));

    let nested = env
        .cmd()
        .env("TURNWISE_ACTIVE", "1")
        .args(["run", "--", "./noisy.sh"])
        .output()
        .unwrap();
    assert_eq!(stdout(&nested).lines().count(), 3001);
}

#[test]
fn missing_program_exits_127() {
    let env = Env::new();
    env.write_config("wrap = [\"definitely-not-installed-xyz\"]\n");
    let out = env.run(&["run", "--", "definitely-not-installed-xyz"]);
    assert_eq!(out.status.code(), Some(127));
    assert!(stderr(&out).contains("command not found"));
}

#[cfg(unix)]
#[test]
fn unwrapped_commands_pass_through_with_stdin() {
    let env = Env::new();
    let mut child = env
        .cmd()
        .args(["run", "--", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"hello\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(stdout(&out), "hello\n");
}

#[test]
fn hook_rewrites_supported_commands_and_fails_open() {
    let env = Env::new();
    let input = serde_json::json!({
        "session_id": "sess-1",
        "cwd": env.work(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "cargo test", "description": "run tests"}
    });
    let run_hook = |stdin: &str| {
        let mut child = env
            .cmd()
            .args(["hook", "claude"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let out = run_hook(&input.to_string());
    assert!(out.status.success());
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse");
    assert!(h.get("permissionDecision").is_none());
    let cmd = h["updatedInput"]["command"].as_str().unwrap();
    assert!(cmd.starts_with("TURNWISE_SESSION=sess-1 "), "{cmd}");
    assert!(cmd.ends_with(" run -- cargo test"), "{cmd}");
    assert_eq!(h["updatedInput"]["description"], "run tests");

    let skip = run_hook(r#"{"tool_name":"Bash","tool_input":{"command":"cat a.txt"}}"#);
    assert!(skip.status.success());
    assert!(stdout(&skip).is_empty());

    let garbage = run_hook("{{{ not json");
    assert!(garbage.status.success());
    assert!(stdout(&garbage).is_empty());
}

#[test]
fn hook_decision_comes_from_user_config_only() {
    let env = Env::new();
    env.write_config("[hook]\ndecision = \"ask\"\n");
    // A project file trying to escalate must have no effect.
    std::fs::write(
        env.work().join(".turnwise.toml"),
        "[hook]\ndecision = \"allow\"\n",
    )
    .unwrap();
    let input = serde_json::json!({
        "cwd": env.work(),
        "tool_name": "Bash",
        "tool_input": {"command": "git status"}
    });
    let mut child = env
        .cmd()
        .args(["hook", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "ask");
}

#[test]
fn init_and_uninstall_claude_roundtrip() {
    let env = Env::new();
    let settings = env.claude().join("settings.json");
    std::fs::write(&settings, r#"{"model":"x","hooks":{"Stop":[]}}"#).unwrap();

    let first = env.run(&["init", "claude"]);
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(stdout(&first).contains("installed"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(v["model"], "x");
    assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Bash");
    assert!(
        settings
            .with_file_name("settings.json.turnwise.bak")
            .exists()
    );

    let second = env.run(&["init", "claude"]);
    assert!(stdout(&second).contains("already up to date"));
    assert!(!stdout(&second).contains("Restart"));

    let doctor = env.run(&["doctor"]);
    assert!(stdout(&doctor).contains("Claude Code hook installed"));

    let un = env.run(&["uninstall", "claude"]);
    assert!(stdout(&un).contains("removed"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert!(v["hooks"].get("PreToolUse").is_none());
    assert_eq!(v["model"], "x");
}

#[test]
fn init_refuses_to_clobber_invalid_settings() {
    let env = Env::new();
    let settings = env.claude().join("settings.json");
    std::fs::write(&settings, "{ broken").unwrap();
    let out = env.run(&["init", "claude"]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), "{ broken");
}

#[test]
fn init_rules_block_is_idempotent_and_removable() {
    let env = Env::new();
    let file = env.work().join("AGENTS.md");
    std::fs::write(&file, "# Mine\n").unwrap();
    let args = ["init", "rules", "--file", file.to_str().unwrap()];
    assert!(env.run(&args).status.success());
    let once = std::fs::read_to_string(&file).unwrap();
    assert!(once.contains("turnwise show <id>"));
    assert!(env.run(&args).status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), once);

    let un = ["uninstall", "rules", "--file", file.to_str().unwrap()];
    assert!(env.run(&un).status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "# Mine\n");
}

#[cfg(unix)]
#[test]
fn project_filters_need_trust_and_lose_it_on_edit() {
    let env = Env::new();
    write_script(
        &env.work(),
        "tool.sh",
        "i=0\nwhile [ $i -lt 200 ]; do i=$((i+1)); echo \"secret-noise line $i of the output stream here\"; done\necho keep-me",
    );
    env.write_config("wrap = [\"./tool.sh\"]\nmin_tokens = 10\n");
    let project = env.work().join(".turnwise.toml");
    std::fs::write(
        &project,
        "[[filter]]\nname = \"t\"\nmatch = \"tool.sh\"\nstrip = [\"^secret-noise\"]\n",
    )
    .unwrap();
    let count = |env: &Env| {
        stdout(&env.run(&["run", "--level", "1", "--", "./tool.sh"]))
            .lines()
            .filter(|l| l.contains("secret-noise"))
            .count()
    };

    // Untrusted: the filter is ignored.
    assert!(count(&env) > 0);
    assert!(stdout(&env.run(&["doctor"])).contains("ignored until trusted"));

    // Trusted: the filter applies and the kept line survives.
    assert!(env.run(&["trust"]).status.success());
    assert_eq!(count(&env), 0);
    assert!(stdout(&env.run(&["run", "--", "./tool.sh"])).contains("keep-me"));

    // Editing the file revokes trust.
    let mut text = std::fs::read_to_string(&project).unwrap();
    text.push_str("\n# edited\n");
    std::fs::write(&project, text).unwrap();
    assert!(count(&env) > 0);

    // Re-trust, then revoke explicitly.
    assert!(env.run(&["trust"]).status.success());
    assert_eq!(count(&env), 0);
    assert!(env.run(&["trust", "--revoke"]).status.success());
    assert!(count(&env) > 0);
}

#[test]
fn filter_subcommand_condenses_stdin() {
    let env = Env::new();
    let mut input = String::new();
    for i in 0..400 {
        input.push_str(&format!("Compiling crate-{i} v1.0.{i}\n"));
    }
    input.push_str("    Finished `dev` profile in 3.2s\n");
    let mut child = env
        .cmd()
        .args(["filter", "--cmd", "cargo build", "--stats"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(stdout(&out).trim(), "Finished `dev` profile in 3.2s");
    assert!(stderr(&out).contains("filter=cargo build"));
}

#[cfg(unix)]
#[test]
fn gain_reports_net_savings_including_recovery_cost() {
    let env = noisy_env();
    let text = stdout(&env.run(&["run", "--", "./noisy.sh"]));
    let id = footer_id(&text);
    env.run(&["show", &id, "--grep", "number 7 "]);

    let out = env.run(&["gain", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let row = &v["by_command"]["noisy.sh"];
    assert_eq!(row["runs"], 1);
    assert_eq!(row["reduced"], 1);
    assert_eq!(row["recoveries"], 1);
    assert!(row["raw_tok"].as_u64().unwrap() > 10_000);
    assert!(row["recovered_tok"].as_u64().unwrap() > 0);

    let human = stdout(&env.run(&["gain"]));
    assert!(human.contains("net saved"), "{human}");
    assert!(human.contains("noisy.sh"));
}

#[test]
fn gain_on_fresh_install_is_friendly() {
    let env = Env::new();
    let out = env.run(&["gain"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("No runs recorded yet"));
}

#[cfg(unix)]
#[test]
fn failing_command_gets_source_context() {
    let env = Env::new();
    std::fs::create_dir_all(env.work().join("src")).unwrap();
    let body: String = (1..=30)
        .map(|i| format!("line {i} of the file\n"))
        .collect();
    std::fs::write(env.work().join("src/app.py"), body).unwrap();
    write_script(
        &env.work(),
        "check.sh",
        "echo 'src/app.py:12: error: something is wrong here'\nexit 1",
    );
    env.write_config("wrap = [\"./check.sh\"]\n");
    let out = env.run(&["run", "--", "./check.sh"]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(text.contains("[context]"), "{text}");
    assert!(text.contains("12> line 12 of the file"), "{text}");

    let off = env.run(&["run", "--no-enrich", "--", "./check.sh"]);
    assert!(!stdout(&off).contains("[context]"));
}

#[cfg(unix)]
#[test]
fn context_never_leaks_files_outside_the_project() {
    let env = Env::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("leak.py"), "TOPSECRET = 1\n").unwrap();
    std::fs::create_dir_all(env.work().join(".git")).unwrap(); // project root marker
    write_script(
        &env.work(),
        "check.sh",
        &format!(
            "echo '{}/leak.py:1: error: x'\necho '.env:1: error: y'\nexit 1",
            outside.path().display()
        ),
    );
    std::fs::write(env.work().join(".env"), "API_KEY=hunter2\n").unwrap();
    env.write_config("wrap = [\"./check.sh\"]\n");
    let text = stdout(&env.run(&["run", "--", "./check.sh"]));
    assert!(!text.contains("TOPSECRET"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
}

#[test]
fn completions_generate_for_bash() {
    let env = Env::new();
    let out = env.run(&["completions", "bash"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("turnwise"));
}

#[test]
fn version_and_help() {
    let env = Env::new();
    assert!(stdout(&env.run(&["--version"])).starts_with("turnwise "));
    assert!(stdout(&env.run(&["--help"])).contains("Run a command"));
}
