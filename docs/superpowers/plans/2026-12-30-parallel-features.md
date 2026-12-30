# Parallel Features Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Canva/YouTube control, hymns, hymn music, saved translations and Greek/Hebrew, built at the same time as separate modules and combined one by one (stages 3 to 6 of the design).

**Architecture:** Tasks 1-5 each own one Rust module that depends only on `books`, `reference` and a plain `rusqlite::Connection`, so none waits for another or for the server. Each module holds its own tables in `pub const SCHEMA: &str` (`CREATE TABLE IF NOT EXISTS`). Tasks 6-10 connect one finished module at a time to the live state, server and pages.

**Tech Stack:** As in `2026-12-30-bible-projector-phones.md`, plus scraper 0.29, rustysynth 1.3, tokio-tungstenite 0.30, futures-util 0.3, base64 0.22.

**Spec:** `docs/superpowers/specs/2026-12-30-easypresenter-design.md`

## Global Constraints

- Everything except Canva and YouTube works with no internet once imported.
- Must build for Ubuntu and Windows. No system-specific code outside `src/platform.rs`.
- Never look for, launch or recommend Google Chrome.
- AMP, ESV, NASB, LSB and MBBTAG: at most 250 stored verses per translation, never a complete book, unless a permitted copy was imported.
- Automated Bible Gateway requests are at least 15 seconds apart; HymnSite requests at least 3 seconds apart. Do not contact hymnal.net or hymnary.org.
- Tests never use the network. Test samples in the repository contain only public-domain or invented text.
- Fetched and pasted text is plain text: `textContent`, never `innerHTML`.
- Tasks 1-5 change only their own files. Do not edit `Cargo.toml`, `src/lib.rs`, `src/library.rs`, `src/server.rs` or `src/live.rs`; report it if a change there is needed.
- Never add a Claude credit or `Co-Authored-By` line to a commit.

## Review Focus

1. Canva past the last slide: stays on the last slide, no "Thanks for viewing!" screen. (Task 1)
2. The hymn import is interrupted or a page is missing: the next run continues, and one bad hymn does not stop the rest. (Task 2)
3. Bible Gateway changes its page or returns an error page: a clear error, nothing saved. (Task 4)
4. A verse the publisher's edition leaves out or joins to its neighbour: says which verse is missing, does not show the wrong one. (Task 4)
5. Internet drops while Canva or YouTube is on screen: the control page says so, and switching back to a verse still works. (Task 6)

## Order

Tasks 1-5 all run at once. Each combining task starts when its module and the Bible/projector plan's Tasks 5, 7 and 8 are finished. Combining tasks run one after another, because they share `live.rs`, `server.rs` and the pages.

---

### Task 1: Browser control for Canva and YouTube

**Files:** Create `src/media.rs`, `web/youtube.html`, `web/youtube.js`, `tests/media_browser.rs`

**Interfaces — Produces:**

```rust
pub enum Media { Canva { url: String }, YouTube { id: String, start: u32 } }   // Serialize, Deserialize, Clone, PartialEq, Debug
pub fn parse_link(link: &str) -> Option<Media>;
pub struct Slide { pub current: u32, pub total: u32 }
pub struct Browser;                                                            // Clone
impl Browser {
  pub async fn connect(profile: &Path) -> Result<Browser>;        // reads <profile>/DevToolsActivePort
  pub async fn load(&self, media: &Media, local: &str) -> Result<()>;  // background tab; local = "http://127.0.0.1:7777"
  pub async fn show_media(&self) -> Result<()>;
  pub async fn show_projector(&self) -> Result<()>;               // pauses video, then switches
  pub async fn next(&self) -> Result<()>;  pub async fn back(&self) -> Result<()>;
  pub async fn slide(&self) -> Result<Option<Slide>>;
  pub async fn play(&self) -> Result<()>;  pub async fn pause(&self) -> Result<()>;  pub async fn seek(&self, seconds: f64) -> Result<()>;
  pub async fn picture(&self) -> Result<Vec<u8>>;                 // JPEG of the media tab
  pub async fn open_canva_login(&self) -> Result<()>;
}
```

