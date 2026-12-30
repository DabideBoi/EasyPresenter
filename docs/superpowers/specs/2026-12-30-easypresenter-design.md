# EasyPresenter design

Status: approved with the Ubuntu and Windows change, 2026-12-30
Date: 2026-12-30

Items marked **(call)** were chosen by the designer, not stated by the church. They can be changed.

## Why

The church currently juggles several applications during a service. EasyPresenter is one program that runs hymns, Bible passages, Canva slides and YouTube videos from one control page, on the computer or a phone. Members who cannot read the main screen follow along on their own device.

## Goals

- One control page for everything shown in a service.
- Hymns, Bible, search and word definitions work with no internet. Only Canva and YouTube are online features.
- Control the whole service from a phone on the church network.
- Readable follow-along view for the elderly, and a view for musicians.
- Typing a loose phrase finds the verse: "God loves the world" shows John 3:16.
- Hymn accompaniment from MIDI when no musicians are available.

## Non-goals

- Selling or distributing the program, user accounts, cloud sync.
- Editing Canva designs, or running Canva or YouTube offline.
- Slide design tools, themes beyond text size and background colour, recording or streaming.
- MIDI tempo or key changes.
- hymnal.net and hymnary.org (they refuse automated tools) and HymnCharts (signup required, copyrighted arrangements).

## What would make it a failure

- The congregation sees a desktop, an error or the wrong text during a service.
- Losing Wi-Fi internet stops hymns or saved verses from showing.
- An elderly member needs instructions beyond "scan this code".
- A member on the church Wi-Fi can change the screen without the PIN.

## Constraints

- Written in Rust.
- The church computer runs Ubuntu, so Ubuntu is the first target. A Windows version is prepared alongside it: the code must build for Windows at every stage, and system-specific code stays in one small module (finding the browser, placing the window, preventing sleep, data folder). Windows counts as supported only after a test on a real Windows computer. Development happens on Debian 13 with Hyprland.
- **Copyrighted translations** (AMP, ESV, NASB, LSB, MBBTAG): Bible Gateway's terms forbid downloading or archiving, and allow quoting up to 250 verses, never a complete book. The app enforces this limit (see Bible).
- Phones must be able to reach the church computer over the local network. Guest Wi-Fi often blocks this. Test it on the church's Wi-Fi at the start of stage 2; the fallback is a dedicated router, which needs no internet. **(call)**
- Bible Gateway's crawl rules ask for 15 seconds between automated requests.

## Approaches considered

**Application shape**

1. **Rust server plus web pages, with Chromium as the projector (picked).** One set of pages serves the computer, phones and projector. Canva and YouTube run in a full browser.
2. Desktop app with an embedded web view (Tauri). One window to install, but on Linux it uses WebKit, where Canva login and video are the likeliest to fail, and phones still need the web pages.
3. Native Rust interface. Needs a separate browser for Canva and a second interface for phones.

**Copyrighted translations offline**

1. **Save passages as they are used (picked by the church).** Works within the 250-verse limit. An unplanned verse needs internet.
2. Leave them out until publishers give permission.

## Parts

One Rust program, one SQLite file, and a handful of plain HTML/CSS/JS pages built into the program with no front-end build step.

| Part | Does | Depends on |
|---|---|---|
| Library | Stores and searches Bibles, words, hymns, service plans | SQLite with FTS5 |
| Importers | Fill the library from outside sources | Library, internet once |
| Live state | The one record of what is on screen; tells every page when it changes | none |
| Web server | Pages, commands, PIN | Library, live state |
| Browser control | Starts Chromium, switches tabs, sends keys | Chromium |

### Live state

One item is live at a time: blank, hymn (stanza n), passage (page n), Canva or YouTube. Commands arrive as HTTP POSTs, and changes go out over Server-Sent Events. A page that reconnects gets the full current state, so a dropped connection recovers without operator action. The state is saved, so restarting the program restores the last screen.

### Pages

**Control** (`/control`, PIN required) works at phone and desktop size:

