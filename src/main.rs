//! halOS Nexus: one web page and one model address for several halOS machines.

mod auth;
mod bring;
mod code;
mod library;
mod machines;
mod mirror;
mod nfs;
mod proxy;
mod shares;
mod store;
mod tls;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use tower_http::services::ServeDir;

pub struct App {
    store: store::Store,
    auth: auth::Auth,
    machines: machines::Machines,
    proxy: proxy::Proxy,
    shown: bring::Shown,
    library: library::Library,
    shares: shares::Shares,
    mirror: mirror::Mirror,
}

pub type Shared = Arc<App>;

/// A refusal, with a sentence for the person.
pub struct Fail(pub StatusCode, pub String);

pub type Answer<T> = Result<T, Fail>;

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        eprintln!("halos-nexus: {e:#}");
        Fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong. Nexus's log says what.".into(),
        )
    }
}

pub fn refuse<T>(status: StatusCode, text: impl Into<String>) -> Answer<T> {
    Err(Fail(status, text.into()))
}

/// Only Nexus's own page changes things: another site can't add this header without being asked.
async fn own_page(req: Request, next: Next) -> Answer<Response> {
    if req.method() != Method::GET && !req.headers().contains_key("x-halos-nexus") {
        return refuse(StatusCode::FORBIDDEN, "That isn't from Nexus's own page.");
    }
    Ok(next.run(req).await)
}

async fn guarded(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
             frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    r
}

async fn overview(State(app): State<Shared>, _: auth::Admin) -> Json<Value> {
    let (machines, today) = app.store.read(|s| (s.machines.clone(), s.today));
    let online: Vec<_> = machines
        .iter()
        .filter_map(|m| app.machines.online(&m.id))
        .collect();
    let today = if today.0 == store::now() / 86400 {
        today.1
    } else {
        0
    };
    Json(json!({
        "machines": machines.len(),
        "online": online.len(),
        "tokens_per_s": online.iter().filter_map(|s| s.tokens_per_s).sum::<f64>(),
        "watts": online.iter().filter_map(|s| s.watts).sum::<f64>(),
        "requests_today": today,
    }))
}

/// Deletes the downloads kept for machines without internet.
async fn clear_mirror(State(app): State<Shared>, _: auth::Admin) -> Answer<Json<Value>> {
    app.mirror.clear()?;
    Ok(Json(json!({})))
}

fn routes(app: Shared, pages: PathBuf) -> Router {
    let api = Router::new()
        .route("/session", get(auth::session))
        .route("/setup", post(auth::setup))
        .route("/login", post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/password", post(auth::password))
        .route("/users", get(auth::users).post(auth::add_user))
        .route("/users/{name}", delete(auth::remove_user))
        .route("/keys", get(auth::keys).post(auth::add_key))
        .route("/keys/{id}", delete(auth::remove_key))
        .route("/overview", get(overview))
        .route("/machines", get(machines::list).post(machines::add))
        .route(
            "/machines/{id}",
            put(machines::change).delete(machines::remove),
        )
        .route("/machines/{id}/do/{*path}", any(machines::command))
        .route("/machines/{id}/closed", put(machines::set_closed))
        .route("/mirror", delete(clear_mirror))
        .route("/machines/{id}/bring", get(bring::look).post(bring::take))
        .route("/library", get(library::shown).post(library::add))
        .route("/shares", post(shares::add))
        .route("/shares/{id}", delete(shares::remove))
        .route("/shares/{id}/look", post(shares::look_again))
        .route("/library/{engine}/{model}", delete(library::remove))
        .route("/library/{engine}/{model}/copy", post(library::begin_copy))
        .route(
            "/library/{engine}/{model}/copy/{machine}",
            delete(library::stop_copy),
        )
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(middleware::from_fn(own_page));
    let mut all = Router::new()
        .nest("/api", api)
        .route("/v1/models", get(proxy::models));
    for path in [
        "/v1/chat/completions",
        "/v1/completions",
        "/v1/messages",
        "/v1/messages/count_tokens",
        "/v1/responses",
        "/v1/embeddings",
        "/v1/rerank",
    ] {
        all = all.route(path, post(proxy::pass));
    }
    all.route("/v1/{*path}", any(async || StatusCode::NOT_FOUND))
        .fallback_service(ServeDir::new(pages))
        .layer(middleware::from_fn(guarded))
        .with_state(app)
}

fn setting(name: &str, otherwise: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| otherwise.into())
}

