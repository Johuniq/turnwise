//! Shell-aware command classification and conservative rewriting.
//!
//! The scanner understands just enough shell to be safe: quoting, `&&`, `||`
//! and `;` separators. Anything else (pipes, redirects, subshells,
//! substitutions, background jobs, heredocs, comments) marks the command as
//! *complex* and it is never rewritten.

/// Which family of filter applies to a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    GitStatus,
    GitDiff,
    GitLog,
    GitNet,
    CargoBuild,
    CargoTest,
    Pytest,
    GoTest,
    JsTest,
    Lint,
    Pkg,
    Docker,
    Search,
    /// Listings and anything configured via `wrap`: generic budgeted filter.
    Generic,
    /// Reads files or prints small status: never compressed.
    Passthrough,
}

#[derive(Debug, Clone)]
pub struct CommandInfo {
    pub kind: Kind,
    /// Stable, low-cardinality key used for statistics (`cargo test`, `git diff`).
    pub key: String,
}

impl CommandInfo {
    fn new(kind: Kind, key: &str) -> Self {
        Self {
            kind,
            key: key.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Word {
    /// Text with quotes removed.
    pub text: String,
    /// Byte offset of the word start in the original command.
    pub start: usize,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub words: Vec<Word>,
}

#[derive(Debug, Clone)]
pub struct Scan {
    pub segments: Vec<Segment>,
    pub complex: bool,
}

/// Split a command string into `&&` / `||` / `;` separated segments.
pub fn scan(cmd: &str) -> Scan {
    let b = cmd.as_bytes();
    let mut segments = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut cur = String::new();
    let mut cur_start: Option<usize> = None;
    let mut complex = false;
    let mut i = 0;

    macro_rules! end_word {
        () => {
            if let Some(start) = cur_start.take() {
                words.push(Word {
                    text: std::mem::take(&mut cur),
                    start,
                });
            }
        };
    }
    macro_rules! end_segment {
        () => {
            end_word!();
            if !words.is_empty() {
                segments.push(Segment {
                    words: std::mem::take(&mut words),
                });
            }
        };
    }

    while i < b.len() {
        let c = b[i] as char;
        match c {
            '\'' => {
                cur_start.get_or_insert(i);
                i += 1;
                let q_start = i;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
                if i >= b.len() {
                    complex = true; // unterminated quote
                    break;
                }
                cur.push_str(&cmd[q_start..i]);
                i += 1;
            }
            '"' => {
                cur_start.get_or_insert(i);
                i += 1;
                let mut closed = false;
                while i < b.len() {
                    match b[i] {
                        b'\\' if i + 1 < b.len() => {
                            cur.push(b[i + 1] as char);
                            i += 2;
                        }
                        b'"' => {
                            closed = true;
                            i += 1;
                            break;
                        }
                        b'`' => {
                            complex = true;
                            i += 1;
                        }
                        b'$' if i + 1 < b.len() && b[i + 1] == b'(' => {
                            complex = true;
                            i += 1;
                        }
                        _ => {
                            // Push the full UTF-8 char starting at i.
                            let ch = cmd[i..].chars().next().unwrap_or(' ');
                            cur.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
                if !closed {
                    complex = true;
                    break;
                }
            }
            '\\' => {
                cur_start.get_or_insert(i);
                if i + 1 < b.len() {
                    if b[i + 1] == b'\n' {
                        // line continuation
                        i += 2;
                        continue;
                    }
                    let ch = cmd[i + 1..].chars().next().unwrap_or(' ');
                    cur.push(ch);
                    i += 1 + ch.len_utf8();
                } else {
                    complex = true;
                    i += 1;
                }
            }
            ' ' | '\t' => {
                end_word!();
                i += 1;
            }
            '\n' | ';' => {
                end_segment!();
                i += 1;
            }
            '&' => {
                if i + 1 < b.len() && b[i + 1] == b'&' {
                    end_segment!();
                    i += 2;
                } else {
                    complex = true; // background job or fd redirect
                    i += 1;
                }
            }
            '|' => {
                if i + 1 < b.len() && b[i + 1] == b'|' {
                    end_segment!();
                    i += 2;
                } else {
                    complex = true; // pipe
                    i += 1;
                }
            }
            '>' | '<' | '(' | ')' | '`' | '{' | '}' => {
                complex = true;
                i += 1;
            }
            '$' if i + 1 < b.len() && b[i + 1] == b'(' => {
                complex = true;
                i += 1;
            }
            '#' if cur_start.is_none() => {
                complex = true; // comment
                break;
            }
            _ => {
                cur_start.get_or_insert(i);
                let ch = cmd[i..].chars().next().unwrap_or(' ');
                cur.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    end_segment!();
    Scan { segments, complex }
}

fn is_env_assign(w: &str) -> bool {
    match w.find('=') {
        Some(p) if p > 0 => {
            let name = &w[..p];
            let mut chars = name.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

fn basename(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// Index of the first non-assignment word (the program).
pub fn program_index(words: &[Word]) -> Option<usize> {
    words.iter().position(|w| !is_env_assign(&w.text))
}

/// Classify the argv of one command (after environment assignments).
pub fn classify(argv: &[String], extra_wrap: &[String]) -> CommandInfo {
    let mut a: Vec<&str> = argv.iter().map(String::as_str).collect();
    if a.is_empty() {
        return CommandInfo::new(Kind::Passthrough, "empty");
    }

    // Strip transparent runners so `uv run pytest` classifies as pytest.
    loop {
        let prog = basename(a[0]);
        let strip = match prog {
            "uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye" if a.get(1) == Some(&"run") => 2,
            "bundle" if a.get(1) == Some(&"exec") => 2,
            "npx" | "bunx" | "pnpx" => 1,
            "pnpm" | "yarn" if matches!(a.get(1), Some(&"exec") | Some(&"dlx")) => 2,
            "python" | "python3" | "py" if a.get(1) == Some(&"-m") && a.len() > 2 => 2,
            _ => 0,
        };
        if strip == 0 || a.len() <= strip {
            break;
        }
        a.drain(..strip);
    }

    let prog = basename(a[0]);
    let args = &a[1..];
    let first_non_flag = |skip_values_of: &[&str]| -> Option<&str> {
        let mut i = 0;
        while i < args.len() {
            let x = args[i];
            if skip_values_of.contains(&x) {
                i += 2;
                continue;
            }
            if x.starts_with('-') || x.starts_with('+') {
                i += 1;
                continue;
            }
            return Some(x);
        }
        None
    };

    match prog {
        "git" => match first_non_flag(&["-C", "-c", "--git-dir", "--work-tree"]) {
            Some("status") | Some("st") => CommandInfo::new(Kind::GitStatus, "git status"),
            Some("diff") | Some("show") | Some("diff-tree") => {
                CommandInfo::new(Kind::GitDiff, "git diff")
            }
            Some("log") => CommandInfo::new(Kind::GitLog, "git log"),
            Some("push") | Some("pull") | Some("fetch") | Some("clone") => {
                CommandInfo::new(Kind::GitNet, "git net")
            }
            _ => CommandInfo::new(Kind::Passthrough, "git"),
        },
        "cargo" => match first_non_flag(&[]) {
            Some("build") | Some("b") | Some("check") | Some("c") | Some("clippy") => {
                CommandInfo::new(Kind::CargoBuild, "cargo build")
            }
            Some("test") | Some("t") => CommandInfo::new(Kind::CargoTest, "cargo test"),
            Some("install") | Some("add") | Some("update") | Some("fetch") | Some("doc") => {
                CommandInfo::new(Kind::Pkg, "cargo pkg")
            }
            _ => CommandInfo::new(Kind::Passthrough, "cargo"),
        },
        "pytest" | "py.test" => CommandInfo::new(Kind::Pytest, "pytest"),
        "go" => match first_non_flag(&[]) {
            Some("test") => CommandInfo::new(Kind::GoTest, "go test"),
            Some("build") | Some("vet") => CommandInfo::new(Kind::Lint, "go build"),
            Some("mod") | Some("get") | Some("install") => CommandInfo::new(Kind::Pkg, "go pkg"),
            _ => CommandInfo::new(Kind::Passthrough, "go"),
        },
        "jest" | "vitest" | "mocha" => CommandInfo::new(Kind::JsTest, "js test"),
        "npm" | "pnpm" | "yarn" | "bun" => match first_non_flag(&[]) {
            Some("test") | Some("t") => CommandInfo::new(Kind::JsTest, "js test"),
            Some("install") | Some("i") | Some("ci") | Some("add") | Some("update")
            | Some("upgrade") => CommandInfo::new(Kind::Pkg, "npm pkg"),
            Some("run") | Some("run-script") => {
                let script = args
                    .iter()
                    .skip_while(|x| **x != "run" && **x != "run-script")
                    .nth(1)
                    .copied()
                    .unwrap_or("");
                match script {
                    "test" | "test:unit" | "test:ci" => CommandInfo::new(Kind::JsTest, "js test"),
                    "lint" | "typecheck" | "check" | "build" => {
                        CommandInfo::new(Kind::Lint, "npm script")
                    }
                    _ => CommandInfo::new(Kind::Passthrough, "npm run"),
                }
            }
            _ => CommandInfo::new(Kind::Passthrough, "npm"),
        },
        "pip" | "pip3" => match first_non_flag(&[]) {
            Some("install") | Some("uninstall") | Some("download") => {
                CommandInfo::new(Kind::Pkg, "pip pkg")
            }
            _ => CommandInfo::new(Kind::Passthrough, "pip"),
        },
        "uv" => match first_non_flag(&[]) {
            Some("sync") | Some("add") | Some("lock") | Some("pip") => {
                CommandInfo::new(Kind::Pkg, "uv pkg")
            }
            _ => CommandInfo::new(Kind::Passthrough, "uv"),
        },
        "tsc" | "eslint" | "ruff" | "flake8" | "mypy" | "pylint" | "golangci-lint" | "pyright" => {
            CommandInfo::new(Kind::Lint, "lint")
        }
        "docker" => match first_non_flag(&[]) {
            Some("build") | Some("pull") | Some("push") | Some("buildx") => {
                CommandInfo::new(Kind::Docker, "docker build")
            }
            Some("compose") if args.contains(&"build") || args.contains(&"pull") => {
                CommandInfo::new(Kind::Docker, "docker build")
            }
            _ => CommandInfo::new(Kind::Passthrough, "docker"),
        },
        "grep" | "egrep" | "fgrep" | "rg" | "ag" => CommandInfo::new(Kind::Search, "search"),
        "find" | "ls" | "tree" | "fd" => CommandInfo::new(Kind::Generic, "listing"),
        other => {
            // Match either the bare program name or exactly what was typed
            // (`terraform`, `./scripts/build.sh`).
            if extra_wrap.iter().any(|w| w == other || w == a[0]) {
                CommandInfo {
                    kind: Kind::Generic,
                    key: other.to_string(),
                }
            } else {
                CommandInfo::new(Kind::Passthrough, other)
            }
        }
    }
}

/// Classify the command string as the agent typed it, for post-hoc filtering
/// (`turnwise filter`, `turnwise run -- sh -c ...`). Uses the last segment.
pub fn classify_line(cmd: &str, extra_wrap: &[String]) -> CommandInfo {
    let s = scan(cmd);
    if s.complex {
        return CommandInfo::new(Kind::Generic, "shell");
    }
    match s.segments.last() {
        Some(seg) => {
            let idx = program_index(&seg.words).unwrap_or(0);
            let argv: Vec<String> = seg.words[idx..].iter().map(|w| w.text.clone()).collect();
            classify(&argv, extra_wrap)
        }
        None => CommandInfo::new(Kind::Passthrough, "empty"),
    }
}

/// True if the kind is worth wrapping from a hook.
pub fn wrappable(kind: Kind) -> bool {
    !matches!(kind, Kind::Passthrough)
}

/// Rewrite `cmd` so every supported simple segment runs through
/// `<prefix> -- <segment>`. Returns `None` when nothing should change.
pub fn rewrite(cmd: &str, prefix: &str, extra_wrap: &[String]) -> Option<String> {
    let s = scan(cmd);
    if s.complex || s.segments.is_empty() {
        return None;
    }
    let mut inserts: Vec<usize> = Vec::new();
    for seg in &s.segments {
        let Some(idx) = program_index(&seg.words) else {
            continue;
        };
        let prog = basename(&seg.words[idx].text);
        if prog == "turnwise" || prog == "sudo" || prog == "time" || prog == "exec" {
            return None;
        }
        let argv: Vec<String> = seg.words[idx..].iter().map(|w| w.text.clone()).collect();
        if wrappable(classify(&argv, extra_wrap).kind) {
            inserts.push(seg.words[idx].start);
        }
    }
    if inserts.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(cmd.len() + inserts.len() * (prefix.len() + 4));
    let mut last = 0;
    for pos in inserts {
        out.push_str(&cmd[last..pos]);
        out.push_str(prefix);
        out.push_str(" -- ");
        last = pos;
    }
    out.push_str(&cmd[last..]);
    Some(out)
}

/// Does this command read files the agent was just shown a snippet of?
/// Returns the path-like arguments of simple read commands.
pub fn read_like_paths(cmd: &str) -> Vec<String> {
    const READERS: &[&str] = &[
        "cat", "head", "tail", "less", "bat", "nl", "sed", "grep", "rg",
    ];
    let s = scan(cmd);
    let mut out = Vec::new();
    for seg in &s.segments {
        let Some(idx) = program_index(&seg.words) else {
            continue;
        };
        if !READERS.contains(&basename(&seg.words[idx].text)) {
            continue;
        }
        for w in &seg.words[idx + 1..] {
            if !w.text.starts_with('-') && (w.text.contains('/') || w.text.contains('.')) {
                out.push(w.text.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn classifies_common_commands() {
        assert_eq!(classify(&argv("git status -sb"), &[]).kind, Kind::GitStatus);
        assert_eq!(
            classify(&argv("git -C /x diff HEAD"), &[]).kind,
            Kind::GitDiff
        );
        assert_eq!(
            classify(&argv("cargo +nightly test -p x"), &[]).kind,
            Kind::CargoTest
        );
        assert_eq!(
            classify(&argv("cargo clippy --all"), &[]).kind,
            Kind::CargoBuild
        );
        assert_eq!(
            classify(&argv("python3 -m pytest -x"), &[]).kind,
            Kind::Pytest
        );
        assert_eq!(classify(&argv("uv run pytest"), &[]).kind, Kind::Pytest);
        assert_eq!(classify(&argv("npm run test"), &[]).kind, Kind::JsTest);
        assert_eq!(classify(&argv("npx vitest run"), &[]).kind, Kind::JsTest);
        assert_eq!(classify(&argv("go test ./..."), &[]).kind, Kind::GoTest);
        assert_eq!(classify(&argv("rg -n foo"), &[]).kind, Kind::Search);
    }

    #[test]
    fn never_wraps_long_running_or_unknown() {
        for c in [
            "npm run dev",
            "npm start",
            "cargo run",
            "vim x",
            "cat f",
            "git commit -m x",
        ] {
            assert_eq!(classify(&argv(c), &[]).kind, Kind::Passthrough, "{c}");
        }
    }

    #[test]
    fn extra_wrap_programs() {
        let extra = vec!["terraform".to_string()];
        assert_eq!(
            classify(&argv("terraform plan"), &extra).kind,
            Kind::Generic
        );
    }

    #[test]
    fn extra_wrap_matches_paths_and_basenames() {
        let extra = vec!["./scripts/build.sh".to_string(), "make".to_string()];
        assert_eq!(
            classify(&argv("./scripts/build.sh --fast"), &extra).kind,
            Kind::Generic
        );
        assert_eq!(
            classify(&argv("/usr/bin/make all"), &extra).kind,
            Kind::Generic
        );
        assert_eq!(
            classify(&argv("./other.sh"), &extra).kind,
            Kind::Passthrough
        );
    }

    #[test]
    fn rewrites_simple_commands() {
        assert_eq!(
            rewrite("git status", "turnwise run", &[]).as_deref(),
            Some("turnwise run -- git status")
        );
        assert_eq!(
            rewrite("FOO=1 cargo test -- --nocapture", "turnwise run", &[]).as_deref(),
            Some("FOO=1 turnwise run -- cargo test -- --nocapture")
        );
    }

    #[test]
    fn rewrites_each_supported_segment() {
        assert_eq!(
            rewrite("cd sub && cargo test && echo done", "tw run", &[]).as_deref(),
            Some("cd sub && tw run -- cargo test && echo done")
        );
    }

    #[test]
    fn keeps_quotes_intact() {
        assert_eq!(
            rewrite(r#"rg -n "a && b" src"#, "tw run", &[]).as_deref(),
            Some(r#"tw run -- rg -n "a && b" src"#)
        );
    }

    #[test]
    fn refuses_complex_commands() {
        for c in [
            "git log | head",
            "cargo test > out.txt",
            "cargo test 2>&1",
            "git status &",
            "echo $(git status)",
            "(cargo test)",
            "cargo test # comment",
            "git diff <<EOF\nx\nEOF",
            "echo 'unterminated",
        ] {
            assert!(rewrite(c, "tw run", &[]).is_none(), "{c}");
        }
    }

    #[test]
    fn refuses_sudo_time_and_self() {
        assert!(rewrite("sudo cargo test", "tw run", &[]).is_none());
        assert!(rewrite("time cargo test", "tw run", &[]).is_none());
        assert!(rewrite("turnwise run -- cargo test", "tw run", &[]).is_none());
    }

    #[test]
    fn nothing_to_wrap_returns_none() {
        assert!(rewrite("cat Cargo.toml", "tw run", &[]).is_none());
    }

    #[test]
    fn detects_read_like_commands() {
        assert_eq!(read_like_paths("cat src/main.rs"), vec!["src/main.rs"]);
        assert_eq!(
            read_like_paths("sed -n '1,20p' src/lib.rs"),
            vec!["src/lib.rs"]
        );
        assert!(read_like_paths("ls src").is_empty());
    }

    #[test]
    fn scan_handles_utf8() {
        let s = scan("echo \"héllo wörld\" && git status");
        assert!(!s.complex);
        assert_eq!(s.segments.len(), 2);
        assert_eq!(s.segments[0].words[1].text, "héllo wörld");
    }
}
