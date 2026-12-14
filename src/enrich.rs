//! Failure enrichment: when a command fails, attach the few source lines the
//! agent would otherwise spend extra turns fetching.
//!
//! Safety model: only files that resolve (after symlink resolution) inside
//! the project root are read; vendored/build directories and files that look
//! like secrets are skipped; size and binary checks apply.

use regex::Regex;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

#[allow(clippy::expect_used)]
static GENERIC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?P<f>[\w./\\@+~-]+\.(?:rs|py|go|ts|tsx|js|jsx|mjs|cjs|java|kt|rb|php|c|cc|cpp|h|hpp|cs|swift|scala|ex|exs|zig|lua|sh))[:(](?P<l>\d+)",
    )
    .expect("valid regex")
});
#[allow(clippy::expect_used)]
static PY_FRAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*File "(?P<f>[^"]+)", line (?P<l>\d+)"#).expect("valid regex")
});
#[allow(clippy::expect_used)]
static WARN_HEAD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(warning|Warning|WARN)\b").expect("valid regex"));
#[allow(clippy::expect_used)]
static ERR_HEAD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(error|Error|FAILED|FAIL|panicked|thread '.*' panicked)\b")
        .expect("valid regex")
});

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    ".venv",
    "venv",
    "site-packages",
    "__pycache__",
];
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_LINE_CHARS: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: usize,
    prio: u8,
}

/// Find `file:line` references in command output, most relevant first.
pub fn extract_locations(text: &str) -> Vec<Location> {
    let mut primary: Vec<Location> = Vec::new();
    let mut python: Vec<Location> = Vec::new();
    let mut warnings: Vec<Location> = Vec::new();
    let mut in_warning = false;

    for line in text.lines() {
        if WARN_HEAD_RE.is_match(line) {
            in_warning = true;
        } else if ERR_HEAD_RE.is_match(line) {
            in_warning = false;
        }
        if let Some(c) = PY_FRAME_RE.captures(line) {
            if let Ok(l) = c["l"].parse() {
                python.push(Location {
                    file: c["f"].to_string(),
                    line: l,
                    prio: 0,
                });
            }
            continue;
        }
        for c in GENERIC_RE.captures_iter(line) {
            let Ok(l) = c["l"].parse::<usize>() else {
                continue;
            };
            let loc = Location {
                file: c["f"].to_string(),
                line: l,
                prio: if in_warning { 2 } else { 0 },
            };
            if in_warning {
                warnings.push(loc);
            } else {
                primary.push(loc);
            }
        }
    }
    // Innermost Python frames last in a traceback: prefer them.
    python.reverse();
    let mut all = primary;
    all.extend(python);
    all.extend(warnings);

    let mut seen = HashSet::new();
    all.retain(|l| seen.insert((l.file.clone(), l.line)));
    all
}

#[derive(Debug, Clone)]
pub struct Snippet {
    /// Absolute, canonical path (used for session bookkeeping).
    pub abs: PathBuf,
    /// Path as it should be shown (relative to the project root when possible).
    pub shown: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
}

impl Snippet {
    /// Stable hash of the snippet content, for session-level dedupe.
    pub fn content_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in self
            .abs
            .to_string_lossy()
            .bytes()
            .chain(self.start.to_le_bytes())
            .chain(self.text.bytes())
        {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }
}

pub struct Options {
    pub max_snippets: usize,
    pub context_lines: usize,
    pub max_bytes: usize,
}

fn looks_secret(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
        || name.contains("id_rsa")
        || name.contains("id_ed25519")
        || name.contains("credential")
        || name.contains("secret")
}

/// Resolve `file` inside `root`, or `None` if it is outside, missing or unsafe.
fn resolve(file: &str, cwd: &Path, root: &Path) -> Option<PathBuf> {
    let p = Path::new(file);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    let canon = std::fs::canonicalize(joined).ok()?;
    if !canon.starts_with(root) || !canon.is_file() {
        return None;
    }
    let rel = canon.strip_prefix(root).ok()?;
    if rel.components().any(|c| match c {
        Component::Normal(n) => SKIP_DIRS.iter().any(|d| n == std::ffi::OsStr::new(d)),
        _ => false,
    }) {
        return None;
    }
    if looks_secret(&canon) {
        return None;
    }
    Some(canon)
}