Facts from a tested trial:
- Canva: `Input.dispatchKeyEvent` keyDown then keyUp, `ArrowRight` code 39, `ArrowLeft` code 37. The slide counter and the address's `#n` follow. Right on the last slide opens an overlay; left then only closes it.
- YouTube: an embed address opened directly fails with error 153. `web/youtube.html?v=ID&start=N`, served locally, holds the iframe with `enablejsapi=1`; commands go by `postMessage` (`playVideo`, `pauseVideo`, `seekTo`) to `https://www.youtube.com`.
- Tabs: `Target.createTarget`, then `Target.activateTarget`. Background videos keep playing.

`parse_link` accepts only `https` on `canva.com`, `www.canva.com`, `canva.link`, `youtube.com`, `www.youtube.com`, `m.youtube.com`, `youtu.be`. Canva `/design/<id>/<key>/edit` or `/watch` becomes `/view`. YouTube ids are 11 characters of `[A-Za-z0-9_-]`; `t=90` and `t=1m30s` set the start.

- [ ] **Step 1: Failing tests** in `src/media.rs` for `parse_link`: each form above; refused: `http://`, `https://canva.com.evil.example/x`, `https://evilcanva.com`, `javascript:alert(1)`, `file:///etc/passwd`, a 10-character id.
- [ ] **Step 2: Failing tests** in `tests/media_browser.rs` (`#[ignore = "needs Chromium"]`) with a local stand-in page that has a counter and mimics Canva's end overlay, in headless Chromium with its own profile: next and back move the counter; five nexts on a 3-slide page end at 3 with no overlay; switching tabs works; `show_projector` pauses a playing video; `picture` returns a JPEG.
- [ ] **Step 3: Implement.** Every call times out after 5 seconds with a plain error. If the browser restarted, reconnect once.
- [ ] **Step 4: One manual check** against one public Canva view link and one YouTube video. If either site shows a bot check or refuses, stop and report it.
- [ ] **Step 5:** `cargo test`, then `cargo test --test media_browser -- --ignored`. PASS. Commit `feat: control Canva and YouTube through Chromium`

### Task 2: Hymns

**Files:** Create `src/hymns.rs`, `tests/samples/hymns/`

**Interfaces — Produces:**

```rust
pub const SCHEMA: &str;
pub struct Line { pub text: String, pub chords: Vec<(usize, String)> }          // chord at character position
pub struct Section { pub label: String, pub lines: Vec<Line> }                  // "1", "2", "Refrain"
pub fn sections(lyrics: &str) -> Vec<Section>;                                  // in singing order, refrains repeated
pub struct Hymn { pub id: i64, pub number: Option<u32>, pub title: String, pub author: String, pub composer: String,
  pub tune: String, pub meter: String, pub source: String, pub lyrics: String, pub has_music: bool, pub has_score: bool }
pub fn get(&Connection, id: i64) -> Result<Option<Hymn>>;
pub fn save(&Connection, &Hymn) -> Result<i64>;                                 // id 0 = new
pub fn delete(&Connection, id: i64) -> Result<()>;
pub fn find(&Connection, query: &str, limit: usize) -> Result<Vec<Hymn>>;       // number, title, then lyrics
pub fn music(&Connection, id: i64) -> Result<Option<Vec<u8>>>;  pub fn score(&Connection, id: i64) -> Result<Option<Vec<u8>>>;
pub fn import(db: &Mutex<Connection>, fetch: &dyn Fn(&str) -> Result<Vec<u8>>, pause: Duration, progress: &dyn Fn(usize, usize)) -> Result<usize>;
```

One lyrics format serves imported and typed songs: sections separated by blank lines; a section may start with `1.` or `Refrain:`; `[G]` marks a chord; a line `(Refrain)` places the refrain. With a refrain but no `(Refrain)` line anywhere, it follows every stanza.

