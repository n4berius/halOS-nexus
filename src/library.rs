//! Models that Nexus keeps itself: downloaded once, then copied to any machine without the
//! internet. A machine says which files a model is made of and what they hash to, and checks them
//! again when they arrive. See halOS's `crates/halosd/src/pool/library.rs`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path as FilePath, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::auth::Admin;
use crate::shares::{self, Share};
use crate::store::{Machine, hex, lock};
use crate::{Answer, App, Shared, machines, refuse};

/// Room left on the drive, for Nexus's own small files.
pub const SPARE: u64 = 1 << 30;
/// How often the room left is looked at while a file arrives.
const LOOK_AFTER: u64 = 64 << 20;
const PIECE: usize = 1 << 20;
/// A machine's list of models is a few hundred of these at the most.
const MOST_FILES: usize = 500;

/// A file of a model, as a machine names it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Part {
    sha256: String,
    repo: String,
    revision: String,
    path: String,
    github: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Model {
    engine: String,
    engine_name: String,
    id: String,
    name: String,
    revision: String,
    gib: u64,
    files: Vec<Part>,
    /// The share it is taken from, if not from where its maker published it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    share: Option<String>,
}

/// One as a machine's list has it.
#[derive(Deserialize)]
struct Listed {
    #[serde(flatten)]
    model: Model,
    here: bool,
}

#[derive(Deserialize)]
struct Lists {
    models: Vec<Listed>,
}

/// A download or a copy, going on or failed.
struct Job {
    done: AtomicU64,
    total: AtomicU64,
    failed: Mutex<Option<String>>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Job {
    fn running(&self) -> bool {
        lock(&self.failed).is_none()
    }

    fn stop(&self) {
        if let Some(t) = lock(&self.task).take() {
            t.abort();
        }
    }

    fn shown(&self) -> Value {
        json!({
            "done": self.done.load(Ordering::Relaxed),
            "total": self.total.load(Ordering::Relaxed),
            "error": *lock(&self.failed),
        })
    }
}

/// A download has no machine.
type Doing = (String, String, Option<String>);

pub struct Library {
    folder: PathBuf,
    kept: Mutex<Vec<Model>>,
    jobs: Mutex<HashMap<Doing, Arc<Job>>>,
    /// Where models are published. Only the tests change it.
    hub: String,
    github: String,
}

/// The room left on the drive that holds `folder`.
pub fn free(folder: &FilePath) -> u64 {
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_encoded_bytes()) else {
        return 0;
    };
    // SAFETY: path is a C string and st is large enough for the call to fill.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut st) != 0 {
            return 0;
        }
        st.f_bavail * st.f_frsize
    }
}

fn name(engine: &str, id: &str) -> (String, String) {
    (engine.into(), id.into())
}

fn plain(text: &str) -> bool {
    !text.is_empty()
        && text != "."
        && text != ".."
        && text.len() <= 200
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

impl Model {
    /// Whether a machine's word about it is safe to act on: its file hashes become file names here,
    /// and the rest parts of addresses.
    /// Whether files of these sizes can be this model.
    fn fits(&self, sizes: &[u64]) -> bool {
        let sum = sizes.iter().fold(0u64, |a, &b| a.saturating_add(b));
        sum <= (self.gib + 2) << 30
    }

    fn sound(&self) -> bool {
        let hash = |t: &str| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit());
        let way = |t: &str| {
            t.len() <= 500
                && t.split('/')
                    .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains('\\'))
        };
        plain(&self.engine)
            && plain(&self.id)
            && self.name.len() <= 200
            && self.engine_name.len() <= 200
            && self.revision.len() <= 200
            && self.gib < 2048
            && !self.files.is_empty()
            && self.files.len() <= MOST_FILES
            && self
                .files
                .iter()
                .all(|f| hash(&f.sha256) && way(&f.repo) && way(&f.revision) && way(&f.path))
    }
}

impl Library {
    pub fn open(data: &FilePath, hub: String, github: String) -> Result<Library> {
        let folder = data.join("library");
        fs::create_dir_all(folder.join("blobs"))
            .with_context(|| format!("can't make {}", folder.display()))?;
        let list = folder.join("models.json");
        let kept = match fs::read(&list) {
            Ok(text) => serde_json::from_slice(&text)
                .with_context(|| format!("can't read {}", list.display()))?,
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Library {
            folder,
            kept: Mutex::new(kept),
            jobs: Mutex::default(),
            hub,
            github,
        })
    }

