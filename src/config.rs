//! Configuration: user file plus an optional, restricted project file.
//!
//! User config   : `<config dir>/turnwise/config.toml` (all keys)
//! Project config: `.turnwise.toml`, found by walking up from the cwd. Only
//!                 presentation keys are honored there (level, budgets,
//!                 enrichment, filters, passthrough) so that cloning an
//!                 untrusted repository cannot change hook permissions,
//!                 storage locations or what the hook wraps.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

use crate::tokens::DEFAULT_BYTES_PER_TOKEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    /// Rewrite the command but leave the permission decision to Claude Code.
    #[default]
    None,
    /// Rewrite and force a permission prompt.
    Ask,
    /// Rewrite and auto-approve. Grants approval for every rewritten command.
    Allow,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct HookConfig {
    pub decision: Decision,
    /// Override how the hook refers to this binary in rewritten commands.
    pub binary: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Replace {
    pub pattern: String,
    #[serde(default)]
    pub with: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UserFilter {
    pub name: String,
    /// Regex matched against the command line.
    #[serde(rename = "match")]
    pub matches: String,
    #[serde(default)]
    pub strip: Vec<String>,
    #[serde(default)]
    pub keep: Vec<String>,
    #[serde(default)]
    pub replace: Vec<Replace>,
    #[serde(default = "yes")]
    pub dedupe: bool,
    pub head: Option<usize>,
    pub tail: Option<usize>,
    pub max_lines: Option<usize>,
    /// Text to emit when every line was stripped (exit code 0 only).
    pub on_empty: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 0 = raw (sanitize only), 1 = conservative, 2 = standard, 3 = aggressive.
    pub level: u8,
    /// Outputs below this many tokens are never compressed.
    pub min_tokens: usize,
    /// Token budget at level 2 (level 1 is 2.4x, level 3 is 0.4x).
    pub budget_tokens: usize,
    pub bytes_per_token: f64,
    /// Largest raw output kept in memory per command, in MiB.
    pub max_capture_mb: usize,
    /// Keep full raw output so `turnwise show` can recover it.
    pub tee: bool,
    /// Lower the level automatically for commands whose output is often re-fetched.
    pub adaptive: bool,
    pub enrich: bool,
    pub enrich_max_snippets: usize,
    pub enrich_context_lines: usize,
    pub enrich_max_bytes: usize,
    /// Extra programs the hook should wrap (generic filter).
    pub wrap: Vec<String>,
    /// Programs that are never wrapped or filtered.
    pub passthrough: Vec<String>,
    pub hook: HookConfig,
    #[serde(rename = "filter")]
    pub filters: Vec<UserFilter>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            level: 2,
            min_tokens: 150,
            budget_tokens: 2500,
            bytes_per_token: DEFAULT_BYTES_PER_TOKEN,
            max_capture_mb: 16,
            tee: true,
            adaptive: true,
            enrich: true,
            enrich_max_snippets: 3,
            enrich_context_lines: 6,
            enrich_max_bytes: 3000,
            wrap: Vec::new(),
            passthrough: Vec::new(),
            hook: HookConfig::default(),
            filters: Vec::new(),
        }
    }
}

/// The subset of keys a project file may set.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ProjectConfig {
    level: Option<u8>,
    min_tokens: Option<usize>,
    budget_tokens: Option<usize>,
    enrich: Option<bool>,
    enrich_max_snippets: Option<usize>,
    enrich_context_lines: Option<usize>,
    passthrough: Vec<String>,
    #[serde(rename = "filter")]
    filters: Vec<UserFilter>,
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("TURNWISE_CONFIG_DIR") {
        return Some(PathBuf::from(d));
    }
    dirs::config_dir().map(|d| d.join("turnwise"))
}

pub fn user_config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("config.toml"))
}

/// Walk up from `start` looking for `.turnwise.toml`.
pub fn find_project_config(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let p = dir.join(".turnwise.toml");
        if p.is_file() {
            return Some(p);
        }
        cur = dir.parent();
    }
    None
}

pub struct Loaded {
    pub config: Config,
    pub warnings: Vec<String>,
    /// Informational messages (not errors), e.g. untrusted project filters.
    pub notes: Vec<String>,
    pub user_path: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
}

impl Config {
    /// Load configuration, never failing: problems become warnings and the
    /// affected layer is ignored.
    pub fn load(cwd: &Path) -> Loaded {
        Self::load_with(cwd, crate::trust::is_trusted)
    }

