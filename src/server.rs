//! Routes and events: what phones and the projector page talk to.
//!
//! Serve [`router`] with `into_make_service_with_connect_info::<SocketAddr>()`: setup and the
//! lockout need each connection's real address.

use crate::auth::{Auth, Refused};
use crate::library::Library;
use crate::live::{Command, Hub, Item, Live, Screen, render};
use crate::platform::{self, Monitor, ProjectorHandle};
use crate::reference::{Passage, parse};
use crate::search::search;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header, uri::Authority};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::WatchStream;

const MONITOR: &str = "monitor";
const COOKIE: &str = "ep";
const FOUND: usize = 20;

#[derive(Clone)]
pub struct App {
    pub lib: Arc<Library>,
    pub hub: Arc<Hub>,
    pub projector: Option<ProjectorHandle>,
    pub follow_url: String,
}

struct Shared {
    app: App,
    auth: Auth,
}

type S = State<Arc<Shared>>;

pub fn router(app: App) -> Router {
    let auth = Auth::new(app.lib.clone());
    let shared = Arc::new(Shared { app, auth });
    let signed_in = Router::new()
        .route("/api/search", get(find))
        .route("/api/preview", get(preview))
        .route("/api/show", post(show))
        .route("/api/next", post(|s: S| apply(s, Command::Next)))
        .route("/api/back", post(|s: S| apply(s, Command::Back)))
        .route("/api/blank", post(|s: S| apply(s, Command::Blank)))
        .route("/api/info", get(info))
        .route("/api/projector", post(projector))
        .route("/qr.svg", get(qr))
        .route_layer(from_fn_with_state(shared.clone(), need_session));
    let api = Router::new()
        .route("/api/events", get(events))
        .route("/api/me", get(me))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .merge(signed_in)
        .route_layer(from_fn(local_names_only));
    Router::new()
        .route("/", get(|| file("follow.html")))
        .route("/projector", get(|| file("projector.html")))
        .route("/control", get(|| file("control.html")))
        .route(
            "/web/{file}",
            get(|Path(name): Path<String>| async move { file(&name).await }),
        )
        .merge(api)
        .with_state(shared)
}

// ── Errors and helpers ───────────────────────────────────────────────────────

/// Sent as `{"error": "plain sentence"}`.
struct Fail(StatusCode, String);

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

fn bad(sentence: &str) -> Fail {
    Fail(StatusCode::BAD_REQUEST, sentence.into())
}

fn broken(e: impl std::fmt::Display) -> Fail {
    eprintln!("request failed: {e}");
    let sentence = "Something went wrong on the presenter computer.".into();
    Fail(StatusCode::INTERNAL_SERVER_ERROR, sentence)
}

impl From<Box<dyn std::error::Error + Send + Sync>> for Fail {
    fn from(e: Box<dyn std::error::Error + Send + Sync>) -> Fail {
        if e.is::<rusqlite::Error>() {
            return broken(e);
        }
        // our own messages, such as "there are no verses in that passage"
        let text = e.to_string();
        let mut rest = text.chars();
        let first = rest.next().map(|c| c.to_ascii_uppercase());
        bad(&format!("{}{}.", first.unwrap_or_default(), rest.as_str()))
    }
}

impl From<Refused> for Fail {
    fn from(refused: Refused) -> Fail {
        let (status, sentence) = match refused {
            Refused::NotThisComputer => (
                StatusCode::FORBIDDEN,
                "Set the PIN on the presenter computer itself.",
            ),
            Refused::AlreadySet => (StatusCode::CONFLICT, "A PIN is already set."),
            Refused::NotDigits => (StatusCode::BAD_REQUEST, "The PIN must be 4 to 8 digits."),
            Refused::NoPin => (StatusCode::CONFLICT, "No PIN has been set yet."),
            Refused::Wrong => (StatusCode::UNAUTHORIZED, "That PIN is not right."),
            Refused::Locked => (
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong PINs. Wait a minute and try again.",
            ),
            Refused::Failed(e) => return broken(e),
        };
        Fail(status, sentence.into())
    }
}

