//! turnwise: an outcome-aware output layer for AI coding agents.
//!
//! It condenses noisy command output, attaches the source lines a failure
//! points at (so the agent does not spend extra turns fetching them), keeps
//! the raw output recoverable, and measures *net* savings, including the
//! cost of anything the agent had to fetch back.

mod classify;
mod config;
mod enrich;
mod filters;
mod hook;
mod init;
mod pipeline;
mod report;
mod runner;
mod sanitize;
mod store;
mod tokens;
mod trust;

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use config::Config;
use regex::Regex;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use store::{ENRICH_KEY, Event, Store, TeeMeta};

#[derive(Parser)]
#[command(
    name = "turnwise",
    version,
    about = "Condense agent command output, add failure context, and measure net token savings",
    propagate_version = true
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a command and print condensed output (use `--` before the command)
    Run(RunArgs),
    /// Print stored raw output of an earlier condensed run
    Show(ShowArgs),
    /// Condense text from stdin (test filters without running anything)
    Filter(FilterArgs),
    /// Agent hook entry point (reads the hook JSON on stdin)
    Hook {
        #[arg(value_enum)]
        agent: Agent,
    },
    /// Install the agent hook and/or instruction block
    Init(InitArgs),
    /// Remove what `init` installed
    Uninstall(InitArgs),
    /// Show estimated net token savings
    Gain(GainArgs),
    /// Check installation, configuration and storage
    Doctor,
    /// Delete old stored output and ledger entries
    Gc(GcArgs),
    /// Trust (or revoke) this project's .turnwise.toml filters
    Trust(TrustArgs),
    /// Print shell completions
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Agent {
    Claude,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum Target {
    /// Claude Code PreToolUse hook (settings.json)
    Claude,
    /// Instruction block in AGENTS.md (or --file)
    Rules,
}

#[derive(clap::Args)]
struct RunArgs {
    /// 0 = raw, 1 = conservative, 2 = standard, 3 = aggressive
    #[arg(long, env = "TURNWISE_LEVEL", value_parser = clap::value_parser!(u8).range(0..=3))]
    level: Option<u8>,
    /// Run without any processing
    #[arg(long)]
    raw: bool,
    /// Do not attach source context to failures
    #[arg(long)]
    no_enrich: bool,
    /// Command and arguments
    #[arg(last = true, required = true)]
    argv: Vec<String>,
}

#[derive(clap::Args)]
struct ShowArgs {
    /// Id from the `[turnwise: ...]` footer
    id: String,
    /// Only lines matching this regex
    #[arg(long, short = 'g')]
    grep: Option<String>,
    /// Lines of context around each --grep match
    #[arg(long, short = 'C', default_value_t = 0)]
    context: usize,
    #[arg(long)]
    head: Option<usize>,
    #[arg(long)]
    tail: Option<usize>,
    /// Do not cap the output length
    #[arg(long)]
    all: bool,
    /// Cap used when --all is not given
    #[arg(long, default_value_t = 300)]
    max_lines: usize,
}

#[derive(clap::Args)]
struct FilterArgs {
    /// Command line the text came from (selects the filter)
    #[arg(long, default_value = "")]
    cmd: String,
    /// Exit code of that command
    #[arg(long, default_value_t = 0)]
    exit: i32,
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=3))]
    level: Option<u8>,
    /// Print token statistics to stderr
    #[arg(long)]
    stats: bool,
}

#[derive(clap::Args)]
struct InitArgs {
    #[arg(value_enum, default_value = "claude")]
    target: Target,
    /// Use the project's .claude/settings.json instead of ~/.claude
    #[arg(long)]
    project: bool,
    /// Rules file for the `rules` target
    #[arg(long, default_value = "AGENTS.md")]
    file: PathBuf,
    /// Show what would change without writing
    #[arg(long)]
    dry_run: bool,
}

