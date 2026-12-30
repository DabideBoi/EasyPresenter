//! Canva and YouTube in the projector's Chromium, driven over the DevTools protocol.
use std::{path::{Path, PathBuf}, sync::Arc, sync::MutexGuard, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{net::TcpStream, sync::{Mutex, watch}, time::{Instant, sleep, timeout, timeout_at}};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use crate::{Result, platform::PORT_FILE};

/// A command, waiting included. Loading gets longer: church internet can be slow.
const COMMAND: Duration = Duration::from_secs(5);
const LOAD: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Media {
    Canva { url: String },
    YouTube { id: String, start: u32 },
}

/// Only `https` links to Canva and YouTube.
pub fn parse_link(link: &str) -> Option<Media> {
    let link = link.trim();
    if link.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return None;
    }
    // phones capitalise the first letter
    if !link.get(..8)?.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = &link[8..];
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let param = |name: &str| {
        query.split('&').chain(fragment.split('&')).find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
    };
    let id = match host.as_str() {
        "canva.com" | "www.canva.com" | "canva.link" => {
            if parts.is_empty() {
                return None;
            }
            if parts[0] == "design" && matches!(parts.last(), Some(&("edit" | "watch"))) {
                *parts.last_mut()? = "view";
            }
            let mark = if query.is_empty() { "" } else { "?" };
            let url = format!("https://{host}/{}{mark}{query}", parts.join("/"));
            return Some(Media::Canva { url });
        }
        "youtu.be" => *parts.first()?,
        "youtube.com" | "www.youtube.com" | "m.youtube.com" => match parts[..] {
            ["watch"] => param("v")?,
            ["shorts" | "live" | "embed", id] => id,
            _ => return None,
        },
        _ => return None,
    };
    let start = param("t").or_else(|| param("start")).map_or(0, seconds);
    is_video_id(id).then(|| Media::YouTube { id: id.into(), start })
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// "90", "90s", "1m30s" or "1h2m3s"; anything else is the beginning.
fn seconds(t: &str) -> u32 {
    let (mut total, mut n) = (0u32, 0u32);
    for c in t.chars() {
        let unit = match c {
            '0'..='9' => {
                n = n.saturating_mul(10).saturating_add(c as u32 - '0' as u32);
                continue;
            }
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return 0,
        };
        total = total.saturating_add(n.saturating_mul(unit));
        n = 0;
    }
    total.saturating_add(n)
}

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
pub struct Slide {
    pub current: u32,
    pub total: u32,
}

#[derive(Serialize, Clone, PartialEq, Debug)]
pub enum Video {
    Loading,
    Playing,
    Paused,
    Ended,
    Failed(String),
}

/// Every command opens its own connection, so one stuck page or a long load holds up nothing else.
#[derive(Clone)]
pub struct Browser(Arc<Inner>);

struct Inner {
    profile: PathBuf,
    /// Never held across an await.
    state: std::sync::Mutex<State>,
    /// One Next or Back at a time, so a double press sees the first one's slide.
    pressing: Mutex<()>,
    /// Told when a load in progress is no longer wanted.
    stop_loading: watch::Sender<()>,
}

#[derive(Default)]
struct State {
    /// The DevTools address, which changes when the browser restarts.
    address: String,
    media: Option<Tab>,
    /// Replaced media tabs, closed once something else is in front.
    old: Vec<String>,
}

#[derive(Clone)]
struct Tab {
    target: String,
    /// The YouTube video it was opened for; `None` for Canva.
    video: Option<String>,
}

struct Conn {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    last: u64,
}

/// Where a slide show is: Canva's own counter, if it can be read, and the address's `#n`.
type Position = (Option<(u32, u32)>, String);

/// Outside YouTube's watch page (no `ep`), a video that was playing is marked, for `RESUME`.
const PAUSE: &str = "window.ep && (ep.hold = true); document.querySelectorAll('video').forEach(v => {
    if (!window.ep && !v.paused) v.dataset.epResume = 1;
    v.pause();
})";

