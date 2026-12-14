//! On-disk state: raw-output "tee" files, the event ledger, per-command
//! statistics that drive adaptive levels, and short-lived session state.
//!
//! Everything lives under one data directory with owner-only permissions.
//! Raw output can contain secrets that were printed by the user's own
//! commands, so files are created 0600 and pruned by `turnwise gc`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const LEDGER_ROTATE_BYTES: u64 = 20 * 1024 * 1024;

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn data_dir() -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("TURNWISE_DATA_DIR") {
        return Ok(PathBuf::from(d));
    }
    dirs::data_dir()
        .map(|d| d.join("turnwise"))
        .context("cannot determine a data directory; set TURNWISE_DATA_DIR")
}

fn create_dir_private(p: &Path) -> Result<()> {
    if p.is_dir() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(p)
            .with_context(|| format!("creating {}", p.display()))?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(p).with_context(|| format!("creating {}", p.display()))?;
    Ok(())
}

fn open_private_append(p: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
}

fn write_private(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut o = OpenOptions::new();
    o.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)?.write_all(bytes)
}

/// Write via temp file + rename so readers never see a partial file.
fn write_atomic(p: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    write_private(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, p).with_context(|| format!("renaming to {}", p.display()))?;
    Ok(())
}

// ---------------------------------------------------------------- events

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Run {
        ts: u64,
        id: Option<String>,
        session: Option<String>,
        key: String,
        exit: i32,
        raw_tok: u64,
        out_tok: u64,
        enrich_tok: u64,
        lossy: bool,
        level: u8,
        ms: u64,
        #[serde(default)]
        enriched: Vec<String>,
    },
    Recover {
        ts: u64,
        id: String,
        session: Option<String>,
        key: String,
        shown_tok: u64,
    },
    EnrichMiss {
        ts: u64,
        session: Option<String>,
        file: String,
    },
}

impl Event {
    pub fn ts(&self) -> u64 {
        match self {
            Event::Run { ts, .. } | Event::Recover { ts, .. } | Event::EnrichMiss { ts, .. } => *ts,
        }
    }
}

// ----------------------------------------------------------------- stats

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct KeyStats {
    pub runs: u32,
    pub filtered: u32,
    pub recoveries: u32,
    pub enriched: u32,
    pub enrich_misses: u32,
}

impl KeyStats {
    fn decay(&mut self) {
        self.runs /= 2;
        self.filtered /= 2;
        self.recoveries /= 2;
        self.enriched /= 2;
        self.enrich_misses /= 2;
    }

    /// Fraction of filtered runs whose raw output was later fetched.
    pub fn regret_rate(&self) -> f64 {
        if self.filtered == 0 {
            0.0
        } else {
            f64::from(self.recoveries) / f64::from(self.filtered)
        }
    }

    /// Fraction of enriched failures after which the agent read a snippeted file anyway.
    pub fn miss_rate(&self) -> f64 {
        if self.enriched == 0 {
            0.0
        } else {
            f64::from(self.enrich_misses) / f64::from(self.enriched)
        }
    }
}

/// Level actually used for a command: lowered when its output is frequently
/// re-fetched, because then compression is costing more turns than it saves.
pub fn effective_level(base: u8, s: &KeyStats) -> u8 {
    if s.filtered < 5 {
        return base;
    }
    let r = s.regret_rate();
    let drop = if r >= 0.6 {
        2
    } else if r >= 0.3 {
        1
    } else {
        0
    };
    // Never adapt all the way to raw: level 0 stops recording, so a command
    // that hit high regret could never be measured (or recover) again.
    let floor = base.min(1);
    base.saturating_sub(drop).max(floor)
}

