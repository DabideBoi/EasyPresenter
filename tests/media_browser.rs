//! Browser control against stand-in pages in headless Chromium. No network.
use std::{path::Path, process::{Child, Command, Stdio}, sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering::SeqCst}}, time::Duration};

use axum::{Router, extract::{Path as Seg, State}, response::Html, routing::get};
use easypresenter::{media::{Browser, Media, Video}, platform::PORT_FILE};
use tokio::time::{Instant, sleep};

type Log = Arc<Mutex<Vec<String>>>;

/// `?offline` says there is no internet; `?nocounter` has no counter element, only `#n`; `?freeze` hangs on the first key.
const SLIDES: &str = r#"<!DOCTYPE html><button aria-label="Go to page">1 / 3</button><p>Lesson 3/4</p><video muted></video><canvas></canvas><script>
let n = 1, over = false;
const say = s => fetch('/report/' + s), counter = document.querySelector('button');
say('webdriver-' + navigator.webdriver);
if (location.search === '?nocounter') counter.remove();
if (location.search === '?offline') Object.defineProperty(navigator, 'onLine', { get: () => false });
addEventListener('keydown', e => {
  if (location.search === '?freeze') for (;;);
  if (e.key === 'ArrowRight') { if (over) return; if (n < 3) location.hash = ++n; else { over = true; say('overlay'); } }
  if (e.key === 'ArrowLeft') { if (over) { over = false; say('closed'); } else if (n > 1) location.hash = --n; }
  counter.textContent = n + ' / 3';
  say('at-' + n);
});
document.onvisibilitychange = () => say('slides-' + document.visibilityState);
const v = document.querySelector('video'), cv = document.querySelector('canvas');
cv.getContext('2d').fillRect(0, 0, 9, 9);
v.srcObject = cv.captureStream(5);
v.onplaying = () => say('playing');
v.onpause = () => say('paused');
v.play();
</script>"#;

const PROJECTOR: &str = r#"<!DOCTYPE html><script>
document.onvisibilitychange = () => fetch('/report/projector-' + document.visibilityState);
</script>"#;