impl From<JsonRejection> for Fail {
    fn from(e: JsonRejection) -> Fail {
        Fail(e.status(), "The request could not be read.".into())
    }
}

impl From<QueryRejection> for Fail {
    fn from(e: QueryRejection) -> Fail {
        Fail(e.status(), "The request could not be read.".into())
    }
}

type Answer<T> = Result<T, Fail>;
type Body<T> = Result<Json<T>, JsonRejection>;

/// Database, search and projector work, off the async threads.
async fn blocking<T: Send + 'static>(
    shared: Arc<Shared>,
    work: impl FnOnce(&Shared) -> Answer<T> + Send + 'static,
) -> Answer<T> {
    tokio::task::spawn_blocking(move || work(&shared))
        .await
        .map_err(broken)?
}

// ── Guards ───────────────────────────────────────────────────────────────────

/// An IP address or `localhost`: a name anyone else could point at this computer is refused.
fn is_local_name(authority: Option<&str>) -> bool {
    let Some(authority) = authority.and_then(|a| a.parse::<Authority>().ok()) else {
        return false;
    };
    let host = authority.host().trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok()
}

async fn local_names_only(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host_ok = headers
        .get(header::HOST)
        .is_none_or(|h| is_local_name(h.to_str().ok()));
    let origin_ok = headers.get(header::ORIGIN).is_none_or(|o| {
        let origin = o.to_str().ok().and_then(|o| o.parse::<Uri>().ok());
        is_local_name(
            origin
                .as_ref()
                .and_then(|o| o.authority())
                .map(Authority::as_str),
        )
    });
    if host_ok && origin_ok {
        return next.run(request).await;
    }
    let sentence = "Open this page by the computer's IP address.";
    Fail(StatusCode::FORBIDDEN, sentence.into()).into_response()
}

fn token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
        .map(str::to_string)
}

async fn signed_in(shared: Arc<Shared>, headers: &HeaderMap) -> Answer<bool> {
    let Some(token) = token(headers) else {
        return Ok(false);
    };
    blocking(shared, move |s| s.auth.signed_in(&token).map_err(broken)).await
}

async fn need_session(State(shared): S, request: Request, next: Next) -> Answer<Response> {
    if !signed_in(shared, request.headers()).await? {
        let sentence = "Type the PIN first.";
        return Err(Fail(StatusCode::UNAUTHORIZED, sentence.into()));
    }
    Ok(next.run(request).await)
}

// ── Pages and events ─────────────────────────────────────────────────────────

async fn file(name: &str) -> Response {
    macro_rules! built_in {
        ($($file:literal $kind:literal),*) => {
            match name {
                $($file => (
                    [(header::CONTENT_TYPE, concat!($kind, "; charset=utf-8"))],
                    include_str!(concat!("../web/", $file)),
                )
                    .into_response(),)*
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        };
    }
    built_in!(
        "control.html" "text/html",
        "control.js" "text/javascript",
        "projector.html" "text/html",
        "projector.js" "text/javascript",
        "follow.html" "text/html",
        "follow.js" "text/javascript",
        "common.js" "text/javascript",
        "app.css" "text/css"
    )
}

/// The current screen at once, then each change. A slow phone skips to the latest.
async fn events(State(shared): S) -> impl IntoResponse {
    let screens = WatchStream::new(shared.app.hub.subscribe())
        .map(|screen| Event::default().json_data(screen));
    Sse::new(screens).keep_alive(pings(Duration::from_secs(15)))
}

/// A named event, not a comment: scripts must see it to notice a silently dropped connection.
fn pings(every: Duration) -> KeepAlive {
    let ping = Event::default().event("ping").data("1");
    KeepAlive::new().interval(every).event(ping)
}

// ── PIN ──────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Pin {
    pin: String,
}