```
+--------------------------------------+
| Search: God loves the world       [x]|
|  John 3:16   For God so loved the... |
|  1 John 2:15 Love not the world...   |
+--------------------------------------+
| SERVICE           | NEXT             |
| > Hymn 7 Joyful   | 2. All Thy works |
|   John 3:16-18    |    with joy ...  |
|   Canva: Sermon   |                  |
|   YouTube: Video  | ON SCREEN        |
|   + add           | 1. Joyful, joyful|
+--------------------------------------+
|  [ BACK ]   [ BLANK ]   [  NEXT  ]   |
|  Music: [play] [stop]  verses: 3     |
+--------------------------------------+
```

- One search box covers references ("John 3:16-18", "Jn 3 16"), phrases, dictionary words and hymn titles, one category at a time.
- Tapping a result previews it. A second tap on **Show** puts it live. Nothing goes live from search alone.
- A translation picker holds the seven translations. Up to two can be shown together. **(call)**
- Tapping a verse opens its Greek or Hebrew words with definitions. A definition can also be put on screen.
- Keyboard: arrows for back/next, B for blank.

**Search filter.** Under the search box: Bible, Dictionary, Hymns. Every search is limited to the one that is chosen; there is no "All". It starts on Bible and remembers the last choice on that device. Hymns are found by title; a "Lyrics" toggle beside the hymn search, off at first, also searches the words, with title matches first. The hymn number is not shown anywhere; it stays stored. Dictionary searches the Greek and Hebrew definitions by English word, transliteration, original word or Strong's number.

**Add media.** Three kinds: local file, Canva, YouTube. A local file is picked on the phone or computer that has the control page open and is copied to the church computer, so it works offline afterwards. Pictures (JPG, PNG) and videos (MP4, WebM) first. **(call)**

**Queue.** The line-up for a service: one ordered list of verses, hymns, definitions, Canva, YouTube and local files. "Add to queue" sits beside every Show button. Items can be moved and removed from a phone, one press shows an item, and "Next item" shows the one after it. The queue is kept after a restart. It is also the service plan the Bible section speaks of: a queued passage in a saved translation is fetched ahead of time.

**Projector** (`/projector`) is full screen, with text sized to fit. Long passages split into pages between verses. Every passage shows its reference and translation initials; the publishers require the initials.

**Follow-along** (`/`, no PIN) shows the live text with large A-/A+ buttons and a dark/light switch, remembered on that device. During Canva it shows a still picture of the current slide, refreshed on each slide change. **(call)** During YouTube it says "Watch the main screen". The control page shows a QR code for this address.

**Musicians** (`/musicians`, no PIN) shows the whole hymn with the current stanza marked, chords when the song has them, and the HymnSite PDF score when there is one.

Known limit: browsers only let a page keep a phone awake over a secure connection, which a local address does not have. Members may need to lengthen their own screen timeout.

### Bible

**Fully stored, public domain:** KJV and Ang Dating Biblia (1905, ADB1905), from the `scrollmapper/bible_databases` repository. Use its JSON files, which are complete (31,102 verses each); its SQLite files repeat every verse.

**Saved when used:** AMP, ESV, NASB, LSB, MBBTAG, from Bible Gateway passage pages.

- Showing a passage while online fetches only the verses requested, and saves them.
- Adding a passage to a service plan saves it ahead of time, in the background, 15 seconds apart. The plan marks each item "ready offline" or "needs internet".
- At most 250 verses are stored per translation. When full, the least recently used verses that are not in an upcoming plan are removed. If a plan alone needs more than 250, the extra passages stay marked "needs internet".
- A complete book is never stored. For very short books the verse that would complete it is shown but not saved.
- Offline and not saved: the control page says so and offers KJV or ADB1905. It never switches translation silently.
- **Permitted full copies:** a file import accepts a full translation the church has the publisher's permission to store. Importing asks for a note of that permission, and the 250-verse limit then no longer applies to that translation. Format: a JSON list of `{book, chapter, verse, text}`. **(call)**

Permission contacts found: Lockman Foundation for NASB, AMP and LSB; Crossway for ESV; Philippine Bible Society for MBBTAG.

