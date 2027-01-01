//! Signing in to the web page, and the keys apps use.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use argon2::Argon2;
use axum::Json;
use axum::extract::{ConnectInfo, FromRequestParts, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::SocketAddr;
use tokio::sync::Semaphore;

use crate::store::{self, Key, Role, User, lock, now, random_hex, sha};
use crate::{Answer, App, Fail, Shared, refuse};

const COOKIE: &str = "nexus_session";
const SESSION: Duration = Duration::from_secs(30 * 86400);
const SHORTEST: usize = 8;
pub const MOST_USERS: usize = 200;
pub const MOST_KEYS: usize = 50;
/// Wrong passwords of one address, and of all, within `TRIES_FOR`.
const TRIES: (u32, u32) = (10, 100);
const TRIES_FOR: Duration = Duration::from_secs(10 * 60);

pub struct Auth {
    /// By the hash of the cookie. A restart signs everybody out.
    sessions: Mutex<HashMap<String, (String, Instant)>>,
    wrong: Mutex<(Instant, HashMap<IpAddr, u32>, u32)>,
    /// Passwords are costly to check on purpose, so only a few at a time.
    hashing: Semaphore,
    /// Asked for once, to make the first admin.
    pub setup_code: String,
    /// The reverse proxy whose word on a visitor's address counts.
    proxy: Option<IpAddr>,
}

impl Auth {
    pub fn new(proxy: Option<IpAddr>) -> anyhow::Result<Auth> {
        Ok(Auth {
            sessions: Mutex::default(),
            wrong: Mutex::new((Instant::now(), HashMap::new(), 0)),
            hashing: Semaphore::new(2),
            setup_code: random_hex(4)?,
            proxy,
        })
    }
}

async fn hash(app: &App, password: String, salt: String) -> Answer<String> {
    let _turn = app
        .auth
        .hashing
        .acquire()
        .await
        .map_err(anyhow::Error::from)?;
    let done = tokio::task::spawn_blocking(move || {
        let mut out = [0u8; 32];
        Argon2::default()
            .hash_password_into(password.as_bytes(), salt.as_bytes(), &mut out)
            .map_err(|e| anyhow::anyhow!("the password can't be hashed: {e}"))?;
        Ok::<_, anyhow::Error>(store::hex(&out))
    });
    Ok(done.await.map_err(anyhow::Error::from)??)
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// "." and ".." can't be part of an address, so such a user couldn't be removed.
pub fn only_dots(name: &str) -> bool {
    name.chars().all(|c| c == '.')
}

fn checked_name(name: &str) -> Answer<String> {
    let name = name.trim().to_lowercase();
    let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c);
    if only_dots(&name) || name.len() > 32 || !name.chars().all(fine) {
        return refuse(
            StatusCode::BAD_REQUEST,
            "A name has letters, digits, dots, dashes and underscores, up to 32 of them.",
        );
    }
    Ok(name)
}

fn checked_password(password: &str) -> Answer<()> {
    if password.chars().count() < SHORTEST || password.len() > 500 {
        return refuse(
            StatusCode::BAD_REQUEST,
            "A password has at least 8 characters.",
        );
    }
    Ok(())
}

async fn new_user(app: &App, password: &str, role: Role) -> Answer<User> {
    checked_password(password)?;
    let salt = random_hex(16)?;
    Ok(User {
        role,
        hash: hash(app, password.into(), salt.clone()).await?,
        salt,
        created: now(),
    })
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// Who is signed in on the web page.
pub struct Someone {
    pub name: String,
    pub role: Role,
}

fn signed_in(app: &App, headers: &HeaderMap) -> Option<Someone> {
    let id = sha(cookie(headers)?);
    let name = {
        let sessions = lock(&app.auth.sessions);
        let (name, until) = sessions.get(&id)?;
        (*until > Instant::now()).then(|| name.clone())?
    };
    let role = app.store.read(|s| s.users.get(&name).map(|u| u.role))?;
    Some(Someone { name, role })
}

impl FromRequestParts<Shared> for Someone {
    type Rejection = Fail;
    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, Fail> {
        signed_in(app, &parts.headers)
            .ok_or_else(|| Fail(StatusCode::UNAUTHORIZED, "Sign in first.".into()))
    }
}

/// Only an admin gets through.
pub struct Admin;

impl FromRequestParts<Shared> for Admin {
    type Rejection = Fail;
    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, Fail> {
        if Someone::from_request_parts(parts, app).await?.role != Role::Admin {
            return refuse(StatusCode::FORBIDDEN, "Only an admin can do that.");
        }
        Ok(Admin)
    }
}

/// The cookie of a new sign-in.
fn start(app: &App, name: &str, headers: &HeaderMap) -> Answer<HeaderValue> {
    let token = random_hex(32)?;
    let mut sessions = lock(&app.auth.sessions);
    sessions.retain(|_, (_, until)| *until > Instant::now());
    if sessions.len() >= 10_000 {
        sessions.clear();
    }
    sessions.insert(sha(&token), (name.into(), Instant::now() + SESSION));
    // Behind a reverse proxy that does https.
    let https = headers
        .get("x-forwarded-proto")
        .is_some_and(|v| v == "https");
    let secure = if https { "; Secure" } else { "" };
    let text = format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{secure}",
        SESSION.as_secs()
    );
    Ok(HeaderValue::from_str(&text).map_err(anyhow::Error::from)?)
}

fn forget(app: &App, name: &str) {
    lock(&app.auth.sessions).retain(|_, (n, _)| n != name);
}

fn with_cookie(c: HeaderValue) -> Response {
    ([(header::SET_COOKIE, c)], Json(json!({}))).into_response()
}

pub async fn session(State(app): State<Shared>, headers: HeaderMap) -> Json<Value> {
    let setup = app.store.read(|s| s.users.is_empty());
    let user = signed_in(&app, &headers).map(|u| json!({ "name": u.name, "role": u.role }));
    Json(json!({ "setup": setup, "user": user, "version": env!("CARGO_PKG_VERSION") }))
}

#[derive(Deserialize)]
pub struct Sign {
    name: String,
    password: String,
}

#[derive(Deserialize)]
pub struct Setup {
    /// What Nexus wrote in its log when it started, so that nobody else gets there first.
    code: String,
    name: String,
    password: String,
}

/// Who a request comes from. Behind the one reverse proxy that was named, the address that the
/// proxy added; from anyone else a header like that means nothing.
fn visitor(app: &App, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    if app.auth.proxy != Some(peer) {
        return peer;
    }
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(peer)
}

/// The first visitor who has the setup code makes the first admin.
pub async fn setup(
    State(app): State<Shared>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<Setup>,
) -> Answer<Response> {
    let taken = || refuse(StatusCode::CONFLICT, "This Nexus has its admin already.");
    if !app.store.read(|s| s.users.is_empty()) {
        return taken();
    }
    let from = visitor(&app, from.ip(), &headers);
    if too_many(&app, from) {
        return refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many wrong tries. Wait ten minutes.",
        );
    }
    if !same(b.code.trim(), &app.auth.setup_code) {
        return refuse(
            StatusCode::FORBIDDEN,
            "That setup code isn't right. It is in the log of Nexus.",
        );
    }
    took_back(&app, from);
    let name = checked_name(&b.name)?;
    let user = new_user(&app, &b.password, Role::Admin).await?;
    let first = app.store.change(|s| {
        let first = s.users.is_empty();
        if first {
            s.users.insert(name.clone(), user);
        }
        first
    })?;
    if !first {
        return taken();
    }
    Ok(with_cookie(start(&app, &name, &headers)?))
}