#[derive(clap::Args)]
struct GainArgs {
    #[arg(long, default_value_t = 30)]
    days: u64,
    #[arg(long, default_value_t = 12)]
    top: usize,
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
struct TrustArgs {
    /// Stop trusting the file
    #[arg(long)]
    revoke: bool,
    /// Print the file and its trust state without changing anything
    #[arg(long)]
    show: bool,
}

#[derive(clap::Args)]
struct GcArgs {
    /// Remove stored output older than this many days
    #[arg(long, default_value_t = 14)]
    days: u64,
    /// Also keep stored output under this many MiB
    #[arg(long, default_value_t = 256)]
    max_mb: u64,
}

// ------------------------------------------------------------------ util

fn project_root(cwd: &Path) -> PathBuf {
    let mut cur = Some(cwd);
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return d.to_path_buf();
        }
        cur = d.parent();
    }
    cwd.to_path_buf()
}

fn write_stdout(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

fn lines_of(s: &str) -> Vec<String> {
    s.lines().map(String::from).collect()
}

// ------------------------------------------------------------------- run

fn cmd_run(a: RunArgs) -> Result<i32> {
    // Nested invocations and explicit raw mode never process anything.
    if a.raw || std::env::var_os("TURNWISE_ACTIVE").is_some() {
        return runner::run_inherited(&a.argv);
    }
    let cwd = std::env::current_dir().context("cannot read current directory")?;
    let cfg = Config::load(&cwd).config;
    let cmd_line = a.argv.join(" ");
    let info = classify::classify(&a.argv, &cfg.wrap);
    let has_user_filter = filters::user::find(&cfg, &cmd_line).is_some();
    let configured_passthrough = cfg
        .passthrough
        .iter()
        .any(|x| x == &info.key || Some(x.as_str()) == a.argv.first().map(String::as_str));
    if (info.kind == classify::Kind::Passthrough && !has_user_filter) || configured_passthrough {
        return runner::run_inherited(&a.argv);
    }

    let store = Store::open().ok();
    if let Some(s) = &store {
        s.maybe_gc();
    }
    let session = std::env::var("TURNWISE_SESSION")
        .ok()
        .filter(|s| store::valid_session(s));

    let mut level = a.level.unwrap_or(cfg.level);
    if a.level.is_none()
        && cfg.adaptive
        && let Some(s) = &store
    {
        level = store::effective_level(level, &s.key_stats(&info.key));
    }
    if level == 0 {
        return runner::run_inherited(&a.argv);
    }

    let res = match runner::run_captured(&a.argv, cfg.max_capture_mb * 1024 * 1024)? {
        Ok(r) => r,
        Err((code, msg)) => {
            eprintln!("{msg}");
            return Ok(code);
        }
    };
    let raw = String::from_utf8_lossy(&res.output).into_owned();
    let bpt = cfg.bytes_per_token;
    let scale = store
        .as_ref()
        .map(|s| store::enrich_scale(&s.key_stats(ENRICH_KEY)))
        .unwrap_or(1);

    let root = project_root(&cwd);
    let mut p = pipeline::process(&pipeline::Params {
        cmd_line: &cmd_line,
        info: &info,
        raw: &raw,
        exit: Some(res.exit),
        level,
        cfg: &cfg,
        cwd: &cwd,
        project_root: &root,
        enrich: !a.no_enrich,
        enrich_scale: scale,
    });

    // Do not resend identical excerpts the agent saw moments ago.
    if let (Some(s), Some(sess)) = (&store, &session)
        && !p.snippets.is_empty()
    {
        let hashes: Vec<u64> = p.snippets.iter().map(|x| x.content_hash()).collect();
        if let Ok(keep) = s.session_claim_snippets(sess, &hashes) {
            p.retain_snippets(&keep, bpt);
        }
    }

    let mut id = None;
    if cfg.tee
        && p.lossy
        && let Some(s) = &store
    {
        id = s
            .tee_write(
                &res.output,
                &TeeMeta {
                    key: info.key.clone(),
                    cmd: cmd_line.clone(),
                    exit: res.exit,
                    ts: store::now_secs(),
                    session: session.clone(),
                },
            )
            .ok();
    }

    let text = p.compose(id.as_deref(), bpt);
    if !text.is_empty() {
        write_stdout(&format!("{text}\n"));
    }

    if let Some(s) = &store {
        let shown_files: Vec<String> = p.snippets.iter().map(|x| x.shown.clone()).collect();
        let _ = s.record(
            &Event::Run {
                ts: store::now_secs(),
                id: id.clone(),
                session: session.clone(),
                key: info.key.clone(),
                exit: res.exit,
                raw_tok: p.raw_tokens as u64,
                out_tok: tokens::estimate(&text, bpt) as u64,
                enrich_tok: p.context_tokens as u64,
                lossy: p.lossy,
                level,
                ms: res.millis,
                enriched: shown_files,
            },
            &info.key,
        );
        if let Some(sess) = &session {
            let abs: Vec<String> = p
                .snippets
                .iter()
                .map(|x| x.abs.to_string_lossy().into_owned())
                .collect();
            let _ = s.session_note_enriched(sess, &abs);
        }
    }
    Ok(res.exit)
}

// ------------------------------------------------------------------ show

fn grep_lines(lines: &[String], re: &Regex, ctx: usize) -> Vec<String> {
    let mut keep = vec![false; lines.len()];
    for (i, l) in lines.iter().enumerate() {
        if re.is_match(l) {
            let lo = i.saturating_sub(ctx);
            let hi = (i + ctx).min(lines.len().saturating_sub(1));
            for k in keep.iter_mut().take(hi + 1).skip(lo) {
                *k = true;
            }
        }
    }
    let mut out = Vec::new();
    let mut gap = false;
    for (i, l) in lines.iter().enumerate() {
        if keep[i] {
            if gap && !out.is_empty() && ctx > 0 {
                out.push("--".to_string());
            }
            gap = false;
            out.push(l.clone());
        } else {
            gap = true;
        }
    }
    out
}

fn cmd_show(a: ShowArgs) -> Result<i32> {
    let store = Store::open()?;
    let (raw, meta) = store.tee_read(&a.id)?;
    let clean = sanitize::sanitize(&String::from_utf8_lossy(&raw));
    let mut lines = lines_of(&clean);

    if let Some(g) = &a.grep {
        let re = Regex::new(g).with_context(|| format!("invalid --grep regex {g:?}"))?;
        lines = grep_lines(&lines, &re, a.context);
        if lines.is_empty() {
            write_stdout("(no matches)\n");
        }
    }
    if let Some(n) = a.head {
        lines.truncate(n);
    }
    if let Some(n) = a.tail {
        let skip = lines.len().saturating_sub(n);
        lines.drain(..skip);
    }
    if !a.all && a.head.is_none() && a.tail.is_none() {
        let head = a.max_lines / 3;
        let (l, _) = filters::generic::head_tail(lines, head, a.max_lines - head);
        lines = l;
    }
    let text = lines.join("\n");
    if !text.is_empty() {
        write_stdout(&format!("{text}\n"));
    }

    let cfg_bpt = tokens::DEFAULT_BYTES_PER_TOKEN;
    let (key, session) = meta
        .map(|m| (m.key, m.session))
        .unwrap_or_else(|| ("unknown".into(), None));
    let _ = store.record(
        &Event::Recover {
            ts: store::now_secs(),
            id: a.id.clone(),
            session,
            key: key.clone(),
            shown_tok: tokens::estimate(&text, cfg_bpt) as u64,
        },
        &key,
    );
    Ok(0)
}

// ---------------------------------------------------------------- filter

fn cmd_filter(a: FilterArgs) -> Result<i32> {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input)?;
    let raw = String::from_utf8_lossy(&input).into_owned();
    let cwd = std::env::current_dir()?;
    let cfg = Config::load(&cwd).config;
    let info = classify::classify_line(&a.cmd, &cfg.wrap);
    let root = project_root(&cwd);
    let p = pipeline::process(&pipeline::Params {
        cmd_line: &a.cmd,
        info: &info,
        raw: &raw,
        exit: Some(a.exit),
        level: a.level.unwrap_or(cfg.level),
        cfg: &cfg,
        cwd: &cwd,
        project_root: &root,
        enrich: true,
        enrich_scale: 1,
    });
    let text = p.compose(None, cfg.bytes_per_token);
    if !text.is_empty() {
        write_stdout(&format!("{text}\n"));
    }
    if a.stats {
        eprintln!(
            "turnwise: filter={} raw~{} tok, out~{} tok, lossy={}",
            info.key,
            p.raw_tokens,
            tokens::estimate(&text, cfg.bytes_per_token),
            p.lossy
        );
    }
    Ok(0)
}

