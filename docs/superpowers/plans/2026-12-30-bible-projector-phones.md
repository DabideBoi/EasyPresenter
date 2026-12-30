# Bible, Projector and Phones Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A working program that finds Bible verses offline by reference or phrase, shows them on the projector, and is controlled and followed from phones (stages 1 and 2 of the design).

**Architecture:** One Rust program runs a local web server over one SQLite file. A single live state is changed by HTTP commands and broadcast to every page by Server-Sent Events. The program launches Chromium in kiosk mode on the projector screen; all operating-system differences live in `platform.rs`.

**Tech Stack:** Rust 1.94 (edition 2024), axum 0.8, tokio 1, rusqlite 0.44 (`bundled`), serde/serde_json 1, tokio-stream 0.1, ureq 3, zip 9 (deflate only), rand 0.10, qrcode 0.15 (SVG only), keepawake 0.6, tempfile 3 (tests). Plain HTML, CSS and JS.

**Spec:** `docs/superpowers/specs/2026-12-30-easypresenter-design.md`

## Later plans

Canva/YouTube, hymns, service plans with saved translations, and Greek/Hebrew each get their own plan once this one works. They touch mostly separate files, so they can then be built at the same time.

## Global Constraints

- Works with no internet after the first import. Pages load nothing from outside: no web fonts, no CDN.
- Ubuntu is the first target. The code must also build for Windows at every task that touches Rust code. System-specific code only in `src/platform.rs`.
- Every command and the control page need the PIN. Follow-along can only read.
- All text from the database or user goes into pages with `textContent`, never `innerHTML`.
- Every passage shows its reference and translation initials.
- KJV and ADB1905 each hold exactly 31,102 verses.
- Do not contact biblegateway.com, hymnal.net or hymnary.org in this plan.
- Never add a Claude credit or `Co-Authored-By` line to a commit.
- Never look for, launch or recommend Google Chrome. Ubuntu uses the snap Chromium.
- The projector may be the computer's only display (an HDMI splitter feeds four screens from it).
- No dependency beyond the Tech Stack list without asking.
- Mark a deliberate limit with `// shortcut: <limit>, <when to upgrade>`.

## Review Focus

1. A phone wakes from sleep or rejoins Wi-Fi: it shows the current screen at once, not the old one. (Task 5)
2. Hurried references such as `jn3:16`, `1cor 13`, `John 3:16–18` with a long dash, or `John 99`: the right passage, or a clear "not found". (Task 1)
3. Searches holding quotes, `*`, `AND`, or only common words: results or an empty list, never an error. (Task 3)
4. Next pressed twice quickly, or from two phones, at the last page: stays on the last page. (Task 4)
5. The internet drops during the first import: nothing half-stored, and the next start tries again. (Task 2)

## Files

| File | Responsibility |
|---|---|
| `src/books.rs` | The 66 books, English and Tagalog names, lookup |
| `src/reference.rs` | Turn "John 3:16-18" into a `Passage` and back |
| `src/library.rs` | Database schema, verses, settings, backups |
| `src/import.rs` | Download and store Bibles and topics |
| `src/search.rs` | Phrase search |
| `src/live.rs` | Live state, paging, what a screen contains |
| `src/auth.rs` | PIN, sessions, lockout |
| `src/server.rs` | Routes and events |
| `src/platform.rs` | Browser, monitors, folders, launch, sleep |
| `src/lib.rs`, `src/main.rs` | Modules; start-up |
| `web/` | `control`, `projector`, `follow` pages (`.html` + `.js`), `app.css`, `common.js` |

## Order

Tasks in one wave touch different files, so run them at the same time in separate worktrees, then merge and run the full tests before the next wave.

| Wave | Tasks |
|---|---|
| A | 1 |
| B | 2, 6 |
| C | 3, 4 |
| D | 5 |
| E | 7 |
| F | 8, 9 |
| G | 10 |

Task 1 declares every module in `src/lib.rs` with an empty file, so later tasks do not conflict there.

---

### Task 1: Project, books and references

