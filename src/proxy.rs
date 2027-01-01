//! One address for apps: a request goes to a machine that runs the model it names.

use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::store::{Machine, lock, now};
use crate::{Shared, auth, machines};

/// The largest request, with its pictures.
pub const LARGEST: usize = 32 << 20;
/// Requests at once, so that large ones can't fill the memory.
const AT_ONCE: usize = 64;
/// Conversations remembered. When full, all are forgotten.
const REMEMBERED: usize = 4000;
/// What of a request's headers goes on to the machine. Never the key or a cookie.
const GOES_ON: [&str; 5] = [
    "content-type",
    "accept",
    "user-agent",
    "anthropic-version",
    "anthropic-beta",
];

pub struct Proxy {
    going: Mutex<HashMap<String, usize>>,
    /// Which machine had a conversation, which still holds it in its cache.
    chats: Mutex<HashMap<u64, String>>,
    room: Semaphore,
}

impl Default for Proxy {
    fn default() -> Proxy {
        Proxy {
            going: Mutex::default(),
            chats: Mutex::default(),
            room: Semaphore::new(AT_ONCE),
        }
    }
}

impl Proxy {
    pub fn going(&self, machine: &str) -> usize {
        lock(&self.going).get(machine).copied().unwrap_or(0)
    }

    /// The one that had the conversation, else the least busy.
    fn pick(&self, chat: u64, candidates: &[String]) -> Option<String> {
        let mut chats = lock(&self.chats);
        let had = chats.get(&chat).filter(|m| candidates.contains(m)).cloned();
        let chosen = had.or_else(|| candidates.iter().min_by_key(|m| self.going(m)).cloned())?;
        if chats.len() >= REMEMBERED {
            chats.clear();
        }
        chats.insert(chat, chosen.clone());
        Some(chosen)
    }
}

/// A request on a machine, while its answer comes.
struct Going {
    app: Shared,
    machine: String,
}

impl Drop for Going {
    fn drop(&mut self) {
        if let Some(n) = lock(&self.app.proxy.going).get_mut(&self.machine) {
            *n = n.saturating_sub(1);
        }
    }
}

/// How a conversation starts, which is the same for each of its turns: the model, what comes
/// before the messages, and the messages up to the first of the user's.
fn start_of(body: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    body["model"].to_string().hash(&mut h);
    body["system"].to_string().hash(&mut h);
    if let Some(messages) = body["messages"].as_array() {
        for m in messages.iter().take(32) {
            m.to_string().hash(&mut h);
            if m["role"] == "user" {
                break;
            }
        }
    } else {
        let text = body.get("prompt").or_else(|| body.get("input"));
        let text = text.map(Value::to_string).unwrap_or_default();
        text.chars().take(2000).collect::<String>().hash(&mut h);
    }
    h.finish()
}

/// An error as the apps of OpenAI and Anthropic read it.
fn error(status: StatusCode, text: &str) -> Response {
    let body = json!({ "error": { "message": text, "type": "invalid_request_error" } });
    (status, Json(body)).into_response()
}

const NO_KEY: &str = "That key isn't known here. Make one in halOS Nexus under Connect an app.";

/// The models of the machines that answer.
fn names(app: &Shared) -> BTreeSet<String> {
    let machines = app.store.read(|s| s.machines.clone());
    machines
        .iter()
        .filter_map(|m| app.machines.online(&m.id))
        .filter(|s| s.serves())
        .map(|s| s.model_name)
        .collect()
}

pub async fn models(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if auth::key_of(&app, &headers).is_none() {
        return error(StatusCode::UNAUTHORIZED, NO_KEY);
    }
    let data: Vec<Value> = names(&app)
        .into_iter()
        .map(|id| json!({ "id": id, "object": "model", "owned_by": "halos" }))
        .collect();
    Json(json!({ "object": "list", "data": data })).into_response()
}

/// Who may have a request for this model, by what each said last.
fn candidates(app: &Shared, wanted: &str) -> Vec<Machine> {
    let machines = app.store.read(|s| s.machines.clone());
    machines
        .into_iter()
        .filter(|m| {
            app.machines
                .online(&m.id)
                .is_some_and(|s| s.serves() && s.model_name.eq_ignore_ascii_case(wanted))
        })
        .collect()
}

/// A machine's answer is data: never a page of Nexus's own address.
fn content_type(theirs: Option<&HeaderValue>) -> HeaderValue {
    let text = theirs.and_then(|v| v.to_str().ok()).unwrap_or_default();
    if text.starts_with("text/event-stream") {
        HeaderValue::from_static("text/event-stream")
    } else if text.starts_with("application/json") {
        HeaderValue::from_static("application/json")
    } else {
        HeaderValue::from_static("application/octet-stream")
    }
}

