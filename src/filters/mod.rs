//! Output filters.
//!
//! Design rules every filter follows:
//!
//! 1. Remove only *known noise* (progress, banners, passing-test chatter,
//!    redundant hints). Unknown lines are kept; the budget cap decides what
//!    survives when output is still too large.
//! 2. Errors, failures, panics and summaries are never dropped by a filter.
//! 3. A filter reports `lossy = true` only when information the model might
//!    need was removed. Pure noise removal is not lossy and gets no footer.

macro_rules! lazy_re {
    ($name:ident, $pat:expr) => {
        static $name: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pat).expect("valid built-in regex"));
    };
}

pub mod cargo;
pub mod docker;
pub mod generic;
pub mod git;
pub mod go;
pub mod js;
pub mod lint;
pub mod pkg;
pub mod python;
pub mod search;
pub mod user;

use crate::classify::Kind;

/// Per-invocation filter context.
pub struct Ctx {
    pub level: u8,
}

impl Ctx {
    /// Pick a value by level: `[conservative, standard, aggressive]`.
    pub fn by_level(&self, v: [usize; 3]) -> usize {
        match self.level {
            0 | 1 => v[0],
            2 => v[1],
            _ => v[2],
        }
    }
}

/// Result of a filter pass.
#[derive(Debug, Default, Clone)]
pub struct Filtered {
    pub lines: Vec<String>,
    pub lossy: bool,
}

impl Filtered {
    pub fn new(lines: Vec<String>) -> Self {
        Self {
            lines,
            lossy: false,
        }
    }
}

/// Run the built-in filter for `kind`.
pub fn builtin(kind: Kind, lines: Vec<String>, ctx: &Ctx) -> Filtered {
    match kind {
        Kind::GitStatus => git::status(lines, ctx),
        Kind::GitDiff => git::diff(lines, ctx),
        Kind::GitLog => git::log(lines, ctx),
        Kind::GitNet => git::net(lines),
        Kind::CargoBuild => cargo::build(lines, ctx),
        Kind::CargoTest => cargo::test(lines, ctx),
        Kind::Pytest => python::pytest(lines, ctx),
        Kind::GoTest => go::test(lines, ctx),
        Kind::JsTest => js::test(lines, ctx),
        Kind::Lint => lint::lint(lines, ctx),
        Kind::Pkg => pkg::pkg(lines),
        Kind::Docker => docker::docker(lines),
        Kind::Search => search::search(lines, ctx),
        Kind::Generic => Filtered::new(lines),
        Kind::Passthrough => Filtered::new(lines),
    }
}