/// Plays again what `PAUSE` stopped: a video or animation inside a slide.
const RESUME: &str = "document.querySelectorAll('video[data-ep-resume]').forEach(v => {
    delete v.dataset.epResume;
    v.play().catch(() => {});
})";

/// Asks for full screen unless it is there already, and says whether it is. Safe to repeat, unlike
/// the player's `f` key or button: those switch it off again when full screen is slow to come.
const FULL_SCREEN: &str = "!!document.fullscreenElement
    || (document.querySelector('#movie_player')?.requestFullscreen().catch(() => {}), false)";

/// Run in the watch page with the video's id, before anything else in it and again with every
/// command. It switches YouTube's Autoplay off with the player's own switch, and otherwise only
/// listens to the video so that nothing starts before Play, the video stops short of its end and
/// another video is paused at once. An advertisement is left alone, apart from the wait for Play.
/// Returns the state, and why when it failed.
const WATCH: &str = r#"(id => {
    const moved = () => new URL(location.href).searchParams.get('v') !== id;
    const ad = () => !!document.querySelector('.html5-video-player.ad-showing');
    const pause = () => document.querySelectorAll('video').forEach(v => v.pause());
    // left on, it counts down to another video at the end, even though `ended` is swallowed;
    // a page without the switch (yet) is fine, this is tried again
    const autoplayOff = () => document.querySelector('.ytp-autonav-toggle-button[aria-checked="true"]')?.click();
    autoplayOff();
    if (!window.ep) {
        window.ep = { hold: true, ended: false };
        document.addEventListener('play', e => { if (ep.hold || moved()) e.target.pause(); }, true);
        document.addEventListener('timeupdate', e => {
            const v = e.target;
            autoplayOff();
            if (ep.hold || moved()) return v.pause();
            if (ad()) return;
            ep.ended = v.duration - v.currentTime < 1;
            if (ep.ended) v.pause();
        }, true);
        // if the end is reached all the same, YouTube must not hear of it
        document.addEventListener('ended', e => { if (!ad()) { ep.ended = true; e.stopImmediatePropagation(); } }, true);
    }
    if (ep.hold || moved()) pause();
    const failed = why => ['failed', why];
    const shown = selector => [...document.querySelectorAll(selector)].find(e => e.checkVisibility() && e.innerText.trim());
    const words = e => e.innerText.trim().replace(/\s+/g, ' ').slice(0, 150);
    if (location.hostname.startsWith('consent.')) return failed('YouTube is asking for cookie consent instead of showing the video.');
    if (location.hostname === 'accounts.google.com') return failed('YouTube is asking to sign in instead of showing the video.');
    if (location.pathname.startsWith('/sorry')) return failed('YouTube is checking for a robot instead of showing the video.');
    const wall = shown('ytd-consent-bump-v2-lightbox, ytd-player-error-message-renderer, yt-playability-error-supported-renderers, .ytp-error');
    if (wall) return failed(`YouTube says: ${words(wall)}`);
    if (!navigator.onLine) return failed('There is no internet connection.');
    if (moved()) return failed('YouTube moved to another video, so it was paused.');
    const v = document.querySelector('video');
    if (!v) return [null];
    if (v.error) return failed('YouTube could not play this video.');
    if (ep.ended && !ad()) return ['ended'];
    return [v.paused ? 'paused' : v.readyState < 3 ? 'loading' : 'playing'];
})"#;
impl Conn {
    async fn call(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.last += 1;
        let id = self.last;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        self.socket.send(Message::text(message.to_string())).await?;
        while let Some(message) = self.socket.next().await {
            let Message::Text(text) = message? else { continue };
            let mut reply: Value = serde_json::from_str(&text)?;
            if reply["id"] != id {
                continue;
            }
            if let Some(error) = reply["error"]["message"].as_str() {
                return Err(format!("the projector browser refused: {error}").into());
            }
            return Ok(reply["result"].take());
        }
        Err("the projector browser closed".into())
    }