#[tokio::main]
async fn main() -> Result<()> {
    let listen = setting("HALOS_NEXUS_LISTEN", "0.0.0.0:8740");
    let data = PathBuf::from(setting("HALOS_NEXUS_DATA", "/data"));
    let pages = PathBuf::from(setting("HALOS_NEXUS_PAGES", "ui/dist"));
    let proxy = match setting("HALOS_NEXUS_PROXY", "").as_str() {
        "" => None,
        ip => Some(ip.parse().with_context(|| {
            format!("HALOS_NEXUS_PROXY is the IP address of your reverse proxy, not {ip}")
        })?),
    };
    let library = library::Library::open(
        &data,
        setting("HALOS_NEXUS_HF", "https://huggingface.co"),
        setting("HALOS_NEXUS_GITHUB", "https://raw.githubusercontent.com"),
    )?;
    let shares = shares::Shares::open(&data)?;
    // Where machines without internet ask for their downloads. A container may pass it on under
    // another number, which they are then told.
    let machines = setting("HALOS_NEXUS_MACHINES", "0.0.0.0:8741");
    let machines: SocketAddr = machines
        .parse()
        .with_context(|| format!("HALOS_NEXUS_MACHINES must be address:port, not {machines}"))?;
    let told = setting("HALOS_NEXUS_MACHINES_PORT", &machines.port().to_string());
    let told = told
        .parse()
        .with_context(|| format!("HALOS_NEXUS_MACHINES_PORT is a port, not {told}"))?;
    let mirror = mirror::Mirror::open(&data, told)?;
    let app = Arc::new(App {
        library,
        shares,
        mirror,
        store: store::Store::open(data)?,
        auth: auth::Auth::new(proxy)?,
        machines: machines::Machines::default(),
        proxy: proxy::Proxy::default(),
        shown: bring::Shown::default(),
    });
    tokio::spawn(machines::watch(app.clone()));
    for share in app.shares.all() {
        let app = app.clone();
        tokio::spawn(async move {
            let _ = app.shares.look(&share).await;
        });
    }
    // One that can't listen there still does everything else.
    match tokio::net::TcpListener::bind(machines).await {
        Ok(l) => {
            let app = app.clone();
            tokio::spawn(async move {
                if let Err(e) = mirror::serve(app, l).await {
                    eprintln!("halos-nexus: downloads for machines stopped: {e:#}");
                }
            });
        }
        Err(e) => eprintln!("halos-nexus: can't listen on {machines}: {e}"),
    }
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("can't listen on {listen}"))?;
    println!("halOS Nexus is at http://{listen}");
    if app.store.read(|s| s.users.is_empty()) {
        println!("Setup code for the first admin: {}", app.auth.setup_code);
    }
    let serving = axum::serve(
        listener,
        routes(app.clone(), pages).into_make_service_with_connect_info::<SocketAddr>(),
    );
    let stop = async {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async { match &mut term { Some(t) => { t.recv().await; } None => std::future::pending().await } } => {}
        }
    };
    // Answers that stream are cut when the container is stopped.
    tokio::select! {
        done = serving => done?,
        _ = stop => {}
    }
    app.store.save()
}

#[cfg(test)]
mod tests {
    /// A version is A.B.C, each part one digit: after 0.3.9 comes 0.4.0.
    #[test]
    fn version_parts_have_one_digit() {
        let parts: Vec<&str> = env!("CARGO_PKG_VERSION").split('.').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.len() == 1), "{parts:?}");
    }
}