    fn blob(&self, sha256: &str) -> PathBuf {
        self.folder.join("blobs").join(sha256)
    }

    fn part(&self, sha256: &str) -> PathBuf {
        self.folder.join("blobs").join(format!("{sha256}.part"))
    }

    fn write(&self, kept: &[Model]) -> Result<()> {
        let list = self.folder.join("models.json");
        let new = list.with_extension("new");
        let mut f = fs::File::create(&new)?;
        f.write_all(&serde_json::to_vec_pretty(kept)?)?;
        f.sync_all()?;
        fs::rename(&new, &list)?;
        Ok(())
    }

    fn find(&self, engine: &str, id: &str) -> Option<Model> {
        lock(&self.kept)
            .iter()
            .find(|m| m.engine == engine && m.id == id)
            .cloned()
    }

    /// Whether every file is here. A blob gets its name only once its hash was right.
    fn whole(&self, m: &Model) -> bool {
        m.files.iter().all(|f| self.blob(&f.sha256).is_file())
    }

    fn bytes(&self, m: &Model) -> u64 {
        let size = |p: PathBuf| fs::metadata(p).map_or(0, |x| x.len());
        m.files
            .iter()
            .map(|f| size(self.blob(&f.sha256)) + size(self.part(&f.sha256)))
            .sum()
    }

    fn free(&self) -> u64 {
        free(&self.folder)
    }

    fn address(&self, f: &Part) -> Result<reqwest::Url> {
        let base = if f.github { &self.github } else { &self.hub };
        let mut url = reqwest::Url::parse(base)?;
        {
            let mut way = url.path_segments_mut().ok().context("a bad address")?;
            way.pop_if_empty().extend(f.repo.split('/'));
            if !f.github {
                way.push("resolve");
            }
            way.extend(f.revision.split('/')).extend(f.path.split('/'));
        }
        Ok(url)
    }

    /// Starts `work` unless the same is going on already.
    fn go<F>(app: &Shared, what: Doing, work: impl FnOnce(Arc<Job>) -> F)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let mut jobs = lock(&app.library.jobs);
        if jobs.get(&what).is_some_and(|j| j.running()) {
            return;
        }
        let job = Arc::new(Job {
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            failed: Mutex::default(),
            task: Mutex::default(),
        });
        jobs.insert(what.clone(), job.clone());
        let (app, doing) = (app.clone(), work(job.clone()));
        let mine = job.clone();
        let task = tokio::spawn(async move {
            match doing.await {
                Ok(()) => {
                    let mut jobs = lock(&app.library.jobs);
                    if jobs.get(&what).is_some_and(|j| Arc::ptr_eq(j, &mine)) {
                        jobs.remove(&what);
                    }
                }
                Err(e) => *lock(&mine.failed) = Some(format!("{e:#}")),
            }
        });
        *lock(&job.task) = Some(task.abort_handle());
    }

    /// Stops what `which` picks, and forgets it.
    fn stop(&self, which: impl Fn(&Doing) -> bool) {
        lock(&self.jobs).retain(|k, j| {
            let gone = which(k);
            if gone {
                j.stop();
            }
            !gone
        });
    }
}

/// The client for the sites models are published on.
fn public() -> Result<reqwest::Client> {
    // The links to machines name their own; this one takes the default.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Ok(reqwest::Client::builder()
        .user_agent("halos-nexus")
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .build()?)
}

/// Takes the files from a share. Each is kept only if it is the very file the machine named.
async fn take(app: Shared, m: Model, share: Share, job: Arc<Job>) -> Result<()> {
    let library = &app.library;
    let files = app.shares.look(&share).await?;
    let paths: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    let at = shares::holds(&files, &paths).context("the share doesn't hold all of it")?;
    let sizes: Vec<u64> = paths
        .iter()
        .map(|p| files.get(&format!("{at}{p}")).copied().unwrap_or(0))
        .collect();
    ensure!(
        m.fits(&sizes),
        "what the share holds is bigger than the model"
    );
    job.total.store(sizes.iter().sum(), Ordering::Relaxed);
    for (f, size) in m.files.iter().zip(sizes) {
        let to = library.blob(&f.sha256);
        if to.is_file() {
            job.done.fetch_add(size, Ordering::Relaxed);
            continue;
        }
        ensure!(library.free() > size + SPARE, "Nexus's drive is full");
        let part = library.part(&f.sha256);
        let mut from = app.shares.read(&share, &format!("{at}{}", f.path)).await?;
        let mut out = tokio::fs::File::create(&part).await?;
        let mut got = 0;
        loop {
            let piece = from.next().await?;
            got += piece.len() as u64;
            if piece.is_empty() || got > size {
                break;
            }
            out.write_all(&piece).await?;
            job.done.fetch_add(piece.len() as u64, Ordering::Relaxed);
        }
        out.sync_all().await?;
        from.close().await;
        if got != size || hash(&part).await? != f.sha256 {
            fs::remove_file(&part)?;
            bail!("{} on the share isn't the model's own file", f.path);
        }
        fs::rename(&part, &to)?;
    }
    Ok(())
}

