//! Folders on other machines that hold models, over SMB or NFS. Nothing is mounted, so the
//! container needs no rights: SMB is read with Samba's own `smbclient`, NFS by `nfs.rs`. Machines
//! never see them: a model is taken into the library first, where it must hash to what the
//! machine's list says.

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path as FilePath, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdout, Command};

use crate::auth::Admin;
use crate::nfs;
use crate::store::{hex, lock};
use crate::{Answer, Shared, refuse};

const MOST: usize = 16;
/// The longest list of files that is read.
const LARGEST_LIST: u64 = 8 << 20;
const LOOK_FOR: Duration = Duration::from_secs(60);
const PIECE: usize = 1 << 20;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Smb,
    Nfs,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    #[serde(default)]
    kind: Kind,
    server: String,
    /// SMB: the share's name, and a folder in it if wanted. NFS: the folder as the server
    /// shares it, without the first `/`.
    folder: String,
    /// Nobody: as a guest.
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

impl Share {
    pub fn name(&self) -> String {
        match self.kind {
            Kind::Smb => format!("{}/{}", self.server, self.folder),
            Kind::Nfs => format!("{}:/{}", self.server, self.folder),
        }
    }
}

/// The files seen on a share the last time: path with `/`, and size.
pub type Files = Arc<HashMap<String, u64>>;

pub struct Shares {
    folder: PathBuf,
    kept: Mutex<Vec<Share>>,
    /// By id. None until it was read.
    seen: Mutex<HashMap<String, Result<Files, String>>>,
}

/// Whether a name can be part of an order to `smbclient`, which splits its orders at `;`.
fn orderable(name: &str) -> bool {
    !name
        .chars()
        .any(|c| c.is_control() || matches!(c, ';' | '"' | '\\'))
}

fn server_ok(server: &str) -> bool {
    let (host, port) = match server.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (server, None),
    };
    !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
}

fn folder_ok(folder: &str) -> bool {
    folder.len() <= 500
        && folder
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && orderable(p))
}

impl Shares {
    pub fn open(data: &FilePath) -> Result<Shares> {
        let folder = data.join("shares");
        fs::create_dir_all(folder.join("samba"))
            .with_context(|| format!("can't make {}", folder.display()))?;
        let list = folder.join("shares.json");
        let kept = match fs::read(&list) {
            Ok(text) => serde_json::from_slice(&text)
                .with_context(|| format!("can't read {}", list.display()))?,
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Shares {
            folder,
            kept: Mutex::new(kept),
            seen: Mutex::default(),
        })
    }

    pub fn all(&self) -> Vec<Share> {
        lock(&self.kept).clone()
    }

    pub fn find(&self, id: &str) -> Option<Share> {
        lock(&self.kept).iter().find(|s| s.id == id).cloned()
    }

    pub fn files(&self, id: &str) -> Option<Result<Files, String>> {
        lock(&self.seen).get(id).cloned()
    }

    fn write(&self, kept: &[Share]) -> Result<()> {
        private(
            &self.folder.join("shares.json"),
            &serde_json::to_vec_pretty(kept)?,
        )
    }

    /// `smbclient` on this share, to do `order`.
    fn client(&self, share: &Share, order: &str) -> Result<Command> {
        let (name, inside) = share.folder.split_once('/').unwrap_or((&share.folder, ""));
        let (host, port) = share
            .server
            .split_once(':')
            .unwrap_or((&share.server, "445"));
        let mut c = Command::new("smbclient");
        c.arg(format!("//{host}/{name}"))
            .args(["-p", port, "-s", "/dev/null", "-t", "30"]);
        // A server that can encrypt does.
        c.arg("--option=client smb encrypt=desired");
        // It wants somewhere to write, and the container's own disk is read-only.
        let samba = self.folder.join("samba");
        for dir in [
            "lock directory",
            "state directory",
            "cache directory",
            "private dir",
        ] {
            c.arg(format!("--option={dir}={}", samba.display()));
        }
        if share.user.is_empty() {
            c.args(["-U", "%"]);
        } else {
            // In a file, not among the arguments, which others on the computer can read.
            let file = self.folder.join(format!("{}.sign-in", share.id));
            let text = format!("username={}\npassword={}\n", share.user, share.password);
            private(&file, text.as_bytes())?;
            c.arg("-A").arg(file);
        }
        if !inside.is_empty() {
            c.arg("-D").arg(inside.replace('/', "\\"));
        }
        c.args(["-c", order])
            .env("HOME", &samba)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        Ok(c)
    }

