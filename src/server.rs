//! Routes and events: what phones and the projector page talk to.
//!
//! Serve [`router`] with `into_make_service_with_connect_info::<SocketAddr>()`: setup and the
//! lockout need each connection's real address.

use crate::auth::{Auth, Refused, is_this_computer};
use crate::gateway::{Gateway, Status};
use crate::saved;
use crate::files;
use crate::hymns::{self, Hymn};
use crate::import::WordsImport;
use crate::library::Library;
use crate::live::{ClipHeard, ClipReport, Command, Hub, Item, Live, Report, Screen, render};
use crate::music::{self, Instrument};
use crate::plan;
use crate::platform::{self, Monitor, ProjectorHandle};
use crate::reference::{Passage, parse};
use crate::search::search;
use crate::words;
use crate::stage::{self, Player, Stage};
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header, uri::Authority};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::WatchStream;

const MONITOR: &str = "monitor";
const COOKIE: &str = "ep";
const FOUND: usize = 20;
const LYRICS_CHARS: usize = 20_000;
const NAME_CHARS: usize = 200;
/// The projector reports every 3 s while it plays.
const SILENT_PROJECTOR: Duration = Duration::from_secs(15);

/// Gets a web address; an HTTP error is an `Err`.
pub type Fetch = Arc<dyn Fn(&str) -> crate::Result<Vec<u8>> + Send + Sync>;

#[derive(Clone)]
pub struct App {
    pub lib: Arc<Library>,
    pub hub: Arc<Hub>,
    pub projector: Option<ProjectorHandle>,
    /// Where phones reach this computer, asked each time: a restarted router may give a new one.
    pub follow_url: Arc<dyn Fn() -> String + Send + Sync>,
    /// Where the sound bank and rendered music are kept.
    pub data: PathBuf,
    pub fetch: Fetch,
    /// Between requests to HymnSite.
    pub pause: Duration,
    /// The download of the Greek and Hebrew words.
    pub words: Arc<Mutex<WordsImport>>,
    /// The browser that shows Canva and YouTube; none without a projector window.
    pub player: Option<Arc<dyn Player>>,
    /// How long a loaded video page is left alone before it is shown.
    pub settle: Duration,

    // ── Saved translations ──
    /// Gets a passage page from Bible Gateway.
    pub pages: Fetch,
    /// Between two such requests.
    pub page_pause: Duration,
}

struct Shared {
    app: App,
    auth: Auth,
    import: Mutex<Import>,
    stop_import: AtomicBool,
    stage: Arc<Stage>,
    /// The only way to Bible Gateway.
    gateway: Arc<Gateway>,
    /// The place in the queue while it cannot be written, as on a full disk.
    unsaved: Mutex<Option<i64>>,
    /// The operator has been told so.
    told_unsaved: AtomicBool,
}

/// The one hymn import there may be, and how it is going.
#[derive(Default, Clone, Serialize)]
struct Import {
    running: bool,
    tried: usize,
    total: usize,
    message: String,
}

type S = State<Arc<Shared>>;