/// Stands in for YouTube's watch page: it starts by itself, loads at `t`, goes in and out of full
/// screen on `f` and moves to another video when its own ends. The id picks how it misbehaves.
const WATCH: &str = r#"<!DOCTYPE html><div id="movie_player" class="html5-video-player"><video></video></div><script>
const query = new URLSearchParams(location.search), id = query.get('v');
const say = s => fetch('/report/' + s), v = document.querySelector('video'), player = movie_player;
/** silence, so that length, position and the end are real */
const clip = seconds => {
  const n = seconds * 8000, b = new DataView(new ArrayBuffer(44 + n));
  const text = (at, t) => [...t].forEach((c, i) => b.setUint8(at + i, c.charCodeAt(0)));
  text(0, 'RIFF'); b.setUint32(4, 36 + n, true); text(8, 'WAVEfmt '); b.setUint32(16, 16, true);
  b.setUint16(20, 1, true); b.setUint16(22, 1, true); b.setUint32(24, 8000, true); b.setUint32(28, 8000, true);
  b.setUint16(32, 1, true); b.setUint16(34, 8, true); text(36, 'data'); b.setUint32(40, n, true);
  for (let i = 0; i < n; i++) b.setUint8(44 + i, 128);
  return URL.createObjectURL(new Blob([b], { type: 'audio/wav' }));
};
const feature = () => {
  player.classList.remove('ad-showing');
  v.src = clip(130);
  v.addEventListener('loadedmetadata', () => v.currentTime = parseInt(query.get('t')) || 0, { once: true });
};
if (id === 'botcheck000') {
  player.innerHTML = '<div class="ytp-error">Sign in to confirm you are not a bot</div>';
} else {
  if (id === 'advert00000') { player.classList.add('ad-showing'); v.src = clip(4); } else feature();
  v.play();
  setTimeout(() => v.play(), 1500);
}
// YouTube's Autoplay switch, and its countdown to another video, which needs no `ended` event
const autoplay = document.createElement('button');
autoplay.innerHTML = `<div class="ytp-autonav-toggle-button" aria-checked="${id !== 'autooff0000'}">`;
const toggle = autoplay.firstChild, on = () => toggle.getAttribute('aria-checked') === 'true';
autoplay.onclick = () => { toggle.setAttribute('aria-checked', !on()); say('autoplay-clicked'); };
if (id === 'lateswitch0') v.addEventListener('playing', () => setTimeout(() => player.append(autoplay), 500), { once: true });
else if (id !== 'noswitch000') player.append(autoplay);
let countdown;
v.addEventListener('pause', () => {
  if (v.duration - v.currentTime < 1) countdown ??= setTimeout(() => {
    if (on() && autoplay.isConnected) { history.pushState(null, '', '?v=nextvideo00'); say('moved-on'); }
  }, 5000);
});
v.addEventListener('seeked', () => say('at-second-' + Math.round(v.currentTime)));
v.addEventListener('playing', () => v.paused || say('playing'));
v.addEventListener('pause', () => say('paused'));
v.addEventListener('ended', () => {
  if (player.classList.contains('ad-showing')) { say('ad-over'); feature(); v.play(); return; }
  history.pushState(null, '', '?v=nextvideo00'); say('moved-on'); v.src = clip(30); v.play();
});
v.addEventListener('playing', () => {
  if (id === 'moves000000') setTimeout(() => history.pushState(null, '', '?v=nextvideo00'), 500);
  if (id === 'offline0000') Object.defineProperty(navigator, 'onLine', { get: () => false });
});
if (id === 'nofull00000') document.documentElement.requestFullscreen = player.requestFullscreen = () => Promise.reject();
if (id === 'slowfull000') {
  const enter = player.requestFullscreen;
  player.requestFullscreen = async () => { await new Promise(done => setTimeout(done, 1500)); return enter.call(player); };
}
// after a seek to 5 s, not full screen for a while, then said to be, in front or not
if (id === 'fullagain00') v.addEventListener('seeked', () => {
  if (Math.round(v.currentTime) !== 5) return;
  const back = Date.now() + 1500;
  Object.defineProperty(document, 'fullscreenElement', { get: () => Date.now() > back ? player : null });
});
// no full screen, and the video cannot be paused either
if (id === 'nopause0000') player.requestFullscreen = () => { v.pause = () => { throw new Error(); }; return Promise.reject(); };
// full screen is lost behind the projector, and every request for it is told
if (id === 'leftfull000') {
  const enter = player.requestFullscreen;
  player.requestFullscreen = () => { say('asked-full'); return enter.call(player); };
  document.addEventListener('visibilitychange', () => document.hidden && document.exitFullscreen());
}
// errors for a moment after it is shown, as while YouTube reloads its page
if (id === 'reloading00') document.addEventListener('visibilitychange', () => {
  const enter = player.requestFullscreen;
  let state = 1, full = 2;
  Object.defineProperty(navigator, 'onLine', { get: () => { if (state-- > 0) throw new Error(); return true; } });
  player.requestFullscreen = () => { if (full-- > 0) throw new Error(); return enter.call(player); };
}, { once: true });
addEventListener('keydown', e => {
  if (e.key !== 'f') return;
  setTimeout(() => document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen(),
    id === 'slowfull000' ? 1500 : 0);
});
if (id === 'losesfull00') v.addEventListener('playing', () => setTimeout(() => document.exitFullscreen(), 1000), { once: true });
// a page that reloads itself, once: some time after loading, or while playing
const reload = after => {
  if (sessionStorage.reloaded) return;
  setTimeout(() => { sessionStorage.reloaded = 1; location.reload(); }, after);
};
if (sessionStorage.reloaded) say('reloaded');
if (id === 'reloads0000') reload(3500);
if (id === 'reloadplay0') v.addEventListener('playing', () => setTimeout(() => v.paused || reload(0), 1000));
document.addEventListener('fullscreenchange', () => say(document.fullscreenElement ? 'full-screen' : 'windowed'));
</script>"#;