    async fn attach(&mut self, target: &str) -> Result<String> {
        let params = json!({ "targetId": target, "flatten": true });
        string(&self.call(None, "Target.attachToTarget", params).await?["sessionId"])
    }

    /// Runs JavaScript in a tab and returns its value.
    async fn run(&mut self, session: &str, expression: &str) -> Result<Value> {
        let params = json!({ "expression": expression, "returnByValue": true, "userGesture": true });
        let mut reply = self.call(Some(session), "Runtime.evaluate", params).await?;
        if !reply["exceptionDetails"].is_null() {
            return Err("the page could not do that".into());
        }
        Ok(reply["result"]["value"].take())
    }

    async fn position(&mut self, session: &str) -> Result<Position> {
        // Canva's "Go to page" button holds "n / N"; slide text such as "3/4" is not it.
        const POSITION: &str = r#"(() => {
            const m = document.querySelector('[aria-label="Go to page"]')?.innerText.match(/(\d+)\s*\/\s*(\d+)/);
            return [m ? [+m[1], +m[2]] : null, location.hash];
        })()"#;
        Ok(serde_json::from_value(self.run(session, POSITION).await?)?)
    }

    /// `None` until the page has a video.
    async fn watch(&mut self, session: &str, id: &str) -> Result<Option<Video>> {
        // the id is 11 safe characters, checked by `load`
        let value = self.run(session, &format!("{WATCH}('{id}')")).await?;
        let (state, why): (Option<String>, Option<String>) = match value.as_array().map(Vec::as_slice) {
            Some([state]) => (serde_json::from_value(state.clone())?, None),
            _ => serde_json::from_value(value)?,
        };
        Ok(state.map(|state| match state.as_str() {
            "playing" => Video::Playing,
            "paused" => Video::Paused,
            "ended" => Video::Ended,
            "loading" => Video::Loading,
            _ => Video::Failed(why.unwrap_or_default()),
        }))
    }

    /// Only the tab in front can be full screen, and the real page can take over a second to do it.
    async fn full_screen(&mut self, session: &str) -> Result<()> {
        // short enough to leave time to switch to the projector page within a command
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            // an error is the page reloading itself: ask again
            if matches!(timeout_at(end, self.run(session, FULL_SCREEN)).await, Ok(Ok(Value::Bool(true)))) {
                return Ok(());
            }
            sleep(Duration::from_millis(200)).await;
        }
        Err("The video could not be shown full screen.".into())
    }

    /// Holds the connection until its tab is closed: the script `fill` registered lives only as long.
    async fn keep(mut self) {
        while let Some(Ok(message)) = self.socket.next().await {
            if message.to_text().is_ok_and(|text| text.contains(r#""method":"Target.detachedFromTarget""#)) {
                return;
            }
        }
    }

    /// Ids and addresses of the open tabs.
    async fn pages(&mut self) -> Result<Vec<(String, String)>> {
        let reply = self.call(None, "Target.getTargets", json!({})).await?;
        let targets = reply["targetInfos"].as_array().into_iter().flatten();
        targets
            .filter(|t| t["type"] == "page")
            .map(|t| Ok((string(&t["targetId"])?, string(&t["url"])?)))
            .collect()
    }

    async fn create_tab(&mut self) -> Result<String> {
        let params = json!({ "url": "about:blank", "background": true });
        string(&self.call(None, "Target.createTarget", params).await?["targetId"])
    }

    async fn close(&mut self, target: &str) {
        // already gone is as good as closed
        let _ = self.call(None, "Target.closeTarget", json!({ "targetId": target })).await;
    }

    async fn activate(&mut self, target: &str) -> Result<()> {
        self.call(None, "Target.activateTarget", json!({ "targetId": target })).await?;
        Ok(())
    }

    /// Closes video and slide tabs nobody is tracking any more; an orphaned video would keep playing.
    async fn close_leftovers(&mut self) -> Result<()> {
        let (media, others): (Vec<_>, Vec<_>) = self
            .pages()
            .await?
            .into_iter()
            .partition(|(_, url)| {
                parse_link(url).is_some() || cfg!(debug_assertions) && path(url) == "/stand-in/watch"
            });
        if others.is_empty() && !media.is_empty() {
            self.create_tab().await?; // closing the last tab would close the browser
        }
        for (target, _) in media {
            self.close(&target).await;
        }
        Ok(())
    }

    /// Opens `url` in a background tab and waits until it is fit to be seen.
    async fn fill(&mut self, target: &str, url: &str, video: Option<&str>) -> Result<()> {
        let session = self.attach(target).await?;
        if let Some(id) = video {
            // a page that reloads itself starts playing, so the listeners must be there first, every time
            let source = format!("window === top && {WATCH}('{id}')");
            self.call(Some(&session), "Page.enable", json!({})).await?;
            self.call(Some(&session), "Page.addScriptToEvaluateOnNewDocument", json!({ "source": source })).await?;
        }
        let reply = self.call(Some(&session), "Page.navigate", json!({ "url": url })).await?;
        if let Some(error) = reply["errorText"].as_str() {
            return Err(format!("Could not open the page. Is the internet working? ({error})").into());
        }
        // Errors while waiting are the page changing under us; the caller's limit ends a dead one.
        let mut since = None;
        loop {
            if let Some(id) = video {
                match self.watch(&session, id).await {
                    Ok(Some(Video::Failed(why))) => return Err(why.into()),
                    Ok(Some(state)) if state != Video::Loading => {
                        // The page rebuilds its video, and a refusal can follow it.
                        if since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
                            return Ok(());
                        }
                    }
                    _ => since = None,
                }
            } else {
                if matches!(self.position(&session).await, Ok((Some(_), _))) {
                    return Ok(());
                }
                // A page without a readable counter is shown as it is, a while after loading.
                if matches!(self.run(&session, "document.readyState === 'complete'").await, Ok(Value::Bool(true)))
                    && since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(5)
                {
                    return Ok(());
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
    }
}

const STARTING: &str = "the projector browser is still starting";

/// Asks the browser on `port` for its WebSocket address. Blocks.
fn browser_address(port: u16) -> Result<String> {
    // Chromium moves to [::1] when another program has taken the port on 127.0.0.1. Asked first:
    // normally nothing is there, which is known at once, while the other program may never answer.
    address_at("[::1]", port).or_else(|_| address_at("127.0.0.1", port))
}

fn address_at(host: &str, port: u16) -> Result<String> {
    // never through a proxy from the environment
    let config = ureq::Agent::config_builder().proxy(None).max_redirects(0);
    let agent: ureq::Agent = config.timeout_global(Some(Duration::from_secs(2))).build().into();
    let text = agent
        .get(format!("http://{host}:{port}/json/version"))
        .call()
        .and_then(|mut reply| reply.body_mut().read_to_string())
        .map_err(|_| STARTING)?;
    let reply: Value = serde_json::from_str(&text)?;
    let address = string(&reply["webSocketDebuggerUrl"])?;
    if !address.starts_with(&format!("ws://{host}:{port}/")) {
        return Err("unexpected answer from the projector browser".into());
    }
    Ok(address)
}

fn string(value: &Value) -> Result<String> {
    Ok(value.as_str().ok_or("unexpected answer from the projector browser")?.into())
}

/// The path of an address, without query or fragment.
fn path(url: &str) -> &str {
    let url = url.split(['?', '#']).next().unwrap_or("");
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    rest.find('/').map_or("", |start| &rest[start..])
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work).await.unwrap_or_else(|_| Err("the projector browser did not answer in time".into()))
}

/// Forgets the browser's address when dropped, unless disarmed.
struct Retry<'a>(Option<(&'a Browser, String)>);