fn read_text(path: &Path) -> Option<String> {
    let md = std::fs::metadata(path).ok()?;
    if md.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.iter().take(4096).any(|b| *b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Build snippets for the given locations.
pub fn build_snippets(
    locs: &[Location],
    cwd: &Path,
    project_root: &Path,
    opts: &Options,
) -> Vec<Snippet> {
    let root = std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let mut out: Vec<Snippet> = Vec::new();
    let mut bytes = 0usize;
    let mut seen_regions: Vec<(PathBuf, usize, usize)> = Vec::new();

    for loc in locs {
        if out.len() >= opts.max_snippets {
            break;
        }
        let Some(abs) = resolve(&loc.file, cwd, &root) else {
            continue;
        };
        let Some(text) = read_text(&abs) else {
            continue;
        };
        let all: Vec<&str> = text.lines().collect();
        if loc.line == 0 || loc.line > all.len() {
            continue;
        }
        let start = loc.line.saturating_sub(opts.context_lines).max(1);
        let end = (loc.line + opts.context_lines).min(all.len());
        // Skip regions already covered by an earlier snippet of the same file.
        if seen_regions
            .iter()
            .any(|(p, s, e)| *p == abs && loc.line >= *s && loc.line <= *e)
        {
            continue;
        }
        let width = end.to_string().len();
        let mut body = String::new();
        for n in start..=end {
            let raw = all[n - 1];
            let line: String = if raw.chars().count() > MAX_LINE_CHARS {
                let mut t: String = raw.chars().take(MAX_LINE_CHARS).collect();
                t.push_str("...");
                t
            } else {
                raw.trim_end().to_string()
            };
            let marker = if n == loc.line { '>' } else { ':' };
            body.push_str(&format!("{n:>width$}{marker} {line}\n"));
        }
        if bytes + body.len() > opts.max_bytes && !out.is_empty() {
            break;
        }
        bytes += body.len();
        let shown = abs
            .strip_prefix(&root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| abs.to_string_lossy().into_owned());
        seen_regions.push((abs.clone(), start, end));
        out.push(Snippet {
            abs,
            shown,
            start,
            end,
            text: body.trim_end().to_string(),
        });
    }
    out
}

/// Render snippets as a compact block appended to the output.
pub fn render(snippets: &[Snippet]) -> String {
    if snippets.is_empty() {
        return String::new();
    }
    let mut s = String::from("[context]");
    for sn in snippets {
        s.push_str(&format!(
            "\n{}:{}-{}\n{}",
            sn.shown, sn.start, sn.end, sn.text
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_locations_and_demotes_warnings() {
        let text = "warning: unused variable: `x`\n --> src/a.rs:3:9\n\nerror[E0425]: cannot find value `y`\n --> src/b.rs:10:5\n";
        let locs = extract_locations(text);
        assert_eq!(locs[0].file, "src/b.rs");
        assert_eq!(locs[0].line, 10);
        assert_eq!(locs[1].file, "src/a.rs");
    }

    #[test]
    fn extracts_panic_location() {
        let locs = extract_locations("thread 'x' panicked at src/lib.rs:44:9:\nboom");
        assert_eq!(locs[0].file, "src/lib.rs");
        assert_eq!(locs[0].line, 44);
    }

    #[test]
    fn python_prefers_innermost_frame() {
        let text = "Traceback (most recent call last):\n  File \"app.py\", line 10, in main\n    run()\n  File \"lib/core.py\", line 55, in run\n    raise X\nValueError: bad";
        let locs = extract_locations(text);
        assert_eq!(locs[0].file, "lib/core.py");
        assert_eq!(locs[1].file, "app.py");
    }

    #[test]
    fn extracts_ts_and_go_locations() {
        let l =
            extract_locations("src/a.ts(12,5): error TS2322: x\n\tmain.go:20:3: undefined: foo");
        assert_eq!(l[0].file, "src/a.ts");
        assert_eq!(l[0].line, 12);
        assert_eq!(l[1].file, "main.go");
    }

    #[test]
    fn dedupes_repeated_locations() {
        let l = extract_locations("a.rs:1\na.rs:1\na.rs:2");
        assert_eq!(l.len(), 2);
    }

    fn opts() -> Options {
        Options {
            max_snippets: 3,
            context_lines: 2,
            max_bytes: 3000,
        }
    }

    fn project() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        let body: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        std::fs::write(d.path().join("src/a.rs"), body).unwrap();
        d
    }

    #[test]
    fn builds_snippet_with_marker() {
        let d = project();
        let locs = extract_locations("--> src/a.rs:10:1");
        let s = build_snippets(&locs, d.path(), d.path(), &opts());
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].start, s[0].end), (8, 12));
        assert!(s[0].text.contains("10> line 10"));
        assert!(render(&s).starts_with("[context]\nsrc/a.rs:8-12"));
    }

    #[test]
    fn rejects_paths_outside_project() {
        let d = project();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("x.rs"), "fn main(){}\n").unwrap();
        let loc = Location {
            file: outside.path().join("x.rs").to_string_lossy().into_owned(),
            line: 1,
            prio: 0,
        };
        assert!(build_snippets(&[loc], d.path(), d.path(), &opts()).is_empty());
    }

    #[test]
    fn rejects_dotdot_escape() {
        let d = project();
        let sub = d.path().join("src");
        let loc = Location {
            file: "../../../../etc/passwd.rs".into(),
            line: 1,
            prio: 0,
        };
        assert!(build_snippets(&[loc], &sub, d.path(), &opts()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let d = project();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("leak.rs"), "secret\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("leak.rs"), d.path().join("src/leak.rs"))
            .unwrap();
        let loc = Location {
            file: "src/leak.rs".into(),
            line: 1,
            prio: 0,
        };
        assert!(build_snippets(&[loc], d.path(), d.path(), &opts()).is_empty());
    }

    #[test]
    fn skips_vendored_and_secret_files() {
        let d = project();
        std::fs::create_dir_all(d.path().join("node_modules/x")).unwrap();
        std::fs::write(d.path().join("node_modules/x/i.js"), "a\n").unwrap();
        std::fs::write(d.path().join("secrets.py"), "KEY=1\n").unwrap();
        for f in ["node_modules/x/i.js", "secrets.py"] {
            let loc = Location {
                file: f.into(),
                line: 1,
                prio: 0,
            };
            assert!(
                build_snippets(&[loc], d.path(), d.path(), &opts()).is_empty(),
                "{f}"
            );
        }
    }

    #[test]
    fn skips_binary_and_out_of_range() {
        let d = project();
        std::fs::write(d.path().join("bin.rs"), b"\0\0\0abc").unwrap();
        let bin = Location {
            file: "bin.rs".into(),
            line: 1,
            prio: 0,
        };
        let far = Location {
            file: "src/a.rs".into(),
            line: 999,
            prio: 0,
        };
        assert!(build_snippets(&[bin, far], d.path(), d.path(), &opts()).is_empty());
    }

    #[test]
    fn respects_snippet_and_byte_limits() {
        let d = project();
        let locs: Vec<Location> = [2usize, 18]
            .iter()
            .map(|l| Location {
                file: "src/a.rs".into(),
                line: *l,
                prio: 0,
            })
            .collect();
        let mut o = opts();
        o.max_snippets = 1;
        assert_eq!(build_snippets(&locs, d.path(), d.path(), &o).len(), 1);
    }

    #[test]
    fn overlapping_regions_are_merged_away() {
        let d = project();
        let locs: Vec<Location> = [10usize, 11]
            .iter()
            .map(|l| Location {
                file: "src/a.rs".into(),
                line: *l,
                prio: 0,
            })
            .collect();
        assert_eq!(build_snippets(&locs, d.path(), d.path(), &opts()).len(), 1);
    }
}
