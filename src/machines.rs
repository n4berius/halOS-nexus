//! The machines that are connected: pairing, looking at them, and what an admin may ask of them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::Admin;
use crate::store::{Machine, hex, lock, now};
use crate::tls::{self, Identity, Pin};
use crate::{Answer, App, Fail, Shared, code, refuse};

/// Where a halOS machine listens for whoever manages it.
const PORT: u16 = 8737;
/// What this side of halOS's link speaks.
const PROTOCOL: u32 = 1;
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// The most a machine may answer to a question.
const LARGEST_ANSWER: usize = 4 << 20;
const MOST: usize = 64;
const NAME_HEADER: &str = "x-halos-name";

/// What a machine says about itself.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub protocol: u32,
    pub version: String,
    pub hostname: String,
    pub engine: Option<String>,
    pub model_name: String,
    pub state: String,
    pub watts: Option<f64>,
    /// It goes on serving its own people while connected. Older halOS doesn't.
    pub shared: bool,
    pub memory_used: Option<f64>,
    pub memory_total: Option<f64>,
    pub gpu_busy: Option<f64>,
    pub temp_c: Option<f64>,
    pub tokens_per_s: Option<f64>,
    /// Nexus passes on what it downloads.
    pub closed: bool,
}

impl Status {
    /// Whether requests for its model can go to it.
    pub fn serves(&self) -> bool {
        self.protocol == PROTOCOL
            && !self.model_name.is_empty()
            && matches!(self.state.as_str(), "running" | "asleep" | "starting")
    }

    /// A machine is trusted with prompts, but not to fill this one's memory with its words.
    fn cleaned(mut self) -> Status {
        let short =
            |t: &str| -> String { t.chars().filter(|c| !c.is_control()).take(200).collect() };
        for text in [
            &mut self.version,
            &mut self.hostname,
            &mut self.model_name,
            &mut self.state,
        ] {
            *text = short(text);
        }
        self.engine = self.engine.map(|e| short(&e));
        self
    }
}

#[derive(Default)]
pub struct Machines {
    clients: Mutex<HashMap<String, reqwest::Client>>,
    /// By id, what each said the last time, and whether it answered then.
    seen: Mutex<HashMap<String, (bool, Status)>>,
}

impl Machines {
    /// The status of one that answered the last time.
    pub fn online(&self, id: &str) -> Option<Status> {
        let seen = lock(&self.seen);
        seen.get(id).filter(|s| s.0).map(|s| s.1.clone())
    }

    fn last(&self, id: &str) -> Option<Status> {
        lock(&self.seen).get(id).map(|s| s.1.clone())
    }
}

pub fn identity(app: &App) -> Result<Identity> {
    if let Some(i) = app.store.read(|s| s.identity.clone()) {
        return Ok(i);
    }
    let new = Identity::new()?;
    app.store.change(|s| s.identity.get_or_insert(new).clone())
}

pub fn client(app: &App, id: &str) -> Result<reqwest::Client> {
    if let Some(c) = lock(&app.machines.clients).get(id) {
        return Ok(c.clone());
    }
    let c = tls::client(&identity(app)?, Pin::to(id))?;
    lock(&app.machines.clients).insert(id.into(), c.clone());
    Ok(c)
}

pub fn base(address: &str) -> String {
    format!("https://{address}")
}

/// "host" or "host:port" as somebody typed it, as host and port.
fn address(typed: &str) -> Option<String> {
    let t = typed.trim();
    let t = t
        .strip_prefix("http://")
        .or_else(|| t.strip_prefix("https://"))
        .unwrap_or(t)
        .trim_end_matches('/');
    let fine = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
    if t.is_empty() || t.len() > 253 || !t.chars().all(fine) {
        return None;
    }
    // A bare IPv6 address.
    if t.matches(':').count() > 1 && !t.starts_with('[') {
        return Some(format!("[{t}]:{PORT}"));
    }
    let port = t.rsplit_once(':').filter(|(_, p)| !p.ends_with(']'));
    Some(match port {
        Some((_, p)) => {
            p.parse::<u16>().ok()?;
            t.into()
        }
        None => format!("{t}:{PORT}"),
    })
}

/// A name, as far as it may be shown and written down.
fn tidy_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
        .take(63)
        .collect()
}

pub async fn small(mut r: reqwest::Response) -> Result<Vec<u8>> {
    let mut all = Vec::new();
    while let Some(part) = r.chunk().await? {
        anyhow::ensure!(
            all.len() + part.len() <= LARGEST_ANSWER,
            "too long an answer"
        );
        all.extend_from_slice(&part);
    }
    Ok(all)
}