pub async fn pass(
    State(app): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: axum::extract::Request,
) -> Response {
    // Who it is comes first: nothing of a stranger's request is read.
    let Some(key) = auth::key_of(&app, &headers) else {
        return error(StatusCode::UNAUTHORIZED, NO_KEY);
    };
    let Ok(_room) = app.proxy.room.try_acquire() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too much at once. Try again.",
        );
    };
    let read = axum::body::to_bytes(body.into_body(), LARGEST);
    let body: Bytes = match tokio::time::timeout(std::time::Duration::from_secs(60), read).await {
        Ok(Ok(b)) => b,
        _ => return error(StatusCode::BAD_REQUEST, "The request didn't arrive whole."),
    };
    let Ok(asked) = serde_json::from_slice::<Value>(&body) else {
        return error(StatusCode::BAD_REQUEST, "The request isn't JSON.");
    };
    let wanted = asked["model"].as_str().unwrap_or_default();
    let candidates = candidates(&app, wanted);
    let ids: Vec<String> = candidates.iter().map(|m| m.id.clone()).collect();
    let chosen = app.proxy.pick(start_of(&asked), &ids);
    let Some(m) = candidates
        .into_iter()
        .find(|m| Some(&m.id) == chosen.as_ref())
    else {
        let all: Vec<String> = names(&app).into_iter().collect();
        let have = if all.is_empty() {
            "No machine has a model running.".into()
        } else {
            format!("There is: {}.", all.join(", "))
        };
        let text = format!("No machine runs a model called \"{wanted}\". {have}");
        return error(StatusCode::NOT_FOUND, &text);
    };
    *lock(&app.proxy.going).entry(m.id.clone()).or_default() += 1;
    let going = Going {
        app: app.clone(),
        machine: m.id.clone(),
    };
    app.store.count(|s| {
        let day = now() / 86400;
        if s.today.0 != day {
            s.today = (day, 0);
        }
        s.today.1 += 1;
        if let Some(k) = s.keys.iter_mut().find(|k| k.id == key) {
            k.requests += 1;
            k.last_used = Some(now());
        }
    });
    let Ok(client) = machines::client(&app, &m.id) else {
        return error(StatusCode::BAD_GATEWAY, "Nexus can't reach that machine.");
    };
    // The path is one of the routes in main.rs, so it is written as it should be.
    let mut ask = client
        .post(format!("{}{}", machines::base(&m.address), uri.path()))
        .body(body);
    for name in GOES_ON {
        if let Some(v) = headers.get(name) {
            ask = ask.header(name, v);
        }
    }
    let Ok(answer) = ask.send().await else {
        let text = format!("{} doesn't answer.", m.name);
        return error(StatusCode::BAD_GATEWAY, &text);
    };
    let status = match answer.status() {
        // The machine doesn't take Nexus's orders any more. The app's key is fine.
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => StatusCode::BAD_GATEWAY,
        s => s,
    };
    let mut out = Response::builder()
        .status(status)
        .header(
            header::CONTENT_TYPE,
            content_type(answer.headers().get(header::CONTENT_TYPE)),
        )
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(wait) = answer.headers().get(header::RETRY_AFTER) {
        out = out.header(header::RETRY_AFTER, wait);
    }
    let parts = answer.bytes_stream().inspect(move |_| {
        let _ = &going;
    });
    out.body(Body::from_stream(parts))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_stays_and_a_new_one_goes_to_the_least_busy() {
        let p = Proxy::default();
        let all = ["a".to_owned(), "b".to_owned()];
        lock(&p.going).insert("a".into(), 2);
        assert_eq!(p.pick(1, &all).as_deref(), Some("b"));
        lock(&p.going).insert("b".into(), 3);
        assert_eq!(p.pick(1, &all).as_deref(), Some("b"));
        assert_eq!(p.pick(2, &all).as_deref(), Some("a"));
        assert_eq!(p.pick(1, &all[..1]).as_deref(), Some("a"));
        assert_eq!(p.pick(3, &[]), None);
    }

    #[test]
    fn each_turn_of_a_conversation_starts_the_same() {
        let said = json!({ "role": "user", "content": "hi" });
        let one = json!({ "model": "m", "messages": [said] });
        let two =
            json!({ "model": "m", "messages": [said, { "role": "assistant", "content": "yes" }] });
        assert_eq!(start_of(&one), start_of(&two));
        assert_ne!(
            start_of(&one),
            start_of(&json!({ "model": "n", "messages": [said] }))
        );
    }
}