pub fn router(app: App) -> Router {
    // what a crash left half copied
    files::clean(&app.lib, &app.data);
    let auth = Auth::new(app.lib.clone());
    let stage = Stage::new(app.hub.clone(), app.player.clone(), app.settle);
    let gateway = Gateway::new(app.lib.clone(), app.hub.clone(), app.pages.clone(), app.page_pause);
    // resumes what was waiting to be saved; without a runtime yet, the first request starts it
    gateway.start(&stage);
    let shared = Arc::new(Shared {
        gateway,
        stage,
        app,
        auth,
        import: Mutex::default(),
        stop_import: AtomicBool::new(false),
        unsaved: Mutex::default(),
        told_unsaved: AtomicBool::new(false),
    });
    let signed_in = Router::new()
        .route("/api/search", get(find))
        .route("/api/preview", get(preview))
        .route("/api/show", post(show))
        .route("/api/next", post(|s: S| turn(s, Command::Next)))
        .route("/api/back", post(|s: S| turn(s, Command::Back)))
        .route("/api/page", post(page))
        .route("/api/media", post(media))
        .route("/api/media/again", post(media_again))
        .route("/api/media/signin", post(sign_in))
        .route("/api/media/play", post(media_play))
        .route("/api/media/pause", post(media_pause))
        .route("/api/media/seek", post(media_seek))
        .route("/api/blank", post(blank))
        .route("/api/info", get(info))
        .route("/api/projector", post(projector))
        .route("/qr.svg", get(qr))
        .route("/api/hymns", post(save_hymn))
        .route("/api/hymns/{id}", get(read_hymn))
        .route("/api/hymns/delete", post(delete_hymn))
        .route("/api/import", get(import_status).post(import))
        .route("/api/music", post(play))
        .route(
            "/api/music/stop",
            post(|State(s): S| {
                blocking(s, |s| {
                    s.app.hub.stop();
                    Ok(Json(json!({})))
                })
            }),
        )
        // Saved translations
        .route("/api/saved", get(saved_list))
        .route("/api/saved/wait", get(saved_wait))
        .route(
            "/api/saved/import",
            // a whole Bible is a few megabytes
            post(import_copy).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        // queue
        .route("/api/queue", get(queue))
        .route("/api/queue/add", post(queue_add))
        .route("/api/queue/show", post(queue_show))
        .route("/api/queue/move", post(queue_move))
        .route("/api/queue/remove", post(queue_remove))
        // ── Files ──
        .route("/api/files", get(list_files).post(upload))
        .route("/api/files/check", post(check_file))
        .route("/api/files/rename", post(rename_file))
        .route("/api/files/delete", post(delete_file))
        // Greek and Hebrew
        .route("/api/words", get(verse_words))
        .route("/api/words/status", get(words_status))
        .route("/api/definition", get(definition))
        .route_layer(from_fn_with_state(shared.clone(), need_session));
    let api = Router::new()
        .route("/api/events", get(events))
        .route("/api/me", get(me))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/report", post(report))
        .route("/slide.jpg", get(slide))
        .route("/music/{file}", get(wav))
        .route("/score/{file}", get(score))
        .route("/file/{name}", get(stored_file))
        .route("/api/report/file", post(file_report))
        .merge(signed_in)
        .route_layer(from_fn(local_names_only));
    Router::new()
        .route("/", get(|| file("follow.html")))
        .route("/projector", get(|| file("projector.html")))
        .route("/control", get(|| file("control.html")))
        .route("/musicians", get(|| file("musicians.html")))
        .route("/about", get(|| file("about.html")))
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
            Refused::NotDigits => (StatusCode::BAD_REQUEST, "The PIN must be 6 to 8 digits."),
            Refused::NoPin => (StatusCode::CONFLICT, "No PIN has been set yet."),
            Refused::Wrong => (StatusCode::UNAUTHORIZED, "That PIN is not right."),
            Refused::Locked => (
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong PINs. Wait a minute and try again.",
            ),
            Refused::TooMany => (
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong tries. Wait 10 minutes, or open the control page as localhost on the church computer.",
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
        "about.html" "text/html",
        "projector.html" "text/html",
        "projector.js" "text/javascript",
        "follow.html" "text/html",
        "follow.js" "text/javascript",
        "musicians.html" "text/html",
        "musicians.js" "text/javascript",
        "common.js" "text/javascript",
        "app.css" "text/css"
    )
}

/// A screen, and the number that changes when the queue does.
#[derive(Serialize)]
struct Told {
    #[serde(flatten)]
    screen: Screen,
    queue: u64,
}

/// The current screen at once, then each change. A slow phone skips to the latest.
async fn events(State(shared): S) -> impl IntoResponse {
    let hub = shared.app.hub.clone();
    let screens = WatchStream::new(hub.subscribe()).map(move |screen| {
        let queue = hub.queue_number();
        Event::default().json_data(Told { screen, queue })
    });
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
    let offered = |t: &String| known.contains(t) || saved::TRANSLATIONS.contains(&t.as_str());
    if !(1..=2).contains(&translations.len()) || !translations.iter().all(offered) {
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
    #[serde(rename = "in", default)]
    within: Within,
    /// 1: hymns are searched by their words too.
    #[serde(default)]
    lyrics: u8,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Within {
    #[default]
    Bible,
    Dictionary,
    Hymn,
}

#[derive(Serialize, Default)]
struct Found {
    #[serde(skip_serializing_if = "Option::is_none")]
    passage: Option<Passage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hymn: Option<i64>,
    /// A Strong's number, and the word it stands for.
    #[serde(skip_serializing_if = "Option::is_none")]
    definition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lemma: Option<String>,
    title: String,
    preview: String,
}

/// Under the title: the line that matched, or the first one.
fn found_hymn((mut hymn, line): (Hymn, Option<String>), which: Option<String>) -> Found {
    if let Some(which) = which {
        hymn.title = format!("{} · {which}", hymn.title);
    }
    let sections = hymns::sections(&hymn.lyrics);
    let first = sections.first().and_then(|s| s.lines.first());
    Found {
        passage: None,
        hymn: Some(hymn.id),
        preview: line.unwrap_or_else(|| first.map(|l| l.text.clone()).unwrap_or_default()),
        title: hymn.title,
        ..Found::default()
    }
}

fn find_verses(lib: &Library, q: &str) -> Answer<Vec<Found>> {
    let mut names = stored(lib)?;
    // English previews when there is an English Bible
    names.sort_by_key(|n| n != "KJV");
    let Some(translation) = names.first() else {
        return Ok(Vec::new());
    };
    let reference = parse(q);
    let hits = search(lib, q, FOUND)?.into_iter().map(|h| Passage {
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
                passage: Some(passage),
                hymn: None,
                title: passage.display(translation == "ADB1905"),
                preview: verse.text,
                ..Found::default()
            });
        }
        if found.len() == FOUND {
            break;
        }
    }
    Ok(found)
}

fn find_words(shared: &Shared, q: &str) -> Answer<Vec<Found>> {
    let complete = words_progress(shared).complete;
    let entries = words::dictionary(&shared.app.lib, complete)?;
    let found = words::search(&entries, q, FOUND);
    let found = found.into_iter().map(|d| Found {
        title: format!("{} · {}", d.translit, d.strongs),
        preview: d.gloss,
        lemma: Some(d.lemma),
        definition: Some(d.strongs),
        ..Found::default()
    });
    Ok(found.collect())
}

async fn find(State(shared): S, query: Result<Query<Find>, QueryRejection>) -> Answer<Response> {
    let Query(Find { q, within, lyrics }) = query?;
    let found = blocking(shared, move |s| match within {
        Within::Bible => find_verses(&s.app.lib, &q),
        Within::Hymn => {
            let (songs, mut which) = s.app.lib.with(|db| {
                Ok((hymns::find(db, &q, lyrics == 1, FOUND)?, hymns::same_title(db)?))
            })?;
            let found = songs.into_iter().map(|song| {
                let label = which.remove(&song.0.id);
                found_hymn(song, label)
            });
            Ok(found.collect())
        }
        Within::Dictionary => {
            let found = find_words(s, &q)?;
            match words_note(s) {
                note if found.is_empty() && !note.is_empty() => Err(bad(note)),
                _ => Ok(found),
            }
        }
    })
    .await?;
    Ok(Json(found).into_response())
}

#[derive(Deserialize)]
struct Preview {
    hymn: Option<i64>,
    book: Option<u8>,
    chapter: Option<u16>,
    start: Option<u16>,
    end: Option<u16>,
    #[serde(default)]
    translations: String,
    /// From the answer that said to wait.
    ticket: Option<u64>,
}

async fn preview(
    State(shared): S,
    query: Result<Query<Preview>, QueryRejection>,
) -> Answer<Response> {
    let Query(p) = query?;
    shared.gateway.start(&shared.stage);
    blocking(shared, move |s| {
        let item = match (p.hymn, p.book, p.chapter, p.start, p.end) {
            (Some(id), ..) => Item::Hymn { id },
            (None, Some(book), Some(chapter), Some(start), Some(end)) => {
                let passage = Passage {
                    book,
                    chapter,
                    start,
                    end,
                };
                let names = p.translations.split(',').filter(|n| !n.is_empty());
                item(&s.app.lib, passage, names.map(str::to_string).collect())?
            }
            _ => return Err(bad("The request could not be read.")),
        };
        if let Item::Passage {
            passage,
            translations,
        } = &item
            && s.gateway.missing(passage, translations)?.is_some()
        {
            let status = match p.ticket {
                Some(ticket) => s.gateway.status(ticket),
                None => {
                    let ticket = s.gateway.preview(*passage, translations.clone());
                    s.gateway.status(ticket)
                }
            };
            return Ok(Json(status).into_response());
        }
        let live = Live {
            item,
            ..Live::default()
        };
        Ok(Json(render(&s.app.lib, &live)?).into_response())
    })
    .await
}

#[derive(Deserialize)]
struct Show {
    hymn: Option<i64>,
    file: Option<String>,
    passage: Option<Passage>,
    #[serde(default)]
    translations: Vec<String>,
    /// A Strong's number.
    definition: Option<String>,
    /// The queue entry this is still the passage of, when another translation was chosen for it.
    #[serde(default)]
    queued: i64,
}

async fn show(State(shared): S, body: Body<Show>) -> Answer<Response> {
    let Json(wanted) = body?;
    let shared_after = shared.clone();
    let queued = wanted.queued;
    let item = blocking(shared, move |s| wanted_item(s, wanted)).await?;
    put_up(shared_after, item, queued).await
}

/// Shows an item.
async fn put_up(shared: Arc<Shared>, item: Item, queued: i64) -> Answer<Response> {
    if let Some(status) = fetch_first(&shared, &item, queued, None).await? {
        return Ok(Json(status).into_response());
    }
    Ok(changed(shared, Command::Show(item), queued).await?.into_response())
}

/// A passage not saved yet is fetched first, and shown unless the operator does something else
/// meanwhile. None: there is nothing to fetch.
/// `mark`: what [`crate::live::Hub::act`] gave for this press, if it has been called.
async fn fetch_first(shared: &Arc<Shared>, item: &Item, queued: i64, mark: Option<u64>) -> Answer<Option<Status>> {
    let Item::Passage {
        passage,
        translations,
    } = item
    else {
        return Ok(None);
    };
    let (passage, translations) = (*passage, translations.clone());
    shared.gateway.start(&shared.stage);
    let stage = shared.stage.clone();
    let (status, stopped) = blocking(shared.clone(), move |s| {
        if s.gateway.missing(&passage, &translations)?.is_none() {
            return Ok((None, false));
        }
        // a Show counts as doing something, so an older one is not shown after it
        let (mark, stopped) = s.app.hub.stop_load(mark);
        let ticket = s.gateway.show(passage, translations, queued, mark);
        Ok((Some(s.gateway.status(ticket)), stopped))
    })
    .await?;
    if stopped {
        // spawned: a phone that goes away must not leave the load running
        tokio::spawn(async move { stage.stopped().await })
            .await
            .map_err(broken)?;
    }
    Ok(status)
}

fn wanted_item(s: &Shared, wanted: Show) -> Answer<Item> {
    let Show {
        hymn,
        file,
        passage,
        translations,
        definition,
        queued: _,
    } = wanted;
    if let Some(wanted) = definition {
        let strongs = stored_definition(s, &wanted)?.strongs;
        return Ok(Item::Definition { strongs });
    }
    let item = match (hymn, passage, file) {
        (None, None, Some(file)) => file_item(&s.app, file)?,
        (Some(id), None, None) => Item::Hymn { id },
        (None, Some(passage), None) => item(&s.app.lib, passage, translations)?,
        _ => return Err(bad("The request could not be read.")),
    };
    Ok(item)
}

/// `{"blank": true|false}` sets it, so two presses do not undo each other; anything else toggles.
/// The body is read by hand: BLANK is never refused for it.
async fn blank(State(shared): S, body: Bytes) -> Answer<Json<Screen>> {
    let body = serde_json::from_slice::<serde_json::Value>(&body);
    let wanted = body.ok().and_then(|body| body["blank"].as_bool());
    changed(shared, wanted.map_or(Command::Blank, Command::SetBlank), 0).await
}

/// Applies a command, then brings the browser's tabs in line with it.
async fn changed(shared: Arc<Shared>, command: Command, queued: i64) -> Answer<Json<Screen>> {
    let stage = shared.stage.clone();
    let screen = blocking(shared, move |s| Ok(s.app.hub.apply_from(command, queued)?)).await?;
    // spawned: a phone that goes away must not leave the video in front
    tokio::spawn(async move { stage.follow().await })
        .await
        .map_err(broken)?;
    Ok(Json(screen))
}

/// NEXT and BACK: the slides' when Canva or YouTube is the live item.
async fn turn(State(shared): S, command: Command) -> Answer<Response> {
    let media = shared.app.hub.peek(|live, _| matches!(live.item, Item::Media { .. }));
    if !media {
        // NEXT and BACK on text do not replace a load, so they stop it
        shared.app.hub.stop_load(None);
        return Ok(changed(shared, command, 0).await?.into_response());
    }
    if let Command::Page(_) = command {
        return Err(bad("Use NEXT and BACK for these slides."));
    }
    let forward = matches!(command, Command::Next);
    shared.app.hub.act();
    shared.stage.turn(forward).await?;
    Ok(Json(shared.app.hub.current()).into_response())
}

#[derive(Deserialize)]
struct Page {
    page: usize,
    /// What the page was chosen in: another phone may have shown something else since.
    title: String,
}

async fn page(State(shared): S, body: Body<Page>) -> Answer<Response> {
    let Json(Page { page, title }) = body?;
    if shared.app.hub.current().title != title {
        return Err(bad("Something else is on the projector now."));
    }
    turn(State(shared), Command::Page(page)).await
}

// ── Canva and YouTube ────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Link {
    link: String,
    #[serde(default)]
    name: String,
}

