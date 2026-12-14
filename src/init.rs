//! Installing and removing integrations: the Claude Code hook entry in
//! settings.json, and an instruction block in AGENTS.md / CLAUDE.md.
//!
//! Edits are idempotent, never overwrite a file that fails to parse, keep a
//! one-time backup, and write atomically.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};

pub const BEGIN: &str = "<!-- turnwise:begin -->";
pub const END: &str = "<!-- turnwise:end -->";

pub const RULES_BODY: &str = "## Command output (turnwise)\n\
Some command output is condensed by turnwise. If a line reads `[turnwise: ... raw output: turnwise show <id> ...]`, details were omitted.\n\
- Do not re-run the command to see more. Run `turnwise show <id> --grep '<regex>'` instead.\n\
- A `[context]` block holds source lines around reported errors. Use it before opening those files.";

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Created,
    Updated,
    Unchanged,
    Removed,
}

pub fn global_settings_path() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(d).join("settings.json"));
    }
    dirs::home_dir().map(|h| h.join(".claude").join("settings.json"))
}

pub fn project_settings_path(project_root: &Path) -> PathBuf {
    project_root.join(".claude").join("settings.json")
}

/// Prefer a stable location for the hook command.
///
/// `current_exe()` resolves symlinks, which under Homebrew is a versioned
/// directory that vanishes on upgrade. If an entry on `PATH` named `turnwise`
/// resolves to the same file, use that (unresolved) path instead.
pub fn stable_binary_path(exe: &Path, path_env: Option<&std::ffi::OsStr>) -> PathBuf {
    let name = if cfg!(windows) {
        "turnwise.exe"
    } else {
        "turnwise"
    };
    let Ok(real) = fs::canonicalize(exe) else {
        return exe.to_path_buf();
    };
    if let Some(path_env) = path_env {
        for dir in std::env::split_paths(path_env) {
            let candidate = dir.join(name);
            if candidate.is_file() && fs::canonicalize(&candidate).is_ok_and(|c| c == real) {
                return candidate;
            }
        }
    }
    exe.to_path_buf()
}

pub fn is_ours(command: &str) -> bool {
    let c = command.trim_end();
    c.contains("turnwise") && c.ends_with("hook claude")
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

fn backup_once(path: &Path) {
    if !path.is_file() {
        return;
    }
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".turnwise.bak");
    let bak = path.with_file_name(name);
    if !bak.exists() {
        let _ = fs::copy(path, bak);
    }
}

fn load_settings(path: &Path) -> Result<Value> {
    if !path.is_file() {
        return Ok(json!({}));
    }
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    let v: Value = serde_json::from_str(&text).with_context(|| {
        format!(
            "{} is not valid JSON; refusing to modify it. Fix or remove it and retry",
            path.display()
        )
    })?;
    if !v.is_object() {
        bail!("{} does not contain a JSON object", path.display());
    }
    Ok(v)
}

/// Pure transformation used by `install_claude` (and tested directly).
pub fn add_hook(settings: &mut Value, command: &str) -> Change {
    let Some(root) = settings.as_object_mut() else {
        return Change::Unchanged;
    };
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else {
        return Change::Unchanged;
    };
    let pre = hooks.entry("PreToolUse").or_insert_with(|| json!([]));
    let Some(pre) = pre.as_array_mut() else {
        return Change::Unchanged;
    };

    for entry in pre.iter_mut() {
        let Some(list) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
            continue;
        };
        for h in list.iter_mut() {
            let ours = h
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(is_ours);
            if ours {
                if h.get("command").and_then(Value::as_str) == Some(command) {
                    return Change::Unchanged;
                }
                h["command"] = json!(command);
                return Change::Updated;
            }
        }
    }
    pre.push(json!({
        "matcher": "Bash",
        "hooks": [{"type": "command", "command": command, "timeout": 10}]
    }));
    Change::Created
}