// ------------------------------------------------------------ init & co

fn hook_command() -> Result<String> {
    let exe = std::env::current_exe().context("cannot locate the turnwise binary")?;
    let exe = init::stable_binary_path(&exe, std::env::var_os("PATH").as_deref());
    let exe = exe.to_str().context("binary path is not valid UTF-8")?;
    Ok(format!("{} hook claude", hook::shell_quote(exe)))
}

fn settings_target(a: &InitArgs, cwd: &Path) -> Result<PathBuf> {
    if a.project {
        Ok(init::project_settings_path(&project_root(cwd)))
    } else {
        init::global_settings_path().context("cannot determine the home directory")
    }
}

fn describe(change: &init::Change) -> &'static str {
    match change {
        init::Change::Created => "installed",
        init::Change::Updated => "updated",
        init::Change::Unchanged => "already up to date",
        init::Change::Removed => "removed",
    }
}

fn cmd_init(a: InitArgs, uninstall: bool) -> Result<i32> {
    let cwd = std::env::current_dir()?;
    match a.target {
        Target::Claude => {
            let path = settings_target(&a, &cwd)?;
            if uninstall {
                let c = init::uninstall_claude(&path, a.dry_run)?;
                println!("Claude Code hook: {} ({})", describe(&c), path.display());
            } else {
                let cmd = hook_command()?;
                let (c, text) = init::install_claude(&path, &cmd, a.dry_run)?;
                if a.dry_run {
                    println!("# would write {}:\n{text}", path.display());
                } else {
                    println!("Claude Code hook: {} ({})", describe(&c), path.display());
                    if c != init::Change::Unchanged {
                        println!(
                            "Restart Claude Code (or run /hooks) to pick it up. Verify with `turnwise doctor`."
                        );
                    }
                }
            }
        }
        Target::Rules => {
            let path = if a.file.is_absolute() {
                a.file.clone()
            } else {
                project_root(&cwd).join(&a.file)
            };
            let c = if uninstall {
                init::uninstall_rules(&path, a.dry_run)?
            } else {
                init::install_rules(&path, a.dry_run)?
            };
            println!("Instruction block: {} ({})", describe(&c), path.display());
        }
    }
    Ok(0)
}