async fn me(State(shared): S, headers: HeaderMap) -> Answer<impl IntoResponse> {
    let signed_in = signed_in(shared.clone(), &headers).await?;
    let setup_needed = blocking(shared, |s| s.auth.setup_needed().map_err(broken)).await?;
    #[derive(Serialize)]
    struct Me {
        setup_needed: bool,
        signed_in: bool,
    }
    Ok(Json(Me {
        setup_needed,
        signed_in,
    }))
}

async fn setup(
    State(shared): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    body: Body<Pin>,
) -> Answer<impl IntoResponse> {
    let Json(Pin { pin }) = body?;
    blocking(shared, move |s| {
        s.auth.setup(from.ip(), &pin)?;
        // the PIN is set, so a projector that will not open is not a failed setup
        if s.app.projector.is_some()
            && let Err(Fail(_, why)) = open_projector(&s.app, None)
        {
            eprintln!("could not open the projector: {why}");
        }
        Ok(Json(json!({})))
    })
    .await
}

async fn login(
    State(shared): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    body: Body<Pin>,
) -> Answer<impl IntoResponse> {
    let Json(Pin { pin }) = body?;
    let token = blocking(shared, move |s| {
        Ok(s.auth.login(from.ip(), &pin, Instant::now())?)
    })
    .await?;
    let cookie = format!(
        "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        365 * 24 * 60 * 60
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))))
}

// ── Verses and commands ──────────────────────────────────────────────────────