**Files:**
- Create: `Cargo.toml`, `.gitignore` (`/target`, `/dist`, `/testdata`), `src/lib.rs`, `src/main.rs`, empty module files, `src/books.rs`, `src/reference.rs`
- Test: inside `src/books.rs` and `src/reference.rs`

**Interfaces:**
- Produces:
  - `books::Book { id: u8, osis: &'static str, name: &'static str, tagalog: &'static str, aliases: &'static [&'static str], chapters: u8 }`, `books::BOOKS: [Book; 66]`, `books::by_id(u8) -> Option<&'static Book>`, `books::find(&str) -> Option<u8>`
  - `reference::Passage { book: u8, chapter: u16, start: u16, end: u16 }` (Serialize, Deserialize, Clone, Copy, PartialEq, Debug), `reference::parse(&str) -> Option<Passage>`, `Passage::display(&self, tagalog: bool) -> String`

A passage stays inside one chapter. A whole chapter is `start: 1, end: 999`; the library returns the verses that exist.

- [ ] **Step 1: Create the crate** with every Tech Stack dependency. Run `cargo build`. Expected: success.
- [ ] **Step 2: Write the failing tests**

```rust
#[test] fn finds_books() {
    for (s, id) in [("John",43),("jn",43),("Juan",43),("1 Cor",46),("1cor",46),("I Corinthians",46),
        ("First John",62),("Psalm",19),("Mga Awit",19),("Revelation of John",66),("Song",22),("Phil",50),("Philemon",57)] {
        assert_eq!(books::find(s), Some(id), "{s}");
    }
    assert_eq!(books::find("xyz"), None);
    assert_eq!(books::find(""), None);
}
#[test] fn parses_references() {
    let p = |b,c,s,e| Some(Passage{book:b,chapter:c,start:s,end:e});
    for (s, want) in [("John 3:16",p(43,3,16,16)),("jn3:16",p(43,3,16,16)),("Jn 3 16",p(43,3,16,16)),
        ("John 3:16–18",p(43,3,16,18)),("john 3.16-18",p(43,3,16,18)),("1cor 13",p(46,13,1,999)),
        ("Juan 3:16",p(43,3,16,16)),("Psalm 23",p(19,23,1,999)),("Jude 5",p(65,1,5,5))] {
        assert_eq!(parse(s), want, "{s}");
    }
    for s in ["God loves the world","John","John 99","John 3:18-16","John 0:1",""] { assert_eq!(parse(s), None, "{s}"); }
}
#[test] fn displays() {
    let p = |s,e| Passage{book:43,chapter:3,start:s,end:e};
    assert_eq!(p(16,18).display(false), "John 3:16-18");
    assert_eq!(p(16,16).display(true), "Juan 3:16");
    assert_eq!(p(1,999).display(false), "John 3");
}
```

- [ ] **Step 3: Run** `cargo test books reference`. Expected: FAIL to compile.
- [ ] **Step 4: Implement.** `find` lowercases, drops spaces and punctuation, turns a leading `i/ii/iii/first/second/third/1st/2nd/3rd` into a digit when a known book follows, tries exact names and aliases, then a unique prefix of at least 3 letters. A chapter above `Book::chapters` fails, so `John 99` is `None`. In one-chapter books a lone number is a verse. Tagalog names, in order:

```
Genesis, Exodo, Levitico, Mga Bilang, Deuteronomio, Josue, Mga Hukom, Ruth, 1 Samuel, 2 Samuel, 1 Mga Hari,
2 Mga Hari, 1 Mga Cronica, 2 Mga Cronica, Ezra, Nehemias, Esther, Job, Mga Awit, Mga Kawikaan, Ang Mangangaral,
Ang Awit ng mga Awit, Isaias, Jeremias, Mga Panaghoy, Ezekiel, Daniel, Oseas, Joel, Amos, Obadias, Jonas, Mikas,
Nahum, Habakuk, Zefanias, Hagai, Zacarias, Malakias, Mateo, Marcos, Lucas, Juan, Mga Gawa, Mga Taga-Roma,
1 Mga Taga-Corinto, 2 Mga Taga-Corinto, Mga Taga-Galacia, Mga Taga-Efeso, Mga Taga-Filipos, Mga Taga-Colosas,
1 Mga Taga-Tesalonica, 2 Mga Taga-Tesalonica, 1 Kay Timoteo, 2 Kay Timoteo, Kay Tito, Kay Filemon, Mga Hebreo,
Santiago, 1 Pedro, 2 Pedro, 1 Juan, 2 Juan, 3 Juan, Judas, Apocalipsis
```

  Aliases include each Tagalog name without its leading `Mga`, `Mga Taga-`, `Kay` or `Ang`.