async fn download(app: Shared, m: Model, job: Arc<Job>) -> Result<()> {
    let library = &app.library;
    // An estimate: the sites don't say until asked for each file.
    job.total.store(m.gib << 30, Ordering::Relaxed);
    let client = public()?;
    for f in &m.files {
        let to = library.blob(&f.sha256);
        if let Ok(x) = fs::metadata(&to) {
            job.done.fetch_add(x.len(), Ordering::Relaxed);
            continue;
        }
        // A model is about the size the machine said. A site that sends more is cut off.
        fetch(library, &client, f, &to, &job, (m.gib + 2) << 30)
            .await
            .with_context(|| format!("{} didn't download", f.path))?;
    }
    Ok(())
}

/// Downloads one file, or the rest of it, and keeps it only when its hash is right.
async fn fetch(
    library: &Library,
    client: &reqwest::Client,
    f: &Part,
    to: &FilePath,
    job: &Job,
    most: u64,
) -> Result<()> {
    let part = library.part(&f.sha256);
    let mut have = fs::metadata(&part).map_or(0, |x| x.len());
    let mut ask = client.get(library.address(f)?);
    if have > 0 {
        ask = ask.header(header::RANGE, format!("bytes={have}-"));
    }
    let r = ask.send().await?;
    // 416: nothing is left to send.
    if !(have > 0 && r.status() == StatusCode::RANGE_NOT_SATISFIABLE) {
        ensure!(
            !matches!(r.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "its maker asks for a Hugging Face sign-in, which the library can't do yet. \
             Download it on a machine instead"
        );
        let r = r.error_for_status()?;
        let append = have > 0 && r.status() == StatusCode::PARTIAL_CONTENT;
        if !append {
            have = 0;
        }
        if let Some(more) = r.content_length() {
            ensure!(library.free() > more + SPARE, "Nexus's drive is full");
        }
        job.done.fetch_add(have, Ordering::Relaxed);
        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&part)
            .await?;
        let mut body = r.bytes_stream();
        let mut unlooked = 0;
        while let Some(piece) = body.next().await {
            let piece = piece?;
            let size = piece.len() as u64;
            if job.done.fetch_add(size, Ordering::Relaxed) + size > most {
                drop(out);
                fs::remove_file(&part)?;
                bail!("more arrived than the model holds, so it was deleted");
            }
            // Not every site says how long a file is.
            unlooked += size;
            if unlooked >= LOOK_AFTER {
                unlooked = 0;
                ensure!(library.free() > SPARE, "Nexus's drive is full");
            }
            out.write_all(&piece).await?;
        }
        out.sync_all().await?;
    } else {
        job.done.fetch_add(have, Ordering::Relaxed);
    }
    if hash(&part).await? != f.sha256 {
        fs::remove_file(&part)?;
        bail!("it isn't the file its maker published, so it was deleted");
    }
    fs::rename(&part, to)?;
    Ok(())
}

