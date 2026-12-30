//! Canva and YouTube in the projector's Chromium, driven over the DevTools protocol.
use std::{path::{Path, PathBuf}, sync::Arc, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{net::TcpStream, sync::{Mutex, MutexGuard}, time::{Instant, sleep, timeout}};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use crate::Result;

const TIMEOUT: Duration = Duration::from_secs(5);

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
    let rest = link.strip_prefix("https://")?;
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

#[derive(Clone)]
pub struct Browser(Arc<Inner>);

struct Inner {
    profile: PathBuf,
    state: Mutex<State>,
}

struct State {
    conn: Conn,
    media: Option<Tab>,
    /// Replaced media tabs, closed once something else is in front.
    old: Vec<String>,
}

#[derive(Clone)]
struct Tab {
    target: String,
    session: String,
    canva: bool,
}

struct Conn {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    last: u64,
}

impl Conn {
    async fn open(profile: &Path) -> Result<Conn> {
        let file = std::fs::read_to_string(profile.join("DevToolsActivePort"))
            .map_err(|_| "the projector browser is not running")?;
        let (port, path) = file.trim().split_once('\n').ok_or("the projector browser is still starting")?;
        let url = format!("ws://127.0.0.1:{}{}", port.trim().parse::<u16>()?, path.trim());
        let (socket, _) = timeout(TIMEOUT, connect_async(url))
            .await
            .map_err(|_| "the projector browser did not answer")??;
        Ok(Conn { socket, last: 0 })
    }

    async fn call(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.last += 1;
        let id = self.last;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let reply = async {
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
        };
        timeout(TIMEOUT, reply).await.map_err(|_| "the projector browser did not answer in time")?
    }

    /// Runs JavaScript in a tab and returns its value.
    async fn run(&mut self, tab: &Tab, expression: &str) -> Result<Value> {
        let params = json!({ "expression": expression, "returnByValue": true, "userGesture": true });
        let mut reply = self.call(Some(&tab.session), "Runtime.evaluate", params).await?;
        if !reply["exceptionDetails"].is_null() {
            return Err("the page could not do that".into());
        }
        Ok(reply["result"]["value"].take())
    }

    async fn slide(&mut self, tab: &Tab) -> Result<Option<Slide>> {
        // Canva's counter "n / N" is the last such text on the page, after any slide text.
        const COUNTER: &str = r"[...document.body.innerText.matchAll(/(\d+)\s*\/\s*(\d+)/g)]
            .map(m => [+m[1], +m[2]]).filter(([n, of]) => n >= 1 && n <= of).pop() ?? null";
        if !tab.canva {
            return Ok(None);
        }
        let value = self.run(tab, COUNTER).await?;
        let found: Option<(u32, u32)> = serde_json::from_value(value)?;
        Ok(found.map(|(current, total)| Slide { current, total }))
    }

    async fn close(&mut self, target: &str) {
        // already gone is as good as closed
        let _ = self.call(None, "Target.closeTarget", json!({ "targetId": target })).await;
    }

    async fn activate(&mut self, target: &str) -> Result<()> {
        self.call(None, "Target.activateTarget", json!({ "targetId": target })).await?;
        Ok(())
    }

    /// A new background tab showing `url`, or an error if it could not be opened.
    async fn open_tab(&mut self, url: &str, canva: bool) -> Result<Tab> {
        let params = json!({ "url": "about:blank", "background": true });
        let target = string(&self.call(None, "Target.createTarget", params).await?["targetId"])?;
        let opened = async {
            let params = json!({ "targetId": target, "flatten": true });
            let session = string(&self.call(None, "Target.attachToTarget", params).await?["sessionId"])?;
            let reply = self.call(Some(&session), "Page.navigate", json!({ "url": url })).await?;
            match reply["errorText"].as_str() {
                Some(error) => Err(format!("could not open the page. Is the internet working? ({error})").into()),
                None => Ok(Tab { target: target.clone(), session, canva }),
            }
        }
        .await;
        if opened.is_err() {
            self.close(&target).await;
        }
        opened
    }
}

fn string(value: &Value) -> Result<String> {
    Ok(value.as_str().ok_or("unexpected answer from the projector browser")?.into())
}

impl State {
    fn media(&self) -> Result<Tab> {
        Ok(self.media.clone().ok_or("no Canva or YouTube item is loaded")?)
    }

    async fn close_old(&mut self) {
        for target in std::mem::take(&mut self.old) {
            self.conn.close(&target).await;
        }
    }

    fn replace(&mut self, tab: Tab) {
        self.old.extend(self.media.replace(tab).map(|t| t.target));
    }
}

impl Browser {
    /// Reads `<profile>/DevToolsActivePort`, written by the running Chromium.
    pub async fn connect(profile: &Path) -> Result<Browser> {
        let state = State { conn: Conn::open(profile).await?, media: None, old: Vec::new() };
        Ok(Browser(Arc::new(Inner { profile: profile.into(), state: Mutex::new(state) })))
    }

    /// One command at a time. Reconnects first if the browser was restarted.
    async fn state(&self) -> Result<MutexGuard<'_, State>> {
        let mut state = self.0.state.lock().await;
        if state.conn.call(None, "Browser.getVersion", json!({})).await.is_err() {
            state.conn = Conn::open(&self.0.profile).await?;
            state.media = None;
            state.old.clear();
        }
        Ok(state)
    }

    /// Loads in a background tab; `local` is this program's address.
    pub async fn load(&self, media: &Media, local: &str) -> Result<()> {
        let (url, canva) = match media {
            Media::Canva { url } if parse_link(url).is_some() || url.starts_with(&format!("{local}/")) => {
                (url.clone(), true)
            }
            Media::YouTube { id, start } if is_video_id(id) => {
                (format!("{local}/youtube.html?v={id}&start={start}"), false)
            }
            _ => return Err("not a Canva or YouTube link".into()),
        };
        let mut state = self.state().await?;
        let tab = state.conn.open_tab(&url, canva).await?;
        // Give the page a chance to finish before anyone sees it; a slow one is shown as it is.
        let end = Instant::now() + TIMEOUT;
        while Instant::now() < end {
            let done = state.conn.run(&tab, "document.readyState === 'complete'").await;
            let counted = !canva || matches!(state.conn.slide(&tab).await, Ok(Some(_)));
            if matches!(done, Ok(Value::Bool(true))) && counted {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        state.replace(tab);
        Ok(())
    }

    pub async fn show_media(&self) -> Result<()> {
        let mut state = self.state().await?;
        let tab = state.media()?;
        state.conn.activate(&tab.target).await?;
        state.close_old().await;
        Ok(())
    }

    /// Pauses video, then switches.
    pub async fn show_projector(&self) -> Result<()> {
        const PAUSE: &str = "window.command?.('pauseVideo'); document.querySelectorAll('video').forEach(v => v.pause())";
        let mut state = self.state().await?;
        if let Some(tab) = state.media.clone() {
            // a stuck media page must not keep the verse off the screen
            let _ = state.conn.run(&tab, PAUSE).await;
        }
        let targets = state.conn.call(None, "Target.getTargets", json!({})).await?;
        let media = state.media.as_ref().map(|t| t.target.as_str());
        let pages: Vec<&Value> = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page")
            .filter(|t| t["targetId"].as_str() != media)
            .filter(|t| !state.old.iter().any(|old| t["targetId"] == old.as_str()))
            .collect();
        let projector = pages
            .iter()
            .find(|t| t["url"].as_str().is_some_and(|u| u.ends_with("/projector")))
            .or(pages.first())
            .ok_or("the projector page is not open")?;
        let projector = string(&projector["targetId"])?;
        state.conn.activate(&projector).await?;
        state.close_old().await;
        Ok(())
    }

    pub async fn next(&self) -> Result<()> {
        self.arrow("ArrowRight", 39, true).await
    }

    pub async fn back(&self) -> Result<()> {
        self.arrow("ArrowLeft", 37, false).await
    }

    async fn arrow(&self, key: &str, code: u32, forward: bool) -> Result<()> {
        let mut state = self.state().await?;
        let tab = state.media()?;
        let before = state.conn.slide(&tab).await?;
        // Right on Canva's last slide opens "Thanks for viewing!".
        // shortcut: animation steps left on the last slide are not played, read Canva's steps if one is needed
        if forward && before.is_some_and(|s| s.current >= s.total) {
            return Ok(());
        }
        for kind in ["keyDown", "keyUp"] {
            let params = json!({ "type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code });
            state.conn.call(Some(&tab.session), "Input.dispatchKeyEvent", params).await?;
        }
        // Wait for the counter, so a quick second press sees the new slide.
        // An animation step leaves it unchanged, hence the limit.
        if before.is_some() {
            let end = Instant::now() + Duration::from_secs(1);
            while Instant::now() < end && state.conn.slide(&tab).await? == before {
                sleep(Duration::from_millis(50)).await;
            }
        }
        Ok(())
    }

    pub async fn slide(&self) -> Result<Option<Slide>> {
        let mut state = self.state().await?;
        match state.media.clone() {
            Some(tab) => state.conn.slide(&tab).await,
            None => Ok(None),
        }
    }

    pub async fn play(&self) -> Result<()> {
        self.command("command('playVideo')").await
    }

    pub async fn pause(&self) -> Result<()> {
        self.command("command('pauseVideo')").await
    }

    pub async fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Err("not a time".into());
        }
        self.command(&format!("command('seekTo', [{}, true])", seconds.max(0.0))).await
    }

    /// Calls the function `web/youtube.js` provides.
    async fn command(&self, expression: &str) -> Result<()> {
        let mut state = self.state().await?;
        let tab = state.media()?;
        state.conn.run(&tab, expression).await?;
        Ok(())
    }

    /// JPEG of the media tab.
    pub async fn picture(&self) -> Result<Vec<u8>> {
        let mut state = self.state().await?;
        let tab = state.media()?;
        let params = json!({ "format": "jpeg", "quality": 70 });
        let reply = state.conn.call(Some(&tab.session), "Page.captureScreenshot", params).await?;
        Ok(STANDARD.decode(string(&reply["data"])?)?)
    }

    /// Canva's sign-in page, in front, in place of the media tab.
    pub async fn open_canva_login(&self) -> Result<()> {
        let mut state = self.state().await?;
        let tab = state.conn.open_tab("https://www.canva.com/login", false).await?;
        state.conn.activate(&tab.target).await?;
        state.replace(tab);
        state.close_old().await;
        Ok(())
    }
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