- [ ] **Step 5: Run** `cargo test`. Expected: PASS.
- [ ] **Step 6: Commit** `feat: parse Bible references in English and Tagalog`

### Task 2: Library and Bible import

**Files:**
- Create: `src/library.rs`, `src/import.rs`, `scripts/get-testdata.sh`
- Test: inside both modules; `tests/full_import.rs`

**Interfaces:**
- Consumes: `Passage`, `books::find`
- Produces:
  - `library::Library` (Send + Sync, one connection in a `Mutex`): `open(&Path) -> Result<Library>`, `verses(&self, translation: &str, p: &Passage) -> Result<Vec<Verse>>`, `verse_count(&self, translation: &str) -> Result<usize>`, `setting(&self, key: &str) -> Result<Option<String>>`, `set_setting(&self, key: &str, value: &str) -> Result<()>`, `backup(&self, dir: &Path, date: &str) -> Result<()>`, `with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T>`
  - `library::Verse { n: u16, text: String }` (Serialize)
  - `import::import_bible(&Library, translation: &str, json: &str) -> Result<usize>`, `import::fetch(url: &str) -> Result<Vec<u8>>`, `import::ensure_library(&Library, progress: impl Fn(&str)) -> Result<()>`
  - `crate::Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>` in `src/lib.rs`

Schema (`PRAGMA user_version = 1`):

```sql
CREATE TABLE verse(translation TEXT, book INT, chapter INT, verse INT, text TEXT NOT NULL,
  PRIMARY KEY(translation, book, chapter, verse)) WITHOUT ROWID;
CREATE VIRTUAL TABLE verse_fts USING fts5(translation UNINDEXED, book UNINDEXED, chapter UNINDEXED,
  verse UNINDEXED, text, tokenize='porter unicode61');
CREATE TABLE topic(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
CREATE VIRTUAL TABLE topic_fts USING fts5(name, tokenize='porter unicode61');  -- rowid = topic.id
CREATE TABLE topic_verse(topic INT, book INT, chapter INT, verse INT, score REAL);
CREATE INDEX topic_verse_topic ON topic_verse(topic);
CREATE TABLE popularity(book INT, chapter INT, verse INT, score REAL, PRIMARY KEY(book, chapter, verse)) WITHOUT ROWID;
CREATE TABLE setting(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
```

Source: `https://raw.githubusercontent.com/scrollmapper/bible_databases/<COMMIT>/formats/json/{KJV,TagAngBiblia}.json`. Set `<COMMIT>` to the repository's current commit id. Shape: `{"books":[{"name","chapters":[{"chapter","verses":[{"verse","text"}]}]}]}`. `TagAngBiblia` is stored as `ADB1905`.

- [ ] **Step 1: Write the failing tests** using a small inline JSON holding John 3:16-17
  - `imports_and_reads`: `import_bible` returns 2; `verses("KJV", John 3:16-999)` returns verses 16 and 17 in order.
  - `reimport_replaces`: importing twice leaves `verse_count == 2`, and `verse_fts` holds 2 rows.
  - `bad_import_changes_nothing`: after a good import, JSON with an unknown book name returns `Err`, and the first two verses remain.
  - `ensure_library_rejects_short_bible`: the internal check for a full Bible refuses any count other than 31,102 and rolls back.
  - `backup_keeps_seven`: nine backups with different dates leave the newest seven, named `library-YYYY-MM-DD.db`; a second backup for the same date is skipped.