    /// Reads the names and sizes of all files in it.
    pub async fn look(&self, share: &Share) -> Result<Files> {
        let found = tokio::time::timeout(LOOK_FOR, self.list(share))
            .await
            .unwrap_or_else(|_| bail!("it took too long to answer"));
        let kept = match &found {
            Ok(files) => Ok(files.clone()),
            Err(e) => Err(format!("{e:#}")),
        };
        lock(&self.seen).insert(share.id.clone(), kept);
        found
    }

    async fn list(&self, share: &Share) -> Result<Files> {
        if share.kind == Kind::Nfs {
            let mut folder =
                nfs::Folder::open(&share.server, &format!("/{}", share.folder)).await?;
            return Ok(Arc::new(folder.list().await?));
        }
        let mut child = self
            .client(share, "recurse ON; ls")?
            .spawn()
            .context("smbclient isn't here")?;
        let mut text = Vec::new();
        let out = child.stdout.take().context("no output")?;
        out.take(LARGEST_LIST + 1).read_to_end(&mut text).await?;
        ensure!(
            text.len() as u64 <= LARGEST_LIST,
            "it holds too many files. Name a folder in it that holds only models"
        );
        let text = String::from_utf8_lossy(&text);
        let status = child.wait().await?;
        if !status.success() {
            bail!("{}", why(&text));
        }
        let inside = share.folder.split_once('/').map_or("", |x| x.1);
        Ok(Arc::new(parse(&text, inside)))
    }

    /// One file of the share, to be read from its start.
    pub async fn read(&self, share: &Share, path: &str) -> Result<Reader> {
        if share.kind == Kind::Nfs {
            let folder = nfs::Folder::open(&share.server, &format!("/{}", share.folder)).await?;
            return Ok(Reader::Nfs(Box::new(folder.file(path).await?)));
        }
        ensure!(
            path.split('/').all(|p| p != ".." && orderable(p)),
            "that name can't be read"
        );
        let order = format!("get \"{}\" -", path.replace('/', "\\"));
        let mut child = self.client(share, &order)?.spawn()?;
        let out = child.stdout.take().context("no output")?;
        Ok(Reader::Smb(Box::new(child), out, vec![0; PIECE]))
    }
}

/// A file of a share being read.
pub enum Reader {
    Smb(Box<Child>, ChildStdout, Vec<u8>),
    Nfs(Box<nfs::File>),
}

impl Reader {
    /// The next piece, empty at the end.
    pub async fn next(&mut self) -> Result<Vec<u8>> {
        match self {
            Reader::Smb(_, out, buf) => {
                let n = out.read(buf).await?;
                Ok(buf[..n].to_vec())
            }
            Reader::Nfs(file) => file.next().await,
        }
    }

    pub async fn close(self) {
        if let Reader::Smb(mut child, ..) = self {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    }
}

/// Writes a file that only Nexus may read.
fn private(file: &FilePath, text: &[u8]) -> Result<()> {
    let new = file.with_extension("new");
    let mut f = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    f.write_all(text)?;
    f.sync_all()?;
    fs::rename(&new, file)?;
    Ok(())
}

/// What `smbclient` says when it can't, in plain words.
fn why(said: &str) -> &'static str {
    if said.contains("LOGON_FAILURE") || said.contains("ACCESS_DENIED") {
        "it refused the name or password"
    } else if said.contains("BAD_NETWORK_NAME") {
        "it has no share of that name"
    } else if said.contains("OBJECT_NAME_NOT_FOUND") || said.contains("PATH_NOT_FOUND") {
        "that folder isn't in the share"
    } else if said.contains("REFUSED") || said.contains("UNREACHABLE") || said.contains("TIMEOUT") {
        "nothing answers at that address"
    } else {
        "it couldn't be read"
    }
}