async fn ask_status(client: &reqwest::Client, m: &Machine) -> Result<Status> {
    let r = client
        .get(format!("{}/link/status", base(&m.address)))
        .header(NAME_HEADER, &m.told)
        .timeout(Duration::from_secs(4))
        .send()
        .await?
        .error_for_status()?;
    Ok(serde_json::from_slice::<Status>(&small(r).await?)?.cleaned())
}

async fn look_at(app: Shared, m: Machine) {
    let Ok(client) = client(&app, &m.id) else {
        return;
    };
    let found = ask_status(&client, &m).await.ok();
    // Not one that was removed meanwhile.
    if !app.store.read(|s| s.machines.iter().any(|o| o.id == m.id)) {
        return;
    }
    let name = found.as_ref().map(|s| tidy_name(&s.hostname));
    {
        let mut seen = lock(&app.machines.seen);
        let s = seen.entry(m.id.clone()).or_default();
        s.0 = found.is_some();
        if let Some(found) = found {
            s.1 = found;
        }
    }
    if let Some(name) = name.filter(|n| !n.is_empty() && *n != m.name) {
        let renamed = app.store.change(|s| {
            for old in s.machines.iter_mut().filter(|o| o.id == m.id) {
                old.name = name.clone();
            }
        });
        if let Err(e) = renamed {
            eprintln!("halos-nexus: can't write down a machine's new name: {e:#}");
        }
    }
}