- [ ] **Step 2: Run** `cargo test library import`. Expected: FAIL.
- [ ] **Step 3: Implement.** One transaction per translation. Back up with `VACUUM INTO`. `ensure_library` downloads only what is missing and returns `Err("The first start needs internet to download the Bible. Connect and start again.")` when a download fails.
- [ ] **Step 4: Write `scripts/get-testdata.sh`**, which downloads both JSON files and `https://a.openbible.info/data/topic-scores.zip` into `testdata/` at the same time and skips files already there.
- [ ] **Step 5: Write `tests/full_import.rs`** (`#[ignore = "needs scripts/get-testdata.sh"]`): both files import with exactly 31,102 verses, and KJV John 3:16 starts `For God so loved the world`.
- [ ] **Step 6: Run** `scripts/get-testdata.sh && cargo test && cargo test --test full_import -- --ignored`. Expected: PASS.
- [ ] **Step 7: Commit** `feat: store and import the KJV and Ang Dating Biblia`

### Task 3: Phrase search

**Files:**
- Create: `src/search.rs`
- Modify: `src/import.rs`
- Test: inside `src/search.rs`; `tests/search_full.rs`

**Interfaces:**
- Consumes: `Library::with`, the schema
- Produces: `search::Hit { book: u8, chapter: u16, verse: u16, score: f64 }`, `search::search(&Library, query: &str, limit: usize) -> Result<Vec<Hit>>`, `import::import_topics(&Library, tsv: &str) -> Result<usize>` (also called by `ensure_library`)

**Topic import.** Lines are `Topic<TAB>OSIS<TAB>Score<TAB>...`, with a header line. OSIS is `John.3.16` or `Exod.20.1-Exod.20.26`. Spread a range over its verses within the starting chapter, each scored `score / sqrt(verses in range)`. `popularity` is the sum over all topics.

**Score** (measured on real data: all 22 test phrases in the top 10, 20 of them first):

```
words     = query words minus stop words, or all words if none remain
text      = -bm25 of (words OR'd, plus synonyms), best 1500 verses, KJV and ADB1905
phrase    = 5 if the whole query appears as a phrase, for queries of 2+ words
topic     = max over the 60 best matching topics of  jaccard(stem(words), stem(topic words)) * ln(1+score) / 3
total     = text + phrase + 6*topic + 2*ln(1+popularity)
```

`stem` strips one trailing `ing|ed|es|s|e`. When both translations match a verse, keep the higher text score. Synonyms: armor/armour, patient/suffereth, love/charity, worry/thought, savior/saviour, spirit/ghost, anxious/careful. Nicknames placed first when the query contains them: `golden rule` → Matthew 7:12, `great commission` → Matthew 28:19. Stop words:

```
the a an and or is are was were be been have has had do does did will would shall should may can could i me my we our
you your he him his she her it its they them their that this these those of in on at to for with by from who what when
how all not no so as but
```

Wrap every word in double quotes in the FTS query, with inner quotes removed.

- [ ] **Step 1: Write the failing unit tests**
  - `odd_input_is_safe`: `""`, `"\""`, `"*"`, `"AND"`, `"the of and"`, `"NEAR("` and 5,000 letters each return `Ok`.
  - `finds_by_topic`: with one topic `do not worry` pointing at Matthew 6:25, that verse is first for `do not worry`.
  - `range_is_spread`: `Exod.20.1-Exod.20.4` with score 8 stores four rows of 4.0.
- [ ] **Step 2: Write `tests/search_full.rs`** (`#[ignore]`, uses `testdata/`) with the 22 phrases from the spec's "Search test phrases" table. Assert `God loves the world` ranks John 3:16 first, all 22 are in the top 10, and at least 18 are first. Assert `pagsinta ng Dios sa sanglibutan` ranks John 3:16 in the top 5.
- [ ] **Step 3: Run** `cargo test search`. Expected: FAIL.
- [ ] **Step 4: Implement** both functions.
- [ ] **Step 5: Run** `cargo test && cargo test --release --test search_full -- --ignored`. Expected: PASS. If a phrase misses, report its rank; do not special-case it.
- [ ] **Step 6: Commit** `feat: find verses from a loose phrase`

### Task 4: Live state and paging

**Files:**
- Create: `src/live.rs`
- Test: inside `src/live.rs`

**Interfaces:**
- Consumes: `Passage`; `Library::verses`, `setting` and `set_setting`
- Produces:

```rust
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Item { Empty, Passage { passage: Passage, translations: Vec<String> } }
pub struct Live { pub item: Item, pub page: usize, pub blank: bool }        // Serialize, Deserialize, Clone, PartialEq
pub struct Column { pub translation: String, pub verses: Vec<Verse> }
pub struct Screen { pub kind: String, pub title: String, pub blank: bool, pub page: usize, pub pages: usize, pub columns: Vec<Column> }
pub fn render(lib: &Library, live: &Live) -> Result<Screen>;
pub enum Command { Show(Item), Next, Back, Blank }                          // Blank toggles
pub struct Hub;  // Hub::load(Arc<Library>) -> Result<Hub>; apply(&self, Command) -> Result<Screen>; subscribe(&self) -> watch::Receiver<Screen>; current(&self) -> Screen
```

Later stages add hymn, Canva and YouTube variants to `Item`. Pages split between verses at 320 characters, counted on the longer translation; a longer single verse gets its own page. **(call)** The title is Tagalog when the first translation is `ADB1905`.

- [ ] **Step 1: Write the failing tests**
  - `long_passage_splits_between_verses`: verses of 200, 200 and 100 characters give pages `[1]`, `[2,3]`.
  - `next_stops_at_last_page`: with 2 pages, three `Next` leave `page == 1`; `Back` from page 0 stays 0.
  - `blank_toggles_and_keeps_place`: on page 1, `Blank` twice returns to page 1 unblanked.
  - `next_while_blank`: moves the page and stays blank.
  - `show_unblanks_and_starts_at_page_zero`.
  - `empty_passage_is_refused`: showing John 3:99 returns `Err` and leaves the screen unchanged.
  - `restart_restores`: a new `Hub::load` on the same library has the same `current()`.