/// `smbclient`'s recursive list. A line with a folder's path comes before what is in it, and each
/// entry is its name, some letters, its size and a date of 24 characters.
fn parse(text: &str, inside: &str) -> HashMap<String, u64> {
    let mut files = HashMap::new();
    let mut folder = String::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix('\\') {
            let path = path.replace('\\', "/");
            folder = path
                .strip_prefix(inside)
                .unwrap_or(&path)
                .trim_matches('/')
                .to_owned();
            continue;
        }
        let entry = || -> Option<(&str, &str, u64)> {
            let line = line.strip_prefix("  ")?;
            let before = line.get(..line.len().checked_sub(24)?)?.trim_end();
            let (head, size) = before.rsplit_once(' ')?;
            let head = head.trim_end();
            let (name, letters) = match head.rsplit_once(' ') {
                Some((n, l)) if l.chars().all(|c| "DHSARNVI".contains(c)) => (n.trim_end(), l),
                _ => (head, ""),
            };
            Some((name, letters, size.parse().ok()?))
        };
        let Some((name, letters, size)) = entry() else {
            continue;
        };
        if !letters.contains('D') && orderable(name) {
            let path = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            files.insert(path, size);
        }
    }
    files
}

/// The folder of the share that holds every one of `paths`, as it begins their names there: empty,
/// or ending in `/`.
pub fn holds(files: &Files, paths: &[&str]) -> Option<String> {
    let first = paths.first()?;
    let mut places: Vec<&str> = files
        .keys()
        .filter_map(|k| k.strip_suffix(first))
        .filter(|at| at.is_empty() || at.ends_with('/'))
        .collect();
    places.sort_unstable();
    places
        .into_iter()
        .find(|at| {
            paths
                .iter()
                .all(|p| files.contains_key(&format!("{at}{p}")))
        })
        .map(str::to_owned)
}

pub fn shown(shares: &Shares) -> Value {
    shares
        .all()
        .iter()
        .map(|s| {
            let seen = shares.files(&s.id);
            json!({
                "id": s.id,
                "kind": s.kind,
                "name": s.name(),
                "user": s.user,
                "looked": seen.is_some(),
                "error": seen.and_then(Result::err),
            })
        })
        .collect()
}