Source: `https://www.hymnsite.com/sitemap.xml`, entries `/baptist/tbhNNN-slug.shtml` (333). Page labels: `Text:`, `Music:`, `Tune:`, `Meter:`; title in `<h1>`; links `lyrics/*.txt`, `midi/*.mid` (skip `-01`, `-12`, `-20`), `pdf/*.pdf`. Text files number stanzas as `1.<TAB>`, indent other lines with a tab, mark `(Refrain)`, and end with a `Refrain:` block. Decode as UTF-8, else Windows-1252. Real samples for reference only: `/tmp/claude-1000/s/821085461926/scratchpad/baptist/`.

- [ ] **Step 1: Failing tests:** `sections` on "Shall We Gather at the River" (public domain) gives 1, Refrain, 2, Refrain, …; chords land at the right character; a song with no numbers gives plain sections; `find("7")`, `find("joyful")` and a lyric phrase each find hymn 7; `find("\"*")` does not fail.
- [ ] **Step 2: Failing import tests** with a fake `fetch`: skips hymns already stored; a hymn whose text fails is reported and the rest continue; one without MIDI is stored with `has_music == false`; a second run fetches only what is missing.
- [ ] **Step 3: Implement.** Do not hold the lock while fetching or pausing.
- [ ] **Step 4: One real check:** import 5 hymns, 3 seconds apart, into a temporary database. Report titles and section labels.
- [ ] **Step 5:** `cargo test`. PASS. Commit `feat: import, store and find hymns`

### Task 3: Hymn music

**Files:** Create `src/music.rs`, `assets/README.md`

**Interfaces — Produces:** `pub enum Instrument { Piano, Organ }`, `pub fn render(midi: &[u8], bank: &[u8], verses: u32, instrument: Instrument) -> Result<Vec<u8>>` (16-bit stereo 44.1 kHz WAV), `pub fn bank_path(data: &Path) -> PathBuf`, `pub const BANK_URL: &str`. After download, the bank counts as good only if rustysynth can load it.

HymnSite MIDI files hold one verse. Render it once, then repeat it with the last note's ring-out overlapping the next verse's start, and a 2 second tail at the end. Organ means program 19 (counting from 0) on every channel except 9; piano means program 0. Verses: 1 to 12.

- [ ] **Step 1: Failing tests** with a tiny MIDI built in the test and the installed `/usr/share/sounds/sf2/TimGM6mb.sf2` (`#[ignore]` when missing): 3 verses last 3 times one verse, within the tail; samples are neither all zero nor clipped; piano and organ differ; 0 or 13 verses and broken MIDI are errors, not panics.
- [ ] **Step 2: Implement.** Choose a freely redistributable General MIDI bank under 40 MB with a stable direct download; record its licence and address in `assets/README.md`. Do not commit the bank.
- [ ] **Step 3:** Render hymn 7 from `/tmp/claude-1000/s/821085461926/scratchpad/baptist/tbh007.mid` for 3 verses in release mode. Report length and render time.
- [ ] **Step 4:** `cargo test`. PASS. Commit `feat: play hymn accompaniment from MIDI`

### Task 4: Saved translations

**Files:** Create `src/saved.rs`, `tests/samples/passage/`

**Interfaces — Produces:**

```rust
pub const SCHEMA: &str;
pub const TRANSLATIONS: [&str; 5] = ["AMP", "ESV", "NASB", "LSB", "MBBTAG"];
pub const LIMIT: usize = 250;
pub struct Verse { pub n: u16, pub text: String }
pub enum Found { Ready(Vec<Verse>), NeedsInternet }
pub fn url(translation: &str, p: &Passage) -> String;
pub fn parse_page(html: &str, translation: &str, p: &Passage) -> Result<Vec<Verse>>;
pub fn stored(&Connection, translation: &str, p: &Passage, now: i64) -> Result<Found>;     // marks verses used
pub fn save(&mut Connection, translation: &str, p: &Passage, verses: &[Verse], keep: &[(String, Passage)], now: i64) -> Result<usize>;
pub fn import_permitted(&mut Connection, translation: &str, json: &str, permission: &str) -> Result<usize>;
pub fn is_permitted(&Connection, translation: &str) -> Result<bool>;
```