/// The names of the stored translations.
fn stored(lib: &Library) -> Answer<Vec<String>> {
    Ok(lib.with(|db| {
        let mut query =
            db.prepare_cached("SELECT DISTINCT translation FROM verse ORDER BY translation")?;
        let names = query.query_map([], |r| r.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    })?)
}

fn item(lib: &Library, passage: Passage, translations: Vec<String>) -> Answer<Item> {
    let known = stored(lib)?;
    if !(1..=2).contains(&translations.len()) || !translations.iter().all(|t| known.contains(t)) {
        return Err(bad("Choose one or two of the stored translations."));
    }
    Ok(Item::Passage {
        passage,
        translations,
    })
}

#[derive(Deserialize)]
struct Find {
    q: String,
}

#[derive(Serialize)]
struct Found {
    passage: Passage,
    title: String,
    preview: String,
}

async fn find(State(shared): S, query: Result<Query<Find>, QueryRejection>) -> Answer<Response> {
    let Query(Find { q }) = query?;
    let found = blocking(shared, move |s| {
        let lib = &s.app.lib;
        let mut names = stored(lib)?;
        // English previews when there is an English Bible
        names.sort_by_key(|n| n != "KJV");
        let Some(translation) = names.first() else {
            return Ok(Vec::new());
        };
        let reference = parse(&q);
        let hits = search(lib, &q, FOUND)?.into_iter().map(|h| Passage {
            book: h.book,
            chapter: h.chapter,
            start: h.verse,
            end: h.verse,
        });
        let hits = hits.filter(|p| Some(*p) != reference);
        let mut found = Vec::new();
        for passage in reference.into_iter().chain(hits) {
            // a reference to verses that do not exist is left out
            if let Some(verse) = lib.verses(translation, &passage)?.into_iter().next() {
                found.push(Found {
                    passage,
                    title: passage.display(translation == "ADB1905"),
                    preview: verse.text,
                });
            }
            if found.len() == FOUND {
                break;
            }
        }
        Ok(found)
    })
    .await?;
    Ok(Json(found).into_response())
}

#[derive(Deserialize)]
struct Preview {
    book: u8,
    chapter: u16,
    start: u16,
    end: u16,
    translations: String,
}

async fn preview(
    State(shared): S,
    query: Result<Query<Preview>, QueryRejection>,
) -> Answer<Json<Screen>> {
    let Query(p) = query?;
    blocking(shared, move |s| {
        let passage = Passage {
            book: p.book,
            chapter: p.chapter,
            start: p.start,
            end: p.end,
        };
        let names = p.translations.split(',').filter(|n| !n.is_empty());
        let live = Live {
            item: item(&s.app.lib, passage, names.map(str::to_string).collect())?,
            ..Live::default()
        };
        Ok(Json(render(&s.app.lib, &live)?))
    })
    .await
}

#[derive(Deserialize)]
struct Show {
    passage: Passage,
    translations: Vec<String>,
}

async fn show(State(shared): S, body: Body<Show>) -> Answer<Json<Screen>> {
    let Json(Show {
        passage,
        translations,
    }) = body?;
    blocking(shared, move |s| {
        let item = item(&s.app.lib, passage, translations)?;
        Ok(Json(s.app.hub.apply(Command::Show(item))?))
    })
    .await
}

async fn apply(State(shared): S, command: Command) -> Answer<Json<Screen>> {
    blocking(shared, move |s| Ok(Json(s.app.hub.apply(command)?))).await
}

// ── Projector ────────────────────────────────────────────────────────────────

#[derive(Serialize)]
struct Info {
    follow_url: String,
    translations: Vec<String>,
    monitors: Vec<Monitor>,
    monitor: Option<String>,
    projector_open: bool,
}

fn read_info(app: &App) -> Answer<Json<Info>> {
    Ok(Json(Info {
        follow_url: app.follow_url.clone(),
        translations: stored(&app.lib)?,
        monitors: platform::monitors(),
        monitor: app.lib.setting(MONITOR)?,
        projector_open: app.projector.as_ref().is_some_and(|p| p.is_open()),
    }))
}

/// Opens or moves the window: the screen asked for, else the saved one, else the usual one.
fn open_projector(app: &App, wanted: Option<&str>) -> Answer<()> {
    let Some(projector) = &app.projector else {
        return Err(bad("This computer has no projector window."));
    };
    let monitors = platform::monitors();
    let saved = app.lib.setting(MONITOR)?;
    let named = wanted
        .or(saved.as_deref())
        .and_then(|name| monitors.iter().find(|m| m.name == name));
    // a saved screen that is unplugged falls back; one just asked for does not
    if wanted.is_some() && named.is_none() {
        return Err(bad("That screen is not connected."));
    }
    let monitor = named.or_else(|| platform::default_monitor(&monitors));
    Ok(projector.open(monitor.cloned())?)
}

async fn info(State(shared): S) -> Answer<Json<Info>> {
    blocking(shared, |s| read_info(&s.app)).await
}

#[derive(Deserialize)]
struct Projector {
    open: bool,
    monitor: Option<String>,
}

async fn projector(State(shared): S, body: Body<Projector>) -> Answer<Json<Info>> {
    let Json(Projector { open, monitor }) = body?;
    blocking(shared, move |s| {
        if open {
            open_projector(&s.app, monitor.as_deref())?;
        } else if let Some(projector) = &s.app.projector {
            projector.close();
        }
        if let Some(name) = monitor {
            s.app.lib.set_setting(MONITOR, &name)?;
        }
        read_info(&s.app)
    })
    .await
}

async fn qr(State(shared): S) -> Answer<impl IntoResponse> {
    let code = qrcode::QrCode::new(&shared.app.follow_url).map_err(broken)?;
    let svg = code.render::<qrcode::render::svg::Color>().build();
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], svg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keep_alive_is_a_named_ping() {
        let silent = tokio_stream::pending::<Result<Event, std::convert::Infallible>>();
        let response = Sse::new(silent)
            .keep_alive(pings(Duration::from_millis(1)))
            .into_response();
        let first = response.into_body().into_data_stream().next().await;
        assert_eq!(first.unwrap().unwrap(), "event: ping\ndata: 1\n\n");
    }
}
