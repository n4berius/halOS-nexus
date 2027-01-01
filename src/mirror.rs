//! What a machine on a network without internet gets through Nexus: halOS's updates, the containers
//! of engines and add-ons, and the engine files. It is not a web proxy: only the sources below are
//! passed on, only to a machine of this Nexus that an admin set so, and only for reading.
//!
//! The machine checks everything itself, as if it had downloaded it: the approval of halOS and of
//! each engine file, and the digest of each container. Nexus is trusted with none of that. What has
//! a digest is kept, so that the next machine gets it from here. See halOS's
//! `crates/halosd/src/pool/closed.rs`.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path as FilePath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{Stream, StreamExt};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower::ServiceExt as _;

use crate::store::{hex, lock};
use crate::{Shared, library, tls};

/// The containers halOS and its engines and add-ons are made of. A test compares this with halOS.
const IMAGES: [&str; 12] = [
    "ghcr.io/n4berius/halos",
    "ghcr.io/n4berius/halos-loom",
    "ghcr.io/n4berius/halos-comfyui",
    "ghcr.io/n4berius/halos-bench",
    "ghcr.io/ggml-org/llama.cpp",
    "ghcr.io/peonist-ai/halogen-flash-server",
    "ghcr.io/gufo-org/toolboxes/gufo-runtime",
    "ghcr.io/kindlingai/tessera",
    "ghcr.io/0xshug0/audio.cpp",
    "ghcr.io/leejet/stable-diffusion.cpp",
    "ghcr.io/generality-labs/inspect-eval-bigcodebench",
    "docker.io/vllm/vllm-openai-rocm",
];
/// Connections of machines at a time. One pulls a few layers at once.
const CONNECTIONS: usize = 128;
/// A list of layers, an approval or an engine file.
const LARGEST_TEXT: usize = 8 << 20;
/// A registry's token lasts five minutes or more.
const TOKEN_LASTS: Duration = Duration::from_secs(4 * 60);

pub struct Mirror {
    folder: PathBuf,
    /// Where the registries and halOS's engine files are. Only the tests change these.
    ghcr: String,
    docker: String,
    docker_auth: String,
    engines: String,
    tokens: Mutex<HashMap<String, (Instant, String)>>,
    /// The port machines are told to ask.
    pub port: u16,
}

#[derive(Clone)]
struct Machine(String);

/// One question to a registry.
struct Wanted<'a> {
    registry: &'a str,
    repo: &'a str,
    /// "manifests" or "blobs".
    kind: &'a str,
    /// A tag or a digest.
    name: &'a str,
}

/// "ghcr.io/owner/name/blobs/sha256:..." of the sources that are passed on.
fn wanted(path: &str) -> Option<Wanted<'_>> {
    let (registry, rest) = path.split_once('/')?;
    let (rest, name) = rest.rsplit_once('/')?;
    let (repo, kind) = rest.rsplit_once('/')?;
    let full = format!("{registry}/{repo}");
    if !IMAGES.contains(&full.as_str()) {
        return None;
    }
    let tag = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    let fine = match kind {
        "manifests" => tag || digest(name).is_some(),
        "blobs" => digest(name).is_some(),
        _ => false,
    };
    fine.then_some(Wanted {
        registry,
        repo,
        kind,
        name,
    })
}