fn cmd_gain(a: GainArgs) -> Result<i32> {
    let store = Store::open()?;
    let since = store::now_secs().saturating_sub(a.days * 86_400);
    let events = store.events_since(since)?;
    let rep = report::aggregate(&events);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        print!("{}", report::render(&rep, a.days, a.top));
    }
    Ok(0)
}

fn cmd_gc(a: GcArgs) -> Result<i32> {
    let store = Store::open()?;
    let rep = store.gc(a.days * 86_400, a.max_mb * 1024 * 1024)?;
    println!(
        "removed {} stored outputs ({} freed), {} sessions, {} ledger lines",
        rep.tee_removed,
        tokens::human(rep.bytes_freed as i64) + "B",
        rep.sessions_removed,
        rep.ledger_lines_removed
    );
    Ok(0)
}

fn cmd_trust(a: TrustArgs) -> Result<i32> {
    let cwd = std::env::current_dir()?;
    let Some(path) = config::find_project_config(&cwd) else {
        println!("No .turnwise.toml found from {} upwards.", cwd.display());
        return Ok(1);
    };
    if a.show {
        println!(
            "{} ({})\n",
            path.display(),
            if trust::is_trusted(&path) {
                "trusted"
            } else {
                "NOT trusted"
            }
        );
        print!("{}", std::fs::read_to_string(&path)?);
        return Ok(0);
    }
    if a.revoke {
        let existed = trust::untrust(&path)?;
        println!(
            "{} {}",
            if existed {
                "Revoked trust for"
            } else {
                "Was not trusted:"
            },
            path.display()
        );
        return Ok(0);
    }
    let key = trust::trust(&path)?;
    println!("Trusted {key}");
    println!("Its filters now apply. Editing the file revokes trust until you run this again.");
    Ok(0)
}