Address: `https://www.biblegateway.com/passage/?search=John+3%3A16-18&version=ESV`. A whole chapter (`end: 999`) asks for `John+3`. Pages: a block with class `version-CODE`; verse pieces are spans of class `text John-3-16`; join pieces of one verse with a space. Drop headings, `.chapternum`, `.versenum`, footnotes and cross-references. Poetry splits verses over several spans. Real pages for reference only, never to be copied into the repository: `/tmp/claude-1000/s/821085461926/scratchpad/bg/a.html` (KJV, AMP, ESV, NASB, LSB of John 3) and `b.html` (ADB1905, MBBTAG).

`save`: verses not in `keep` leave first, least recently used first. If `keep` alone fills the limit, save what fits and return the number saved. Never save the verse that would complete a book; book lengths come from the KJV rows of `verse(translation, book, chapter, verse, text)`. An imported permitted copy lifts both rules for that translation; `permission` must not be empty, and is stored.

- [ ] **Step 1: Write samples** with the same HTML structure and invented or KJV text: prose, poetry, a heading inside a verse, footnotes and cross-references, two verses joined (`text John-3-16 John-3-17`), and an error page.
- [ ] **Step 2: Failing tests:** each sample parses to exact text; a missing verse is an `Err` naming it; joined verses return under the first number; saving 260 leaves 250 and drops the oldest unused; `keep` survives; all 25 verses of Jude store as 24; `stored` returns `NeedsInternet` when any verse is absent; a permitted import of 300 verses keeps all; a blank permission is refused.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Check** all seven translations in the two real pages: 36 verses each, no brackets left from footnotes or cross-references. AMP's own square brackets are part of its text and stay.
- [ ] **Step 5:** `cargo test`. PASS. Commit `feat: save passages from copyrighted translations within limits`

### Task 5: Greek and Hebrew

**Files:** Create `src/words.rs`, `tests/samples/words/`

**Interfaces — Produces:**

```rust
pub const SCHEMA: &str;
pub const FILES: [&str; 8];                    // STEPBible-Data addresses at a fixed commit
pub struct Word { pub position: u16, pub original: String, pub translit: String, pub gloss: String, pub strongs: String }
pub struct Definition { pub strongs: String, pub lemma: String, pub translit: String, pub gloss: String, pub meaning: String }
pub fn import(&mut Connection, name: &str, text: &str) -> Result<usize>;
pub fn words(&Connection, book: u8, chapter: u16, verse: u16) -> Result<Vec<Word>>;
pub fn definition(&Connection, strongs: &str) -> Result<Option<Definition>>;
```

Files in `STEPBible/STEPBible-Data` (CC BY 4.0): `TAGNT` (2), `TAHOT` (4) under `Translators Amalgamated OT+NT/`, `TBESG` and `TBESH` under `Lexicons/`. Read each file's own header for its columns. Where Hebrew verse numbers differ from English, use the English number the file gives. For the New Testament, keep the words that stand behind the KJV (Textus Receptus) wherever editions differ. Turn `<br>` and other markup in definitions into plain text.

- [ ] **Step 1:** Download to `/tmp/claude-1000/s/821085461926/scratchpad/words/`, all files at the same time. Copy 5-10 lines of each into the samples, with the credit line.
- [ ] **Step 2: Failing tests** on the samples: John 3:16 contains a word with Strong's `G0025` and a gloss with "love"; `definition("G25")` and `definition("G0025")` agree; Genesis 1:1 has `H7225`, in Hebrew script; Psalm 23:1 is found under its English number; no markup is left in any meaning.
- [ ] **Step 3: Implement,** one transaction per file.
- [ ] **Step 4: Check** the full files in release mode: report verse coverage against 31,102, how many Strong's numbers lack a definition, import time and database size.
- [ ] **Step 5:** `cargo test`. PASS. Commit `feat: look up Greek and Hebrew words`

---

### Task 6: Combine Canva and YouTube