- [ ] **Step 2: Run** `cargo test live`. Expected: FAIL.
- [ ] **Step 3: Implement.** Hold one lock through each change so two phones cannot interleave. Save the state under setting `live`. If a saved state cannot be read, start with `Item::Empty`.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: add live state with paging and blank`

### Task 5: Server, PIN and events

**Files:**
- Create: `src/auth.rs`, `src/server.rs`, placeholder `web/*` files
- Test: inside `src/auth.rs`; `tests/server.rs`

**Interfaces:**
- Consumes: `Hub`, `Library`, `parse`, `platform::{Monitor, ProjectorHandle}` (Task 6)
- Produces: `server::router(App) -> axum::Router`; `server::App { lib: Arc<Library>, hub: Arc<Hub>, projector: Option<ProjectorHandle>, follow_url: String }` (Clone)

| Route | PIN | Does |
|---|---|---|
| `GET /`, `/projector`, `/control`, `/web/{file}` | no | Pages, built in with `include_str!`; `/control` shows the PIN form when signed out |
| `GET /api/events` | no | SSE: `Screen` JSON at once, then on each change; keep-alive every 15 s |
| `GET /api/me` | no | `{setup_needed, signed_in}` |
| `POST /api/setup {pin}` | no | Set the first PIN, 4-8 digits; only from this computer and only when none is set; then open the projector |
| `POST /api/login {pin}` | no | Set cookie `ep` (HttpOnly, SameSite=Strict, 1 year) |
| `GET /api/search?q=` | yes | Up to 20 of `{passage, title, preview}`; a valid reference comes first, then `search` |
| `GET /api/preview?book&chapter&start&end&translations=KJV,ADB1905` | yes | `Screen` without going live |
| `POST /api/show {passage, translations}`, `/api/next`, `/api/back`, `/api/blank` | yes | Apply the command, return `Screen` |
| `GET /api/info` | yes | `{follow_url, translations, monitors, monitor, projector_open}` |
| `POST /api/projector {open: bool, monitor: Option<String>}` | yes | Open, move or close the projector window; save the monitor choice |
| `GET /qr.svg` | yes | QR code of `follow_url` |

`translations` must hold 1 or 2 names of stored translations, else 400. Errors are `{"error": "plain sentence"}`.

Sessions are random 128-bit tokens saved in a setting, so a restart does not sign phones out. Five wrong PINs from one address give 429 for 60 seconds, even for the right PIN. The PIN is stored as typed: hashing 4-8 digits would add no real protection on this computer, so note that with a `shortcut:` comment.

- [ ] **Step 1: Write the failing tests** (real server on port 0, using `ureq`)
  - `commands_need_pin`: each PIN route above returns 401 without a cookie, and the screen is unchanged.
  - `login_then_show`: set up, log in, show John 3:16, and `/api/events` first delivers a `Screen` titled `John 3:16`.
  - `late_joiner_gets_current_screen`: a client that connects after two changes receives the latest screen first.
  - `lockout`: five wrong PINs, then the right one gives 429; with the clock moved 61 seconds, 200. `auth` takes `now: Instant` as an argument.
  - `setup_only_once`, and `setup_refused_from_other_address` (test the address check directly).
  - `reference_beats_phrase`: `q=John 3:16` returns John 3:16 first.
  - `bad_translation_is_400`: for `translations: []`, three names, or `NOPE`.
  - `pages_load_nothing_external`: no file in `web/` contains `http://`, `https://` or `innerHTML`.
- [ ] **Step 2: Run** `cargo test --test server`. Expected: FAIL.
- [ ] **Step 3: Implement.** Run database work in `spawn_blocking`.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: serve pages, commands and live events behind a PIN`

### Task 6: Browser, monitors and folders

**Files:**
- Create: `src/platform.rs`
- Test: inside `src/platform.rs`

**Interfaces:**
- Produces:
  - `Monitor { name: String, x: i32, y: i32, width: u32, height: u32, primary: bool }` (Serialize, Clone, PartialEq, Debug)
  - `parse_xrandr(&str)`, `parse_hyprctl(&str)`, `parse_windows(&str)`, each `-> Vec<Monitor>`; `monitors() -> Vec<Monitor>`; `default_monitor(&[Monitor]) -> Option<&Monitor>` (first non-primary, else the first)
  - `enum Desktop { Hyprland, Linux, Windows }`, `desktop() -> Desktop`
  - `find_browser() -> Option<PathBuf>`, `data_dir() -> PathBuf`, `profile_dir(browser: &Path, data: &Path) -> PathBuf`
  - `launch_args(desktop: Desktop, monitor: Option<&Monitor>, profile: &Path, url: &str) -> Vec<String>`
  - `ProjectorHandle` (Clone): `new(url: String, data: PathBuf) -> ProjectorHandle` (starts nothing), `open(&self, monitor: Option<Monitor>) -> Result<()>` (reopens on that monitor when already open), `close(&self)`, `is_open(&self) -> bool`
  - `keep_awake() -> Option<keepawake::KeepAwake>`

Values:
- Browsers. Linux `PATH`: `chromium`, `chromium-browser`, then `/snap/bin/chromium`. Windows: `Chromium\Application\chrome.exe` under `%LOCALAPPDATA%`, `%ProgramFiles%` and `%ProgramFiles(x86)%`, then `Microsoft\Edge\Application\msedge.exe` under both Program Files folders.
- Data: `$XDG_DATA_HOME/easypresenter`, else `~/.local/share/easypresenter`; Windows `%LOCALAPPDATA%\EasyPresenter`.
- Profile: `<data>/browser`. When the browser's path, or the path it links to, is under `/snap/`, or it is a script that mentions `/snap/bin/chromium` (Ubuntu's `chromium-browser`), use `~/snap/chromium/common/easypresenter`.
- Monitors: `hyprctl monitors -j`; `xrandr --listmonitors`; on Windows, PowerShell `System.Windows.Forms.Screen` printed as `name|x|y|width|height|True`.
- Flags always: `--user-data-dir=…`, `--kiosk`, `--class=ep-proj`, `--no-first-run`, `--no-default-browser-check`, `--autoplay-policy=no-user-gesture-required`, `--remote-debugging-port=0`, then the URL last. Linux adds `--ozone-platform=x11`. Linux and Windows add `--window-position=X,Y`.
- Hyprland: before launch, run `hyprctl keyword windowrule` for `monitor NAME, class:^(ep-proj)$` and `fullscreen, class:^(ep-proj)$`. These last until Hyprland reloads.

- [ ] **Step 1: Write the failing tests**
  - `xrandr`: ` 0: +*eDP-1 1920/344x1080/194+0+0  eDP-1` and ` 1: +HDMI-1 1280/600x720/340+1920+0  HDMI-1` give two monitors; HDMI-1 is at (1920, 0), 1280x720, and is the default.
  - `windows`: `\\.\DISPLAY2|-1280|0|1280|720|False` gives x = -1280 and not primary.
  - `hyprctl`: a two-monitor JSON sample; the one at 0,0 is primary.
  - `garbage_gives_no_monitors`: empty text and `error` return empty lists from all three.
  - `args_per_desktop`: Hyprland has neither `--ozone-platform` nor `--window-position`; Linux has both; Windows has only the position; the URL is always last.
  - `snap_profile`: a browser under `/snap/` gets the snap folder.
- [ ] **Step 2: Run** `cargo test platform`. Expected: FAIL.
- [ ] **Step 3: Implement.** If the browser exits by itself, start it again after 2 seconds; after 5 exits within a minute, stop and print why. `close` ends only the process this program started.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS. Do not open visible windows in tests.
- [ ] **Step 5: Commit** `feat: open the projector window on the chosen screen`

### Task 7: Projector and follow-along pages

**Files:**
- Create: `web/projector.html`, `web/projector.js`, `web/follow.html`, `web/follow.js`, `web/common.js`, `web/app.css`

**Interfaces:**
- Consumes: `/api/events` and `Screen`
- Produces in `web/common.js`: `onScreen(callback)` (EventSource; reconnects and also reconnects on `visibilitychange`), `drawScreen(element, screen)` (columns, verse numbers, initials), both used by Task 8

Load the `modern-web-guidance:modern-web-guidance` skill first.

- **Projector:** black background, white text, no scroll bar, hidden cursor. The largest font from 24px up that fits, found by binary search, recalculated on resize. Title and initials at the bottom. Two translations sit side by side. Blank is plain black. Losing the connection keeps the last screen and shows no error.
- **Follow-along:** starts at 28px; A- and A+ step 4px between 20 and 72; dark/light switch; both saved in `localStorage`. Buttons at least 48px. Text wraps and scrolls. The text area is `aria-live="polite"`. Blank shows "Please wait". A lost connection shows "Reconnecting…" until it returns.

- [ ] **Step 1: Build the pages.**
- [ ] **Step 2: Check** with a throwaway headless Chromium run against a server using `testdata/`: projector at 1920x1080 and 1280x720 showing John 3:16 (KJV), Esther 8:9 (KJV, the longest verse) and John 3:16-18 (KJV + ADB1905), and follow-along at 390x844 at 28px and 72px. Look at every screenshot: nothing cut off or overlapping.
- [ ] **Step 3: Run** `cargo test`. Expected: PASS, including `pages_load_nothing_external`.
- [ ] **Step 4: Commit** `feat: add projector and follow-along pages`

### Task 8: Control page

**Files:**
- Create: `web/control.html`, `web/control.js`
- Modify: `web/app.css` (control section only)

**Interfaces:**
- Consumes: every `/api` route; `onScreen` and `drawScreen` from `web/common.js`

Load the `modern-web-guidance:modern-web-guidance` skill first. Follow the sketch in the spec, without the service list and music row; those come in later plans.

- First visit on this computer: choose a PIN. Otherwise: enter the PIN. Signed out during use: the PIN form appears and the search text is kept.
- Search runs 200 ms after typing stops. Only the newest search's results are shown. No results: "No verses found".
- Tapping a result previews it. **Show** puts it live. Nothing goes live from search alone.
- Two pickers: translation, and optional second translation, saved on the device.
- BACK, BLANK and NEXT stay visible at the bottom, at least 64px high. BLANK shows clearly when the screen is blank. Buttons react at once and ignore a second tap until the reply arrives.
- Keyboard: left/right arrows and B, except while typing in a field.
- "On screen" always mirrors the projector.
- Settings panel: open/close the projector window (say that closing it shows the desktop on every screen), projector screen picker (hidden when there is one monitor), follow-along address and QR code.
- A failed command shows its error sentence near the buttons until the next success.

- [ ] **Step 1: Build the page.**
- [ ] **Step 2: Check** with a throwaway headless Chromium script at 390x844 and 1366x768: set a PIN, search `God loves the world`, preview John 3:16, show it, confirm `/projector` changed, then next, blank, unblank. Confirm typing "b" in the search box does not blank the screen. Look at the screenshots.
- [ ] **Step 3: Run** `cargo test`. Expected: PASS.
- [ ] **Step 4: Commit** `feat: add control page`

### Task 9: Start-up and builds for Ubuntu and Windows

**Files:**
- Modify: `src/main.rs`
- Create: `scripts/build.sh`, `scripts/Dockerfile`, `README.md`

**Interfaces:**
- Consumes: everything above
- Produces: `easypresenter [--data DIR] [--port N] [--no-projector]`, port 7777 by default

Start-up order: open the library, back it up (at most once a day), `ensure_library`, `Hub::load`, listen on `0.0.0.0`, open the projector if a PIN exists, otherwise open `http://127.0.0.1:<port>/control` in the default browser so the PIN can be chosen first, keep awake, print the control and follow-along addresses. Ctrl+C stops the browser. A busy port prints a plain sentence and exits with code 1. No browser found: say which one to install and keep the server running. Find the local address by connecting a UDP socket to `192.0.2.1:9` (sends nothing); on failure use `127.0.0.1`.

The build image is `rust:1.94-bullseye`, whose older system library lets the program run on current Ubuntu versions, plus `gcc-mingw-w64-x86-64` and the `x86_64-pc-windows-gnu` target. `scripts/build.sh` writes `dist/easypresenter` and `dist/easypresenter.exe`, with files owned by the current user.

- [ ] **Step 1: Write the failing test** in `tests/startup.rs`: start the program with `--no-projector`, a temporary data folder already filled from the small inline Bible, and a free port; `/` returns 200; a second copy on the same port exits with code 1 and names the port. Give `ensure_library` a `minimum: usize` argument (31,102 in `main`, lower through the test-only variable `EP_TEST_MIN_VERSES`, read only in debug builds).
- [ ] **Step 2: Implement** `main.rs`. Run `cargo test`. Expected: PASS.
- [ ] **Step 3: Write the build files.** Run `scripts/build.sh`. Expected: both files exist, and `file` reports ELF x86-64 and PE32+.
- [ ] **Step 4: Check the results.** In an `ubuntu:22.04` container, `dist/easypresenter --no-projector` starts and `/` answers. `wine dist/easypresenter.exe --no-projector` with its own `WINEPREFIX` does the same. Wine passing is not proof for real Windows; say so in the README.
- [ ] **Step 5: Write `README.md`**: uses the installed Chromium, first start needs internet once, choosing the PIN and projector screen, Windows firewall prompt, credits (OpenBible.info CC BY, scrollmapper).
- [ ] **Step 6: Commit** `feat: start everything and build for Ubuntu and Windows`

### Task 10: Whole-service check

**Files:**
- Create: `tests/service.rs`, `docs/church-checklist.md`

- [ ] **Step 1: Write `tests/service.rs`** (`#[ignore]`, uses `testdata/`): with a library already imported, start the program in a container with `--network none` or, without Docker, with a proxy address that refuses connections. Search `God loves the world`, show John 3:16 in KJV and ADB1905, next, blank, restart, and confirm the same screen returns.
- [ ] **Step 2: Run** `cargo test`, then `cargo test --release -- --ignored`, then `cargo clippy --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 3: Write `docs/church-checklist.md`** for a non-technical volunteer. On the church's Ubuntu computer: the PIN page appears before the full-screen view, the picture appears on all four screens behind the HDMI splitter, no desktop is visible, the projector view can be closed and reopened from a phone, the screen stays on for 15 minutes, a phone on church Wi-Fi opens the QR code, two phones control at once, the network cable or Wi-Fi internet is removed and verses still work. Repeat on a Windows computer before relying on it.
- [ ] **Step 4: Commit** `test: cover an offline service end to end`