Parsing notes from tested pages: each translation is in a `version-CODE` block; verses are spans with a class such as `John-3-16`; headings, footnotes, cross-references and verse numbers must be removed. A verse can span several elements (poetry), so join them. If a requested verse is missing after parsing, report an error and save nothing.

**Greek and Hebrew:** STEPBible data (CC BY 4.0, credited on an About page). The tagged Greek New Testament (TAGNT) and Hebrew Old Testament (TAHOT) give the words of each verse, and the TBESG and TBESH lexicons give definitions. This replaces copying Bible Hub.

### Search

Search text is KJV and ADB1905, which are always complete. Results open in the selected translation. Three signals are added together:

1. Full-text match on verse words (FTS5, porter stemming), with a bonus for the exact phrase and a short modern-to-KJV word list (armor/armour, love/charity).
2. How well the phrase matches an OpenBible.info topic (CC BY), times that topic's votes for the verse.
3. The verse's overall popularity across topics.

A throwaway test, tuned on the 22 phrases at the end of this document, put every expected verse in the top 10 and 20 of them first, including John 3:16 for "God loves the world". Because the weights were tuned on those phrases, expect somewhat weaker results on new ones. "Golden rule" and "great commission" do not occur in the text, so they come from a small nickname table that can grow.

Topics are English only, so Tagalog phrases rely on the full-text signal and popularity. Tagalog ranking was not tested.

### Hymns

- **Source:** the Baptist Hymnal section of HymnSite: 333 hymns with plain-text lyrics, plus title, author, composer, tune and meter from each hymn page. HymnSite says its text and MIDI files were prepared from public-domain sources and may be downloaded.
- 172 hymns have a PDF score. MIDI is linked from the hymn page; not every hymn has it (2 of 4 sampled pages did).
- Hymns are listed by title. HymnSite's number is stored with each hymn but never shown.
- One-time import, one request every 3 seconds, resumable: a restart skips what is already stored.
- Lyrics parse into numbered stanzas and a refrain. A `(Refrain)` marker expands to the refrain on screen.
- **Other songs:** paste or edit on the control page, including Tagalog hymns, for which no free collection was found. Chords use ChordPro brackets, such as `[G]Amazing [C]grace`.

**Accompaniment:** the program turns MIDI into audio with a Rust synthesizer (`rustysynth`) and a General MIDI sound bank, and the projector page plays it, so sound comes from the church computer. The operator sets the number of verses, starting at the hymn's stanza count, and the tune repeats that many times. Lyrics still advance by hand. **(call)** Hymns without MIDI show no music buttons. In the hymn tested, the file is one verse (32 seconds) and HymnSite's instrument versions have identical notes, so import only the default file and let the operator choose piano or organ. **(call)**

### Canva and YouTube

One dedicated Chromium window runs full screen on the projector with its own profile, which keeps the Canva login. It has two tabs: the projector page, and the Canva or YouTube tab. Switching tabs keeps full screen and avoids a second window.

- **Setup:** the operator signs in to Canva once, in that window, using a "Sign in to Canva" button.
- **Canva:** opens a design's view link. Next and back send the right and left arrow keys. Past the last slide Canva shows a "Thanks for viewing!" overlay; read the slide counter and stop at the last slide.
- **YouTube:** every video opens on its normal YouTube page and fills the screen. YouTube's embedded player was tried and dropped: it refused common videos and any start later than about a minute. The control page offers play, pause and seek. A video never starts by itself, YouTube's Autoplay switch is turned off, and when a video ends or fails the projector goes to its black page. Adverts are left alone and may appear.
- **Leaving:** pause any video before switching away, because background tabs keep playing. Load the new item before switching to it, so the congregation never sees it loading.
- **No internet:** the control page says so and the projector stays on the current item.
- **Only** `https` links to Canva and YouTube are accepted.

Launch with `--kiosk --class=ep-proj --autoplay-policy=no-user-gesture-required --remote-debugging-port=<port>` and the dedicated `--user-data-dir`. The program picks a free port itself: with port 0 YouTube stops videos after about a minute. The program prevents screen sleep while running. By system:

