//! Trust for project-level filters.
//!
//! A repository can ship a `.turnwise.toml`. Its filters change what the
//! agent sees, so a hostile repository could use them to hide or rewrite
//! output. Project filters therefore only apply after the user has run
//! `turnwise trust` for that exact file content (the same model as direnv).
//! Editing the file revokes trust until it is granted again.

use crate::store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
struct TrustDb {
    /// canonical path -> sha256 of the file contents
    files: BTreeMap<String, String>,
}

fn default_db_path() -> Result<PathBuf> {
    Ok(store::data_dir()?.join("trusted.json"))
}

fn hash_file(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let digest = Sha256::digest(&bytes);
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn canonical(path: &Path) -> Option<String> {
    std::fs::canonicalize(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn load(db: &Path) -> TrustDb {
    std::fs::read_to_string(db)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(db_path: &Path, db: &TrustDb) -> Result<()> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let tmp = db_path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(db)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, db_path).with_context(|| format!("replacing {}", db_path.display()))?;
    Ok(())
}

fn is_trusted_in(db: &Path, file: &Path) -> bool {
    let (Some(key), Some(hash)) = (canonical(file), hash_file(file)) else {
        return false;
    };
    load(db).files.get(&key) == Some(&hash)
}

fn trust_in(db_path: &Path, file: &Path) -> Result<String> {
    let key = canonical(file).with_context(|| format!("cannot resolve {}", file.display()))?;
    let hash = hash_file(file).with_context(|| format!("cannot read {}", file.display()))?;
    let mut db = load(db_path);
    db.files.insert(key.clone(), hash);
    save(db_path, &db)?;
    Ok(key)
}

fn untrust_in(db_path: &Path, file: &Path) -> Result<bool> {
    let Some(key) = canonical(file) else {
        return Ok(false);
    };
    let mut db = load(db_path);
    let existed = db.files.remove(&key).is_some();
    if existed {
        save(db_path, &db)?;
    }
    Ok(existed)
}

/// Is this exact file content trusted? Any failure means "not trusted".
pub fn is_trusted(file: &Path) -> bool {
    default_db_path().is_ok_and(|db| is_trusted_in(&db, file))
}

/// Trust the file as it is now. Returns its canonical path.
pub fn trust(file: &Path) -> Result<String> {
    trust_in(&default_db_path()?, file)
}

/// Remove trust. Returns whether an entry existed.
pub fn untrust(file: &Path) -> Result<bool> {
    untrust_in(&default_db_path()?, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("data").join("trusted.json");
        let f = d.path().join(".turnwise.toml");
        std::fs::write(&f, "level = 1\n").unwrap();
        (d, db, f)
    }

    #[test]
    fn untrusted_by_default() {
        let (_d, db, f) = setup();
        assert!(!is_trusted_in(&db, &f));
    }

    #[test]
    fn trust_then_verify() {
        let (_d, db, f) = setup();
        trust_in(&db, &f).unwrap();
        assert!(is_trusted_in(&db, &f));
    }

    #[test]
    fn editing_the_file_revokes_trust() {
        let (_d, db, f) = setup();
        trust_in(&db, &f).unwrap();
        std::fs::write(&f, "level = 3\n[[filter]]\nname='x'\nmatch='.'\n").unwrap();
        assert!(!is_trusted_in(&db, &f));
        trust_in(&db, &f).unwrap();
        assert!(is_trusted_in(&db, &f));
    }

    #[test]
    fn untrust_removes_entry() {
        let (_d, db, f) = setup();
        trust_in(&db, &f).unwrap();
        assert!(untrust_in(&db, &f).unwrap());
        assert!(!is_trusted_in(&db, &f));
        assert!(!untrust_in(&db, &f).unwrap());
    }

    #[test]
    fn missing_file_is_never_trusted() {
        let (d, db, _f) = setup();
        assert!(!is_trusted_in(&db, &d.path().join("nope.toml")));
        assert!(trust_in(&db, &d.path().join("nope.toml")).is_err());
    }

    #[test]
    fn corrupt_db_means_untrusted_not_a_crash() {
        let (_d, db, f) = setup();
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        std::fs::write(&db, "{ not json").unwrap();
        assert!(!is_trusted_in(&db, &f));
        // And trusting afterwards repairs it.
        trust_in(&db, &f).unwrap();
        assert!(is_trusted_in(&db, &f));
    }

    #[test]
    fn hash_is_sha256_hex() {
        let (_d, _db, f) = setup();
        let h = hash_file(&f).unwrap();
        assert_eq!(h.len(), 64);
        assert!(h.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