async fn media(State(shared): S, body: Body<Link>) -> Answer<Json<Screen>> {
    let Json(Link { link, name }) = body?;
    let (media, name) = linked(&link, &name)?;
    shared.stage.show(media, name, 0)?;
    Ok(Json(shared.app.hub.current()))
}

/// The link and the name of a Canva or YouTube item.
fn linked(link: &str, name: &str) -> Answer<(crate::media::Media, String)> {
    let Some(media) = crate::media::parse_link(link) else {
        return Err(bad("Paste a link to a Canva design or a YouTube video. It starts with https://"));
    };
    let mut name = name.trim().to_string();
    if name.chars().count() > NAME_CHARS {
        return Err(bad("That name is too long."));
    }
    if name.is_empty() {
        name = stage::usual_name(&media).into();
    }
    Ok((media, name))
}

async fn media_again(State(shared): S) -> Answer<Json<Screen>> {
    let (item, queued) = shared.app.hub.peek(|live, _| (live.item.clone(), live.queued));
    let Item::Media { media, name } = item else {
        return Err(bad("There is no Canva or YouTube item to show."));
    };
    shared.stage.show(media, name, queued)?;
    Ok(Json(shared.app.hub.current()))
}

async fn sign_in(State(shared): S) -> Answer<Json<Screen>> {
    shared.stage.sign_in()?;
    Ok(Json(shared.app.hub.current()))
}

/// Which item the button was drawn for, so it cannot act on another phone's newer one.
#[derive(Deserialize)]
struct Press {
    serial: u64,
    #[serde(default)]
    seconds: f64,
}

async fn media_play(State(shared): S, body: Body<Press>) -> Answer<Json<Screen>> {
    press(shared, body, stage::Press::Play).await
}

async fn media_pause(State(shared): S, body: Body<Press>) -> Answer<Json<Screen>> {
    press(shared, body, stage::Press::Pause).await
}

async fn media_seek(State(shared): S, body: Body<Press>) -> Answer<Json<Screen>> {
    let seconds = body.as_ref().map_or(0.0, |Json(press)| press.seconds);
    press(shared, body, stage::Press::Seek(seconds)).await
}

async fn press(shared: Arc<Shared>, body: Body<Press>, what: stage::Press) -> Answer<Json<Screen>> {
    let Json(Press { serial, .. }) = body?;
    shared.app.hub.act();
    // the same buttons work a video from a file
    if shared.app.hub.peek(|live, _| matches!(live.item, Item::File { .. })) {
        press_file(shared.clone(), serial, what).await?;
    } else {
        shared.stage.press(serial, what).await?;
    }
    Ok(Json(shared.app.hub.current()))
}