/// Remove our hook entries, pruning containers we leave empty.
pub fn remove_hook(settings: &mut Value) -> Change {
    let mut removed = false;
    if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut)
        && let Some(pre) = hooks.get_mut("PreToolUse").and_then(Value::as_array_mut)
    {
        for entry in pre.iter_mut() {
            if let Some(list) = entry.get_mut("hooks").and_then(Value::as_array_mut) {
                let before = list.len();
                list.retain(|h| {
                    !h.get("command")
                        .and_then(Value::as_str)
                        .is_some_and(is_ours)
                });
                removed |= list.len() != before;
            }
        }
        pre.retain(|e| {
            e.get("hooks")
                .and_then(Value::as_array)
                .is_none_or(|l| !l.is_empty())
        });
        if pre.is_empty() {
            hooks.remove("PreToolUse");
        }
    }
    if settings
        .get("hooks")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
        && let Some(root) = settings.as_object_mut()
    {
        root.remove("hooks");
    }
    if removed {
        Change::Removed
    } else {
        Change::Unchanged
    }
}

pub fn hook_installed(path: &Path) -> bool {
    load_settings(path)
        .ok()
        .and_then(|v| {
            v.get("hooks")?
                .get("PreToolUse")?
                .as_array()?
                .iter()
                .filter_map(|e| e.get("hooks")?.as_array())
                .flatten()
                .filter_map(|h| h.get("command")?.as_str())
                .any(is_ours)
                .then_some(true)
        })
        .unwrap_or(false)
}

/// Returns the change and the file text that was (or would be) written.
pub fn install_claude(path: &Path, command: &str, dry_run: bool) -> Result<(Change, String)> {
    let existed = path.is_file();
    let mut v = load_settings(path)?;
    let mut change = add_hook(&mut v, command);
    if change == Change::Created && !existed {
        change = Change::Created;
    }
    let text = serde_json::to_string_pretty(&v)? + "\n";
    if !dry_run && change != Change::Unchanged {
        backup_once(path);
        write_atomic(path, &text)?;
    }
    Ok((change, text))
}

pub fn uninstall_claude(path: &Path, dry_run: bool) -> Result<Change> {
    if !path.is_file() {
        return Ok(Change::Unchanged);
    }
    let mut v = load_settings(path)?;
    let change = remove_hook(&mut v);
    if !dry_run && change == Change::Removed {
        backup_once(path);
        write_atomic(path, &(serde_json::to_string_pretty(&v)? + "\n"))?;
    }
    Ok(change)
}

fn block() -> String {
    format!("{BEGIN}\n{RULES_BODY}\n{END}\n")
}

pub fn install_rules(path: &Path, dry_run: bool) -> Result<Change> {
    let existing = if path.is_file() {
        fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?
    } else {
        String::new()
    };
    let (new_text, change) = match (existing.find(BEGIN), existing.find(END)) {
        (Some(b), Some(e)) if e > b => {
            let end = e + END.len();
            let tail = existing[end..].trim_start_matches('\n');
            let t = format!(
                "{}{}{}",
                &existing[..b],
                block(),
                if tail.is_empty() {
                    String::new()
                } else {
                    format!("\n{tail}")
                }
            );
            let c = if t == existing {
                Change::Unchanged
            } else {
                Change::Updated
            };
            (t, c)
        }
        _ => {
            let mut t = existing.clone();
            if !t.is_empty() && !t.ends_with('\n') {
                t.push('\n');
            }
            if !t.is_empty() {
                t.push('\n');
            }
            t.push_str(&block());
            (
                t,
                if existing.is_empty() {
                    Change::Created
                } else {
                    Change::Updated
                },
            )
        }
    };
    if !dry_run && change != Change::Unchanged {
        write_atomic(path, &new_text)?;
    }
    Ok(change)
}