impl Drop for Retry<'_> {
    fn drop(&mut self) {
        if let Some((browser, address)) = &self.0 {
            let mut state = browser.state();
            // another command may have met a newer browser, or loaded something, meanwhile
            if state.address == *address && state.media.is_none() {
                state.address.clear();
            }
        }
    }
}

impl State {
    fn replace(&mut self, tab: Tab) {
        self.old.extend(self.media.replace(tab).map(|t| t.target));
    }
}

impl Browser {
    /// Finds the browser by the port in `<profile>/devtools-port`, written when it was started.
    pub async fn connect(profile: &Path) -> Result<Browser> {
        let browser = Browser(Arc::new(Inner {
            profile: profile.into(),
            state: Default::default(),
            pressing: Mutex::new(()),
            stop_loading: watch::Sender::new(()),
        }));
        within(COMMAND, browser.open()).await?;
        Ok(browser)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A new connection. A browser seen for the first time is cleared of leftover media tabs.
    async fn open(&self) -> Result<Conn> {
        let file = std::fs::read_to_string(self.0.profile.join(PORT_FILE))
            .map_err(|_| "the projector browser is not running")?;
        let port: u16 = file.trim().parse().map_err(|_| STARTING)?;
        let address = tokio::task::spawn_blocking(move || browser_address(port)).await??;
        let (socket, _) = connect_async(&address).await?;
        let mut conn = Conn { socket, last: 0 };
        let new = {
            let mut state = self.state();
            let new = state.address != address;
            if new {
                *state = State { address: address.clone(), ..State::default() };
            }
            new
        };
        if new {
            // failed or cut off by the time limit: the next command must try again
            let mut retry = Retry(Some((self, address)));
            conn.close_leftovers().await?;
            retry.0 = None;
        }
        Ok(conn)
    }

    /// A connection attached to the media tab.
    async fn media(&self) -> Result<(Conn, Tab, String)> {
        let mut conn = self.open().await?;
        let tab = self.state().media.clone().ok_or("no Canva or YouTube item is loaded")?;
        let session = conn.attach(&tab.target).await?;
        Ok((conn, tab, session))
    }

    async fn close_old(&self, conn: &mut Conn) {
        let old = std::mem::take(&mut self.state().old);
        for target in old {
            conn.close(&target).await;
        }
    }

    /// Loads in a background tab; `local` is this program's address.
    pub async fn load(&self, media: &Media, local: &str) -> Result<()> {
        match media {
            // the stand-in pages of the tests; a release build takes only real links
            Media::Canva { url }
                if parse_link(url).as_ref() == Some(media)
                    || cfg!(debug_assertions) && url.starts_with(&format!("{local}/")) =>
            {
                self.put_up(url, None).await
            }
            Media::YouTube { id, start } if is_video_id(id) => {
                // the tests' stand-in watch page; a release build takes only YouTube's
                let site = if cfg!(debug_assertions) && local.ends_with("/stand-in") {
                    local
                } else {
                    "https://www.youtube.com"
                };
                self.put_up(&format!("{site}/watch?v={id}&t={start}s"), Some(id)).await
            }
            _ => Err("not a Canva or YouTube link".into()),
        }
    }

    /// Makes `url` the media tab, unless the projector or another load is asked for meanwhile.
    async fn put_up(&self, url: &str, video: Option<&str>) -> Result<()> {
        self.0.stop_loading.send_replace(());
        let mut stop = self.0.stop_loading.subscribe();
        let deadline = Instant::now() + LOAD;
        let (mut conn, target) = within(COMMAND, async {
            let mut conn = self.open().await?;
            let target = conn.create_tab().await?;
            Ok((conn, target))
        })
        .await?;
        let filled = tokio::select! {
            biased;
            _ = stop.changed() => Err("loading was stopped".into()),
            filled = timeout_at(deadline, conn.fill(&target, url, video)) => filled.unwrap_or_else(|_| {
                Err(if video.is_some() {
                    "YouTube did not answer. Check the internet."
                } else {
                    "The page took too long to load. Check the internet."
                }
                .into())
            }),
        };
        let result = filled.and_then(|()| {
            let mut state = self.state();
            if stop.has_changed()? {
                return Err("loading was stopped".into());
            }
            state.replace(Tab { target: target.clone(), video: video.map(String::from) });
            Ok(())
        });
        if result.is_err() {
            let _ = within(COMMAND, async {
                conn.close(&target).await;
                Ok(())
            })
            .await;
        } else if video.is_some() {
            tokio::spawn(conn.keep());
        }
        result
    }

    pub async fn show_media(&self) -> Result<()> {
        let stop = self.0.stop_loading.subscribe();
        within(COMMAND, async {
            let (mut conn, tab, session) = self.media().await?;
            // a Blank while this was on its way must not be covered, or played behind
            if stop.has_changed()? {
                return Err("The projector was asked for meanwhile.".into());
            }
            conn.activate(&tab.target).await?;
            if let Some(id) = &tab.video {
                // the page may be reloading itself; `full_screen` is what must succeed
                let _ = timeout(Duration::from_millis(500), conn.watch(&session, id)).await;
                self.full_screen(&mut conn, &session).await?;
            } else if !stop.has_changed()? {
                let _ = timeout(Duration::from_millis(500), conn.run(&session, RESUME)).await;
            }
            self.close_old(&mut conn).await;
            Ok(())
        })
        .await
    }

    /// Stops any load, pauses video, then switches.
    pub async fn show_projector(&self) -> Result<()> {
        self.0.stop_loading.send_replace(());
        within(COMMAND, async {
            let mut conn = self.open().await?;
            let media = self.state().media.clone();
            if let Some(tab) = media {
                // a stuck media page must not keep the verse off the screen
                let _ = timeout(Duration::from_secs(1), async {
                    let session = conn.attach(&tab.target).await?;
                    conn.run(&session, PAUSE).await
                })
                .await;
            }
            self.to_projector(&mut conn).await?;
            self.close_old(&mut conn).await;
            Ok(())
        })
        .await
    }

    async fn to_projector(&self, conn: &mut Conn) -> Result<()> {
        let pages = conn.pages().await?;
        let (projector, _) = pages
            .iter()
            .find(|(_, url)| path(url) == "/projector")
            .ok_or("The projector page is not open.")?;
        conn.activate(projector).await
    }

    /// The ordinary watch page, with its comments, must never stay in front.
    async fn full_screen(&self, conn: &mut Conn, session: &str) -> Result<()> {
        let filled = conn.full_screen(session).await;
        if filled.is_err() {
            // a page that cannot be paused must still leave the projector
            let _ = timeout(Duration::from_millis(500), conn.run(session, PAUSE)).await;
            self.to_projector(conn).await?;
        }
        filled
    }

    pub async fn next(&self) -> Result<()> {
        self.arrow("ArrowRight", 39).await
    }

    pub async fn back(&self) -> Result<()> {
        self.arrow("ArrowLeft", 37).await
    }

    async fn arrow(&self, key: &str, code: u32) -> Result<()> {
        within(COMMAND, async {
            let _turn = self.0.pressing.lock().await;
            let (mut conn, tab, session) = self.media().await?;
            if tab.video.is_some() {
                return Ok(()); // no slides; on the watch page the arrows would seek
            }
            let forward = key == "ArrowRight";
            let before = conn.position(&session).await?;
            // Right on Canva's last slide opens "Thanks for viewing!".
            // shortcut: animation steps left on the last slide are not played, read Canva's steps if one is needed
            if forward && before.0.is_some_and(|(current, total)| current >= total) {
                return Ok(());
            }
            press(&mut conn, &session, key, key, code).await?;
            // Wait to see it move. An animation step changes nothing, hence the limit.
            let end = Instant::now() + Duration::from_secs(1);
            while Instant::now() < end {
                if conn.position(&session).await? != before {
                    return Ok(());
                }
                sleep(Duration::from_millis(50)).await;
            }
            // Without a counter, nothing moving means the end screen opened: close it.
            // With no `#n` either there is nothing to judge by, so the press stands.
            // shortcut: an animation step is undone when the counter is unreadable, fix the selector if Canva renames it
            if forward && before.0.is_none() && !before.1.is_empty() {
                press(&mut conn, &session, "ArrowLeft", "ArrowLeft", 37).await?;
            }
            Ok(())
        })
        .await
    }

    pub async fn slide(&self) -> Result<Option<Slide>> {
        within(COMMAND, async {
            if self.state().media.as_ref().is_none_or(|tab| tab.video.is_some()) {
                return Ok(None);
            }
            let (mut conn, _, session) = self.media().await?;
            let (counter, _) = conn.position(&session).await?;
            Ok(counter.map(|(current, total)| Slide { current, total }))
        })
        .await
    }

    /// Whether the media tab's computer says it has internet. Asks no site.
    pub async fn online(&self) -> Result<bool> {
        within(COMMAND, async {
            let (mut conn, _, session) = self.media().await?;
            Ok(conn.run(&session, "navigator.onLine").await? != false)
        })
        .await
    }

    /// `None` when the item is not a video. Puts a video in front back in full screen if it lost it.
    pub async fn video(&self) -> Result<Option<Video>> {
        within(COMMAND, async {
            if self.state().media.as_ref().is_none_or(|tab| tab.video.is_none()) {
                return Ok(None);
            }
            let (mut conn, tab, session) = self.media().await?;
            let id = tab.video.ok_or("no video is loaded")?;
            let state = conn.watch(&session, &id).await?.unwrap_or(Video::Loading);
            // lost to a reload or YouTube's own scripts; the next call sees whether it came back
            let _ = conn.run(&session, &format!("document.hidden || {FULL_SCREEN}")).await;
            Ok(Some(state))
        })
        .await
    }

    pub async fn play(&self) -> Result<()> {
        let stop = self.0.stop_loading.subscribe();
        within(COMMAND, async {
            let (mut conn, session, state) = self.video_tab().await?;
            if let Video::Failed(why) = state {
                return Err(why.into());
            }
            if conn.run(&session, "document.hidden").await? == true {
                return Err("Show the video before playing it.".into());
            }
            self.full_screen(&mut conn, &session).await?;
            // the projector or another item may have been asked for while waiting
            if stop.has_changed()? {
                return Err("The video was not started.".into());
            }
            conn.run(&session, "ep.hold = false; void document.querySelector('video')?.play()").await?;
            Ok(())
        })
        .await
    }

    pub async fn pause(&self) -> Result<()> {
        within(COMMAND, async {
            let (mut conn, session, _) = self.video_tab().await?;
            conn.run(&session, PAUSE).await?;
            Ok(())
        })
        .await
    }

    /// Never to the very end, which would start another video.
    pub async fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Err("not a time".into());
        }
        let seconds = seconds.max(0.0);
        within(COMMAND, async {
            let (mut conn, session, _) = self.video_tab().await?;
            let script = format!(
                "document.querySelector('.html5-video-player.ad-showing') ? false : (v => {{
                    v.currentTime = Math.max(0, Math.min({seconds}, v.duration - 2 || {seconds}));
                    return true;
                }})(document.querySelector('video'))"
            );
            if conn.run(&session, &script).await? != true {
                return Err("An advertisement is playing. Try again when it ends.".into());
            }
            Ok(())
        })
        .await
    }

    /// The video's tab with the listeners in place.
    async fn video_tab(&self) -> Result<(Conn, String, Video)> {
        let (mut conn, tab, session) = self.media().await?;
        let id = tab.video.ok_or("no video is loaded")?;
        let state = conn.watch(&session, &id).await?.unwrap_or(Video::Loading);
        Ok((conn, session, state))
    }

    /// JPEG of the media tab.
    pub async fn picture(&self) -> Result<Vec<u8>> {
        within(COMMAND, async {
            let (mut conn, _, session) = self.media().await?;
            let params = json!({ "format": "jpeg", "quality": 70 });
            let reply = conn.call(Some(&session), "Page.captureScreenshot", params).await?;
            Ok(STANDARD.decode(string(&reply["data"])?)?)
        })
        .await
    }

    /// Canva's sign-in page, in front, in place of the media tab.
    pub async fn open_canva_login(&self) -> Result<()> {
        self.put_up("https://www.canva.com/login", None).await?;
        self.show_media().await
    }
}