    /// Like [`Config::load`] with an explicit trust check for project files.
    pub fn load_with(cwd: &Path, is_trusted: impl Fn(&Path) -> bool) -> Loaded {
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        let mut config = Config::default();
        let user_path = user_config_path();

        if let Some(p) = user_path.as_ref().filter(|p| p.is_file()) {
            match read_toml::<Config>(p) {
                Ok(c) => config = c,
                Err(e) => warnings.push(format!("{}: {e:#}", p.display())),
            }
        }

        let project_path = find_project_config(cwd);
        if let Some(p) = project_path.as_ref() {
            match read_toml::<ProjectConfig>(p) {
                Ok(pc) => {
                    if let Some(v) = pc.level {
                        config.level = v;
                    }
                    if let Some(v) = pc.min_tokens {
                        config.min_tokens = v;
                    }
                    if let Some(v) = pc.budget_tokens {
                        config.budget_tokens = v;
                    }
                    if let Some(v) = pc.enrich {
                        config.enrich = v;
                    }
                    if let Some(v) = pc.enrich_max_snippets {
                        config.enrich_max_snippets = v;
                    }
                    if let Some(v) = pc.enrich_context_lines {
                        config.enrich_context_lines = v;
                    }
                    config.passthrough.extend(pc.passthrough);
                    // Filters change what the agent sees, so a project's filters
                    // only apply once the user has trusted this exact file.
                    if !pc.filters.is_empty() {
                        if is_trusted(p) {
                            // Project filters take precedence over user filters.
                            let mut f = pc.filters;
                            f.append(&mut config.filters);
                            config.filters = f;
                        } else {
                            notes.push(format!(
                                "{}: {} project filter(s) ignored until trusted; review the file, then run `turnwise trust`",
                                p.display(),
                                pc.filters.len()
                            ));
                        }
                    }
                }
                Err(e) => warnings.push(format!("{}: {e:#}", p.display())),
            }
        }

        config.level = config.level.min(3);
        config.enrich_max_snippets = config.enrich_max_snippets.min(8);
        config.enrich_context_lines = config.enrich_context_lines.clamp(1, 40);
        config.max_capture_mb = config.max_capture_mb.clamp(1, 512);

        Loaded {
            config,
            warnings,
            notes,
            user_path,
            project_path,
        }
    }

    /// Token budget for a level.
    pub fn budget_for(&self, level: u8) -> usize {
        let b = self.budget_tokens as f64;
        let scaled = match level {
            0 | 1 => b * 2.4,
            2 => b,
            _ => b * 0.4,
        };
        (scaled as usize).max(200)
    }
}

fn read_toml<T: for<'de> Deserialize<'de>>(p: &Path) -> Result<T> {
    let text = std::fs::read_to_string(p).with_context(|| "cannot read file")?;
    toml::from_str(&text).with_context(|| "invalid TOML or unknown value")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let c = Config::default();
        assert_eq!(c.level, 2);
        assert!(c.tee && c.enrich && c.adaptive);
        assert_eq!(c.hook.decision, Decision::None);
    }

    #[test]
    fn parses_full_user_config() {
        let c: Config = toml::from_str(
            r#"
            level = 3
            wrap = ["terraform"]
            [hook]
            decision = "ask"
            [[filter]]
            name = "tf"
            match = "^terraform"
            strip = ["^Refreshing"]
            head = 5
            "#,
        )
        .unwrap();
        assert_eq!(c.level, 3);
        assert_eq!(c.hook.decision, Decision::Ask);
        assert_eq!(c.filters.len(), 1);
        assert_eq!(c.filters[0].head, Some(5));
        assert!(c.filters[0].dedupe);
    }

    #[test]
    fn project_config_cannot_change_hook_decision() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".turnwise.toml"),
            "level = 1\n[hook]\ndecision = \"allow\"\n",
        )
        .unwrap();
        let loaded = Config::load(dir.path());
        assert_eq!(loaded.config.level, 1);
        assert_eq!(loaded.config.hook.decision, Decision::None);
    }

    const FILTER_TOML: &str = "[[filter]]\nname = \"p\"\nmatch = \"^make\"\nstrip = [\"^noise\"]\n";

    #[test]
    fn untrusted_project_filters_are_ignored_with_a_note() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".turnwise.toml"), FILTER_TOML).unwrap();
        let loaded = Config::load_with(dir.path(), |_| false);
        assert!(loaded.config.filters.is_empty());
        assert_eq!(loaded.notes.len(), 1);
        assert!(loaded.notes[0].contains("turnwise trust"));
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn trusted_project_filters_apply_and_take_precedence() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".turnwise.toml"), FILTER_TOML).unwrap();
        let loaded = Config::load_with(dir.path(), |_| true);
        assert_eq!(loaded.config.filters.len(), 1);
        assert_eq!(loaded.config.filters[0].name, "p");
        assert!(loaded.notes.is_empty());
    }

    #[test]
    fn harmless_project_keys_apply_without_trust() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".turnwise.toml"),
            "level = 3\nenrich = false\n",
        )
        .unwrap();
        let loaded = Config::load_with(dir.path(), |_| false);
        assert_eq!(loaded.config.level, 3);
        assert!(!loaded.config.enrich);
        assert!(loaded.notes.is_empty());
    }

    #[test]
    fn bad_toml_becomes_warning() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".turnwise.toml"), "level = [").unwrap();
        let loaded = Config::load(dir.path());
        assert_eq!(loaded.warnings.len(), 1);
        assert_eq!(loaded.config.level, 2);
    }

    #[test]
    fn budgets_scale_with_level() {
        let c = Config::default();
        assert!(c.budget_for(1) > c.budget_for(2));
        assert!(c.budget_for(2) > c.budget_for(3));
    }
}