/// Counts a try, and says whether there were too many. A try counts before the password is
/// checked, so that many at once count too.
fn too_many(app: &App, from: IpAddr) -> bool {
    let mut w = lock(&app.auth.wrong);
    if w.0.elapsed() > TRIES_FOR {
        *w = (Instant::now(), HashMap::new(), 0);
    }
    let one = w.1.entry(from).or_default();
    *one += 1;
    // Beyond its own limit a device doesn't count for all: else one could lock everybody out.
    if *one > TRIES.0 {
        return true;
    }
    w.2 += 1;
    w.2 > TRIES.1
}

fn took_back(app: &App, from: IpAddr) {
    let mut w = lock(&app.auth.wrong);
    if let Some(n) = w.1.get_mut(&from) {
        *n = n.saturating_sub(1);
    }
    w.2 = w.2.saturating_sub(1);
}

async fn right(app: &App, from: IpAddr, name: &str, password: String) -> Answer<()> {
    if too_many(app, from) {
        return refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many wrong passwords. Wait ten minutes.",
        );
    }
    let user = app.store.read(|s| s.users.get(name).cloned());
    // An unknown name takes as long as a wrong password.
    let salt = user.as_ref().map_or("no such person", |u| &u.salt);
    let got = hash(app, password, salt.into()).await?;
    if !user.is_some_and(|u| same(&got, &u.hash)) {
        return refuse(StatusCode::FORBIDDEN, "That name or password isn't right.");
    }
    took_back(app, from);
    Ok(())
}

