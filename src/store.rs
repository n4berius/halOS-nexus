//! What Nexus keeps, in one file that only it may read.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tls::Identity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    User,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct User {
    pub role: Role,
    /// Argon2id, with its salt.
    pub salt: String,
    pub hash: String,
    pub created: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Key {
    pub id: String,
    pub name: String,
    pub owner: String,
    /// The last characters, to tell keys apart.
    pub hint: String,
    /// SHA-256 of the key. The key itself is not kept.
    pub hash: String,
    pub created: u64,
    /// When it stops working. None is never. Only keys brought from a machine have one.
    #[serde(default)]
    pub expires: Option<u64>,
    #[serde(default)]
    pub last_used: Option<u64>,
    #[serde(default)]
    pub requests: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Machine {
    /// The fingerprint of its certificate.
    pub id: String,
    pub name: String,
    pub address: String,
    /// What this machine was told Nexus is called.
    pub told: String,
    /// It is on a network without internet: Nexus passes its downloads on. See mirror.rs.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub users: BTreeMap<String, User>,
    pub keys: Vec<Key>,
    pub identity: Option<Identity>,
    pub machines: Vec<Machine>,
    /// Requests for a model today: the day, and how many.
    pub today: (u64, u64),
}

pub struct Store {
    file: PathBuf,
    state: Mutex<State>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

pub fn random_hex(bytes: usize) -> Result<String> {
    let mut out = vec![0; bytes];
    getrandom::fill(&mut out).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(hex(&out))
}

pub fn sha(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

impl Store {
    pub fn open(dir: PathBuf) -> Result<Store> {
        fs::create_dir_all(&dir).with_context(|| format!("can't make {}", dir.display()))?;
        let file = dir.join("nexus.json");
        let state = match fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text)
                .with_context(|| format!("can't read {}", file.display()))?,
            Err(e) if e.kind() == ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e).with_context(|| format!("can't read {}", file.display())),
        };
        Ok(Store {
            file,
            state: Mutex::new(state),
        })
    }

    pub fn read<T>(&self, f: impl FnOnce(&State) -> T) -> T {
        f(&lock(&self.state))
    }

    /// Changes what is kept and writes it. Nothing changes if writing fails.
    pub fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> Result<T> {
        let mut state = lock(&self.state);
        let mut next = state.clone();
        let out = f(&mut next);
        self.write(&next)?;
        *state = next;
        Ok(out)
    }

    /// Changes counts, which `save` writes now and then.
    pub fn count(&self, f: impl FnOnce(&mut State)) {
        f(&mut lock(&self.state));
    }

    pub fn save(&self) -> Result<()> {
        self.write(&lock(&self.state))
    }

    fn write(&self, state: &State) -> Result<()> {
        let new = self.file.with_extension("new");
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        out.write_all(&serde_json::to_vec_pretty(state)?)?;
        out.sync_all()?;
        fs::rename(&new, &self.file)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_goes_there_and_back() {
        assert_eq!(unhex(&hex(&[0, 15, 255])), Some(vec![0, 15, 255]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("+1"), None);
        assert_eq!(unhex("é"), None);
    }
}