/// The Canva slide on screen and nothing else, for the follow-along page. No PIN, from memory.
async fn slide(State(shared): S) -> Response {
    match stage::slide_on_screen(&shared.app.hub) {
        Some(jpeg) => (
            [(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")],
            jpeg.to_vec(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ── Queue ──

/// What Show takes, or a link and name as Add media takes them.
#[derive(Deserialize)]
struct Add {
    link: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(flatten)]
    show: Show,
}

#[derive(Deserialize)]
struct Entry {
    id: i64,
}

#[derive(Deserialize)]
struct Move {
    id: i64,
    up: bool,
}

#[derive(Deserialize)]
struct Remove {
    ids: Vec<i64>,
}

/// The queue's list changed: pages fetch it again, and what is saved ahead follows it.
fn listed(s: &Shared, removed: bool) {
    s.gateway.start(&s.stage);
    s.gateway.queue_changed(removed);
    s.app.hub.queue_changed();
}

/// The id last shown from the queue.
fn place(s: &Shared, db: &rusqlite::Connection) -> crate::Result<i64> {
    match *s.unsaved.lock().unwrap_or_else(PoisonError::into_inner) {
        Some(id) => Ok(id),
        None => plan::at(db),
    }
}

async fn queue(State(shared): S) -> Answer<Json<serde_json::Value>> {
    blocking(shared, |s| {
        let (live, queued) = s.app.hub.peek(|live, _| (live.item.clone(), live.queued));
        let (entries, at, which) = s
            .app
            .lib
            .with(|db| Ok((plan::list(db)?, place(s, db)?, hymns::same_title(db)?)))?;
        // a song or file may have been renamed since it was added
        let current = |item: &Item| plan::name_of(&s.app.lib, item).ok();
        let name = |e: &plan::Entry| match &e.item {
            // a deleted song's number may be another song's by now
            Some(item @ Item::Hymn { id }) if e.gone.is_empty() => {
                let name = current(item).unwrap_or_else(|| e.name.clone());
                match which.get(id) {
                    Some(which) => format!("{name} · {which}"),
                    None => name,
                }
            }
            Some(item @ Item::File { .. }) => current(item).unwrap_or_else(|| e.name.clone()),
            _ => e.name.clone(),
        };
        let mut items = Vec::new();
        let mut unsaved = false;
        for e in &entries {
            let saved = match &e.item {
                Some(Item::Passage {
                    passage,
                    translations,
                }) => s.gateway.ready_offline(passage, translations)?,
                _ => true,
            };
            unsaved |= !saved;
            let about = plan::about(e.item.as_ref(), saved);
            items.push(json!({"id": e.id, "name": name(e), "about": about, "note": e.gone}));
        }
        let last = entries.iter().position(|e| e.id == at);
        // in whichever translation: KJV may have been chosen for it
        let same = |item: &Item| match (item, &live) {
            (Item::Passage { passage: a, .. }, Item::Passage { passage: b, .. }) => a == b,
            _ => *item == live,
        };
        let on = entries
            .iter()
            .find(|e| e.id == queued && e.gone.is_empty() && e.item.as_ref().is_some_and(same));
        let next = entries.get(last.map_or(0, |i| i + 1));
        let next = next.map(|e| json!({"id": e.id, "name": name(e)}));
        let on = on.map(|e| e.id);
        let resting = unsaved.then(|| s.gateway.resting()).flatten();
        Ok(Json(json!({"items": items, "at": at, "on": on, "next": next, "resting": resting})))
    })
    .await
}

async fn queue_add(State(shared): S, body: Body<Add>) -> Answer<Json<serde_json::Value>> {
    let Json(Add { link, name, show }) = body?;
    blocking(shared, move |s| {
        let item = match link {
            Some(link) => {
                let (media, name) = linked(&link, &name)?;
                Item::Media { media, name }
            }
            None => wanted_item(s, show)?,
        };
        let name = plan::name_of(&s.app.lib, &item)?;
        s.app.lib.with(|db| plan::add(db, &item, &name))?;
        listed(s, false);
        Ok(Json(json!({})))
    })
    .await
}

/// Shows one item. The place moves to it even when it fails, so Next item goes on from there.
async fn queue_show(State(shared): S, body: Body<Entry>) -> Answer<Json<serde_json::Value>> {
    let Json(Entry { id }) = body?;
    // a press, even one that ends in an error: a passage still being fetched must not replace it
    let mark = shared.app.hub.act();
    let entry = blocking(shared.clone(), move |s| {
        let entry = s.app.lib.with(|db| {
            let entry = plan::list(db)?.into_iter().find(|e| e.id == id);
            if entry.is_some() {
                // the item is shown all the same, and the place is kept in memory
                let unsaved = plan::set_at(db, id).err().map(|e| {
                    eprintln!("could not save the place in the queue: {e}");
                    id
                });
                if unsaved.is_none() {
                    s.told_unsaved.store(false, Ordering::SeqCst);
                }
                *s.unsaved.lock().unwrap_or_else(PoisonError::into_inner) = unsaved;
            }
            Ok(entry)
        })?;
        s.app.hub.queue_changed();
        entry.ok_or_else(|| bad("That is no longer in the service."))
    })
    .await?;
    if !entry.gone.is_empty() {
        return Err(bad(&entry.gone));
    }
    let mut answer = match entry.item {
        None => return Err(bad("A newer version of the program added this, so it cannot be shown here.")),
        Some(Item::Media { media, name }) => {
            shared.stage.show(media, name, id)?;
            json!(shared.app.hub.current())
        }
        Some(Item::File { file }) => {
            // a file gone from the disk is said, and the projector keeps what it had
            let item = blocking(shared.clone(), move |s| file_item(&s.app, file)).await?;
            json!(changed(shared.clone(), Command::Show(item), id).await?.0)
        }
        Some(item) => match fetch_first(&shared, &item, id, Some(mark)).await? {
            Some(status) => {
                let mut answer = json!(status);
                // what the page needs to offer KJV or ADB1905 instead
                answer["sends"] = json!(item);
                answer
            }
            None => json!(changed(shared.clone(), Command::Show(item), id).await?.0),
        },
    };
    let unsaved = shared.unsaved.lock().unwrap_or_else(PoisonError::into_inner).is_some();
    if unsaved && !shared.told_unsaved.swap(true, Ordering::SeqCst) {
        let said = answer["warning"].as_str().unwrap_or_default();
        let warning = "Shown, but the place in the service is not saved. Check that the disk is not full.";
        answer["warning"] = json!(format!("{said} {warning}").trim());
    }
    Ok(Json(answer))
}

async fn queue_move(State(shared): S, body: Body<Move>) -> Answer<Json<serde_json::Value>> {
    let Json(Move { id, up }) = body?;
    blocking(shared, move |s| {
        s.app.lib.with(|db| plan::step(db, id, up))?;
        listed(s, false);
        Ok(Json(json!({})))
    })
    .await
}

/// One item, or for Clear all the ones that phone saw.
async fn queue_remove(State(shared): S, body: Body<Remove>) -> Answer<Json<serde_json::Value>> {
    let Json(Remove { ids }) = body?;
    blocking(shared, move |s| {
        s.app.lib.with(|db| {
            let unsaved = *s.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
            if plan::remove(db, &ids, unsaved)? {
                *s.unsaved.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
            Ok(())
        })?;
        listed(s, true);
        Ok(Json(json!({})))
    })
    .await
}

// ── Projector ────────────────────────────────────────────────────────────────

#[derive(Serialize)]
struct Info {
    follow_url: String,
    translations: Vec<String>,
    monitors: Vec<Monitor>,
    monitor: Option<String>,
    projector_open: bool,
    /// The translations that are saved as they are used.
    saved: [&'static str; 5],
    /// The sound bank is here.
    sounds: bool,
}

fn read_info(app: &App) -> Answer<Json<Info>> {
    Ok(Json(Info {
        follow_url: (app.follow_url)(),
        translations: stored(&app.lib)?,
        monitors: platform::monitors(),
        monitor: app.lib.setting(MONITOR)?,
        projector_open: app.projector.as_ref().is_some_and(|p| p.is_open()),
        saved: saved::TRANSLATIONS,
        sounds: music::has_bank(&app.data),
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
    let code = qrcode::QrCode::new((shared.app.follow_url)()).map_err(broken)?;
    let svg = code.render::<qrcode::render::svg::Color>().build();
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], svg))
}

// ── Hymns ────────────────────────────────────────────────────────────────────

fn stored_hymn(lib: &Library, id: i64) -> Answer<Hymn> {
    let hymn = lib.with(|db| hymns::get(db, id))?;
    hymn.ok_or_else(|| Fail(StatusCode::NOT_FOUND, "That song no longer exists.".into()))
}

async fn read_hymn(State(shared): S, Path(id): Path<i64>) -> Answer<Response> {
    blocking(shared, move |s| {
        let h = stored_hymn(&s.app.lib, id)?;
        Ok(Json(json!({
            "id": h.id,
            "title": h.title,
            "author": h.author,
            "composer": h.composer,
            "lyrics": h.lyrics,
            "imported": h.source.starts_with("https:"),
        }))
        .into_response())
    })
    .await
}

/// What the editor sends; the rest of a stored hymn stays as it is.
#[derive(Deserialize)]
struct Edited {
    #[serde(default)]
    id: i64,
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    composer: String,
    lyrics: String,
    #[serde(flatten)]
    was: Opened,
}

/// The stored title and words an editor opened with, so it cannot undo another phone's work.
/// A page from before this sends neither, and is not checked.
#[derive(Deserialize)]
struct Opened {
    was_title: Option<String>,
    was_lyrics: Option<String>,
}

impl Opened {
    fn still(&self, stored: &Hymn) -> bool {
        self.was_title.as_ref().is_none_or(|title| *title == stored.title)
            && self.was_lyrics.as_ref().is_none_or(|lyrics| *lyrics == stored.lyrics)
    }
}

fn changed_elsewhere() -> Fail {
    let sentence = "This song was changed on another phone. Copy your words, then open it again.";
    Fail(StatusCode::CONFLICT, sentence.into())
}

async fn save_hymn(State(shared): S, body: Body<Edited>) -> Answer<impl IntoResponse> {
    let Json(edit) = body?;
    blocking(shared, move |s| {
        let title = edit.title.trim().to_string();
        if title.is_empty() {
            return Err(bad("Give the song a title."));
        }
        if hymns::sections(&edit.lyrics).is_empty() {
            return Err(bad("Type the words of the song."));
        }
        let names = [&title, &edit.author, &edit.composer];
        if names.iter().any(|n| n.chars().count() > NAME_CHARS)
            || edit.lyrics.chars().count() > LYRICS_CHARS
        {
            return Err(bad("That is too long for one song."));
        }
        // one lock from the look to the write, or another phone's save could come between
        let id = s.app.lib.with(|db| {
            let old = match edit.id {
                0 => Hymn::default(),
                id => match hymns::get(db, id)? {
                    Some(old) => old,
                    None => return Ok(Err(bad("That song no longer exists."))),
                },
            };
            let typed = (&title, &edit.lyrics.trim().replace("\r\n", "\n"));
            // the same words again, as after a lost answer, are no one else's change
            if edit.id != 0 && !edit.was.still(&old) && typed != (&old.title, &old.lyrics) {
                return Ok(Err(changed_elsewhere()));
            }
            let hymn = Hymn {
                title: typed.0.clone(),
                author: edit.author.trim().into(),
                composer: edit.composer.trim().into(),
                lyrics: typed.1.clone(),
                ..old
            };
            Ok(Ok(hymns::save(db, &hymn)?))
        })??;
        s.app.hub.refresh();
        // a title may now be shared, or no longer
        s.app.hub.queue_changed();
        Ok(Json(json!({"id": id})))
    })
    .await
}

#[derive(Deserialize)]
struct Gone {
    id: i64,
    #[serde(flatten)]
    was: Opened,
}

async fn delete_hymn(State(shared): S, body: Body<Gone>) -> Answer<impl IntoResponse> {
    let Json(Gone { id, was }) = body?;
    blocking(shared, move |s| {
        s.app.lib.with(|db| {
            // together, or a new song could take the number of one still queued
            let tx = db.transaction()?;
            if hymns::get(&tx, id)?.is_some_and(|stored| !was.still(&stored)) {
                return Ok(Err(changed_elsewhere()));
            }
            hymns::delete(&tx, id)?;
            plan::source_gone(&tx, &Item::Hymn { id }, "This song was deleted.")?;
            tx.commit()?;
            Ok(Ok(()))
        })??;
        s.app.hub.refresh();
        s.app.hub.queue_changed();
        Ok(Json(json!({})))
    })
    .await
}

// ── Import ───────────────────────────────────────────────────────────────────

fn progress(shared: &Shared) -> MutexGuard<'_, Import> {
    shared.import.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn import_status(State(shared): S) -> Answer<impl IntoResponse> {
    blocking(shared, |s| {
        let hymns: i64 = s
            .app
            .lib
            .with(|db| Ok(db.query_row("SELECT count(*) FROM hymns", [], |r| r.get(0))?))?;
        let mut status = json!(progress(s).clone());
        status["hymns"] = json!(hymns);
        Ok(Json(status))
    })
    .await
}

const STOPPED: &str = "Stopped. Press Import to continue where it left off.";

/// Runs the import to its end and returns the sentence that says how it went.
fn run_import(shared: &Arc<Shared>) -> String {
    let app = &shared.app;
    let stopped = || shared.stop_import.load(Ordering::Relaxed);
    if let Err(e) = app.lib.backup_before_import(&app.data.join("backups")) {
        eprintln!("no backup, so no import: {e}");
        return format!(
            "The library could not be backed up, so the import did not start. \
             Check that the disk is not full. ({e})"
        );
    }
    progress(shared).message = "Getting the sound bank".into();
    // shortcut: the download cannot be cut off, so Stop only stops waiting for it (it is kept
    // if it arrives whole); make `Fetch` cancellable if the traffic matters
    let other = shared.clone();
    let bank = std::thread::spawn(move || {
        // music can wait; the next Play tries again
        let _ = music::ensure_bank(&other.app.data, &*other.app.fetch);
    });
    while !bank.is_finished() {
        if stopped() {
            return STOPPED.into();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    progress(shared).message = "Importing hymns".into();
    // sleeps in short steps, so Stop does not wait for the pause to end
    let wait = || {
        let end = Instant::now() + app.pause;
        while !stopped() && Instant::now() < end {
            std::thread::sleep(app.pause.min(Duration::from_millis(100)));
        }
        !stopped()
    };
    let incomplete = || -> usize {
        let count = app.lib.with(|db| {
            let sql = "SELECT count(*) FROM hymns WHERE incomplete";
            Ok(db.query_row(sql, [], |r| r.get::<_, i64>(0))?)
        });
        count.map_or(0, |n| n as usize)
    };
    // these are tried again, and filling one in adds no hymn
    let refills = incomplete();
    // the sound bank came from HymnSite too, and a run stopped just now may have asked
    if !wait() {
        return STOPPED.into();
    }
    let done = hymns::import(app.lib.connection(), &*app.fetch, &wait, &|tried, total| {
        if !stopped() {
            let mut now = progress(shared);
            (now.tried, now.total) = (tried, total);
        }
    });
    if stopped() {
        return STOPPED.into();
    }
    match done {
        Ok(added) => {
            let missed = added + refills < progress(shared).total;
            let left = missed || incomplete() > 0;
            // A run that adds nothing is finished too: some files may never come. If this is
            // not saved, the older copy is kept: the safe side.
            if added == 0 || !left {
                let _ = app.lib.import_finished();
            }
            let again = if left {
                " Some could not be fetched completely: run the import again to fill them in."
            } else {
                ""
            };
            format!("Done. Hymns added: {added}.{again}")
        }
        Err(e) if e.is::<ureq::Error>() => {
            eprintln!("hymn import: {e}");
            "HymnSite could not be reached. Check the internet and try again.".into()
        }
        Err(e) => Fail::from(e).1,
    }
}

#[derive(Deserialize)]
struct Run {
    run: bool,
}

async fn import(State(shared): S, body: Body<Run>) -> Answer<impl IntoResponse> {
    let Json(Run { run }) = body?;
    if !run {
        shared.stop_import.store(true, Ordering::Relaxed);
        let mut now = progress(&shared);
        if now.running {
            now.message = "Stopping".into();
        }
        return Ok(Json(json!({})));
    }
    {
        let mut now = progress(&shared);
        if now.running {
            let sentence = "The hymns are already being imported.";
            return Err(Fail(StatusCode::CONFLICT, sentence.into()));
        }
        *now = Import {
            running: true,
            message: "Backing up the library".into(),
            ..Import::default()
        };
        shared.stop_import.store(false, Ordering::Relaxed);
    }
    // its own thread: it runs for a quarter of an hour, whether or not anyone watches
    std::thread::spawn(move || {
        let run = std::panic::AssertUnwindSafe(|| run_import(&shared));
        let message = std::panic::catch_unwind(run)
            .unwrap_or_else(|_| "The import failed. Press Import to try again.".into());
        let mut now = progress(&shared);
        now.running = false;
        now.message = message;
    });
    Ok(Json(json!({})))
}

// ── Saved translations ───────────────────────────────────────────────────────

async fn saved_list(State(shared): S) -> Answer<Response> {
    shared.gateway.start(&shared.stage);
    blocking(shared, |s| {
        let list = s.app.lib.with(|db| {
            let mut list = Vec::new();
            for translation in saved::TRANSLATIONS {
                let sql = "SELECT count(*) FROM saved_verse WHERE translation=?1";
                let used: i64 = db.query_row(sql, [translation], |r| r.get(0))?;
                list.push(json!({
                    "translation": translation,
                    "used": used,
                    "limit": saved::LIMIT,
                    "permitted": saved::is_permitted(db, translation)?,
                }));
            }
            Ok(list)
        })?;
        Ok(Json(list).into_response())
    })
    .await
}

#[derive(Deserialize)]
struct Ticket {
    ticket: u64,
}

async fn saved_wait(
    State(shared): S,
    query: Result<Query<Ticket>, QueryRejection>,
) -> Answer<Json<Status>> {
    let Query(Ticket { ticket }) = query?;
    blocking(shared, move |s| Ok(Json(s.gateway.status(ticket)))).await
}

#[derive(Deserialize)]
struct Copy {
    translation: String,
    permission: String,
    /// The file's text.
    json: String,
}

async fn import_copy(State(shared): S, body: Body<Copy>) -> Answer<impl IntoResponse> {
    let Json(copy) = body?;
    blocking(shared, move |s| {
        let verses = s.app.lib.with(|db| {
            saved::import_permitted(db, &copy.translation, &copy.json, &copy.permission)
        });
        let verses = verses.map_err(|e| {
            if e.is::<serde_json::Error>() {
                bad("That file is not a list of book, chapter, verse and text.")
            } else {
                Fail::from(e)
            }
        })?;
        s.app.hub.refresh();
        s.gateway.verses_changed();
        s.app.hub.queue_changed();
        Ok(Json(json!({"verses": verses})))
    })
    .await
}

// ── Greek and Hebrew ─────────────────────────────────────────────────────────

fn words_progress(shared: &Shared) -> WordsImport {
    let words = &shared.app.words;
    words.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Why words or definitions may be missing; empty once every file is in the library.
fn words_note(shared: &Shared) -> &'static str {
    let now = words_progress(shared);
    match (now.complete, now.running) {
        (true, _) => "",
        (false, true) => "The Greek and Hebrew words are still being downloaded.",
        (false, false) => "The Greek and Hebrew words are not downloaded yet.",
    }
}

async fn words_status(State(shared): S) -> Json<WordsImport> {
    Json(words_progress(&shared))
}

#[derive(Deserialize)]
struct Verses {
    book: u8,
    chapter: u16,
    start: u16,
    end: u16,
}

/// The words of each verse of a passage, whatever translations are shown.
async fn verse_words(
    State(shared): S,
    query: Result<Query<Verses>, QueryRejection>,
) -> Answer<Response> {
    let Query(v) = query?;
    blocking(shared, move |s| {
        let lib = &s.app.lib;
        let passage = Passage {
            book: v.book,
            chapter: v.chapter,
            start: v.start,
            end: v.end,
        };
        // any stored Bible says which verses there are; KJV is the one the words follow
        let mut names = stored(lib)?;
        names.sort_by_key(|n| n != "KJV");
        let mut verses = Vec::new();
        if let Some(translation) = names.first() {
            for verse in lib.verses(translation, &passage)? {
                let found = lib.with(|db| words::words(db, v.book, v.chapter, verse.n))?;
                verses.push(json!({"n": verse.n, "words": found}));
            }
        }
        Ok(Json(json!({"note": words_note(s), "verses": verses})).into_response())
    })
    .await
}

fn stored_definition(shared: &Shared, strongs: &str) -> Answer<words::Definition> {
    let found = shared.app.lib.with(|db| words::definition(db, strongs))?;
    found.ok_or_else(|| match words_note(shared) {
        "" => bad("There is no definition for that word."),
        note => bad(note),
    })
}

#[derive(Deserialize)]
struct Wanting {
    strongs: String,
}

async fn definition(
    State(shared): S,
    query: Result<Query<Wanting>, QueryRejection>,
) -> Answer<Json<words::Definition>> {
    let Query(Wanting { strongs }) = query?;
    blocking(shared, move |s| {
        let found = stored_definition(s, &strongs)
            .map_err(|Fail(_, why)| Fail(StatusCode::NOT_FOUND, why))?;
        Ok(Json(found))
    })
    .await
}

// ── Music ────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Play {
    hymn: i64,
    verses: u32,
    instrument: Instrument,
}

/// Makes the file; the error is a sentence for the control page.
fn rendered(app: &App, midi: &[u8], play: &Play, serial: u64) -> Result<PathBuf, String> {
    let plain = |e: Box<dyn std::error::Error + Send + Sync>| {
        eprintln!("music not made: {e}");
        Fail::from(e).1
    };
    music::ensure_bank(&app.data, &*app.fetch).map_err(plain)?;
    let wanted = || app.hub.wanted(serial);
    music::cached(
        &app.data,
        play.hymn,
        midi,
        play.verses,
        play.instrument,
        &wanted,
    )
    .map_err(plain)
}

async fn play(State(shared): S, body: Body<Play>) -> Answer<impl IntoResponse> {
    let Json(play) = body?;
    let renderer = shared.clone();
    let serial = blocking(shared.clone(), move |s| {
        if !(1..=12).contains(&play.verses) {
            return Err(bad("Choose from 1 to 12 verses."));
        }
        let midi = s.app.lib.with(|db| hymns::music(db, play.hymn))?;
        let midi = midi.ok_or_else(|| bad("This hymn has no music."))?;
        if s.app.projector.as_ref().is_some_and(|p| !p.is_open()) {
            return Err(bad("The projector window is closed, so nothing can play."));
        }
        let serial = s.app.hub.prepare(play.hymn, play.verses, play.instrument)?;
        s.app.hub.act();
        // the first time takes a download, so the answer does not wait for it
        tokio::task::spawn_blocking(move || {
            let file = rendered(&renderer.app, &midi, &play, serial);
            renderer.app.hub.ready(serial, file);
        });
        Ok(serial)
    })
    .await?;
    tokio::spawn(async move {
        while shared.app.hub.watch(serial, SILENT_PROJECTOR) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Heard {
    serial: u64,
    state: Report,
}

/// From the projector page, which has no PIN: only this computer is believed.
async fn report(
    State(shared): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    body: Body<Heard>,
) -> Answer<impl IntoResponse> {
    let Json(Heard { serial, state }) = body?;
    if !is_this_computer(from.ip()) {
        let sentence = "Only the projector can say that.";
        return Err(Fail(StatusCode::FORBIDDEN, sentence.into()));
    }
    blocking(shared, move |s| {
        s.app.hub.report(serial, state);
        Ok(Json(json!({})))
    })
    .await
}

#[derive(Deserialize)]
struct Wanted {
    verses: u32,
    instrument: Instrument,
}

/// `7.wav` as 7.
fn numbered(name: &str, end: &str) -> Option<i64> {
    name.strip_suffix(end)?.parse().ok()
}

/// Never renders: only the file of the music an operator asked for is served.
async fn wav(
    State(shared): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Path(name): Path<String>,
    query: Result<Query<Wanted>, QueryRejection>,
) -> Answer<Response> {
    let Query(w) = query?;
    // the file is read whole into memory, and only the projector here plays it
    if !is_this_computer(from.ip()) {
        let sentence = "Only the projector can play that.";
        return Err(Fail(StatusCode::FORBIDDEN, sentence.into()));
    }
    blocking(shared, move |s| {
        let file =
            numbered(&name, ".wav").and_then(|id| s.app.hub.music_file(id, w.verses, w.instrument));
        let Some(file) = file else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let bytes = std::fs::read(file).map_err(broken)?;
        Ok(([(header::CONTENT_TYPE, "audio/wav")], bytes).into_response())
    })
    .await
}

async fn score(State(shared): S, Path(name): Path<String>) -> Answer<Response> {
    blocking(shared, move |s| {
        let score = match numbered(&name, ".pdf") {
            Some(id) => s.app.lib.with(|db| hymns::score(db, id))?,
            None => None,
        };
        Ok(match score {
            Some(pdf) => ([(header::CONTENT_TYPE, "application/pdf")], pdf).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        })
    })
    .await
}

// ── Files ──

/// The stored file to show; one that is gone is said, not shown as black.
fn file_item(app: &App, file: String) -> Answer<Item> {
    if app.lib.with(|db| files::name_of(db, &file))?.is_none() {
        return Err(bad("That file is no longer there."));
    }
    if !files::folder(&app.data).join(&file).is_file() {
        return Err(bad("That file is missing from the church computer. Add it again."));
    }
    Ok(Item::File { file })
}

fn files_free(data: &std::path::Path) -> Option<u64> {
    let dir = files::folder(data);
    // before the first upload there is no folder to ask about
    platform::free_space(if dir.is_dir() { &dir } else { data })
}

/// A display name: what was typed, else one that says the kind.
fn file_name(typed: &str, video: bool) -> Answer<String> {
    let name = typed.trim();
    if name.chars().count() > NAME_CHARS {
        return Err(bad("That name is too long."));
    }
    Ok(if name.is_empty() { files::usual_name(video) } else { name }.into())
}

async fn list_files(State(shared): S) -> Answer<Json<Vec<files::Stored>>> {
    blocking(shared, |s| Ok(Json(files::list(&s.app.lib, &s.app.data)?))).await
}

#[derive(Deserialize)]
struct Checked {
    size: u64,
    head: Vec<u8>,
}

/// Asked before an upload, so a file that would be refused is not sent first.
async fn check_file(State(shared): S, body: Body<Checked>) -> Answer<impl IntoResponse> {
    let Json(Checked { size, head }) = body?;
    blocking(shared, move |s| {
        files::sniff(&head).map_err(|why| bad(&why))?;
        files::room(size, files::MAX, files_free(&s.app.data)).map_err(|why| bad(&why))?;
        Ok(Json(json!({})))
    })
    .await
}

#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    name: String,
}

/// The body is the file itself, streamed to disk.
async fn upload(
    State(shared): S,
    headers: HeaderMap,
    query: Result<Query<Named>, QueryRejection>,
    body: axum::body::Body,
) -> Answer<impl IntoResponse> {
    let Query(Named { name }) = query?;
    // a name sent from the page may carry the extension
    let name = name.trim();
    let name = match name.rsplit_once('.') {
        Some((stem, end)) if ["jpg", "jpeg", "png", "mp4", "webm"].iter().any(|e| end.eq_ignore_ascii_case(e)) => stem,
        _ => name,
    };
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse().ok());
    let name = if name.is_empty() { String::new() } else { file_name(name, false)? };
    let app = shared.app.clone();
    let free = || files_free(&app.data);
    let body = body.into_data_stream();
    let file = files::receive(&app.lib, &app.data, &name, length, body, files::MAX, files::IDLE, free)
        .await
        .map_err(|why| bad(&why))?;
    Ok(Json(json!({"file": file})))
}

fn rename(lib: &Library, file: &str, name: &str) -> Answer<()> {
    lib.with(|db| Ok(db.execute("UPDATE files SET name = ?2 WHERE file = ?1", [file, name])?))?;
    Ok(())
}

#[derive(Deserialize)]
struct Rename {
    file: String,
    name: String,
}

async fn rename_file(State(shared): S, body: Body<Rename>) -> Answer<impl IntoResponse> {
    let Json(Rename { file, name }) = body?;
    blocking(shared, move |s| {
        let name = file_name(&name, files::is_video(&file))?;
        rename(&s.app.lib, &file, &name)?;
        s.app.hub.refresh();
        s.app.hub.queue_changed();
        Ok(Json(json!({})))
    })
    .await
}

#[derive(Deserialize)]
struct Unwanted {
    file: String,
}

async fn delete_file(State(shared): S, body: Body<Unwanted>) -> Answer<impl IntoResponse> {
    let Json(Unwanted { file }) = body?;
    blocking(shared, move |s| {
        let mut rest = None;
        s.app.hub.remove_file(&file, |file| {
            rest = files::delist(&s.app.lib, &s.app.data, file)?;
            Ok(())
        })?;
        s.app.hub.queue_changed();
        // up to 4 GB: not while the screen waits
        if let Some(path) = rest {
            files::unlink(&path);
        }
        Ok(Json(json!({})))
    })
    .await
}

async fn press_file(shared: Arc<Shared>, serial: u64, press: stage::Press) -> Answer<()> {
    let watched = shared.clone();
    let order = blocking(shared, move |s| {
        let closed = s.app.projector.as_ref().is_some_and(|p| !p.is_open());
        if matches!(press, stage::Press::Play) && closed {
            return Err(bad("The projector window is closed, so nothing can play."));
        }
        Ok(s.app.hub.clip_press(serial, press)?)
    })
    .await?;
    if let Some(order) = order {
        tokio::spawn(async move {
            while watched.app.hub.clip_watch(order, SILENT_PROJECTOR) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
    Ok(())
}

/// From the projector page, like [`report`].
async fn file_report(
    State(shared): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    body: Body<ClipHeard>,
) -> Answer<impl IntoResponse> {
    let Json(mut heard) = body?;
    if !is_this_computer(from.ip()) {
        let sentence = "Only the projector can say that.";
        return Err(Fail(StatusCode::FORBIDDEN, sentence.into()));
    }
    blocking(shared, move |s| {
        // the page cannot tell a bad format from a file that is gone
        if matches!(heard.state, ClipReport::Unplayable) {
            let file = s.app.hub.peek(|live, _| live.item.clone());
            if let Item::File { file } = file
                && !files::folder(&s.app.data).join(file).is_file()
            {
                heard.state = ClipReport::Missing;
            }
        }
        s.app.hub.clip_report(&heard);
        Ok(Json(json!({})))
    })
    .await
}

/// A stored file, whole or the range asked for. No PIN: this computer gets any, another only the
/// picture on screen now.
async fn stored_file(
    State(shared): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Answer<Response> {
    let on_screen = shared.app.hub.peek(|live, _| {
        !live.blank && live.item == (Item::File { file: name.clone() })
    });
    let picture_on_screen = on_screen && !files::is_video(&name);
    if !(picture_on_screen || is_this_computer(from.ip())) {
        let sentence = "That file is not on the screen.";
        return Err(Fail(StatusCode::FORBIDDEN, sentence.into()));
    }
    // only a listed name reaches the disk
    let (listed, path) = (name.clone(), files::folder(&shared.app.data).join(&name));
    let listed = blocking(shared, move |s| Ok(s.app.lib.with(|db| files::name_of(db, &listed))?)).await?;
    if listed.is_none() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        Err(e) => return Err(broken(e)),
    };
    let len = file.metadata().await.map_err(broken)?.len();
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (status, first, count) = match asked.and_then(|r| files::range(r, len)) {
        None => (StatusCode::OK, 0, len),
        Some(Ok((first, last))) => (StatusCode::PARTIAL_CONTENT, first, last - first + 1),
        Some(Err(())) => {
            let said = [(header::CONTENT_RANGE, format!("bytes */{len}"))];
            return Ok((StatusCode::RANGE_NOT_SATISFIABLE, said).into_response());
        }
    };
    file.seek(std::io::SeekFrom::Start(first)).await.map_err(broken)?;
    let pieces = futures_util::stream::try_unfold(file.take(count), |mut rest| async move {
        let mut piece = vec![0; 64 * 1024];
        let read = rest.read(&mut piece).await?;
        piece.truncate(read);
        std::io::Result::Ok((read > 0).then_some((piece, rest)))
    });
    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, files::content_type(&name)),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::ACCEPT_RANGES, "bytes"),
            // a phone must not keep a picture after it has left the screen
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::body::Body::from_stream(pieces),
    )
        .into_response();
    let sent = response.headers_mut();
    sent.insert(header::CONTENT_LENGTH, count.into());
    if status == StatusCode::PARTIAL_CONTENT {
        let said = format!("bytes {first}-{}/{len}", first + count - 1);
        sent.insert(header::CONTENT_RANGE, said.parse().map_err(broken)?);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(dir: &std::path::Path) -> Arc<Shared> {
        let lib = Arc::new(Library::open(&dir.join("library.db")).unwrap());
        let app = App {
            lib: lib.clone(),
            hub: Arc::new(Hub::load(lib.clone()).unwrap()),
            projector: None,
            follow_url: Arc::new(String::new),
            data: dir.into(),
            fetch: Arc::new(|_| Err("no network".into())),
            pause: Duration::ZERO,
            words: Arc::default(),
            player: None,
            settle: Duration::ZERO,
            pages: Arc::new(|_| Err("no network".into())),
            page_pause: Duration::ZERO,
        };
        Arc::new(Shared {
            stage: Stage::new(app.hub.clone(), None, Duration::ZERO),
            gateway: Gateway::new(lib.clone(), app.hub.clone(), app.pages.clone(), Duration::ZERO),
            auth: Auth::new(lib),
            app,
            import: Mutex::default(),
            stop_import: AtomicBool::new(false),
            unsaved: Mutex::default(),
            told_unsaved: AtomicBool::new(false),
        })
    }

    /// Another device on the church Wi-Fi.
    const OTHER: ([u8; 4], u16) = ([192, 168, 1, 7], 5000);

    #[tokio::test]
    async fn a_report_from_another_computer_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let heard = Heard {
            serial: 1,
            state: Report::Playing,
        };
        let from = ConnectInfo(SocketAddr::from(OTHER));
        let answer = report(State(shared(dir.path())), from, Ok(Json(heard))).await;
        let Err(Fail(status, _)) = answer else {
            panic!("believed");
        };
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn another_computer_cannot_fetch_the_music() {
        let dir = tempfile::tempdir().unwrap();
        let from = ConnectInfo(SocketAddr::from(OTHER));
        let wanted = Query(Wanted {
            verses: 1,
            instrument: Instrument::Piano,
        });
        let name = Path("1.wav".to_string());
        let answer = wav(State(shared(dir.path())), from, name, Ok(wanted)).await;
        let status = answer.map_or_else(|f| f.0, |r| r.status());
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// The dictionary search as the route runs it, past the guards (they read the database).
    fn words_for_love(shared: Arc<Shared>) -> Vec<serde_json::Value> {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let wanted = Find {
                q: "love".into(),
                within: Within::Dictionary,
                lyrics: 0,
            };
            let answer = find(State(shared), Ok(Query(wanted))).await;
            let body = answer
                .unwrap_or_else(|_| panic!("search failed"))
                .into_body();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
    }

    fn define(shared: &Shared, strongs: &str) {
        let add = |db: &mut rusqlite::Connection| {
            db.execute(
                "INSERT INTO definitions VALUES (?1, 'ἀγάπη', 'agapē', 'love', '')",
                [strongs],
            )?;
            Ok(())
        };
        shared.app.lib.with(add).unwrap();
    }

    fn words_complete(shared: &Shared) {
        shared.app.words.lock().unwrap().complete = true;
    }

    #[test]
    fn a_warm_dictionary_search_needs_no_database() {
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(dir.path());
        define(&shared, "G0026");
        words_complete(&shared);
        assert_eq!(words_for_love(shared.clone()).len(), 1);
        let (done, wait) = std::sync::mpsc::channel();
        let other = shared.clone();
        let found = shared.app.lib.with(move |_| {
            std::thread::spawn(move || done.send(words_for_love(other)));
            Ok(wait.recv_timeout(Duration::from_secs(10)))
        });
        let found = found.unwrap().expect("the search waited for the database");
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_half_imported_dictionary_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(dir.path());
        shared.app.words.lock().unwrap().running = true;
        define(&shared, "G0001");
        assert_eq!(words_for_love(shared.clone()).len(), 1);
        define(&shared, "G0002");
        assert_eq!(words_for_love(shared.clone()).len(), 2);
        // the last of it arrives, then the import ends
        define(&shared, "G0003");
        words_complete(&shared);
        assert_eq!(words_for_love(shared).len(), 3);
    }

    #[tokio::test]
    async fn keep_alive_is_a_named_ping() {
        let silent = tokio_stream::pending::<Result<Event, std::convert::Infallible>>();
        let response = Sse::new(silent)
            .keep_alive(pings(Duration::from_millis(1)))
            .into_response();
        let first = response.into_body().into_data_stream().next().await;
        assert_eq!(first.unwrap().unwrap(), "event: ping\ndata: 1\n\n");
    }

    // ── Files ──

    /// A stored picture and video, and the state around them.
    fn with_files(dir: &std::path::Path) -> Arc<Shared> {
        let shared = shared(dir);
        std::fs::create_dir_all(dir.join("files")).unwrap();
        for name in ["p.png", "v.mp4"] {
            std::fs::write(dir.join("files").join(name), b"bytes").unwrap();
        }
        let listed = "INSERT INTO files(file, name) VALUES ('p.png', 'P'), ('v.mp4', 'V')";
        shared.app.lib.with(|db| Ok(db.execute_batch(listed)?)).unwrap();
        shared
    }

    async fn status(shared: &Arc<Shared>, from: ([u8; 4], u16), file: &str) -> StatusCode {
        let from = ConnectInfo(SocketAddr::from(from));
        let name = Path(file.to_string());
        let answer = stored_file(State(shared.clone()), from, name, HeaderMap::new()).await;
        answer.map_or_else(|f| f.0, |r| r.status())
    }

    #[tokio::test]
    async fn another_computer_gets_only_the_picture_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let shared = with_files(dir.path());
        let here = ([127, 0, 0, 1], 5000);
        let show = |file: &str| {
            let item = Item::File { file: file.into() };
            shared.app.hub.apply(Command::Show(item)).unwrap();
        };
        assert_eq!(status(&shared, OTHER, "p.png").await, StatusCode::FORBIDDEN);
        assert_eq!(status(&shared, here, "p.png").await, StatusCode::OK);
        show("p.png");
        assert_eq!(status(&shared, OTHER, "p.png").await, StatusCode::OK);
        assert_eq!(status(&shared, OTHER, "v.mp4").await, StatusCode::FORBIDDEN);
        shared.app.hub.apply(Command::Blank).unwrap();
        assert_eq!(status(&shared, OTHER, "p.png").await, StatusCode::FORBIDDEN);
        show("v.mp4");
        assert_eq!(status(&shared, OTHER, "v.mp4").await, StatusCode::FORBIDDEN);
        assert_eq!(status(&shared, here, "v.mp4").await, StatusCode::OK);
    }

    #[tokio::test]
    async fn another_computer_cannot_report_on_a_video() {
        let dir = tempfile::tempdir().unwrap();
        let heard = ClipHeard {
            serial: 1,
            order: 1,
            state: ClipReport::Playing,
            at: 0.0,
            length: 0.0,
            silent: false,
        };
        let from = ConnectInfo(SocketAddr::from(OTHER));
        let answer = file_report(State(shared(dir.path())), from, Ok(Json(heard))).await;
        let Err(Fail(status, _)) = answer else {
            panic!("believed");
        };
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn the_address_for_phones_is_looked_up_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let now = Arc::new(Mutex::new("http://10.0.0.1:7777/".to_string()));
        let mut app = shared(dir.path()).app.clone();
        let asked = now.clone();
        app.follow_url = Arc::new(move || asked.lock().unwrap().clone());
        let code = |app: &App| read_info(app).map(|info| info.0.follow_url).ok();
        assert_eq!(code(&app).as_deref(), Some("http://10.0.0.1:7777/"));
        // the router restarted
        *now.lock().unwrap() = "http://10.0.0.2:7777/".into();
        assert_eq!(code(&app).as_deref(), Some("http://10.0.0.2:7777/"));
    }

    #[test]
    fn a_start_removes_a_half_copied_file() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("files/x.mp4.part");
        std::fs::create_dir_all(dir.path().join("files")).unwrap();
        std::fs::write(&part, b"half").unwrap();
        let _ = router(shared(dir.path()).app.clone());
        assert!(!part.exists());
    }
}