struct Chromium(Child);
impl Drop for Chromium {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn chromium(profile: &Path, url: &str) -> Chromium {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    chromium_on(port, profile, url)
}

fn chromium_on(port: u16, profile: &Path, url: &str) -> Chromium {
    std::fs::write(profile.join(PORT_FILE), port.to_string()).unwrap();
    let child = Command::new("chromium")
        .args(["--headless=new", "--no-first-run"])
        .arg(format!("--remote-debugging-port={port}"))
        .args(["--autoplay-policy=no-user-gesture-required", "--password-store=basic"])
        // nothing but this computer can be reached
        .arg("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1")
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("chromium");
    Chromium(child)
}

async fn connect(profile: &Path) -> Browser {
    for _ in 0..50 {
        if let Ok(b) = Browser::connect(profile).await {
            return b;
        }
        sleep(Duration::from_millis(200)).await;
    }
    panic!("no browser");
}

/// Serves the stand-ins; the real YouTube page is under /real/.
async fn serve() -> (String, Log) {
    let log = Log::default();
    let app = Router::new()
        .route("/projector", get(|| async { Html(PROJECTOR) }))
        .route("/slides", get(|| async { Html(SLIDES) }))
        .route("/stand-in/watch", get(|| async { Html(WATCH) }))
        .route("/hang", get(std::future::pending::<()>))
        .route("/report/{what}", get(|State(log): State<Log>, Seg(what): Seg<String>| async move {
            log.lock().unwrap().push(what);
        }))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (local, log)
}

async fn wait_for(log: &Log, what: &str) {
    for _ in 0..50 {
        if log.lock().unwrap().iter().any(|s| s == what) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("never reported {what}: {:?}", log.lock().unwrap());
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_port_taken_by_another_program_does_not_lose_the_browser() {
    let (local, _) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    // never answers
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = other.local_addr().unwrap().port();
    let _chromium = chromium_on(port, profile.path(), &format!("{local}/projector"));
    connect(profile.path()).await.show_projector().await.unwrap();
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn drives_slides_video_and_tabs() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let first = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    assert!(b.show_media().await.is_err(), "nothing loaded yet");

    let slides = Media::Canva { url: format!("{local}/slides") };
    b.load(&slides, &local).await.unwrap();
    wait_for(&log, "playing").await;
    wait_for(&log, "webdriver-false").await; // or YouTube stops every video
    b.show_media().await.unwrap();
    wait_for(&log, "slides-visible").await;
    wait_for(&log, "projector-hidden").await;

    let at = async |b: &Browser| b.slide().await.unwrap().map(|s| (s.current, s.total));
    assert_eq!(at(&b).await, Some((1, 3)));
    b.next().await.unwrap();
    assert_eq!(at(&b).await, Some((2, 3)));
    b.back().await.unwrap();
    assert_eq!(at(&b).await, Some((1, 3)));
    for _ in 0..5 {
        b.next().await.unwrap();
    }
    assert_eq!(at(&b).await, Some((3, 3)));
    sleep(Duration::from_millis(300)).await;
    assert!(!log.lock().unwrap().iter().any(|s| s == "overlay"));

    assert_eq!(b.picture().await.unwrap()[..3], [0xff, 0xd8, 0xff]);

    log.lock().unwrap().clear();
    b.show_projector().await.unwrap();
    wait_for(&log, "paused").await;
    wait_for(&log, "projector-visible").await;
    wait_for(&log, "slides-hidden").await;
    assert_eq!(b.video().await.unwrap(), None);

    // an address that is neither Canva nor ours is refused, and a dead one is an error
    assert!(b.load(&Media::Canva { url: "file:///etc/passwd".into() }, &local).await.is_err());
    assert!(b.load(&Media::Canva { url: "https://www.canva.com/x".into() }, &local).await.is_err());
    // only what parse_link itself would give
    let raw = Media::Canva { url: "https://www.canva.com/design/a/b/edit".into() };
    assert_eq!(b.load(&raw, &local).await.unwrap_err().to_string(), "not a Canva or YouTube link");

    drop(first);
    assert!(b.slide().await.is_err());
    let _second = chromium(profile.path(), &format!("{local}/projector"));
    connect(profile.path()).await; // wait until it is up
    b.load(&slides, &local).await.unwrap();
    b.show_media().await.unwrap();
    assert_eq!(at(&b).await, Some((1, 3)));
}


fn video(id: &str) -> Media {
    Media::YouTube { id: id.into(), start: 30 }
}

/// Addresses of the open tabs.
fn tabs(profile: &Path) -> Vec<String> {
    let port = std::fs::read_to_string(profile.join(PORT_FILE)).unwrap();
    let list = ureq::get(format!("http://127.0.0.1:{port}/json/list")).call().unwrap().body_mut().read_to_string().unwrap();
    let list: Vec<serde_json::Value> = serde_json::from_str(&list).unwrap();
    list.iter().filter(|t| t["type"] == "page").map(|t| t["url"].as_str().unwrap().into()).collect()
}

async fn wait_video(b: &Browser, want: Video) {
    for _ in 0..30 {
        if b.video().await.unwrap() == Some(want.clone()) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("never {want:?}: {:?}", b.video().await);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn without_a_counter_next_never_leaves_the_end_screen() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector?screen=1#top"));
    let b = connect(profile.path()).await;
    b.load(&Media::Canva { url: format!("{local}/slides?nocounter") }, &local).await.unwrap();
    b.show_media().await.unwrap();
    for _ in 0..2 {
        b.next().await.unwrap();
    }
    wait_for(&log, "at-3").await;
    assert!(!log.lock().unwrap().iter().any(|s| s == "overlay"));
    assert_eq!(b.slide().await.unwrap(), None);
    b.next().await.unwrap();
    wait_for(&log, "overlay").await;
    wait_for(&log, "closed").await;
    log.lock().unwrap().clear();
    b.back().await.unwrap();
    wait_for(&log, "at-2").await;
    // the projector page is found whatever its query and fragment
    b.show_projector().await.unwrap();
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn every_video_plays_full_screen_on_its_watch_page() {
    let (local, log) = serve().await;
    let stand_in = format!("{local}/stand-in");
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    let count = |what: &str| log.lock().unwrap().iter().filter(|s| *s == what).count();

    let media = Media::YouTube { id: "aqz-KE-bpKQ".into(), start: 120 };
    b.load(&media, &stand_in).await.unwrap();
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
    assert_eq!(b.play().await.unwrap_err().to_string(), "Show the video before playing it.");

    b.show_media().await.unwrap();
    wait_for(&log, "full-screen").await;
    wait_for(&log, "at-second-120").await; // nothing loads before the tab is seen
    sleep(Duration::from_secs(1)).await;
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused)); // until Play
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
    b.pause().await.unwrap();
    wait_video(&b, Video::Paused).await;

    // away and back: full screen again
    b.show_projector().await.unwrap();
    wait_for(&log, "projector-visible").await;
    log.lock().unwrap().clear();
    b.show_media().await.unwrap();
    wait_for(&log, "full-screen").await;

    // the end, reached by seeking past it, goes nowhere
    b.seek(10_000.0).await.unwrap();
    wait_for(&log, "at-second-128").await;
    b.play().await.unwrap();
    wait_video(&b, Video::Ended).await;
    sleep(Duration::from_secs(6)).await; // longer than YouTube's countdown
    assert_eq!(count("moved-on"), 0);
    assert_eq!(b.video().await.unwrap(), Some(Video::Ended));
    b.seek(5.0).await.unwrap();
    wait_video(&b, Video::Paused).await;
    assert_eq!(b.slide().await.unwrap(), None);
    b.next().await.unwrap(); // nothing to do for a video
}

/// The stand-in `id` loaded and put in front.
async fn shown(id: &str) -> (Browser, Log, tempfile::TempDir, Chromium) {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    b.load(&video(id), &format!("{local}/stand-in")).await.unwrap();
    b.show_media().await.unwrap();
    (b, log, profile, chromium)
}

fn count(log: &Log, what: &str) -> usize {
    log.lock().unwrap().iter().filter(|s| *s == what).count()
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_video_in_a_slide_plays_again_after_blank() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    b.load(&Media::Canva { url: format!("{local}/slides") }, &local).await.unwrap();
    b.show_media().await.unwrap();
    wait_for(&log, "playing").await;
    log.lock().unwrap().clear();
    b.show_projector().await.unwrap();
    wait_for(&log, "paused").await;
    b.show_projector().await.unwrap(); // a second Blank keeps the mark
    log.lock().unwrap().clear();
    b.show_media().await.unwrap();
    wait_for(&log, "playing").await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_youtube_video_stays_paused_after_blank() {
    let (b, log, _profile, _chromium) = shown("aqz-KE-bpKQ").await;
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
    b.show_projector().await.unwrap();
    wait_for(&log, "paused").await;
    log.lock().unwrap().clear();
    b.show_media().await.unwrap();
    sleep(Duration::from_secs(2)).await;
    assert_eq!(count(&log, "playing"), 0, "{:?}", log.lock().unwrap());
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_slide_page_says_whether_it_has_internet() {
    let (local, _log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    for (query, online) in [("", true), ("?offline", false)] {
        b.load(&Media::Canva { url: format!("{local}/slides{query}") }, &local).await.unwrap();
        b.show_media().await.unwrap();
        assert_eq!(b.online().await.unwrap(), online);
    }
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn full_screen_that_comes_late_stays() {
    let (b, log, _profile, _chromium) = shown("slowfull000").await;
    wait_for(&log, "full-screen").await;
    b.play().await.unwrap();
    for _ in 0..4 {
        sleep(Duration::from_secs(1)).await;
        assert_eq!(b.video().await.unwrap(), Some(Video::Playing));
    }
    assert_eq!(count(&log, "windowed"), 0, "{:?}", log.lock().unwrap());
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn full_screen_lost_while_playing_comes_back() {
    let (b, log, _profile, _chromium) = shown("losesfull00").await;
    b.play().await.unwrap();
    wait_for(&log, "windowed").await;
    log.lock().unwrap().clear();
    assert_eq!(b.video().await.unwrap(), Some(Video::Playing));
    wait_for(&log, "full-screen").await;
    assert_eq!(b.video().await.unwrap(), Some(Video::Playing));
    assert_eq!(count(&log, "paused"), 0, "{:?}", log.lock().unwrap());
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn asking_for_the_state_leaves_the_projector_in_front() {
    let (b, log, _profile, _chromium) = shown("leftfull000").await;
    b.show_projector().await.unwrap();
    wait_for(&log, "projector-visible").await;
    sleep(Duration::from_secs(2)).await; // the requests from showing it are all made
    log.lock().unwrap().clear();
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
    sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&log, "asked-full"), 0);
    assert_eq!(count(&log, "projector-hidden"), 0);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn the_projector_asked_for_during_play_keeps_the_video_held() {
    let (b, log, _profile, _chromium) = shown("fullagain00").await;
    b.seek(5.0).await.unwrap();
    wait_for(&log, "at-second-5").await;
    let playing = tokio::spawn({
        let b = b.clone();
        async move { b.play().await }
    });
    sleep(Duration::from_millis(400)).await; // play is waiting for full screen
    b.show_projector().await.unwrap();
    let played = playing.await.unwrap();
    sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&log, "playing"), 0, "{played:?} {:?}", log.lock().unwrap());
    assert!(played.is_err());
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_video_that_cannot_be_paused_still_leaves_the_projector() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    b.load(&video("nopause0000"), &format!("{local}/stand-in")).await.unwrap();
    log.lock().unwrap().clear();
    let error = b.show_media().await.unwrap_err().to_string();
    assert_eq!(error, "The video could not be shown full screen.");
    wait_for(&log, "projector-visible").await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn errors_while_the_page_reloads_are_tried_again() {
    let (b, log, _profile, _chromium) = shown("reloading00").await;
    wait_for(&log, "full-screen").await;
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
}

/// A browser whose first list of tabs never comes after it restarts must be cleared next time.
#[tokio::test]
async fn leftovers_are_closed_after_a_time_limit() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let profile = tempfile::tempdir().unwrap();
    std::fs::write(profile.path().join(PORT_FILE), port.to_string()).unwrap();
    // which browser this is, how many lists of tabs to leave unanswered, and what was closed
    let (run, silent, closed) = (Arc::new(AtomicUsize::new(1)), Arc::new(AtomicUsize::new(0)), Log::default());
    tokio::spawn({
        let (run, silent, closed) = (run.clone(), silent.clone(), closed.clone());
        async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (run, silent, closed) = (run.clone(), silent.clone(), closed.clone());
                tokio::spawn(async move {
                    let mut start = [0; 17];
                    while stream.peek(&mut start).await.unwrap() < start.len() {}
                    if &start == b"GET /json/version" {
                        let _ = stream.read(&mut [0; 4096]).await.unwrap();
                        let run = run.load(SeqCst);
                        let body = format!(r#"{{"webSocketDebuggerUrl":"ws://127.0.0.1:{port}/{run}"}}"#);
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        stream.write_all(reply.as_bytes()).await.unwrap();
                        return;
                    }
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        let message: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let result = match message["method"].as_str().unwrap() {
                            "Target.getTargets" if silent.fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok() => continue,
                            "Target.getTargets" => serde_json::json!({ "targetInfos": [
                                { "type": "page", "targetId": "projector", "url": "http://127.0.0.1/projector" },
                                { "type": "page", "targetId": "left", "url": "https://www.youtube.com/watch?v=aqz-KE-bpKQ" },
                            ] }),
                            _ => {
                                closed.lock().unwrap().extend(message["params"]["targetId"].as_str().map(String::from));
                                serde_json::json!({})
                            }
                        };
                        let reply = serde_json::json!({ "id": message["id"], "result": result });
                        socket.send(Message::text(reply.to_string())).await.unwrap();
                    }
                });
            }
        }
    });

    let b = Browser::connect(profile.path()).await.unwrap();
    closed.lock().unwrap().clear();
    run.store(2, SeqCst);
    silent.store(1, SeqCst);
    let error = b.show_media().await.unwrap_err().to_string();
    assert_eq!(error, "the projector browser did not answer in time");
    let _ = b.show_media().await; // nothing is loaded; connecting is what matters
    assert_eq!(*closed.lock().unwrap(), ["left"]);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_page_that_reloads_itself_waits_for_play() {
    let (b, log, _profile, _chromium) = shown("reloads0000").await;
    log.lock().unwrap().clear();
    wait_for(&log, "reloaded").await;
    sleep(Duration::from_secs(2)).await; // nobody asks for the state meanwhile
    assert_eq!(count(&log, "playing"), 0);
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_reload_while_playing_ends_paused() {
    let (b, log, _profile, _chromium) = shown("reloadplay0").await;
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
    log.lock().unwrap().clear();
    wait_for(&log, "reloaded").await;
    sleep(Duration::from_secs(2)).await; // nobody asks for the state meanwhile
    assert_eq!(count(&log, "playing"), 0);
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
    wait_for(&log, "full-screen").await;

    // and the end still goes nowhere
    b.seek(10_000.0).await.unwrap();
    b.play().await.unwrap();
    sleep(Duration::from_secs(8)).await;
    assert_eq!(count(&log, "moved-on"), 0);
    assert_eq!(b.video().await.unwrap(), Some(Video::Ended));
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn autoplay_is_switched_off_only_when_it_is_on() {
    let (local, log) = serve().await;
    let stand_in = format!("{local}/stand-in");
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    // the last one's switch appears after Play, and nobody asks for the state meanwhile
    for (id, clicks) in [("aqz-KE-bpKQ", 1), ("autooff0000", 0), ("noswitch000", 0), ("lateswitch0", 1)] {
        log.lock().unwrap().clear();
        b.load(&video(id), &stand_in).await.unwrap();
        b.show_media().await.unwrap();
        b.play().await.unwrap();
        wait_for(&log, "playing").await;
        sleep(Duration::from_millis(1500)).await;
        let clicked = log.lock().unwrap().iter().filter(|s| *s == "autoplay-clicked").count();
        assert_eq!(clicked, clicks, "{id}");
        assert_eq!(b.video().await.unwrap(), Some(Video::Playing), "{id}");
        b.show_projector().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_watch_page_that_misbehaves_is_stopped() {
    let (local, log) = serve().await;
    let stand_in = format!("{local}/stand-in");
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;

    // a page in the way of the video is named, and nothing is put up
    let error = b.load(&video("botcheck000"), &stand_in).await.unwrap_err().to_string();
    assert!(error.contains("Sign in to confirm you are not a bot"), "{error}");
    sleep(Duration::from_millis(500)).await;
    assert_eq!(tabs(profile.path()).len(), 1);

    // another video in the same tab is paused at once
    b.load(&video("moves000000"), &stand_in).await.unwrap();
    b.show_media().await.unwrap();
    b.play().await.unwrap();
    wait_for(&log, "playing").await;
    sleep(Duration::from_millis(1500)).await;
    assert_eq!(log.lock().unwrap().last().unwrap(), "paused");
    let moved = Video::Failed("YouTube moved to another video, so it was paused.".into());
    assert_eq!(b.video().await.unwrap(), Some(moved));
    assert!(b.play().await.is_err());

    b.load(&video("offline0000"), &stand_in).await.unwrap();
    b.show_media().await.unwrap();
    b.play().await.unwrap();
    wait_video(&b, Video::Failed("There is no internet connection.".into())).await;

    // an advertisement is left to run, and its end is not the video's
    log.lock().unwrap().clear();
    b.load(&video("advert00000"), &stand_in).await.unwrap();
    b.show_media().await.unwrap();
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
    assert!(b.seek(60.0).await.unwrap_err().to_string().contains("advertisement"));
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
    sleep(Duration::from_secs(5)).await;
    wait_for(&log, "ad-over").await;
    assert_eq!(b.video().await.unwrap(), Some(Video::Playing));

    // no full screen, no ordinary page on the projector
    b.load(&video("nofull00000"), &stand_in).await.unwrap();
    log.lock().unwrap().clear();
    let error = b.show_media().await.unwrap_err().to_string();
    assert_eq!(error, "The video could not be shown full screen.");
    wait_for(&log, "projector-visible").await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_slow_or_stuck_page_does_not_stop_the_service() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), "about:blank");
    let b = connect(profile.path()).await;
    let error = b.show_projector().await.unwrap_err().to_string();
    assert_eq!(error, "The projector page is not open.");
    drop(_chromium);

    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    connect(profile.path()).await;
    let loading = tokio::spawn({
        let (b, local) = (b.clone(), local.clone());
        async move { b.load(&Media::Canva { url: format!("{local}/hang") }, &local).await }
    });
    sleep(Duration::from_secs(1)).await;
    let started = Instant::now();
    b.show_projector().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(loading.await.unwrap().is_err());
    sleep(Duration::from_millis(500)).await; // a closed tab is listed a moment longer
    assert_eq!(tabs(profile.path()), [format!("{local}/projector")]);
    assert!(b.show_media().await.is_err(), "nothing was switched");

    b.load(&Media::Canva { url: format!("{local}/slides?freeze") }, &local).await.unwrap();
    b.show_media().await.unwrap();
    let started = Instant::now();
    assert!(b.next().await.is_err());
    assert!(started.elapsed() < Duration::from_millis(5500));
    log.lock().unwrap().clear();
    let started = Instant::now();
    b.show_projector().await.unwrap();
    assert!(started.elapsed() < Duration::from_millis(2500), "{:?}", started.elapsed());
    wait_for(&log, "projector-visible").await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_restarted_program_closes_leftover_video() {
    let (local, _) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    b.load(&video("aqz-KE-bpKQ"), &format!("{local}/stand-in")).await.unwrap();
    assert_eq!(tabs(profile.path()).len(), 2);
    drop(b);
    connect(profile.path()).await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(tabs(profile.path()), [format!("{local}/projector")]);
}