pub async fn login(
    State(app): State<Shared>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<Sign>,
) -> Answer<Response> {
    let name = b.name.trim().to_lowercase();
    right(&app, visitor(&app, from.ip(), &headers), &name, b.password).await?;
    Ok(with_cookie(start(&app, &name, &headers)?))
}

pub async fn logout(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if let Some(c) = cookie(&headers) {
        lock(&app.auth.sessions).remove(&sha(c));
    }
    let gone = HeaderValue::from_static("nexus_session=; Path=/; HttpOnly; Max-Age=0");
    with_cookie(gone)
}

#[derive(Deserialize)]
pub struct NewPassword {
    old: String,
    new: String,
}

pub async fn password(
    State(app): State<Shared>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    me: Someone,
    headers: HeaderMap,
    Json(b): Json<NewPassword>,
) -> Answer<Response> {
    right(&app, visitor(&app, from.ip(), &headers), &me.name, b.old).await?;
    let user = new_user(&app, &b.new, me.role).await?;
    app.store.change(|s| {
        if let Some(u) = s.users.get_mut(&me.name) {
            *u = user;
        }
    })?;
    forget(&app, &me.name);
    Ok(with_cookie(start(&app, &me.name, &headers)?))
}

pub async fn users(State(app): State<Shared>, _: Admin) -> Json<Value> {
    Json(app.store.read(|s| {
        s.users
            .iter()
            .map(|(name, u)| json!({ "name": name, "role": u.role, "created": u.created }))
            .collect()
    }))
}

#[derive(Deserialize)]
pub struct Add {
    name: String,
    password: String,
    role: Role,
}

pub async fn add_user(
    State(app): State<Shared>,
    _: Admin,
    Json(b): Json<Add>,
) -> Answer<Json<Value>> {
    let name = checked_name(&b.name)?;
    let user = new_user(&app, &b.password, b.role).await?;
    let added = app.store.change(|s| {
        let room = s.users.len() < MOST_USERS && !s.users.contains_key(&name);
        if room {
            s.users.insert(name.clone(), user);
        }
        room
    })?;
    if !added {
        return refuse(StatusCode::CONFLICT, "That name is taken.");
    }
    Ok(Json(json!({})))
}

pub async fn remove_user(
    State(app): State<Shared>,
    me: Someone,
    _: Admin,
    Path(name): Path<String>,
) -> Answer<Json<Value>> {
    if name == me.name {
        return refuse(StatusCode::CONFLICT, "You can't remove yourself.");
    }
    app.store.change(|s| {
        s.users.remove(&name);
        s.keys.retain(|k| k.owner != name);
    })?;
    forget(&app, &name);
    Ok(Json(json!({})))
}

/// One's own keys. An admin sees everybody's.
pub async fn keys(State(app): State<Shared>, me: Someone) -> Json<Value> {
    Json(app.store.read(|s| {
        s.keys
            .iter()
            .filter(|k| me.role == Role::Admin || k.owner == me.name)
            .map(|k| {
                json!({ "id": k.id, "name": k.name, "owner": k.owner, "hint": k.hint,
                        "created": k.created, "expires": k.expires, "last_used": k.last_used, "requests": k.requests })
            })
            .collect()
    }))
}