**Files:** Modify `src/live.rs`, `src/server.rs`, `src/library.rs`, `src/main.rs`, `web/control.*`, `web/follow.*`

`Item` gains `Media { media: Media, name: String }`. Showing it loads the tab, then switches; showing anything else calls `show_projector` first. Next/back go to the slides; the control page has play, pause and seek for YouTube, "Sign in to Canva", and "Slide 3 of 12". Follow-along shows the slide picture from `GET /slide.jpg?v=N`, refreshed after each change, and "Watch the main screen" for YouTube. If loading fails the projector stays as it was, and the control page says why. Tests use a fake in place of `Browser`: failed load leaves the screen unchanged; leaving media returns to the projector tab even when the browser reports an error. Commit `feat: present Canva and YouTube from the control page`

### Task 7: Combine hymns and music

**Files:** Modify the same Rust files, `web/control.*`, `web/projector.js`; create `web/musicians.html`, `web/musicians.js`

`Item` gains `Hymn { id }`; pages are `sections`, with a section over 8 lines split in half. Search shows hymns with verses; a bare number means a hymn. Add the song editor (new, edit, delete with confirmation), the one-time import with progress, the musicians page (whole song, current section marked and scrolled to, chords, score link), and music: piano or organ, number of verses, play, stop. The projector page plays `GET /music/{id}.wav?verses=3&instrument=piano`; rendered files are cached in the data folder. Music stops when another item is shown, not when the screen is blanked. Commit `feat: present hymns with accompaniment`

### Task 8: Queue, then saved translations

**Changed on 2026-12-30 at the user's request:** the service plan is called the Queue on every page and is built first, as its own task (8a, commit `feat: line up a service in a queue`). It holds every kind of `Item`: verses, hymns, definitions, Canva, YouTube, and local files once Task 11 is in. "Add to queue" sits beside every Show button; items can be moved up, down and removed on a phone; one press shows an item; "Next item" shows the one after the item on screen, and NEXT/BACK keep moving inside an item. Kept after a restart. An item whose source is gone (a deleted hymn or file) says so and is skipped by nothing: the operator decides. The rest of this task is 8b.

**Files:** Modify the same Rust files, `web/control.*`; create `src/plan.rs`

`plan.rs` stores one ordered list of items: add, move, remove, clear. The control page shows it with "ready offline" or "needs internet". Adding a passage in one of the five translations queues its download; the queue waits 15 seconds between requests and resumes after a restart. Showing an unsaved passage online fetches it first; offline it returns "This passage isn't saved in ESV. Show it in KJV or ADB1905?" and changes nothing. Add the permitted-copy import. Commit `feat: plan a service and save its passages`

### Task 9: Combine Greek and Hebrew

**Files:** Modify the same Rust files, `web/control.*`, `web/projector.js`

Import in the background after the Bibles, with progress. A verse's words open from the preview; a definition can be shown on screen as `Item::Definition { strongs }`. Hebrew uses `dir="rtl"`. Add `/about` with the STEPBible, OpenBible.info, HymnSite and sound bank credits. Commit `feat: show Greek and Hebrew definitions`

### Task 11: Local files (before Task 10)

`POST /api/files` (PIN) streams a picture (JPG, PNG) or video (MP4, WebM) to `<data>/files/`, checked by its first bytes, at most 4 GB, refused when the disk would be left with under 1 GB; a cut-off upload leaves nothing. Shown on the projector page itself, so no browser tab is switched: pictures fit the screen, videos have play, pause and seek and go black at the end. Never starts unasked. Files are served with Range, to the church computer only; follow-along shows pictures, and "Watch the main screen" for videos. List and delete with confirmation in Settings. Commit `feat: show pictures and videos from a file`

### Task 10: Whole check

Extend `tests/service.rs` and `docs/church-checklist.md` with hymn, music, Canva, YouTube, saved verse, unsaved verse offline, and definition. Run every test, `cargo clippy --all-targets -- -D warnings`, `scripts/build.sh`, and look at each page's screenshots at phone and desktop size. Commit `test: cover every feature in one service`