async fn press(conn: &mut Conn, session: &str, key: &str, code: &str, number: u32) -> Result<()> {
    for kind in ["keyDown", "keyUp"] {
        let params = json!({ "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": number });
        conn.call(Some(session), "Input.dispatchKeyEvent", params).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canva(url: &str) -> Option<Media> {
        Some(Media::Canva { url: url.into() })
    }
    fn yt(start: u32) -> Option<Media> {
        Some(Media::YouTube { id: "aqz-KE-bpKQ".into(), start })
    }

    #[tokio::test]
    async fn a_port_nothing_listens_on_is_still_starting() {
        let profile = tempfile::tempdir().unwrap();
        let error = || async { Browser::connect(profile.path()).await.err().unwrap().to_string() };
        assert_eq!(error().await, "the projector browser is not running");
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        for file in [free.to_string(), String::new()] {
            std::fs::write(profile.path().join(PORT_FILE), file).unwrap();
            assert_eq!(error().await, "the projector browser is still starting");
        }
    }

    #[test]
    fn canva_links() {
        let view = "https://www.canva.com/design/DAF1/abc_-9/view";
        for end in ["view", "edit", "watch", "edit#3"] {
            assert_eq!(parse_link(&format!("https://www.canva.com/design/DAF1/abc_-9/{end}")), canva(view));
        }
        assert_eq!(
            parse_link(" https://canva.com/design/DAF1/abc/edit?utm_source=x "),
            canva("https://canva.com/design/DAF1/abc/view?utm_source=x")
        );
        assert_eq!(parse_link("https://canva.link/q1w2e3"), canva("https://canva.link/q1w2e3"));
    }

    #[test]
    fn youtube_links() {
        for link in [
            "https://youtube.com/watch?v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch?feature=shared&v=aqz-KE-bpKQ",
            "https://m.youtube.com/watch?v=aqz-KE-bpKQ",
            "https://youtu.be/aqz-KE-bpKQ?si=xyz",
            "https://www.youtube.com/shorts/aqz-KE-bpKQ",
            "https://www.youtube.com/live/aqz-KE-bpKQ?feature=share",
            "https://www.youtube.com/embed/aqz-KE-bpKQ",
        ] {
            assert_eq!(parse_link(link), yt(0), "{link}");
        }
        assert_eq!(parse_link("https://youtu.be/aqz-KE-bpKQ?t=90"), yt(90));
        assert_eq!(parse_link("https://www.youtube.com/watch?v=aqz-KE-bpKQ&t=1m30s"), yt(90));
        assert_eq!(parse_link("https://youtu.be/aqz-KE-bpKQ?t=1h2m3s"), yt(3723));
        assert_eq!(parse_link("https://youtu.be/aqz-KE-bpKQ?t=junk"), yt(0));
    }

    #[test]
    fn phones_capitalise_https() {
        assert_eq!(parse_link("Https://youtu.be/aqz-KE-bpKQ"), yt(0));
        assert_eq!(parse_link("HTTPS://youtu.be/aqz-KE-bpKQ"), yt(0));
    }

    #[test]
    fn refused_links() {
        for link in [
            "http://www.canva.com/design/DAF1/abc/view",
            "http://youtu.be/aqz-KE-bpKQ",
            "https://canva.com.evil.example/x",
            "https://evilcanva.com",
            "https://evilcanva.com/x",
            "https://www.canva.com@evil.example/x",
            "https://www.canva.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://youtu.be/aqz-KE-bpK",
            "https://youtu.be/aqz-KE-bpKQQ",
            "https://www.youtube.com/watch?v=aqz-KE-bp%3C",
            "https://www.youtube.com/",
        ] {
            assert_eq!(parse_link(link), None, "{link}");
        }
    }
}