async fn hash(file: &FilePath) -> Result<String> {
    let mut f = tokio::fs::File::open(file).await?;
    let mut h = Sha256::new();
    let mut buf = vec![0; PIECE];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            return Ok(hex(&h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

/// A machine's answer, or its own words on why not.
async fn answer(r: reqwest::Response) -> Result<Value> {
    let status = r.status();
    let v: Value = serde_json::from_slice(&machines::small(r).await?).unwrap_or_default();
    if status.is_success() {
        return Ok(v);
    }
    // One from before the library.
    if status == StatusCode::NOT_FOUND && v["error"].is_null() {
        bail!("Update its halOS first.");
    }
    bail!(
        "{}",
        v["error"]
            .as_str()
            .unwrap_or("The machine refused.")
            .chars()
            .take(300)
            .collect::<String>()
    )
}

async fn list(app: &App, m: &Machine) -> Result<Vec<Listed>> {
    let r = machines::client(app, &m.id)?
        .get(format!("{}/api/library", machines::base(&m.address)))
        .timeout(Duration::from_secs(8))
        .send()
        .await?
        .error_for_status()?;
    let all: Lists = serde_json::from_slice(&machines::small(r).await?)?;
    Ok(all.models.into_iter().filter(|l| l.model.sound()).collect())
}

/// Sends a model's files to a machine, each from where the machine has got to.
async fn copy(app: Shared, m: Model, to: Machine, job: Arc<Job>) -> Result<()> {
    let library = &app.library;
    let client = machines::client(&app, &to.id)?;
    let base = format!(
        "{}/api/library/{}/{}",
        machines::base(&to.address),
        m.engine,
        m.id
    );
    let sizes: Vec<u64> = m
        .files
        .iter()
        .map(|f| fs::metadata(library.blob(&f.sha256)).map(|x| x.len()))
        .collect::<std::io::Result<_>>()?;
    job.total.store(sizes.iter().sum(), Ordering::Relaxed);
    // The machine's own list may be newer than what is kept here.
    let theirs = list(&app, &to).await.context("Update its halOS first.")?;
    let same = theirs.iter().any(|l| {
        l.model.engine == m.engine
            && l.model.id == m.id
            && l.model.files.len() == m.files.len()
            && l.model
                .files
                .iter()
                .zip(&m.files)
                .all(|(a, b)| a.sha256 == b.sha256)
    });
    ensure!(
        same,
        "That machine's halOS knows another version of this model."
    );
    for (n, (f, size)) in m.files.iter().zip(sizes).enumerate() {
        let url = format!("{base}/{n}");
        let there = answer(client.get(&url).send().await?).await?;
        if there["done"].as_bool() == Some(true) {
            job.done.fetch_add(size, Ordering::Relaxed);
            continue;
        }
        let at = there["have"].as_u64().unwrap_or(0).min(size);
        job.done.fetch_add(at, Ordering::Relaxed);
        let mut file = tokio::fs::File::open(library.blob(&f.sha256)).await?;
        file.seek(std::io::SeekFrom::Start(at)).await?;
        let counted = job.clone();
        let body = futures_util::stream::unfold(file, move |mut file| {
            let counted = counted.clone();
            async move {
                let mut buf = vec![0; PIECE];
                match file.read(&mut buf).await {
                    Ok(0) => None,
                    Ok(n) => {
                        buf.truncate(n);
                        counted.done.fetch_add(n as u64, Ordering::Relaxed);
                        Some((Ok(buf), file))
                    }
                    Err(e) => Some((Err(e), file)),
                }
            }
        });
        let sent = client
            .put(format!("{url}?at={at}&size={size}"))
            .header(header::CONTENT_LENGTH, size - at)
            .body(reqwest::Body::wrap_stream(body))
            .send()
            .await?;
        answer(sent).await?;
    }
    answer(client.post(&base).send().await?).await?;
    Ok(())
}

/// The library, and what the machines that answer could take from it.
pub async fn shown(State(app): State<Shared>, _: Admin) -> Json<Value> {
    let machines = app.store.read(|s| s.machines.clone());
    let online: Vec<&Machine> = machines
        .iter()
        .filter(|m| app.machines.online(&m.id).is_some())
        .collect();
    let lists = futures_util::future::join_all(online.iter().map(|m| list(&app, m))).await;
    let library = &app.library;
    let kept = lock(&library.kept).clone();
    let have: HashSet<_> = kept.iter().map(|m| name(&m.engine, &m.id)).collect();
    // Who could take each one, and who has it.
    let mut on: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    let mut offered: BTreeMap<(String, String), Value> = BTreeMap::new();
    // Machines whose halOS has no list.
    let mut old = Vec::new();
    for (m, theirs) in online.iter().zip(lists) {
        let Ok(theirs) = theirs else {
            old.push(m.name.clone());
            continue;
        };
        for l in theirs {
            let key = name(&l.model.engine, &l.model.id);
            on.entry(key.clone())
                .or_default()
                .push(json!({ "id": m.id, "name": m.name, "here": l.here }));
            if !have.contains(&key) {
                offered.entry(key).or_insert_with(|| {
                    let paths: Vec<&str> = l.model.files.iter().map(|f| f.path.as_str()).collect();
                    let from: Vec<Value> = app
                        .shares
                        .all()
                        .iter()
                        .filter(|s| {
                            matches!(app.shares.files(&s.id), Some(Ok(f)) if shares::holds(&f, &paths).is_some())
                        })
                        .map(|s| json!({ "id": s.id, "name": s.name() }))
                        .collect();
                    json!({
                        "shares": from,
                        "engine": l.model.engine,
                        "engine_name": l.model.engine_name,
                        "id": l.model.id,
                        "name": l.model.name,
                        "gib": l.model.gib,
                    })
                });
            }
        }
    }
    let jobs = lock(&library.jobs);
    let models: Vec<Value> = kept
        .iter()
        .map(|m| {
            let whole = library.whole(m);
            let download = jobs.get(&(m.engine.clone(), m.id.clone(), None));
            let machines: Vec<Value> = on
                .get(&name(&m.engine, &m.id))
                .into_iter()
                .flatten()
                .map(|x| {
                    let mut x = x.clone();
                    let id = x["id"].as_str().map(str::to_owned);
                    let copy = jobs.get(&(m.engine.clone(), m.id.clone(), id));
                    x["copy"] = copy.map_or(Value::Null, |j| j.shown());
                    x
                })
                .collect();
            json!({
                "engine": m.engine,
                "engine_name": m.engine_name,
                "id": m.id,
                "name": m.name,
                "bytes": library.bytes(m),
                "whole": whole,
                "download": download.filter(|_| !whole).map(|j| j.shown()),
                "machines": machines,
            })
        })
        .collect();
    let used: u64 = fs::read_dir(library.folder.join("blobs"))
        .map(|all| {
            all.flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0);
    Json(json!({
        "models": models,
        "offered": offered.into_values().collect::<Vec<_>>(),
        "old": old,
        "shares": shares::shown(&app.shares),
        "used": used,
        "free": library.free(),
        "kept_for_machines": app.mirror.used(),
    }))
}

#[derive(Deserialize)]
pub struct Which {
    engine: String,
    id: String,
    /// Take it from this share.
    #[serde(default)]
    share: Option<String>,
}

/// Downloads a model to Nexus, or goes on with one that stopped.
pub async fn add(State(app): State<Shared>, _: Admin, Json(w): Json<Which>) -> Answer<Json<Value>> {
    let m = match app.library.find(&w.engine, &w.id) {
        Some(m) => m,
        None => {
            let machines = app.store.read(|s| s.machines.clone());
            let mut found = None;
            for machine in machines
                .iter()
                .filter(|m| app.machines.online(&m.id).is_some())
            {
                found = list(&app, machine)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|l| l.model)
                    .find(|m| m.engine == w.engine && m.id == w.id);
                if found.is_some() {
                    break;
                }
            }
            let Some(mut m) = found else {
                return refuse(
                    StatusCode::NOT_FOUND,
                    "No machine that answers has that model in its list.",
                );
            };
            // Only this side says where it comes from.
            m.share = w.share.clone();
            let mut kept = lock(&app.library.kept);
            if !kept.iter().any(|o| o.engine == m.engine && o.id == m.id) {
                let mut next = kept.clone();
                next.push(m.clone());
                app.library.write(&next)?;
                *kept = next;
            }
            m
        }
    };
    if !app.library.whole(&m) {
        let what = (m.engine.clone(), m.id.clone(), None);
        let shared = app.clone();
        let from = w.share.or_else(|| m.share.clone());
        match from {
            Some(id) => {
                let Some(share) = app.shares.find(&id) else {
                    return refuse(
                        StatusCode::NOT_FOUND,
                        "That share is gone. Delete the model and add it again.",
                    );
                };
                Library::go(&app, what, move |job| take(shared, m, share, job));
            }
            None => Library::go(&app, what, move |job| download(shared, m, job)),
        }
    }
    Ok(Json(json!({})))
}

/// Deletes a model from the library. Machines keep their own copies.
pub async fn remove(
    State(app): State<Shared>,
    _: Admin,
    Path((engine, id)): Path<(String, String)>,
) -> Answer<Json<Value>> {
    let library = &app.library;
    library.stop(|k| k.0 == engine && k.1 == id);
    let mut kept = lock(&library.kept);
    let mut next = kept.clone();
    next.retain(|m| !(m.engine == engine && m.id == id));
    let Some(gone) = kept.iter().find(|m| m.engine == engine && m.id == id) else {
        return refuse(StatusCode::NOT_FOUND, "That model is gone already.");
    };
    library.write(&next)?;
    // Another model may use the same file.
    let used: HashSet<&str> = next
        .iter()
        .flat_map(|m| &m.files)
        .map(|f| f.sha256.as_str())
        .collect();
    for f in gone
        .files
        .iter()
        .filter(|f| !used.contains(f.sha256.as_str()))
    {
        let _ = fs::remove_file(library.blob(&f.sha256));
        let _ = fs::remove_file(library.part(&f.sha256));
    }
    *kept = next;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct To {
    machine: String,
}

pub async fn begin_copy(
    State(app): State<Shared>,
    _: Admin,
    Path((engine, id)): Path<(String, String)>,
    Json(to): Json<To>,
) -> Answer<Json<Value>> {
    let Some(m) = app.library.find(&engine, &id) else {
        return refuse(StatusCode::NOT_FOUND, "Nexus doesn't have that model.");
    };
    if !app.library.whole(&m) {
        return refuse(StatusCode::CONFLICT, "It isn't downloaded yet.");
    }
    let machine = machines::machine(&app, &to.machine)?;
    let what = (engine, id, Some(machine.id.clone()));
    let shared = app.clone();
    Library::go(&app, what, move |job| copy(shared, m, machine, job));
    Ok(Json(json!({})))
}

/// Stops a copy. What arrived stays on the machine, for the next time.
pub async fn stop_copy(
    State(app): State<Shared>,
    _: Admin,
    Path((engine, id, machine)): Path<(String, String, String)>,
) -> Json<Value> {
    app.library
        .stop(|k| k.0 == engine && k.1 == id && k.2.as_deref() == Some(&machine));
    Json(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(file: &str, path: &str) -> Model {
        Model {
            engine: "llama".into(),
            engine_name: "llama.cpp".into(),
            id: "a-model".into(),
            name: "A model".into(),
            revision: "abc".into(),
            gib: 3,
            share: None,
            files: vec![Part {
                sha256: file.into(),
                repo: "maker/name".into(),
                revision: "abc".into(),
                path: path.into(),
                github: false,
            }],
        }
    }

    #[test]
    fn a_machine_cant_name_files_outside_the_library() {
        let hash = "a".repeat(64);
        assert!(model(&hash, "folder/file.gguf").sound());
        assert!(!model("../../nexus.json", "file").sound());
        assert!(!model(&hash, "../file").sound());
        assert!(!model(&hash, "a//b").sound());
        let mut bad = model(&hash, "file");
        bad.id = "a/b".into();
        assert!(!bad.sound());
    }

    #[tokio::test]
    async fn a_download_longer_than_the_model_is_cut_off() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut c, _) = listener.accept().await.unwrap();
            let _ = c.read(&mut [0; 2048]).await;
            // No length, and no end.
            let _ = c
                .write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n")
                .await;
            while c.write_all(&[0; 4096]).await.is_ok() {}
        });
        let dir = std::env::temp_dir().join(format!("nexus-endless-{}", std::process::id()));
        let library = Library::open(&dir, address.clone(), address).unwrap();
        let f = model(&"a".repeat(64), "file").files.remove(0);
        let job = Job {
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            failed: Mutex::default(),
            task: Mutex::default(),
        };
        let to = library.blob(&f.sha256);
        let got = fetch(&library, &public().unwrap(), &f, &to, &job, 1 << 20).await;
        assert!(got.unwrap_err().to_string().contains("more arrived"));
        assert!(!to.exists() && !library.part(&f.sha256).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn files_are_asked_of_the_publisher_only() {
        let dir = std::env::temp_dir().join(format!("nexus-library-{}", std::process::id()));
        let library = Library::open(
            &dir,
            "https://hub.example".into(),
            "https://raw.example".into(),
        )
        .unwrap();
        let mut f = model(&"a".repeat(64), "a b?x#y.gguf").files.remove(0);
        f.repo = "@other.example".into();
        let url = library.address(&f).unwrap();
        assert_eq!(url.host_str(), Some("hub.example"));
        assert_eq!(url.path(), "/@other.example/resolve/abc/a%20b%3Fx%23y.gguf");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_share_cant_make_a_model_bigger_than_it_is() {
        let m: Model = serde_json::from_value(json!({
            "engine": "e", "engine_name": "E", "id": "m", "name": "M", "revision": "r", "gib": 3, "files": []
        }))
        .unwrap();
        assert!(m.fits(&[1 << 30, 4 << 30]));
        assert!(!m.fits(&[1 << 30, 5 << 30]));
        assert!(!m.fits(&[u64::MAX, 2]));
    }
}