#[derive(Deserialize)]
pub struct NewKey {
    name: String,
}

pub async fn add_key(
    State(app): State<Shared>,
    me: Someone,
    Json(b): Json<NewKey>,
) -> Answer<Json<Value>> {
    let name: String = b.name.trim().chars().take(60).collect();
    if name.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "Give the key a name.");
    }
    let secret = format!("nex_{}", random_hex(24)?);
    let key = Key {
        id: random_hex(8)?,
        name,
        owner: me.name.clone(),
        hint: secret[secret.len() - 4..].into(),
        hash: sha(&secret),
        created: now(),
        expires: None,
        last_used: None,
        requests: 0,
    };
    let added = app.store.change(|s| {
        let room = s.keys.iter().filter(|k| k.owner == me.name).count() < MOST_KEYS
            && s.users.contains_key(&me.name);
        if room {
            s.keys.push(key);
        }
        room
    })?;
    if !added {
        return refuse(StatusCode::CONFLICT, "Delete a key first.");
    }
    Ok(Json(json!({ "secret": secret })))
}

pub async fn remove_key(
    State(app): State<Shared>,
    me: Someone,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    app.store.change(|s| {
        s.keys
            .retain(|k| k.id != id || (me.role != Role::Admin && k.owner != me.name));
    })?;
    Ok(Json(json!({})))
}

/// The id of the key a request for a model came with.
pub fn key_of(app: &Arc<App>, headers: &HeaderMap) -> Option<String> {
    let text = |n: &str| headers.get(n).and_then(|v| v.to_str().ok());
    let secret = text("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| text("x-api-key"))?
        .trim();
    let hash = sha(secret);
    app.store.read(|s| {
        s.keys
            .iter()
            .find(|k| {
                k.hash == hash
                    && k.expires.is_none_or(|t| t > now())
                    && s.users.contains_key(&k.owner)
            })
            .map(|k| k.id.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_device_can_not_lock_everybody_out() {
        let dir = std::env::temp_dir().join(format!("nexus-tries-{}", std::process::id()));
        let app = App {
            store: crate::store::Store::open(dir.clone()).unwrap(),
            auth: Auth::new(None).unwrap(),
            machines: Default::default(),
            proxy: Default::default(),
            shown: Default::default(),
            library: crate::library::Library::open(&dir, String::new(), String::new()).unwrap(),
            shares: crate::shares::Shares::open(&dir).unwrap(),
            mirror: crate::mirror::Mirror::open(&dir, 8741).unwrap(),
        };
        let one: IpAddr = "192.0.2.1".parse().unwrap();
        for _ in 0..500 {
            too_many(&app, one);
        }
        assert!(too_many(&app, one));
        assert!(!too_many(&app, "192.0.2.2".parse().unwrap()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_the_named_proxy_says_who_a_visitor_is() {
        let dir = std::env::temp_dir().join(format!("nexus-proxy-{}", std::process::id()));
        let proxy: IpAddr = "192.0.2.9".parse().unwrap();
        let app = App {
            store: crate::store::Store::open(dir.clone()).unwrap(),
            auth: Auth::new(Some(proxy)).unwrap(),
            machines: Default::default(),
            proxy: Default::default(),
            shown: Default::default(),
            library: crate::library::Library::open(&dir, String::new(), String::new()).unwrap(),
            shares: crate::shares::Shares::open(&dir).unwrap(),
            mirror: crate::mirror::Mirror::open(&dir, 8741).unwrap(),
        };
        let mut headers = HeaderMap::new();
        let said = "10.0.0.1, 198.51.100.7".parse().unwrap();
        headers.insert("x-forwarded-for", said);
        let other: IpAddr = "192.0.2.1".parse().unwrap();
        assert_eq!(visitor(&app, other, &headers), other);
        let added: IpAddr = "198.51.100.7".parse().unwrap();
        assert_eq!(visitor(&app, proxy, &headers), added);
        let _ = std::fs::remove_dir_all(dir);
    }
}