/// Context-line multiplier for enrichment: widen snippets when the agent keeps
/// opening the same files anyway.
pub fn enrich_scale(s: &KeyStats) -> usize {
    if s.enriched >= 5 && s.miss_rate() >= 0.4 {
        2
    } else {
        1
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub keys: BTreeMap<String, KeyStats>,
}

// ----------------------------------------------------------------- store

pub struct Store {
    root: PathBuf,
}

pub struct TeeMeta {
    pub key: String,
    pub cmd: String,
    pub exit: i32,
    pub ts: u64,
    pub session: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct TeeMetaFile {
    key: String,
    cmd: String,
    exit: i32,
    ts: u64,
    session: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct SessionState {
    enriched: Vec<(String, u64)>,
    /// (snippet content hash, unix time) already sent to the agent.
    #[serde(default)]
    sent: Vec<(u64, u64)>,
}

const SNIPPET_DEDUPE_SECS: u64 = 600;

/// Reserved stats key for global enrichment accounting (never a real command).
pub const ENRICH_KEY: &str = "*enrich*";

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 16
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub fn valid_session(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in *p {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl Store {
    pub fn open() -> Result<Self> {
        let root = data_dir()?;
        create_dir_private(&root)?;
        Ok(Self { root })
    }

    #[cfg(test)]
    pub fn at(root: PathBuf) -> Result<Self> {
        create_dir_private(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn tee_dir(&self) -> Result<PathBuf> {
        let d = self.root.join("tee");
        create_dir_private(&d)?;
        Ok(d)
    }

    fn sessions_dir(&self) -> Result<PathBuf> {
        let d = self.root.join("sessions");
        create_dir_private(&d)?;
        Ok(d)
    }

    fn ledger_path(&self) -> PathBuf {
        self.root.join("ledger.jsonl")
    }

    fn lock(&self) -> Result<File> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("store.lock"))
            .context("opening lock file")?;
        f.lock().context("locking store")?;
        Ok(f)
    }

    // -------------------------------------------------------------- tee

    /// Persist raw output and return its short id.
    pub fn tee_write(&self, raw: &[u8], meta: &TeeMeta) -> Result<String> {
        let dir = self.tee_dir()?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            .to_le_bytes();
        let pid = std::process::id().to_le_bytes();
        for attempt in 0u8..8 {
            let h = fnv1a(&[&nanos, &pid, meta.cmd.as_bytes(), &[attempt]]);
            let id = format!("{:07x}", h & 0x0fff_ffff);
            let path = dir.join(format!("{id}.log"));
            let mut o = OpenOptions::new();
            o.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            match o.open(&path) {
                Ok(mut f) => {
                    f.write_all(raw)?;
                    let m = TeeMetaFile {
                        key: meta.key.clone(),
                        cmd: meta.cmd.clone(),
                        exit: meta.exit,
                        ts: meta.ts,
                        session: meta.session.clone(),
                    };
                    write_private(
                        &dir.join(format!("{id}.json")),
                        serde_json::to_string(&m)?.as_bytes(),
                    )?;
                    return Ok(id);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).context("creating tee file"),
            }
        }
        bail!("could not allocate a tee id")
    }

    pub fn tee_read(&self, id: &str) -> Result<(Vec<u8>, Option<TeeMeta>)> {
        if !valid_id(id) {
            bail!("invalid id {id:?}");
        }
        let dir = self.tee_dir()?;
        let raw = fs::read(dir.join(format!("{id}.log")))
            .with_context(|| format!("no stored output for id {id} (pruned or never saved)"))?;
        let meta = fs::read_to_string(dir.join(format!("{id}.json")))
            .ok()
            .and_then(|s| serde_json::from_str::<TeeMetaFile>(&s).ok())
            .map(|m| TeeMeta {
                key: m.key,
                cmd: m.cmd,
                exit: m.exit,
                ts: m.ts,
                session: m.session,
            });
        Ok((raw, meta))
    }

    // ----------------------------------------------------------- ledger

    /// Append an event and update the per-command statistics atomically.
    pub fn record(&self, ev: &Event, key: &str) -> Result<()> {
        let _guard = self.lock()?;
        let path = self.ledger_path();
        if fs::metadata(&path)
            .map(|m| m.len() > LEDGER_ROTATE_BYTES)
            .unwrap_or(false)
        {
            let _ = fs::rename(&path, self.root.join("ledger.1.jsonl"));
        }
        let mut line = serde_json::to_string(ev)?;
        line.push('\n');
        open_private_append(&path)?.write_all(line.as_bytes())?;

        let mut stats = self.read_stats();
        {
            let ks = stats.keys.entry(key.to_string()).or_default();
            match ev {
                Event::Run {
                    lossy, enriched, ..
                } => {
                    ks.runs += 1;
                    if *lossy {
                        ks.filtered += 1;
                    }
                    if !enriched.is_empty() {
                        ks.enriched += 1;
                    }
                }
                Event::Recover { .. } => ks.recoveries += 1,
                Event::EnrichMiss { .. } => ks.enrich_misses += 1,
            }
            if ks.runs >= 200 {
                ks.decay();
            }
        }
        // Enrichment quality is tracked globally under a reserved key: the
        // follow-up read of a file cannot be attributed to one command.
        if let Event::Run { enriched, .. } = ev
            && !enriched.is_empty()
            && key != ENRICH_KEY
        {
            let g = stats.keys.entry(ENRICH_KEY.to_string()).or_default();
            g.enriched += 1;
            if g.enriched >= 400 {
                g.decay();
            }
        }
        write_atomic(
            &self.root.join("stats.json"),
            serde_json::to_string(&stats)?.as_bytes(),
        )?;
        Ok(())
    }

    fn read_stats(&self) -> Stats {
        fs::read_to_string(self.root.join("stats.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn key_stats(&self, key: &str) -> KeyStats {
        self.read_stats().keys.get(key).cloned().unwrap_or_default()
    }

    /// Read all events with `ts >= since`, skipping unparsable lines.
    pub fn events_since(&self, since: u64) -> Result<Vec<Event>> {
        let mut out = Vec::new();
        for name in ["ledger.1.jsonl", "ledger.jsonl"] {
            let Ok(f) = File::open(self.root.join(name)) else {
                continue;
            };
            for line in BufReader::new(f).lines().map_while(|l| l.ok()) {
                if let Ok(ev) = serde_json::from_str::<Event>(&line)
                    && ev.ts() >= since
                {
                    out.push(ev);
                }
            }
        }
        Ok(out)
    }

    // --------------------------------------------------------- sessions

    pub fn session_note_enriched(&self, session: &str, files: &[String]) -> Result<()> {
        if !valid_session(session) || files.is_empty() {
            return Ok(());
        }
        let p = self.sessions_dir()?.join(format!("{session}.json"));
        let _g = self.lock()?;
        let mut st: SessionState = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let now = now_secs();
        st.enriched.retain(|(_, ts)| now.saturating_sub(*ts) < 600);
        for f in files {
            st.enriched.push((f.clone(), now));
        }
        let excess = st.enriched.len().saturating_sub(40);
        st.enriched.drain(..excess);
        write_atomic(&p, serde_json::to_string(&st)?.as_bytes())
    }

    /// Return recently-enriched files that `candidates` refer to, consuming
    /// them so each snippet is counted at most once.
    pub fn session_take_reads(
        &self,
        session: &str,
        cwd: &Path,
        candidates: &[String],
    ) -> Result<Vec<String>> {
        if !valid_session(session) || candidates.is_empty() {
            return Ok(Vec::new());
        }
        let p = self.sessions_dir()?.join(format!("{session}.json"));
        if !p.is_file() {
            return Ok(Vec::new());
        }
        let _g = self.lock()?;
        let mut st: SessionState = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let now = now_secs();
        let mut hit = Vec::new();
        st.enriched.retain(|(file, ts)| {
            if now.saturating_sub(*ts) >= 600 {
                return false;
            }
            let matched = candidates.iter().any(|c| {
                let cp = if Path::new(c).is_absolute() {
                    PathBuf::from(c)
                } else {
                    cwd.join(c)
                };
                cp == Path::new(file)
                    || fs::canonicalize(&cp)
                        .map(|x| x == Path::new(file))
                        .unwrap_or(false)
            });
            if matched {
                hit.push(file.clone());
            }
            !matched
        });
        if !hit.is_empty() {
            write_atomic(&p, serde_json::to_string(&st)?.as_bytes())?;
        }
        Ok(hit)
    }

    /// For each snippet hash, report whether it is new in this session (and
    /// remember it). Identical snippets sent recently are not sent again.
    pub fn session_claim_snippets(&self, session: &str, hashes: &[u64]) -> Result<Vec<bool>> {
        if !valid_session(session) {
            return Ok(vec![true; hashes.len()]);
        }
        let p = self.sessions_dir()?.join(format!("{session}.json"));
        let _g = self.lock()?;
        let mut st: SessionState = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let now = now_secs();
        st.sent
            .retain(|(_, ts)| now.saturating_sub(*ts) < SNIPPET_DEDUPE_SECS);
        let mut keep = Vec::with_capacity(hashes.len());
        for h in hashes {
            if st.sent.iter().any(|(x, _)| x == h) {
                keep.push(false);
            } else {
                st.sent.push((*h, now));
                keep.push(true);
            }
        }
        let excess = st.sent.len().saturating_sub(200);
        st.sent.drain(..excess);
        write_atomic(&p, serde_json::to_string(&st)?.as_bytes())?;
        Ok(keep)
    }

    // --------------------------------------------------------------- gc

    pub fn gc(&self, max_age_secs: u64, max_tee_bytes: u64) -> Result<GcReport> {
        let _g = self.lock()?;
        let now = now_secs();
        let mut rep = GcReport::default();

        // Tee files: age first, then size (oldest first).
        let dir = self.tee_dir()?;
        let mut entries: Vec<(PathBuf, u64, u64)> = Vec::new(); // (log path, mtime, size)
        for e in fs::read_dir(&dir)?.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("log") {
                continue;
            }
            let md = e.metadata()?;
            let mtime = md
                .modified()
                .ok()
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            entries.push((p, mtime, md.len()));
        }
        entries.sort_by_key(|e| e.1);
        let mut total: u64 = entries.iter().map(|e| e.2).sum();
        for (p, mtime, size) in &entries {
            let too_old = now.saturating_sub(*mtime) > max_age_secs;
            if too_old || total > max_tee_bytes {
                let _ = fs::remove_file(p);
                let _ = fs::remove_file(p.with_extension("json"));
                total = total.saturating_sub(*size);
                rep.tee_removed += 1;
                rep.bytes_freed += size;
            }
        }

        // Sessions older than two days.
        if let Ok(rd) = fs::read_dir(self.sessions_dir()?) {
            for e in rd.flatten() {
                let old = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                    .map(|d| now.saturating_sub(d.as_secs()) > 2 * 86_400)
                    .unwrap_or(false);
                if old && fs::remove_file(e.path()).is_ok() {
                    rep.sessions_removed += 1;
                }
            }
        }

        // Ledger lines older than the window.
        let lp = self.ledger_path();
        if lp.is_file() {
            let text = fs::read_to_string(&lp)?;
            let mut kept = String::new();
            for line in text.lines() {
                let keep = match serde_json::from_str::<Event>(line) {
                    Ok(ev) => now.saturating_sub(ev.ts()) <= max_age_secs,
                    Err(_) => false,
                };
                if keep {
                    kept.push_str(line);
                    kept.push('\n');
                } else {
                    rep.ledger_lines_removed += 1;
                }
            }
            if rep.ledger_lines_removed > 0 {
                write_atomic(&lp, kept.as_bytes())?;
            }
        }
        Ok(rep)
    }

    /// Prune stored output at most once a day. Cheap when nothing is due: a
    /// single `stat`. Failures are ignored; this is housekeeping only.
    pub fn maybe_gc(&self) {
        const DAY: u64 = 86_400;
        let stamp = self.root.join("gc.stamp");
        let due = fs::metadata(&stamp)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .is_none_or(|d| now_secs().saturating_sub(d.as_secs()) >= DAY);
        if !due {
            return;
        }
        // Touch first so concurrent invocations do not all prune at once.
        if write_private(&stamp, b"").is_err() {
            return;
        }
        let _ = self.gc(14 * DAY, 256 * 1024 * 1024);
    }

    pub fn tee_usage(&self) -> (usize, u64) {
        let Ok(dir) = self.tee_dir() else {
            return (0, 0);
        };
        let mut n = 0;
        let mut bytes = 0;
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                if e.path().extension().and_then(|x| x.to_str()) == Some("log") {
                    n += 1;
                    bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
        (n, bytes)
    }
}

#[derive(Debug, Default)]
pub struct GcReport {
    pub tee_removed: usize,
    pub bytes_freed: u64,
    pub sessions_removed: usize,
    pub ledger_lines_removed: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::at(d.path().join("data")).unwrap();
        (d, s)
    }

    fn meta(cmd: &str) -> TeeMeta {
        TeeMeta {
            key: "cargo test".into(),
            cmd: cmd.into(),
            exit: 1,
            ts: now_secs(),
            session: None,
        }
    }

    #[test]
    fn tee_roundtrip() {
        let (_d, s) = store();
        let id = s.tee_write(b"hello\nworld", &meta("cargo test")).unwrap();
        assert!(valid_id(&id));
        let (raw, m) = s.tee_read(&id).unwrap();
        assert_eq!(raw, b"hello\nworld");
        assert_eq!(m.unwrap().key, "cargo test");
    }

    #[test]
    fn tee_rejects_path_traversal() {
        let (_d, s) = store();
        assert!(s.tee_read("../../etc/passwd").is_err());
        assert!(s.tee_read("ABC").is_err());
        assert!(s.tee_read("").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn tee_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, s) = store();
        let id = s.tee_write(b"x", &meta("c")).unwrap();
        let p = s.root().join("tee").join(format!("{id}.log"));
        let mode = fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    fn run_ev(lossy: bool) -> Event {
        Event::Run {
            ts: now_secs(),
            id: None,
            session: None,
            key: "cargo test".into(),
            exit: 0,
            raw_tok: 1000,
            out_tok: 100,
            enrich_tok: 0,
            lossy,
            level: 2,
            ms: 5,
            enriched: vec![],
        }
    }

    #[test]
    fn record_updates_stats_and_ledger() {
        let (_d, s) = store();
        s.record(&run_ev(true), "cargo test").unwrap();
        s.record(
            &Event::Recover {
                ts: now_secs(),
                id: "abc".into(),
                session: None,
                key: "cargo test".into(),
                shown_tok: 50,
            },
            "cargo test",
        )
        .unwrap();
        let ks = s.key_stats("cargo test");
        assert_eq!((ks.runs, ks.filtered, ks.recoveries), (1, 1, 1));
        assert_eq!(s.events_since(0).unwrap().len(), 2);
    }

    #[test]
    fn adaptive_level_drops_with_regret() {
        let mut ks = KeyStats {
            runs: 10,
            filtered: 10,
            ..Default::default()
        };
        assert_eq!(effective_level(2, &ks), 2);
        ks.recoveries = 3;
        assert_eq!(effective_level(2, &ks), 1);
        ks.recoveries = 7;
        // Backs off as far as conservative, never to raw.
        assert_eq!(effective_level(2, &ks), 1);
        assert_eq!(effective_level(3, &ks), 1);
        // An explicit level 0 is respected.
        assert_eq!(effective_level(0, &ks), 0);
    }

    #[test]
    fn adaptive_needs_enough_samples() {
        let ks = KeyStats {
            runs: 3,
            filtered: 3,
            recoveries: 3,
            ..Default::default()
        };
        assert_eq!(effective_level(2, &ks), 2);
    }

    #[test]
    fn session_reads_are_counted_once() {
        let (d, s) = store();
        let f = d.path().join("a.rs");
        fs::write(&f, "x").unwrap();
        let canon = fs::canonicalize(&f).unwrap().to_string_lossy().to_string();
        s.session_note_enriched("sess1", &[canon]).unwrap();
        let hit = s
            .session_take_reads("sess1", d.path(), &["a.rs".into()])
            .unwrap();
        assert_eq!(hit.len(), 1);
        let again = s
            .session_take_reads("sess1", d.path(), &["a.rs".into()])
            .unwrap();
        assert!(again.is_empty());
    }

    #[test]
    fn gc_removes_old_tee_files() {
        let (_d, s) = store();
        let id = s.tee_write(b"abc", &meta("c")).unwrap();
        // max age 0 with a future "now" is awkward; use a size limit of 0 instead.
        let rep = s.gc(86_400, 0).unwrap();
        assert_eq!(rep.tee_removed, 1);
        assert!(s.tee_read(&id).is_err());
    }
}