| System | Browser | Choosing the projector screen |
|---|---|---|
| Ubuntu (GNOME) | The installed snap Chromium. Its profile folder must be under `~/snap/chromium/common`. | `--ozone-platform=x11 --window-position=X,Y` |
| Windows | Chromium if installed, else Edge, which comes with Windows. **(call)** | `--window-position=X,Y` |
| Hyprland (development) | Chromium | window rules matching `ep-proj` |

Google Chrome is never used, by the church's choice, for privacy.

The church computer feeds an HDMI splitter that copies one picture to four screens, so the computer sees one display and the app shows one projector window. The app must also work when that display is the only one: the projector window opens only after a PIN has been chosen, and the control page can close and reopen it from a phone. Otherwise the operator picks the projector screen once on the control page, and the choice is saved.

If Chromium closes, the program restarts it and restores the live item.

## Safety

- Every command and the control page need the PIN, chosen on first run. Five wrong tries from one device cause a one-minute wait. The follow-along and musicians pages can only read.
- Song text, pasted text and fetched pages are treated as plain text and never inserted as HTML.
- The browser-control port listens only on the computer itself. Any program running on that computer could still drive the signed-in browser, which is acceptable for a dedicated church computer.
- The database is backed up to a dated file before each import and at most once a day; the last seven are kept. **(call)**

## Testing

Automated:

- Reference parsing, including abbreviations, ranges and Tagalog book names.
- Search: the 22 tested phrases (listed at the end) as a regression list, with "God loves the world" required to be first and all 22 in the top 10.
- Verse counts after import; the 250-verse limit, removal order and complete-book rule.
- Bible Gateway and HymnSite parsers against small saved samples, using public-domain text where possible.
- Commands without a PIN are refused; read-only pages cannot change state.
- A full service with the network off: hymn, saved verse, unsaved verse, blank.

By hand, on the church's Ubuntu computer, and again on a Windows computer before calling Windows supported: second-monitor placement, flashes when switching tabs, sound, a real Canva login and private design, animations and videos inside slides, several phones at once.

## Build order

Each stage is usable on its own.

1. **Bible and projector:** library, KJV and ADB1905, search, control page, projector page.
2. **Phones:** PIN, follow-along, QR code.
3. **Canva and YouTube:** moved ahead of hymns because it carries the most risk. **(call)**
4. **Hymns:** import, song editor, musicians page, accompaniment.
5. **Greek and Hebrew**, with the search filter and dictionary search.
6. **Queue.**
7. **Local files.**
8. **Saved translations:** saving ahead from the queue, the 250-verse limit, permitted-copy import.

## Left to the builder

Crate choices beyond those named, table layout, module boundaries, page styling, search weights (as long as the search test passes), and which sound bank ships with the program (check its licence).

## Search test phrases

Any listed verse counts as correct.

| Phrase | Expected |
|---|---|
| God loves the world | John 3:16 |
| the lord is my shepherd | Psalm 23:1 |
| faith without works | James 2:26 or 2:17 |
| love is patient | 1 Corinthians 13:4 |
| fruit of the spirit | Galatians 5:22 |
| do not worry | Matthew 6:25 or Philippians 4:6 |
| armor of god | Ephesians 6:11 |
| all have sinned | Romans 3:23 |
| in the beginning | Genesis 1:1 |
| i can do all things | Philippians 4:13 |
| born again | John 3:3 |
| wages of sin | Romans 6:23 |
| saved by grace | Ephesians 2:8 |
| plans to prosper you | Jeremiah 29:11 |
| be still and know | Psalm 46:10 |
| the great commission | Matthew 28:19 |
| trust in the lord with all your heart | Proverbs 3:5 |
| jesus wept | John 11:35 |
| wings like eagles | Isaiah 40:31 |
| golden rule | Matthew 7:12 |
| confess our sins | 1 John 1:9 |
| husbands love your wives | Ephesians 5:25 |