pub fn uninstall_rules(path: &Path, dry_run: bool) -> Result<Change> {
    if !path.is_file() {
        return Ok(Change::Unchanged);
    }
    let existing = fs::read_to_string(path)?;
    let (Some(b), Some(e)) = (existing.find(BEGIN), existing.find(END)) else {
        return Ok(Change::Unchanged);
    };
    if e < b {
        return Ok(Change::Unchanged);
    }
    let end = e + END.len();
    let mut t = format!(
        "{}{}",
        existing[..b].trim_end_matches('\n'),
        &existing[end..]
    );
    if !t.ends_with('\n') && !t.is_empty() {
        t.push('\n');
    }
    if !dry_run {
        write_atomic(path, &t)?;
    }
    Ok(Change::Removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "/usr/local/bin/turnwise hook claude";

    #[cfg(unix)]
    #[test]
    fn stable_path_prefers_the_path_symlink() {
        let d = tempfile::tempdir().unwrap();
        let cellar = d.path().join("Cellar/turnwise/0.1.0/bin");
        let bin_dir = d.path().join("bin");
        fs::create_dir_all(&cellar).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        let real = cellar.join("turnwise");
        fs::write(&real, "x").unwrap();
        std::os::unix::fs::symlink(&real, bin_dir.join("turnwise")).unwrap();

        let path = std::env::join_paths([bin_dir.clone()]).unwrap();
        let got = stable_binary_path(&real, Some(&path));
        assert_eq!(got, bin_dir.join("turnwise"));
    }

    #[cfg(unix)]
    #[test]
    fn stable_path_ignores_a_different_binary_on_path() {
        let d = tempfile::tempdir().unwrap();
        let other_dir = d.path().join("other");
        fs::create_dir_all(&other_dir).unwrap();
        fs::write(other_dir.join("turnwise"), "different").unwrap();
        let mine = d.path().join("mine");
        fs::write(&mine, "mine").unwrap();
        let path = std::env::join_paths([other_dir]).unwrap();
        assert_eq!(stable_binary_path(&mine, Some(&path)), mine);
        assert_eq!(stable_binary_path(&mine, None), mine);
    }

    #[test]
    fn creates_settings_from_scratch() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".claude/settings.json");
        let (c, text) = install_claude(&p, CMD, false).unwrap();
        assert_eq!(c, Change::Created);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Bash");
        assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"][0]["command"], CMD);
        assert!(hook_installed(&p));
    }

    #[test]
    fn is_idempotent_and_updates_path() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        install_claude(&p, CMD, false).unwrap();
        assert_eq!(install_claude(&p, CMD, false).unwrap().0, Change::Unchanged);
        let moved = "/opt/turnwise hook claude";
        assert_eq!(install_claude(&p, moved, false).unwrap().0, Change::Updated);
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn preserves_unrelated_settings_and_hooks() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        fs::write(
            &p,
            r#"{"model":"x","permissions":{"allow":["Bash(ls)"]},"hooks":{"PreToolUse":[{"matcher":"Write","hooks":[{"type":"command","command":"lint.sh"}]}],"Stop":[{"hooks":[{"type":"command","command":"done.sh"}]}]}}"#,
        )
        .unwrap();
        install_claude(&p, CMD, false).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["model"], "x");
        assert_eq!(v["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "done.sh");
        assert!(d.path().join("s.json.turnwise.bak").is_file());

        assert_eq!(uninstall_claude(&p, false).unwrap(), Change::Removed);
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Write");
    }

    #[test]
    fn uninstall_prunes_empty_containers() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        install_claude(&p, CMD, false).unwrap();
        uninstall_claude(&p, false).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v.get("hooks").is_none());
    }

    #[test]
    fn refuses_invalid_json() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        fs::write(&p, "{ not json").unwrap();
        assert!(install_claude(&p, CMD, false).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "{ not json");
    }

    #[test]
    fn dry_run_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        let (c, text) = install_claude(&p, CMD, true).unwrap();
        assert_eq!(c, Change::Created);
        assert!(text.contains("turnwise"));
        assert!(!p.exists());
    }

    #[test]
    fn rules_block_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("AGENTS.md");
        fs::write(&p, "# Project\n\nExisting rules.\n").unwrap();
        assert_eq!(install_rules(&p, false).unwrap(), Change::Updated);
        let t = fs::read_to_string(&p).unwrap();
        assert!(t.contains("Existing rules."));
        assert!(t.contains("turnwise show <id>"));
        assert_eq!(install_rules(&p, false).unwrap(), Change::Unchanged);
        assert_eq!(uninstall_rules(&p, false).unwrap(), Change::Removed);
        let t = fs::read_to_string(&p).unwrap();
        assert_eq!(t, "# Project\n\nExisting rules.\n");
    }

    #[test]
    fn rules_creates_missing_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("AGENTS.md");
        assert_eq!(install_rules(&p, false).unwrap(), Change::Created);
        assert!(fs::read_to_string(&p).unwrap().starts_with(BEGIN));
    }
}