#[derive(Deserialize)]
pub struct New {
    #[serde(default)]
    kind: Kind,
    server: String,
    folder: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

pub async fn add(State(app): State<Shared>, _: Admin, Json(n): Json<New>) -> Answer<Json<Value>> {
    let server = n.server.trim().trim_start_matches(['/', '\\']).to_owned();
    let folder = n
        .folder
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_owned();
    let bad = |text: &str| refuse(StatusCode::BAD_REQUEST, text);
    if n.kind == Kind::Nfs && server.contains(':') {
        return bad("Write only the server's name or address, such as nas.local.");
    }
    if !server_ok(&server) {
        return bad("Write the server as a name or address, such as nas.local.");
    }
    if !folder_ok(&folder) {
        return bad(match n.kind {
            Kind::Smb => "Write the share's name, and a folder in it if you like: models/llm.",
            Kind::Nfs => "Write the folder as the server shares it, such as /volume1/models.",
        });
    }
    let line = |t: &str| t.len() <= 300 && !t.chars().any(char::is_control);
    if !line(&n.user) || !line(&n.password) {
        return bad("The name and password are one line each.");
    }
    let mut id = [0; 8];
    getrandom::fill(&mut id).map_err(|e| anyhow::anyhow!("{e}"))?;
    let share = Share {
        id: hex(&id),
        kind: n.kind,
        server,
        folder,
        // NFS has no names or passwords here: the server says which computers may read.
        user: if n.kind == Kind::Smb {
            n.user.trim().to_owned()
        } else {
            String::new()
        },
        password: if n.kind == Kind::Smb {
            n.password
        } else {
            String::new()
        },
    };
    if app.shares.all().len() >= MOST {
        return bad("That is the most shares Nexus keeps.");
    }
    if let Err(e) = app.shares.look(&share).await {
        forget(&app.shares, &share.id);
        return bad(&format!("Nexus can't read {}: {e:#}.", share.name()));
    }
    let mut kept = lock(&app.shares.kept);
    let mut next = kept.clone();
    next.push(share);
    app.shares.write(&next)?;
    *kept = next;
    Ok(Json(json!({})))
}

fn forget(shares: &Shares, id: &str) {
    lock(&shares.seen).remove(id);
    let _ = fs::remove_file(shares.folder.join(format!("{id}.sign-in")));
}

pub async fn look_again(
    State(app): State<Shared>,
    _: Admin,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    let Some(share) = app.shares.find(&id) else {
        return refuse(StatusCode::NOT_FOUND, "There is no such share.");
    };
    // What went wrong is shown beside it.
    let _ = app.shares.look(&share).await;
    Ok(Json(json!({})))
}

pub async fn remove(
    State(app): State<Shared>,
    _: Admin,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    {
        let mut kept = lock(&app.shares.kept);
        let mut next = kept.clone();
        next.retain(|s| s.id != id);
        // The id comes from the address: nothing is done with one that isn't a share's.
        if next.len() == kept.len() {
            return refuse(StatusCode::NOT_FOUND, "There is no such share.");
        }
        app.shares.write(&next)?;
        *kept = next;
    }
    forget(&app.shares, &id);
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = concat!(
        "  .                                   D        0  Fri Jan  1 20:13:15 2027\n",
        "  q4                                  D        0  Fri Jan  1 20:13:15 2027\n",
        "\n\\llm\\q4\n",
        "  a file.gguf                         N        6  Fri Jan  1 20:13:15 2027\n",
        "  a-very-long-name-of-a-model-that-goes-on.gguf      A 40265318400  Fri Jan  1 20:13:15 2027\n",
        "  plain                                        12  Fri Jan  1 20:13:15 2027\n",
        "  x; !rm -rf                          N        1  Fri Jan  1 20:13:15 2027\n",
        "\n\t\t264212084 blocks of size 1024. 33897472 blocks available\n",
    );

    #[test]
    fn a_list_is_read_and_names_that_would_be_orders_are_left_out() {
        let files = Arc::new(parse(LIST, "llm"));
        assert_eq!(files.get("q4/a file.gguf"), Some(&6));
        assert_eq!(
            files.get("q4/a-very-long-name-of-a-model-that-goes-on.gguf"),
            Some(&40265318400)
        );
        assert_eq!(files.get("q4/plain"), Some(&12));
        assert_eq!(files.len(), 3);
        assert_eq!(holds(&files, &["a file.gguf", "plain"]), Some("q4/".into()));
        assert_eq!(holds(&files, &["q4/plain"]), Some(String::new()));
        assert_eq!(holds(&files, &["a file.gguf", "missing"]), None);
        assert_eq!(holds(&files, &["lain"]), None);
    }

    #[test]
    fn an_address_or_folder_cant_smuggle_in_more() {
        assert!(server_ok("nas.local") && server_ok("10.0.0.2:1445"));
        for bad in ["", "a b", "nas/x", "nas:x", "[::1]"] {
            assert!(!server_ok(bad), "{bad}");
        }
        assert!(folder_ok("models/llm stuff"));
        for bad in ["", "a//b", "../a", "a;b", "a\"b"] {
            assert!(!folder_ok(bad), "{bad}");
        }
    }
}