fn cmd_doctor() -> Result<i32> {
    let cwd = std::env::current_dir()?;
    let loaded = Config::load(&cwd);
    let mut problems = 0usize;
    let ok = |m: String| println!("  ok    {m}");
    let mut bad = |m: String| {
        println!("  FAIL  {m}");
        problems += 1;
    };
    println!("turnwise {}", env!("CARGO_PKG_VERSION"));

    match std::env::current_exe() {
        Ok(p) => ok(format!("binary: {}", p.display())),
        Err(e) => bad(format!("cannot locate binary: {e}")),
    }
    ok(format!(
        "user config: {}",
        loaded
            .user_path
            .as_ref()
            .filter(|x| x.is_file())
            .map(|x| x.display().to_string())
            .unwrap_or_else(|| "none (defaults)".into())
    ));
    ok(format!(
        "project config: {}",
        loaded
            .project_path
            .as_ref()
            .map(|x| x.display().to_string())
            .unwrap_or_else(|| "none".into())
    ));
    for w in &loaded.warnings {
        bad(format!("config: {w}"));
    }
    for n in &loaded.notes {
        println!("  note  {n}");
    }
    for w in filters::user::validate(&loaded.config) {
        bad(w);
    }
    ok(format!(
        "level {} (adaptive: {}), enrichment: {}, tee: {}",
        loaded.config.level, loaded.config.adaptive, loaded.config.enrich, loaded.config.tee
    ));

    match Store::open() {
        Ok(s) => {
            let (n, bytes) = s.tee_usage();
            ok(format!(
                "data dir: {} ({} stored outputs, {}B)",
                s.root().display(),
                n,
                tokens::human(bytes as i64)
            ));
            let probe = s.tee_write(
                b"probe",
                &TeeMeta {
                    key: "doctor".into(),
                    cmd: "doctor".into(),
                    exit: 0,
                    ts: store::now_secs(),
                    session: None,
                },
            );
            match probe {
                Ok(id) => {
                    if s.tee_read(&id).is_ok() {
                        ok("storage is writable and readable".into());
                    } else {
                        bad("stored probe could not be read back".into());
                    }
                    let _ = s.gc(0, 0);
                }
                Err(e) => bad(format!("cannot write to data dir: {e:#}")),
            }
        }
        Err(e) => bad(format!("data dir: {e:#}")),
    }

    let global = init::global_settings_path();
    let project = init::project_settings_path(&project_root(&cwd));
    let g = global.as_ref().is_some_and(|p| init::hook_installed(p));
    let p = init::hook_installed(&project);
    if g || p {
        ok(format!(
            "Claude Code hook installed ({})",
            if g && p {
                "global + project"
            } else if g {
                "global"
            } else {
                "project"
            }
        ));
    } else {
        println!("  note  Claude Code hook not installed: run `turnwise init claude`");
    }
    if loaded.config.hook.decision == config::Decision::Allow {
        println!("  note  hook.decision = \"allow\": every rewritten command is auto-approved");
    }
    println!(
        "\n{}",
        if problems == 0 {
            "No problems found."
        } else {
            "Problems found."
        }
    );
    Ok(i32::from(problems > 0))
}

// ------------------------------------------------------------------ main

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Run(a) => cmd_run(a),
        Cmd::Show(a) => cmd_show(a),
        Cmd::Filter(a) => cmd_filter(a),
        Cmd::Hook { agent } => {
            match agent {
                Agent::Claude => hook::run_claude(),
            }
            Ok(0)
        }
        Cmd::Init(a) => cmd_init(a, false),
        Cmd::Uninstall(a) => cmd_init(a, true),
        Cmd::Gain(a) => cmd_gain(a),
        Cmd::Doctor => cmd_doctor(),
        Cmd::Gc(a) => cmd_gc(a),
        Cmd::Trust(a) => cmd_trust(a),
        Cmd::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "turnwise",
                &mut std::io::stdout(),
            );
            Ok(0)
        }
    }
}

fn main() {
    match real_main() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("turnwise: error: {e:#}");
            std::process::exit(1);
        }
    }
}