/// The hash of "sha256:<hash>".
fn digest(name: &str) -> Option<&str> {
    name.strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// An engine file, its approval, or the list of an engine's versions.
fn engine_file(path: &str) -> bool {
    let plain = |p: &str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.len() <= 100
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    let parts: Vec<&str> = path.split('/').collect();
    let file = |f: &str| f.ends_with(".json") || f.ends_with(".json.sig");
    match parts.as_slice() {
        [f] => plain(f) && file(f),
        ["versions", f] => plain(f) && f.ends_with(".list"),
        ["versions", id, f] => plain(id) && plain(f) && file(f),
        _ => false,
    }
}

impl Mirror {
    pub fn open(data: &FilePath, port: u16) -> Result<Mirror> {
        let folder = data.join("mirror");
        for kind in ["blobs", "manifests", "parts"] {
            fs::create_dir_all(folder.join(kind))
                .with_context(|| format!("can't make {}", folder.display()))?;
        }
        // What was cut off by a restart.
        for old in fs::read_dir(folder.join("parts"))?.flatten() {
            let _ = fs::remove_file(old.path());
        }
        Ok(Mirror {
            folder,
            ghcr: crate::setting("HALOS_NEXUS_GHCR", "https://ghcr.io"),
            docker: crate::setting("HALOS_NEXUS_DOCKER", "https://registry-1.docker.io"),
            docker_auth: crate::setting("HALOS_NEXUS_DOCKER_AUTH", "https://auth.docker.io"),
            engines: crate::setting(
                "HALOS_NEXUS_FEED",
                "https://raw.githubusercontent.com/n4berius/halOS/main/engines",
            ),
            tokens: Mutex::default(),
            port,
        })
    }

    /// Bytes of downloads kept for machines.
    pub fn used(&self) -> u64 {
        let size = |kind: &str| -> u64 {
            fs::read_dir(self.folder.join(kind)).map_or(0, |all| {
                all.flatten()
                    .filter_map(|f| f.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            })
        };
        size("blobs") + size("manifests")
    }

    /// Deletes what is kept. The next machine that asks downloads it again.
    pub fn clear(&self) -> Result<()> {
        for kind in ["blobs", "manifests"] {
            for f in fs::read_dir(self.folder.join(kind))? {
                match fs::remove_file(f?.path()) {
                    Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn base(&self, registry: &str) -> &str {
        match registry {
            "docker.io" => &self.docker,
            _ => &self.ghcr,
        }
    }

    /// An anonymous token to read one of the sources, which are all public.
    async fn token(&self, client: &reqwest::Client, registry: &str, repo: &str) -> Option<String> {
        let full = format!("{registry}/{repo}");
        if let Some((at, token)) = lock(&self.tokens).get(&full)
            && at.elapsed() < TOKEN_LASTS
        {
            return Some(token.clone());
        }
        let (auth, service) = match registry {
            "docker.io" => (self.docker_auth.as_str(), "registry.docker.io"),
            _ => (self.ghcr.as_str(), "ghcr.io"),
        };
        let url = format!("{auth}/token?service={service}&scope=repository:{repo}:pull");
        let r = client.get(url).send().await.ok()?.error_for_status().ok()?;
        let v: serde_json::Value =
            serde_json::from_slice(&crate::machines::small(r).await.ok()?).ok()?;
        let token = v["token"].as_str()?.to_owned();
        lock(&self.tokens).insert(full, (Instant::now(), token.clone()));
        Some(token)
    }
}

fn client() -> Result<reqwest::Client> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Ok(reqwest::Client::builder()
        .user_agent("halos-nexus")
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .build()?)
}

fn no(status: StatusCode) -> Response {
    status.into_response()
}

fn reply(status: StatusCode, kind: &str, length: Option<u64>, body: Body) -> Response {
    let mut r = (status, body).into_response();
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(kind) {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Some(n) = length {
        h.insert(header::CONTENT_LENGTH, n.into());
    }
    r
}

fn with_digest(mut r: Response, name: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(name) {
        r.headers_mut().insert("docker-content-digest", v);
    }
    r
}

/// A file that is kept, sent as it is read.
async fn kept(file: &FilePath, kind: &str, head: bool) -> Option<Response> {
    let f = tokio::fs::File::open(file).await.ok()?;
    let size = f.metadata().await.ok()?.len();
    let body = if head {
        Body::empty()
    } else {
        Body::from_stream(futures_util::stream::unfold(f, |mut f| async move {
            let mut buf = vec![0; 1 << 20];
            match f.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(Bytes::from(buf)), f))
                }
                Err(e) => Some((Err(e), f)),
            }
        }))
    };
    Some(reply(StatusCode::OK, kind, Some(size), body))
}

/// Passes a layer on while writing it down. It is kept only if it is what its digest says.
struct Keeping {
    file: Option<tokio::fs::File>,
    part: PathBuf,
    to: PathBuf,
    hash: Sha256,
    expect: String,
}

impl Keeping {
    async fn add(&mut self, piece: &[u8]) {
        self.hash.update(piece);
        if let Some(f) = self.file.as_mut()
            && f.write_all(piece).await.is_err()
        {
            // The drive is full: the machine still gets it.
            self.file = None;
        }
    }

    /// Whether it was the right file.
    async fn done(mut self) -> bool {
        let right = hex(&std::mem::take(&mut self.hash).finalize()) == self.expect;
        if let Some(mut f) = self.file.take()
            && right
            && f.flush().await.is_ok()
            && f.sync_all().await.is_ok()
        {
            let _ = fs::rename(&self.part, &self.to);
        }
        right
    }
}

impl Drop for Keeping {
    fn drop(&mut self) {
        // Nothing is left there once it was kept.
        let _ = fs::remove_file(&self.part);
    }
}

fn keep_as_it_comes(
    from: impl Stream<Item = reqwest::Result<Bytes>> + Send + 'static,
    keeping: Keeping,
) -> impl Stream<Item = std::io::Result<Bytes>> + Send {
    let from = Box::pin(from);
    futures_util::stream::unfold(Some((from, keeping)), |state| async move {
        let (mut from, mut keeping) = state?;
        match from.next().await {
            Some(Ok(piece)) => {
                keeping.add(&piece).await;
                Some((Ok(piece), Some((from, keeping))))
            }
            Some(Err(e)) => Some((Err(std::io::Error::other(e)), None)),
            None => (!keeping.done().await).then(|| {
                let e = std::io::Error::other("it isn't the file its digest names");
                (Err(e), None)
            }),
        }
    })
}

async fn registry(app: &Shared, head: bool, w: Wanted<'_>, asked: &HeaderMap) -> Result<Response> {
    let mirror = &app.mirror;
    let manifest = w.kind == "manifests";
    if let Some(hash) = digest(w.name) {
        let file = mirror.folder.join(w.kind).join(hash);
        let kind = if manifest {
            fs::read_to_string(mirror.folder.join("manifests").join(format!("{hash}.type")))
                .unwrap_or_default()
        } else {
            "application/octet-stream".into()
        };
        if !kind.is_empty()
            && let Some(r) = kept(&file, &kind, head).await
        {
            return Ok(with_digest(r, w.name));
        }
    }
    let client = client()?;
    let url = format!(
        "{}/v2/{}/{}/{}",
        mirror.base(w.registry),
        w.repo,
        w.kind,
        w.name
    );
    let method = if head { Method::HEAD } else { Method::GET };
    let mut ask = client.request(method, url);
    if let Some(token) = mirror.token(&client, w.registry, w.repo).await {
        ask = ask.bearer_auth(token);
    }
    for value in asked.get_all(header::ACCEPT) {
        ask = ask.header(header::ACCEPT, value);
    }
    let r = ask.send().await?;
    let status = r.status();
    if !status.is_success() {
        // "There is no approval" is an answer too, and the machine has to hear it.
        return Ok(no(status));
    }
    let text = |name: &str| {
        let v = r.headers().get(name).and_then(|v| v.to_str().ok());
        v.unwrap_or_default().to_owned()
    };
    let (kind, said) = (text("content-type"), text("docker-content-digest"));
    let length = text("content-length").parse::<u64>().ok();
    if head {
        return Ok(with_digest(
            reply(status, &kind, length, Body::empty()),
            &said,
        ));
    }
    if manifest {
        let mut all = Vec::new();
        let mut body = r.bytes_stream();
        while let Some(piece) = body.next().await {
            all.extend_from_slice(&piece?);
            anyhow::ensure!(all.len() <= LARGEST_TEXT, "too long a list of layers");
        }
        let hash = hex(&Sha256::digest(&all));
        if let Some(named) = digest(w.name) {
            anyhow::ensure!(named == hash, "it isn't the list its digest names");
        }
        let folder = mirror.folder.join("manifests");
        if fs::write(folder.join(format!("{hash}.type")), &kind).is_ok() {
            let part = mirror.folder.join("parts").join(random()?);
            if fs::write(&part, &all).is_ok() {
                let _ = fs::rename(&part, folder.join(&hash));
            }
        }
        let size = all.len() as u64;
        let r = reply(status, &kind, Some(size), Body::from(all));
        return Ok(with_digest(r, &format!("sha256:{hash}")));
    }
    let hash = digest(w.name).context("a layer has a digest")?;
    let part = mirror.folder.join("parts").join(random()?);
    let room = library::free(&mirror.folder) > length.unwrap_or(0) + library::SPARE;
    let file = if room {
        tokio::fs::File::create(&part).await.ok()
    } else {
        None
    };
    let keeping = Keeping {
        file,
        part,
        to: mirror.folder.join("blobs").join(hash),
        hash: Sha256::new(),
        expect: hash.into(),
    };
    let body = Body::from_stream(keep_as_it_comes(r.bytes_stream(), keeping));
    Ok(with_digest(
        reply(status, "application/octet-stream", length, body),
        w.name,
    ))
}

fn random() -> Result<String> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(hex(&bytes))
}

async fn engine(app: &Shared, head: bool, path: &str) -> Result<Response> {
    let url = format!("{}/{path}", app.mirror.engines);
    let r = client()?.get(url).send().await?;
    let status = r.status();
    if !status.is_success() {
        return Ok(no(status));
    }
    let all = crate::machines::small(r).await?;
    let length = all.len() as u64;
    let body = if head { Body::empty() } else { Body::from(all) };
    Ok(reply(status, "text/plain", Some(length), body))
}

/// Whether an admin set this machine to get its downloads from here.
fn closed(app: &Shared, id: &str) -> bool {
    app.store
        .read(|s| s.machines.iter().any(|m| m.id == id && m.closed))
}

async fn answer(State(app): State<Shared>, req: Request) -> Response {
    let (req, _) = req.into_parts();
    let from = req.extensions.get::<Machine>().map(|m| m.0.clone());
    if !from.is_some_and(|id| closed(&app, &id)) {
        return no(StatusCode::FORBIDDEN);
    }
    let head = req.method == Method::HEAD;
    if !head && req.method != Method::GET {
        return no(StatusCode::METHOD_NOT_ALLOWED);
    }
    let path = req.uri.path();
    let done = if path == "/v2/" {
        return no(StatusCode::OK);
    } else if let Some(w) = path.strip_prefix("/v2/").and_then(wanted) {
        registry(&app, head, w, &req.headers).await
    } else if let Some(file) = path.strip_prefix("/engines/").filter(|f| engine_file(f)) {
        engine(&app, head, file).await
    } else {
        return no(StatusCode::NOT_FOUND);
    };
    done.unwrap_or_else(|e| {
        eprintln!("halos-nexus: {path}: {e:#}");
        no(StatusCode::BAD_GATEWAY)
    })
}

/// Answers machines over TLS. Only one of this Nexus's own gets further than saying hello.
pub async fn serve(app: Shared, l: TcpListener) -> Result<()> {
    let acceptor =
        tokio_rustls::TlsAcceptor::from(Arc::new(tls::server(&crate::machines::identity(&app)?)?));
    let routes = Router::new().fallback(answer).with_state(app.clone());
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let Ok((c, _)): std::io::Result<(_, SocketAddr)> = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let Ok(place) = places.clone().try_acquire_owned() else {
            continue;
        };
        let (app, acceptor, routes) = (app.clone(), acceptor.clone(), routes.clone());
        tokio::spawn(async move {
            let _place = place;
            let hello = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(c));
            let Ok(Ok(io)) = hello.await else {
                return;
            };
            let shown = io.get_ref().1.peer_certificates();
            let Some(id) = shown.and_then(|c| c.first()).map(|c| tls::fingerprint(c)) else {
                return;
            };
            if !closed(&app, &id) {
                return;
            }
            let service = tower::service_fn(move |mut r: hyper::Request<Incoming>| {
                r.extensions_mut().insert(Machine(id.clone()));
                routes.clone().oneshot(r.map(Body::new))
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(60))
                .serve_connection(TokioIo::new(io), TowerToHyperService::new(service))
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_halos_sources_are_passed_on() {
        let hash = "a".repeat(64);
        let blob = format!("ghcr.io/ggml-org/llama.cpp/blobs/sha256:{hash}");
        assert!(wanted(&blob).is_some());
        let w = wanted("ghcr.io/n4berius/halos/manifests/edge").unwrap();
        assert_eq!(
            (w.repo, w.kind, w.name),
            ("n4berius/halos", "manifests", "edge")
        );
        for path in [
            "ghcr.io/someone/else/manifests/latest",
            "quay.io/n4berius/halos/manifests/edge",
            "ghcr.io/n4berius/halos/blobs/edge",
            "ghcr.io/n4berius/halos/tags/list",
            "ghcr.io/n4berius/halos/manifests/..",
            "ghcr.io/n4berius/halos/blobs/uploads/",
        ] {
            assert!(wanted(path).is_none(), "{path}");
        }
        assert!(engine_file("halogen.json.sig") && engine_file("versions/halogen.list"));
        assert!(engine_file("versions/halogen/0.9.json"));
        assert!(!engine_file("../README.md") && !engine_file("versions/../x.json"));
        assert!(!engine_file("a/b.json") && !engine_file(".json"));
    }

    #[tokio::test]
    async fn a_layer_is_kept_only_if_it_is_what_it_says() {
        let dir = std::env::temp_dir().join(format!("nexus-keep-{}", random().unwrap()));
        fs::create_dir_all(&dir).unwrap();
        for (expect, right) in [
            (hex(&Sha256::digest(b"layer")), true),
            ("0".repeat(64), false),
        ] {
            let part = dir.join("part");
            let to = dir.join(&expect);
            let keeping = Keeping {
                file: Some(tokio::fs::File::create(&part).await.unwrap()),
                part: part.clone(),
                to: to.clone(),
                hash: Sha256::new(),
                expect,
            };
            let from = futures_util::stream::iter([Ok(Bytes::from_static(b"layer"))]);
            let all: Vec<_> = keep_as_it_comes(from, keeping).collect().await;
            assert_eq!(all.iter().all(|p| p.is_ok()), right);
            assert_eq!(to.exists(), right);
            assert!(!part.exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