/// Looks at every machine again and again.
pub async fn watch(app: Shared) {
    let mut saved = now();
    loop {
        let machines = app.store.read(|s| s.machines.clone());
        let looks = machines.into_iter().map(|m| look_at(app.clone(), m));
        futures_util::future::join_all(looks).await;
        if now() >= saved + 30 {
            saved = now();
            if let Err(e) = app.store.save() {
                eprintln!("halos-nexus: can't save: {e:#}");
            }
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

fn shown(app: &App) -> Value {
    let machines = app.store.read(|s| s.machines.clone());
    machines
        .iter()
        .map(|m| {
            let online = app.machines.online(&m.id);
            let last = app.machines.last(&m.id);
            json!({
                "id": m.id, "name": m.name, "address": m.address,
                "online": online.is_some(),
                "needs_update": online.as_ref().is_some_and(|s| s.protocol != PROTOCOL),
                "busy": app.proxy.going(&m.id),
                "closed": m.closed,
                "status": online.or(last),
            })
        })
        .collect()
}

pub async fn list(State(app): State<Shared>, _: Admin) -> Json<Value> {
    Json(shown(&app))
}

#[derive(Deserialize)]
pub struct Add {
    address: String,
    code: String,
}

/// What the machine is told this Nexus is called: `HALOS_NEXUS_NAME`, else the name in the
/// address the admin's browser used.
fn my_name(headers: &HeaderMap) -> String {
    let set = std::env::var("HALOS_NEXUS_NAME").ok();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let host = host.map(|h| h.rsplit_once(':').map_or(h, |(h, _)| h));
    let name = tidy_name(&set.unwrap_or_else(|| host.unwrap_or_default().into()));
    if name.is_empty() {
        "nexus".into()
    } else {
        name
    }
}

/// The lead's half of halOS's pairing, with a word that this is Nexus. See code.rs.
async fn pair(app: &App, address: &str, typed: &str, told: &str) -> Answer<Machine> {
    let me = identity(app)?;
    let pin = Arc::new(Pin::default());
    let client = tls::client(&me, pin.clone())?;
    let post = async |path: &str, body: Value| -> Answer<Value> {
        let sent = client
            .post(format!("{}{path}", base(address)))
            .timeout(Duration::from_secs(15))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await;
        let r = sent.map_err(|_| {
            Fail(
                StatusCode::BAD_GATEWAY,
                "No machine that waits to be connected answers there. Check the address, and that \
                 its page still shows a code."
                    .into(),
            )
        })?;
        let status = r.status();
        let v: Value = serde_json::from_slice(&small(r).await?).unwrap_or_default();
        if !status.is_success() {
            let why = v["error"].as_str().unwrap_or("It refused.");
            return refuse(
                StatusCode::BAD_REQUEST,
                why.chars().take(200).collect::<String>(),
            );
        }
        Ok(v)
    };
    let wrong = || {
        Fail(
            StatusCode::BAD_REQUEST,
            "That code isn't right. Or the machine's halOS is older than Nexus needs: update it."
                .into(),
        )
    };
    let (state, message) = code::lead(typed);
    let v = post(
        "/pair/start",
        json!({ "message": hex(&message), "name": told, "nexus": true }),
    )
    .await?;
    let theirs = v["message"]
        .as_str()
        .and_then(code::unhex)
        .ok_or_else(wrong)?;
    let key = state.finish(&theirs).map_err(|_| wrong())?;
    let theirs = pin.seen().context("no certificate seen")?;
    let mine = me.fingerprint();
    let v = post(
        "/pair/finish",
        json!({ "proof": code::proof(&key, "nexus", &mine, &theirs) }),
    )
    .await?;
    let expected = code::proof(&key, "worker", &mine, &theirs);
    // Both are hex of one length, and a wrong one ends the pairing.
    if v["proof"].as_str() != Some(expected.as_str()) {
        return Err(wrong());
    }
    Ok(Machine {
        id: theirs,
        name: tidy_name(v["name"].as_str().unwrap_or("machine")),
        address: address.into(),
        told: told.into(),
        closed: false,
    })
}

pub async fn add(
    State(app): State<Shared>,
    _: Admin,
    headers: HeaderMap,
    Json(b): Json<Add>,
) -> Answer<Json<Value>> {
    if app.store.read(|s| s.machines.len()) >= MOST {
        return refuse(StatusCode::CONFLICT, "Remove a machine first.");
    }
    let Some(address) = address(&b.address) else {
        return refuse(StatusCode::BAD_REQUEST, "Give the machine's address.");
    };
    let typed: String = b.code.chars().filter(char::is_ascii_digit).collect();
    if typed.len() != 6 {
        return refuse(StatusCode::BAD_REQUEST, "The code has six digits.");
    }
    let machine = pair(&app, &address, &typed, &my_name(&headers)).await?;
    app.store.change(|s| {
        s.machines.retain(|m| m.id != machine.id);
        s.machines.push(machine.clone());
    })?;
    look_at(app.clone(), machine).await;
    Ok(Json(shown(&app)))
}

pub fn machine(app: &App, id: &str) -> Answer<Machine> {
    match app
        .store
        .read(|s| s.machines.iter().find(|m| m.id == id).cloned())
    {
        Some(m) => Ok(m),
        None => refuse(StatusCode::NOT_FOUND, "There is no such machine."),
    }
}

#[derive(Deserialize)]
pub struct At {
    address: String,
}

/// A machine has a new address. It is taken only if the same machine answers there.
pub async fn change(
    State(app): State<Shared>,
    _: Admin,
    Path(id): Path<String>,
    Json(b): Json<At>,
) -> Answer<Json<Value>> {
    let mut m = machine(&app, &id)?;
    let Some(to) = address(&b.address) else {
        return refuse(StatusCode::BAD_REQUEST, "Give the machine's address.");
    };
    m.address = to.clone();
    if ask_status(&client(&app, &id)?, &m).await.is_err() {
        return refuse(
            StatusCode::BAD_REQUEST,
            "That machine doesn't answer there.",
        );
    }
    app.store.change(|s| {
        for old in s.machines.iter_mut().filter(|o| o.id == id) {
            old.address = to.clone();
        }
    })?;
    look_at(app.clone(), m).await;
    Ok(Json(shown(&app)))
}

#[derive(Deserialize)]
pub struct Closed {
    on: bool,
}

/// Sets whether a machine gets its downloads from Nexus. The machine is told first, so that what
/// Nexus shows is what it does.
pub async fn set_closed(
    State(app): State<Shared>,
    _: Admin,
    Path(id): Path<String>,
    Json(b): Json<Closed>,
) -> Answer<Json<Value>> {
    let m = machine(&app, &id)?;
    let keep = |on: bool| {
        app.store.change(|s| {
            for old in s.machines.iter_mut().filter(|o| o.id == id) {
                old.closed = on;
            }
        })
    };
    // Before it is told, so that its first question is answered.
    keep(b.on)?;
    let sent = client(&app, &id)?
        .put(format!("{}/link/closed", base(&m.address)))
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({ "port": b.on.then_some(app.mirror.port) }).to_string())
        .timeout(Duration::from_secs(15))
        .send()
        .await;
    let why = match sent {
        Ok(r) if r.status().is_success() => None,
        Ok(r) if r.status() == StatusCode::NOT_FOUND => {
            Some("Update its halOS first, while it still reaches the internet.")
        }
        Ok(_) => Some("The machine refused."),
        Err(_) => Some("The machine doesn't answer."),
    };
    if let Some(why) = why {
        keep(m.closed)?;
        return refuse(StatusCode::BAD_GATEWAY, why);
    }
    look_at(app.clone(), machine(&app, &id)?).await;
    Ok(Json(shown(&app)))
}

/// Lets a machine go. It is told, if it listens; if not, its own page can disconnect.
pub async fn remove(
    State(app): State<Shared>,
    _: Admin,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    let m = machine(&app, &id)?;
    let told = client(&app, &id)?
        .post(format!("{}/link/leave", base(&m.address)))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .is_ok_and(|a| a.status().is_success());
    app.store.change(|s| s.machines.retain(|o| o.id != id))?;
    lock(&app.machines.seen).remove(&id);
    lock(&app.machines.clients).remove(&id);
    Ok(Json(json!({ "told": told })))
}

/// What Nexus asks of a machine's own API. The machine has its own list of what it allows.
fn allowed(method: &Method, path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let plain = |p: &&str| {
        !p.is_empty()
            && *p != "."
            && *p != ".."
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    parts.iter().all(plain)
        && matches!(
            (method.as_str(), parts.as_slice()),
            (
                "GET",
                ["models" | "jobs" | "updates" | "engines" | "logs" | "self-test"]
                    | ["models", "terms"]
                    | ["logs", "report"]
                    | ["engines", _]
                    | ["engines", _, "uninstall"]
            ) | ("PUT", ["engines", _, "config"])
                | (
                    "POST",
                    [
                        "engines",
                        _,
                        "use"
                            | "start"
                            | "stop"
                            | "restart"
                            | "go-back"
                            | "estimate"
                            | "install"
                            | "uninstall"
                    ] | ["alerts", _, "dismiss"]
                        | ["self-test"]
                        | ["models", "download" | "accept" | "check"]
                        | ["models", _, "update" | "back"]
                        | ["jobs", _, "pause" | "resume" | "cancel"]
                        | ["updates", "check"]
                        | ["updates", _, "install" | "back" | "cancel"]
                        | ["system", "power"]
                )
                | (
                    "DELETE",
                    ["models", _] | ["logs"] | ["engines", _, "install"]
                )
        )
}

pub async fn command(
    State(app): State<Shared>,
    _: Admin,
    Path((id, path)): Path<(String, String)>,
    method: Method,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Answer<Response> {
    let m = machine(&app, &id)?;
    if !allowed(&method, &path) {
        return refuse(
            StatusCode::NOT_FOUND,
            "Nexus doesn't ask a machine for that.",
        );
    }
    if body.len() > 64 << 10 {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "That is too much to send.");
    }
    let mut ask = client(&app, &id)?
        .request(
            method.clone(),
            // Only the terms of a model and the logs are asked for with a question.
            match query.filter(|_| path == "models/terms" || path == "logs") {
                Some(q) => format!("{}/api/{path}?{q}", base(&m.address)),
                None => format!("{}/api/{path}", base(&m.address)),
            },
        )
        .timeout(Duration::from_secs(60));
    if method != Method::GET {
        ask = ask
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
    }
    let off = |_| {
        Fail(
            StatusCode::BAD_GATEWAY,
            format!("{} doesn't answer.", m.name),
        )
    };
    let off_text = |name: &str| Fail(StatusCode::BAD_GATEWAY, format!("{name} sent no report."));
    let r = ask.send().await.map_err(off)?;
    let status = r.status();
    // The report is a file of text, for a person to look through and pass on.
    if path == "logs/report" && status.is_success() {
        let text = small(r).await.map_err(|_| off_text(&m.name))?;
        let headers = [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"halos-report.txt\"",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ];
        return Ok((headers, String::from_utf8_lossy(&text).into_owned()).into_response());
    }
    // Read and written again: nothing but data gets to the page.
    let v: Value = serde_json::from_slice(&small(r).await?).unwrap_or_default();
    // Its sign-in trouble isn't Nexus's: a 401 would sign this browser out.
    let status = match status {
        StatusCode::UNAUTHORIZED => StatusCode::BAD_GATEWAY,
        s => s,
    };
    Ok((status, Json(v)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_a_host_and_maybe_a_port() {
        for (typed, is) in [
            ("halos.local", "halos.local:8737"),
            (" http://192.168.1.20/ ", "192.168.1.20:8737"),
            ("192.168.1.20:9000", "192.168.1.20:9000"),
            ("fd00::2", "[fd00::2]:8737"),
        ] {
            assert_eq!(address(typed).as_deref(), Some(is), "{typed}");
        }
        for typed in ["", "a/b", "me@host", "host:99999", "a b", "host?x"] {
            assert_eq!(address(typed), None, "{typed}");
        }
    }

    #[test]
    fn only_what_is_listed_is_asked_of_a_machine() {
        assert!(allowed(&Method::GET, "models"));
        assert!(allowed(&Method::POST, "engines/halogen/use"));
        assert!(allowed(&Method::POST, "updates/halos/install"));
        assert!(allowed(&Method::DELETE, "models/abc"));
        assert!(allowed(&Method::PUT, "engines/halogen/config"));
        assert!(allowed(&Method::GET, "logs/report"));
        for (method, path) in [
            (Method::GET, "ssh"),
            (Method::POST, "engines/../use"),
            (Method::PUT, "engines/halogen/saves"),
            (Method::POST, "keys"),
        ] {
            assert!(!allowed(&method, path), "{path}");
        }
    }
}
