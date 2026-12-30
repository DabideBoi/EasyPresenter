'use strict';

const $ = (id) => document.getElementById(id);
const ANSWER_WAIT = 10000;
const NOT_SENT = 'Preview, not on the projector yet';

// storage can be blocked on a phone; the page then just forgets the choice
function load(key) {
  try { return localStorage.getItem(key); } catch (error) { return null; }
}
function save(key, value) {
  try { localStorage.setItem(key, value); } catch (error) { /* not remembered */ }
}

function make(tag, text, className = '') {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
}

// ── Talking to the server ──

async function call(method, path, body) {
  let response;
  let data;
  // a command given up on must not still arrive later, on top of the retry
  const abort = window.AbortController && new AbortController();
  const request = fetch(path, {
    method,
    credentials: 'same-origin',
    headers: { 'content-type': 'application/json' },
    body: body && JSON.stringify(body),
    signal: abort ? abort.signal : undefined,
  }).then(async (answer) => {
    response = answer;
    data = await answer.json();
  });
  try {
    // a phone that lost Wi-Fi may never answer, and the button must come back
    await Promise.race([request, new Promise((ok, fail) => setTimeout(() => {
      if (abort) abort.abort();
      fail();
    }, ANSWER_WAIT))]);
  } catch (error) {
    if (!response) throw new Error('No answer from the church computer. Check the screen, then try again.');
  }
  // on the login route 401 means a wrong PIN, not a lost session
  if (response.status === 401 && path !== '/api/login') showGate('login', data && data.error);
  if (!response.ok || !data) throw new Error((data && data.error) || 'Something went wrong. Try again.');
  return data;
}

// A button's command: a second tap is ignored until the reply arrives.
async function command(button, path, body) {
  if (button.disabled) return undefined;
  button.disabled = true;
  try {
    const data = await call('POST', path, body);
    $('error').textContent = '';
    return data;
  } catch (error) {
    $('error').textContent = error.message;
    return undefined;
  } finally {
    button.disabled = false;
  }
}

// ── PIN ──

let gate; // 'setup', 'login' or 'wait'
let again;

function showGate(mode, sentence = '') {
  clearTimeout(again);
  gate = mode;
  $('app').hidden = true;
  $('gate').hidden = false;
  $('gate-title').textContent = { setup: 'Choose a PIN', login: 'Enter the PIN', wait: 'No PIN yet' }[mode];
  $('gate-note').textContent = {
    setup: 'You will type it on every phone that controls the projector. Write it down.',
    login: '',
    wait: 'The PIN is chosen on the church computer first. There, open this page as localhost.',
  }[mode];
  $('gate-fields').hidden = mode === 'wait';
  // a new PIN is typed in plain sight: a typo could not be undone from here
  $('pin').type = mode === 'setup' ? 'text' : 'password';
  $('enter').textContent = mode === 'setup' ? 'Set PIN' : 'Sign in';
  // only a new PIN has to be this long: one set before may be shorter
  document.querySelector('label[for="pin"]').textContent = mode === 'setup' ? 'PIN (6 to 8 digits)' : 'PIN';
  $('gate-error').textContent = sentence;
  if (mode === 'wait') again = setTimeout(start, 3000);
  else $('pin').focus();
}

$('gate').onsubmit = async (event) => {
  event.preventDefault();
  if ($('enter').disabled) return;
  $('enter').disabled = true;
  $('gate-error').textContent = '';
  const pin = $('pin').value;
  try {
    if (gate === 'setup') {
      await call('POST', '/api/setup', { pin });
      showGate('login');
      $('pin').value = pin;
    }
    await call('POST', '/api/login', { pin });
    $('pin').value = '';
    signedIn();
  } catch (error) {
    $('gate-error').textContent = error.message;
    // ready for the next try; a new PIN stays, to be corrected
    if (gate === 'login') $('pin').value = '';
  } finally {
    $('enter').disabled = false;
  }
};

async function start() {
  try {
    const me = await call('GET', '/api/me');
    const here = ['localhost', '127.0.0.1', '[::1]'].indexOf(location.hostname) !== -1;
    if (me.setup_needed) showGate(here ? 'setup' : 'wait');
    else if (me.signed_in) signedIn();
    else showGate('login');
  } catch (error) {
    $('gate').hidden = false;
    $('gate-fields').hidden = true;
    $('gate-error').textContent = error.message;
    again = setTimeout(start, 2000);
  }
}

function signedIn() {
  clearTimeout(again);
  $('gate').hidden = true;
  $('app').hidden = false;
  arrange();
  $('error').textContent = '';
  loadInfo().catch((error) => { $('error').textContent = error.message; });
  if (section === 'local') loadFiles();
  // the search text survives a sign-out, so its results come back
  if ($('q').value.trim()) searchSoon(0);
  if (!$('preview').hidden && !toShow) openPreview(picked);
  checkImport();
  checkWords();
  loadQueue();
}

// ── Docks ──

const wide = window.matchMedia('(min-width: 900px)');

// one set of buttons: on a desktop beside what they move, on a phone always at hand
function arrange() {
  if (wide.matches) {
    $('live-tools').append($('controls'));
    $('service-tools').prepend($('queue-next'));
  } else {
    document.querySelector('.control footer').append($('controls'));
    $('next-slot').append($('queue-next'));
  }
  fitThumbs();
}

// The small black screens: drawn at 640x360 like a projector, then scaled to the dock.
function fitThumbs() {
  for (const stage of document.querySelectorAll('.stage')) {
    const width = stage.parentNode.clientWidth;
    if (!width) continue;
    stage.style.transform = `scale(${width / 640})`;
    const area = stage.querySelector('.area');
    if (!area) continue;
    const columns = area.firstElementChild;
    const fits = () => columns.offsetHeight <= area.clientHeight
      && Array.from(columns.children).every((column) => column.scrollWidth <= column.clientWidth);
    const largest = () => {
      let low = 8;
      let high = 80;
      while (low < high) {
        const middle = Math.ceil((low + high) / 2);
        columns.style.fontSize = `${middle}px`;
        if (fits()) low = middle;
        else high = middle - 1;
      }
      columns.style.fontSize = `${low}px`;
      return low;
    };
    // as on the projector: a lyric line stays whole, unless that takes very small text
    columns.classList.toggle('nowrap', Boolean(columns.querySelector('.line')));
    if (largest() < 18 && columns.classList.contains('nowrap')) {
      columns.classList.remove('nowrap');
      largest();
    }
  }
}

// scrollIntoView would also push the fixed layout around it
function reveal(node, atTop) {
  let box = node.parentNode;
  while (box && box !== document.body && getComputedStyle(box).overflowY !== 'auto') box = box.parentNode;
  if (!box || box === document.body || !box.clientHeight) return;
  const at = node.getBoundingClientRect();
  const seen = box.getBoundingClientRect();
  if (atTop || at.top < seen.top || at.bottom > seen.bottom) {
    box.scrollTop += at.top - seen.top - (atTop ? 0 : seen.height / 3);
  }
}

// The list of slides; `press` makes the rows buttons. Redrawn only when its words change.
function drawRows(box, rows, current, title, press) {
  const key = JSON.stringify([title, rows]);
  if (box.dataset.key !== key) {
    box.dataset.key = key;
    box.dataset.current = '';
    setChildren(box, ...rows.map(({ label, text }, i) => {
      const row = el(press ? 'button' : 'div', 'slide', make('b', label), make('span', text));
      if (press) {
        row.type = 'button';
        row.onclick = () => press(i);
      }
      return row;
    }));
  }
  Array.from(box.children).forEach((row, i) => {
    if (i === current) row.setAttribute('aria-current', 'true');
    else row.removeAttribute('aria-current');
  });
  // only when it moves, and only once it can be seen
  if (box.children[current] && box.clientHeight && box.dataset.current !== String(current)) {
    box.dataset.current = String(current);
    reveal(box.children[current]);
  }
}

// phones show one dock at a time
function showTab(name) {
  const app = $('app');
  const hidden = !wide.matches && app.dataset.tab !== name && app.contains(document.activeElement)
    && $('docks').contains(document.activeElement);
  app.dataset.tab = name;
  for (const button of $('tabs').children) {
    button.setAttribute('aria-pressed', String(button.dataset.tab === name));
    // the focus must not stay on a button that is now out of sight
    if (hidden && button.dataset.tab === name) button.focus();
  }
  fitThumbs();
  if (name === 'live' && onNow) {
    $('live-rows').dataset.current = '';
    drawLiveRows(onNow);
  }
}
for (const button of $('tabs').children) button.onclick = () => showTab(button.dataset.tab);
wide.addListener(arrange);
addEventListener('resize', fitThumbs);

// ── Search ──

let asked = 0;
let timer;

function searchSoon(delay) {
  clearTimeout(timer);
  const mine = ++asked;
  const q = $('q').value.trim();
  $('search-note').textContent = '';
  if (!q) {
    setChildren($('results'));
    return;
  }
  timer = setTimeout(() => runSearch(q, mine), delay);
}

// what is searched: the hint in the box, and what to say when there is nothing
const CATEGORIES = {
  bible: ['John 3:16 or words', 'No verses found'],
  dictionary: ['love, agape or G26', 'No dictionary words found'],
  hymn: ['Song title', 'No songs found. Try Lyrics.'],
};
// the Library's sections: three search, three add media
const SECTIONS = ['hymn', 'bible', 'dictionary', 'canva', 'youtube', 'local'];
let section = load('filter');
if (SECTIONS.indexOf(section) === -1) section = 'bible';
let filter = Object.prototype.hasOwnProperty.call(CATEGORIES, section) ? section : 'bible';
let lyrics = load('lyrics') === '1';

function drawFilter() {
  for (const name of SECTIONS) {
    const open = name === section;
    document.querySelector(`[data-section="${name}"]`).setAttribute('aria-expanded', String(open));
    $(`body-${name}`).hidden = !open;
  }
  for (const kind of ['canva', 'youtube', 'local']) $(`${kind}-form`).hidden = kind !== section;
  // one search box, under whichever header is open
  if (section === filter && $('finder').parentNode !== $(`body-${filter}`)) $(`body-${filter}`).append($('finder'));
  $('q').placeholder = filter === 'hymn' && lyrics ? 'Song title or lyrics' : CATEGORIES[filter][0];
  $('lyrics').hidden = filter !== 'hymn';
  $('pickers').hidden = filter !== 'bible';
  $('new').hidden = filter !== 'hymn';
  $('lyrics').setAttribute('aria-pressed', String(lyrics));
}
function openSection(name) {
  section = name;
  save('filter', name);
  const changed = Object.prototype.hasOwnProperty.call(CATEGORIES, name) && filter !== name;
  if (changed) filter = name;
  $('media-error').textContent = '';
  drawFilter();
  if (!changed) return;
  closePreview();
  searchSoon(0);
}
$('lyrics').onclick = () => {
  lyrics = !lyrics;
  save('lyrics', lyrics ? '1' : '');
  drawFilter();
  closePreview();
  searchSoon(0);
};
for (const name of ['hymn', 'bible', 'dictionary']) $(`tool-${name}`).onclick = () => openSection(name);
drawFilter();

async function runSearch(q, mine) {
  let found = [];
  let note;
  try {
    found = await call('GET', `/api/search?q=${encodeURIComponent(q)}&in=${filter}${filter === 'hymn' && lyrics ? '&lyrics=1' : ''}`);
    const nothing = filter === 'hymn' && lyrics ? 'No songs found' : CATEGORIES[filter][1];
    note = found.length ? '' : nothing;
  } catch (error) {
    note = error.message;
  }
  // an older, slower answer must not replace a newer one
  if (mine !== asked) return;
  $('search-note').textContent = note;
  setChildren($('results'), ...found.map(resultButton));
}

function resultButton(found) {
  const { hymn, passage, definition, lemma, title, preview } = found;
  const button = make('button', '', 'result');
  button.type = 'button';
  if (hymn) button.append(make('em', 'SONG', 'mark'));
  if (definition) {
    button.append(make('em', 'WORD', 'mark'), original('span', 'original', lemma, definition[0] === 'H'), ' ');
  }
  button.append(make('b', title), ' ', make('span', preview));
  button.onclick = () => {
    for (const other of $('results').children) other.classList.remove('picked');
    button.classList.add('picked');
    $('q').blur();
    openPreview((hymn && { hymn }) || (definition && { definition }) || { passage });
    showTab('preview');
    $('preview-rows').parentNode.scrollTop = 0;
    $('preview').scrollTop = 0; // the one that scrolls on a phone
  };
  return button;
}

$('q').oninput = () => {
  closePreview();
  searchSoon(200);
};
$('search').onsubmit = (event) => {
  event.preventDefault();
  $('q').blur();
  searchSoon(0);
};
$('clear').onclick = () => {
  $('q').value = '';
  $('q').oninput();
  $('q').focus();
};

// ── Translations ──

function fillSelect(select, choices, wanted) {
  setChildren(select, ...choices.map(([value, text]) => {
    const option = make('option', text);
    option.value = value;
    return option;
  }));
  select.value = choices.some(([value]) => value === wanted) ? wanted : choices.length && choices[0][0];
}

function chosen() {
  const first = $('translation').value;
  const second = $('second').value;
  return second && second !== first ? [first, second] : [first];
}

for (const id of ['translation', 'second']) {
  $(id).onchange = () => {
    save(id, $(id).value);
    // a choice made for one unsaved passage does not outlast a new choice here
    if (!$('preview').hidden && picked.passage) openPreview({ passage: picked.passage });
  };
}

// ── Preview and show ──

let picked; // the {passage} or {hymn} tapped last
let toShow; // what Show sends: exactly what the preview displays
let toQueue; // what Add to queue sends: known before the preview is
let previews = 0;
let showing = false; // a Show is on its way

function closePreview() {
  previews++;
  toShow = undefined;
  toQueue = undefined;
  $('preview').hidden = true;
  $('preview-name').textContent = '';
}

async function openPreview(wanted) {
  const mine = ++previews;
  picked = wanted;
  toShow = undefined;
  toQueue = undefined;
  $('preview').hidden = false;
  $('preview-title').textContent = NOT_SENT;
  $('show').disabled = true;
  $('queue-add').disabled = true;
  $('edit').hidden = true;
  $('preview-note').textContent = 'Loading…';
  $('preview-choice').hidden = true;
  setChildren($('preview-screen'));
  drawRows($('preview-rows'), [], 0, '');
  $('preview-name').textContent = '';
  $('preview-thumb').hidden = Boolean(wanted.definition);
  resetWords(wanted.passage);
  if (wanted.definition) {
    toShow = { definition: wanted.definition };
    toQueue = toShow;
    $('show').disabled = showing;
    $('queue-add').disabled = false;
    $('preview-note').textContent = '';
    $('words').hidden = false;
    openDefinition(wanted.definition);
    return;
  }
  try {
    const { passage, hymn } = wanted;
    let query = `hymn=${hymn}`;
    let sends = wanted;
    if (passage) {
      // the pickers are empty if the list could not be fetched at sign-in
      if (!$('translation').value) await loadInfo();
      const translations = wanted.translations || chosen();
      query = `book=${passage.book}&chapter=${passage.chapter}&start=${passage.start}&end=${passage.end}`
        + `&translations=${encodeURIComponent(translations.join(','))}`;
      sends = { passage, translations };
      // queuing needs no text, so it does not wait for the preview, or for internet
      toQueue = sends;
      $('queue-add').disabled = false;
    }
    let shown = await call('GET', `/api/preview?${query}`);
    // a saved translation that has to be fetched first; Show need not wait for the preview
    if (shown.waiting && mine === previews) {
      toShow = sends;
      $('show').disabled = showing;
      offer($('preview-choice'), sends, sends.translations.filter(isFetched), openPreview);
    }
    while (shown.waiting && mine === previews) {
      $('preview-note').textContent = fetchingText(shown.waiting.seconds);
      await oneSecond();
      // asking keeps it wanted: a preview left behind is not fetched
      if (mine === previews) shown = await call('GET', `/api/preview?${query}&ticket=${shown.waiting.ticket}`);
    }
    if (mine !== previews) return;
    $('preview-choice').hidden = true;
    if (shown.unsaved || shown.dropped) {
      $('show').disabled = true;
      $('preview-note').textContent = shown.dropped || shown.unsaved.sentence.replace('Show it in', 'Preview it in');
      if (shown.unsaved) offer($('preview-choice'), sends, [shown.unsaved.translation], openPreview);
      return;
    }
    let note = '';
    $('preview-name').textContent = titled(shown);
    drawScreen($('preview-screen'), shown);
    drawRows($('preview-rows'), shown.rows || [], shown.page, shown.title);
    fitThumbs();
    if (shown.song) {
      note = shown.pages > 1 ? `${shown.pages} screens. After Go Live, Next moves on.` : '';
      $('edit').hidden = false;
    } else if (shown.pages > 1) {
      note = `Too long for one screen: ${shown.pages} screens. After Go Live, Next moves on.`;
    }
    $('preview-note').textContent = [shown.warning, note].filter(Boolean).join(' ');
    toShow = sends;
    toQueue = sends;
    $('show').disabled = showing;
    $('queue-add').disabled = false;
  } catch (error) {
    if (mine === previews) $('preview-note').textContent = error.message;
  }
}

$('show').onclick = async () => {
  if (!toShow || showing) return;
  const mine = previews;
  const sends = toShow;
  showing = true;
  const sent = await command($('show'), '/api/show', sends);
  showing = false;
  // another result may have been tapped while this one was on its way
  $('show').disabled = !toShow;
  if (!sent) return;
  followShow(sent, sends);
  if (!sent.waiting && mine === previews) {
    $('preview-title').textContent = 'Sent to the projector';
    showTab('live');
  }
};

// ── Saved translations ──

const oneSecond = () => new Promise((done) => setTimeout(done, 1000));
const fetchingText = (seconds) => (seconds
  ? `Getting it from Bible Gateway in ${seconds} seconds…`
  : 'Getting it from Bible Gateway…');

// every other translation is fetched as it is used; known even when /api/info failed
const isFetched = (name) => name !== 'KJV' && name !== 'ADB1905';

// KJV or ADB1905 in place of `unwanted`: the operator chooses, nothing is switched by itself
function offer(box, sends, unwanted, chose) {
  setChildren(box, ...['KJV', 'ADB1905'].map((name) => {
    // the preview's buttons only change the preview, and say so
    const label = box.id === 'preview-choice' ? `Preview in ${name}` : name === 'KJV' ? 'Show it in KJV' : name;
    const button = make('button', label);
    button.type = 'button';
    button.onclick = () => {
      const translations = sends.translations
        .map((t) => (unwanted.indexOf(t) === -1 ? t : name))
        .filter((t, i, all) => all.indexOf(t) === i);
      box.hidden = true;
      chose({ passage: sends.passage, translations }, button);
    };
    return button;
  }));
  box.hidden = false;
}

let shows = 0; // only the last Show is followed
let fetching = 0; // the queue entry being fetched
let fetchDone;

// a Show that has to be fetched first: the server puts it up, this only says how it goes
async function followShow(answer, sends, queueId) {
  const mine = ++shows;
  clearTimeout(fetchDone);
  $('fetch-choice').hidden = true;
  $('fetch').hidden = !answer.waiting;
  fetching = answer.waiting ? queueId : 0;
  markQueue();
  if (!answer.waiting) return;
  const choose = async (next, button) => {
    // the queue row stays the one on screen, whatever it is shown in
    const sent = await command(button, '/api/show', Object.assign({ queued: queueId || 0 }, next));
    if (sent) followShow(sent, next, queueId);
    else if (mine === shows) $('fetch-choice').hidden = false;
  };
  offer($('fetch-choice'), sends, sends.translations.filter(isFetched), choose);
  while (answer.waiting && mine === shows) {
    $('fetch-note').textContent = fetchingText(answer.waiting.seconds);
    await oneSecond();
    try {
      if (mine === shows) answer = await call('GET', `/api/saved/wait?ticket=${answer.waiting.ticket}`);
    } catch (error) {
      if (mine !== shows) return;
      // the server still has the Show: keep asking
      $('fetch-note').textContent = error.message;
      if ($('app').hidden) {
        // signed out: this is followed no longer
        fetching = 0;
        $('fetch').hidden = true;
        markQueue();
        return;
      }
    }
  }
  if (mine !== shows) return;
  fetching = 0;
  markQueue();
  $('fetch-choice').hidden = true;
  if (answer.unsaved) {
    $('fetch-note').textContent = answer.unsaved.sentence;
    // the choice was made after pressing Show, so it shows; Show itself may be disabled by now
    offer($('fetch-choice'), sends, [answer.unsaved.translation], choose);
    return;
  }
  // a verse the edition leaves out is said here too
  $('fetch-note').textContent = answer.dropped || (answer.shown && onNow && onNow.warning) || 'Sent to the projector';
  // a queued passage is not the one in the preview
  if (answer.shown && !queueId) $('preview-title').textContent = 'Sent to the projector';
  fetchDone = setTimeout(() => { $('fetch').hidden = true; }, 8000);
}

async function loadSaved() {
  const list = await call('GET', '/api/saved');
  setChildren($('saved-list'), ...list.map((t) => make('p', t.permitted
    ? `${t.translation}: ${t.used} verses, permitted copy`
    : `${t.translation}: ${t.used} of ${t.limit} verses saved`)));
}

$('copy').onsubmit = (event) => {
  event.preventDefault();
  const file = $('copy-file').files[0];
  if (!file) {
    $('copy-state').textContent = 'Choose the file first.';
    return;
  }
  const reader = new FileReader();
  reader.onload = async () => {
    $('copy-state').textContent = 'Importing…';
    const done = await command($('copy-go'), '/api/saved/import', {
      translation: $('copy-translation').value,
      permission: $('copy-note').value,
      json: reader.result,
    });
    // the reason for a refusal is in the bottom bar
    $('copy-state').textContent = done ? `Imported ${done.verses} verses.` : $('error').textContent;
    if (done) loadSaved().catch((error) => { $('error').textContent = error.message; });
  };
  reader.readAsText(file);
};

// ── Song editor ──

let editing; // the stored song in the editor, {id: 0} for a new one

function showEditor(song) {
  editing = song;
  const open = Boolean(song);
  $('editor').hidden = !open;
  // the docks under it are out of reach of the keyboard too
  $('docks').classList.toggle('editing', open);
  if (!open) return;
  closePreview();
  $('editor-title').textContent = song.id ? 'Edit song' : 'New song';
  $('delete').hidden = !song.id;
  for (const field of ['title', 'author', 'composer', 'lyrics']) {
    $(`song-${field}`).value = song[field] === undefined || song[field] === null ? '' : song[field];
  }
  $('editor').scrollTop = 0;
}

$('new').onclick = () => showEditor({ id: 0 });
$('cancel').onclick = () => {
  const { id } = editing;
  showEditor();
  if (id) openPreview({ hymn: id });
};
$('edit').onclick = async () => {
  try {
    showEditor(await call('GET', `/api/hymns/${picked.hymn}`));
  } catch (error) {
    $('error').textContent = error.message;
  }
};
$('editor').onsubmit = async (event) => {
  event.preventDefault();
  const saved = await command($('save'), '/api/hymns', {
    id: editing.id,
    was_title: editing.title,
    was_lyrics: editing.lyrics,
    title: $('song-title').value,
    author: $('song-author').value,
    composer: $('song-composer').value,
    lyrics: $('song-lyrics').value,
  });
  if (!saved) return;
  showEditor();
  searchSoon(0);
  openPreview({ hymn: saved.id });
};
$('delete').onclick = async () => {
  const warning = editing.imported
    ? 'It came from HymnSite, so it will come back at the next import.'
    : 'This cannot be undone.';
  if (!confirm(`Delete “${editing.title}”? ${warning}`)) return;
  const opened = { id: editing.id, was_title: editing.title, was_lyrics: editing.lyrics };
  if (!await command($('delete'), '/api/hymns/delete', opened)) return;
  showEditor();
  searchSoon(0);
};

// ── Hymn import ──

const IMPORT_WARNING = 'Importing the hymns takes an hour or more and needs internet. '
  + 'You can keep using the program or close this page, and you can stop and continue later. '
  + 'Hymns you have deleted come back. Start now?';
let importTimer;

async function checkImport() {
  clearTimeout(importTimer);
  if ($('app').hidden) return;
  let running = true;
  try {
    const now = await call('GET', '/api/import');
    running = now.running;
    const doing = `${now.message}${now.total ? `: ${now.tried} of ${now.total}` : ''}`;
    $('import-state').textContent = running ? doing : `${now.hymns} songs stored. ${now.message}`;
    $('import-note').textContent = running ? `Song import. ${doing}` : '';
    $('import').disabled = running;
    $('import-stop').disabled = !running;
  } catch (error) {
    $('import-note').textContent = error.message;
  }
  clearTimeout(importTimer);
  if (running) importTimer = setTimeout(checkImport, 2000);
}

$('import').onclick = async () => {
  if (!confirm(IMPORT_WARNING)) return;
  await command($('import'), '/api/import', { run: true });
  checkImport();
};
$('import-stop').onclick = async () => {
  await command($('import-stop'), '/api/import', { run: false });
  checkImport();
};

// ── Music ──

let onNow; // the screen last received
let versesFor; // the hymn the verses picker was set for
let sounds = true; // the sound bank is on the church computer

fillSelect($('verses'), Array.from({ length: 12 }, (_, i) => [String(i + 1), i ? `${i + 1} verses` : '1 verse']), '1');
$('instrument').value = load('instrument') === 'organ' ? 'organ' : 'piano';
$('instrument').onchange = () => save('instrument', $('instrument').value);

function drawMusic() {
  const song = onNow && onNow.song;
  const { music } = onNow || {};
  $('music').hidden = !(song && song.has_music);
  if ($('music').hidden) return;
  const version = `${song.id} ${song.stanzas}`;
  if (versesFor !== version) {
    versesFor = version;
    $('verses').value = String(music ? music.verses : Math.min(12, Math.max(1, song.stanzas)));
  }
  let text = sounds ? '' : 'The first Play downloads the sounds (32 MB), which needs internet.';
  if (music) {
    text = {
      preparing: 'Preparing the music…',
      starting: 'Waiting for the projector to play…',
      playing: `♪ Music is playing: ${music.verses} × ${music.instrument}`,
      stopped: music.note || 'Music stopped.',
    }[music.state];
    if (music.state === 'starting' || music.state === 'playing') sounds = true;
  }
  $('music-state').textContent = text;
  $('music-state').className = music && music.note ? 'error' : '';
}

$('play').onclick = () => command($('play'), '/api/music', {
  hymn: onNow.song.id,
  verses: Number($('verses').value),
  instrument: $('instrument').value,
});
$('stop').onclick = () => command($('stop'), '/api/music/stop');

// ── Canva and YouTube ──

async function sendMedia(button, path, body) {
  $('media-error').textContent = '';
  const sent = await command(button, path, body);
  // the reason belongs beside the box it is about, not only in the bottom bar
  if (!sent) $('media-error').textContent = $('error').textContent;
  return sent;
}

// what a form describes, apart from what is done with it
function mediaItem(form) {
  return { link: form.querySelector('.link').value, name: form.querySelector('.name').value };
}
function showItem(button, item) {
  return sendMedia(button, '/api/media', item).then((sent) => {
    if (sent) showTab('live');
    return sent;
  });
}

const KINDS = ['canva', 'youtube', 'local'];
for (const kind of KINDS) {
  const form = $(`${kind}-form`);
  // Go on a phone keyboard would mean Show, and put media on the church screens
  form.onkeydown = (event) => {
    if (event.key !== 'Enter' || event.target.tagName !== 'INPUT' || event.target.type === 'file') return;
    event.preventDefault();
    event.target.blur();
  };
  $(`add-${kind}`).onclick = () => {
    openSection(kind);
    if (kind === 'local') loadFiles();
    else form.querySelector('.link').focus();
  };
  if (kind === 'local') continue;
  form.onsubmit = async (event) => {
    event.preventDefault();
    document.activeElement.blur();
    $('media-added').textContent = '';
    if (await showItem(form.querySelector('.send'), mediaItem(form))) form.reset();
  };
  form.querySelector('.queue').onclick = async () => {
    document.activeElement.blur();
    $('media-added').textContent = '';
    if (!await sendMedia(form.querySelector('.queue'), '/api/queue/add', mediaItem(form))) return;
    form.reset();
    $('media-added').textContent = 'Added to the service';
  };
}
$('sign-in').onclick = () => {
  if (confirm('The Canva sign-in page will appear on the church screens. Continue?')) {
    sendMedia($('sign-in'), '/api/media/signin');
  }
};
$('again').onclick = () => command($('again'), '/api/media/again');

// ── Local files ──

let upload; // the copy on its way: {xhr, cancelled}

async function loadFiles() {
  try {
    const files = await call('GET', '/api/files');
    setChildren($('files'), ...files.map(fileRow));
  } catch (error) {
    $('local-error').textContent = error.message;
  }
}

function sized(bytes) {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  return `${Math.max(0.1, bytes / 1e6).toFixed(1)} MB`;
}

function fileRow({ file, name, video, size, missing }) {
  const button = (text, press) => {
    const node = make('button', text);
    node.type = 'button';
    node.setAttribute('aria-label', `${text} ${name}`);
    node.onclick = () => press(node);
    return node;
  };
  const change = async (node, path, body) => {
    $('local-error').textContent = '';
    if (!await command(node, path, body)) $('local-error').textContent = $('error').textContent;
    loadFiles();
  };
  const what = `${video ? 'Video' : 'Picture'}, ${missing ? 'missing from the church computer' : sized(size)}`;
  const show = button('Go Live', async (node) => {
    $('local-error').textContent = '';
    if (await command(node, '/api/show', { file })) showTab('live');
    else $('local-error').textContent = $('error').textContent;
    loadFiles();
  });
  show.disabled = missing;
  const row = make('div', '', 'file');
  // said in the row itself: the list can be longer than the screen
  const added = make('p', '');
  added.setAttribute('role', 'status');
  const queue = button('Add to Service', async (node) => {
    added.textContent = '';
    $('local-error').textContent = '';
    if (await command(node, '/api/queue/add', { file })) added.textContent = 'Added to the service';
    else $('local-error').textContent = $('error').textContent;
  });
  queue.disabled = missing;
  row.append(make('b', name), make('p', what), make('div', '', 'row'), added);
  row.querySelector('.row').append(show, queue,
    button('Rename', (node) => {
      const wanted = prompt('New name', name);
      if (wanted && wanted.trim()) change(node, '/api/files/rename', { file, name: wanted });
    }),
    button('Delete', (node) => {
      if (confirm(`Delete “${name}” from the church computer?`)) change(node, '/api/files/delete', { file });
    }));
  return row;
}

// the first bytes, for the church computer to say whether it takes the file before all of it is sent
function firstBytes(file) {
  return new Promise((done, fail) => {
    const reader = new FileReader();
    reader.onload = () => done(Array.from(new Uint8Array(reader.result)));
    reader.onerror = () => fail(new Error('That file could not be read.'));
    reader.readAsArrayBuffer(file.slice(0, 64));
  });
}

// fetch cannot say how much has been sent
function send(file, name, xhr) {
  return new Promise((done, fail) => {
    const cut = () => fail(new Error('The copy was cut off, so nothing was added. Try again.'));
    xhr.open('POST', `/api/files?name=${encodeURIComponent(name)}`);
    xhr.upload.onprogress = (event) => {
      if (!event.lengthComputable) return;
      const part = Math.floor(100 * event.loaded / event.total);
      $('upload-bar').value = part;
      $('upload-state').textContent = part < 100 ? `Copying: ${part}%` : 'Saving…';
    };
    xhr.onload = () => {
      let data;
      try { data = JSON.parse(xhr.responseText); } catch (error) { data = null; }
      if (xhr.status === 401) showGate('login', data && data.error);
      if (xhr.status === 200) done();
      else fail(new Error((data && data.error) || 'Something went wrong. Try again.'));
    };
    xhr.onerror = cut;
    xhr.onabort = cut;
    xhr.send(file);
  });
}

$('local-form').onsubmit = async (event) => {
  event.preventDefault();
  document.activeElement.blur();
  if (upload) return;
  const form = $('local-form');
  const file = $('local-file').files[0];
  $('local-error').textContent = '';
  if (!file) {
    $('local-error').textContent = 'Choose a picture or video first.';
    return;
  }
  const mine = { xhr: new XMLHttpRequest(), cancelled: false };
  upload = mine;
  form.querySelector('.send').disabled = true;
  $('upload').hidden = false;
  $('upload-bar').value = 0;
  $('upload-state').textContent = 'Copying…';
  try {
    await call('POST', '/api/files/check', { size: file.size, head: await firstBytes(file) });
    if (!mine.cancelled) {
      await send(file, form.querySelector('.name').value.trim() || file.name.slice(-200), mine.xhr);
      form.reset();
    }
  } catch (error) {
    $('local-error').textContent = mine.cancelled ? '' : error.message;
  }
  if (mine.cancelled) $('local-error').textContent = 'Cancelled.';
  upload = undefined;
  form.querySelector('.send').disabled = false;
  $('upload').hidden = true;
  loadFiles();
};
$('upload-cancel').onclick = () => {
  if (!upload) return;
  upload.cancelled = true;
  upload.xhr.abort();
};

// command() enables its button when done, so the state is drawn again after it
async function pressVideo(button, path, extra) {
  const { serial } = onNow.kind === 'file' ? onNow.file : onNow.media;
  await command(button, path, Object.assign({ serial }, extra));
  drawMedia();
}
$('video-play').onclick = () => pressVideo($('video-play'), '/api/media/play');
$('video-pause').onclick = () => pressVideo($('video-pause'), '/api/media/pause');
$('video').onsubmit = (event) => {
  event.preventDefault();
  const typed = $('video-time').value.trim();
  if (!/^(\d+:){0,2}\d+$/.test(typed)) {
    $('error').textContent = 'Type the time as minutes:seconds, for example 1:30.';
    return;
  }
  $('video-time').blur();
  const seconds = typed.split(':').reduce((total, part) => total * 60 + Number(part), 0);
  pressVideo($('video-go'), '/api/media/seek', { seconds });
};

function drawMedia() {
  const shown = onNow;
  if (!shown) return;
  const media = shown.media || {};
  if (shown.kind === 'file') {
    drawClip(shown, media);
    return;
  }
  const item = shown.kind === 'media';
  const video = item && media.youtube;
  let text = '';
  if (media.loading) text = `Getting ready: ${media.loading}…`;
  else if (media.note) text = media.note;
  else if (media.up && video) {
    text = { Playing: 'The video is playing.', Paused: 'The video is ready. Press Play.' }[media.video] || 'The video is loading…';
  } else if (media.up && media.slide) text = `Slide ${media.slide.current} of ${media.slide.total}`;
  else if (item && !shown.blank) text = 'This is not on the projector.';
  $('media-state').textContent = text;
  $('media-state').className = media.note && !media.loading ? 'error' : '';
  $('video').hidden = !video || Boolean(!media.up && !media.loading);
  for (const id of ['video-play', 'video-pause', 'video-go']) $(id).disabled = !media.up;
  $('again').hidden = !item || Boolean(media.up || media.loading || (shown.blank && !media.note));
  // Back and Next move the slides, so they wait until the slides are in front
  for (const id of ['back', 'next']) $(id).disabled = item && (video || !media.up);
}

function clock(seconds) {
  const whole = Math.floor(seconds);
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
}

// a picture or video from a file, on the projector page itself
function drawClip({ file, blank }, media) {
  let text = media.loading ? `Getting ready: ${media.loading}…` : file.note || media.note || '';
  if (!text && file.video && !blank) {
    const place = file.length ? `${clock(file.at)} of ${clock(file.length)}` : clock(file.at);
    text = {
      paused: file.at ? `Paused at ${place}.` : 'The video is ready. Press Play.',
      starting: 'Waiting for the projector to play…',
      playing: `The video is playing: ${place}`,
      ended: 'The video has ended. The projector is black.',
    }[file.state];
  }
  $('media-state').textContent = text;
  $('media-state').className = (file.note || media.note) && !media.loading ? 'error' : '';
  $('video').hidden = !file.video || blank;
  for (const id of ['video-play', 'video-pause', 'video-go']) $(id).disabled = false;
  $('again').hidden = true;
  for (const id of ['back', 'next']) $(id).disabled = true;
}

// ── Queue ──

let queued = { items: [], next: null }; // the list last received
let queueSeen; // the number that came with it
let queueAsked = 0;

// a hymn whose title another one has is told apart by its tune
function titled(shown) {
  return shown.song && shown.song.which ? `${shown.title} · ${shown.song.which}` : shown.title;
}

let queueLoad;
function loadQueue() {
  queueLoad = fetchQueue();
  return queueLoad;
}

async function fetchQueue() {
  const mine = ++queueAsked;
  try {
    const found = await call('GET', '/api/queue');
    // a newer request is on its way: done when that one is
    if (mine !== queueAsked) return queueLoad;
    queued = found;
    drawQueue();
  } catch (error) {
    // asked again with the next screen
    queueSeen = undefined;
  }
}

$('queue-add').onclick = async () => {
  if (!toQueue) return;
  const mine = previews;
  const added = await command($('queue-add'), '/api/queue/add', toQueue);
  // another result may have been tapped meanwhile
  $('queue-add').disabled = !toQueue;
  if (!added || mine !== previews) return;
  // emptied first, or a screen reader says nothing the second time
  $('preview-title').textContent = '';
  setTimeout(() => {
    if (mine === previews) $('preview-title').textContent = 'Added to the service, not on the projector yet';
  }, 100);
};

let presses = 0; // only the last press in the queue is followed
// Buttons here are not disabled while on their way: that would dim them and lose the focus.
const busy = new Set();
async function queueCommand(path, body, key = path + JSON.stringify(body), row = false) {
  if (busy.has(key)) return;
  busy.add(key);
  const shows = path === '/api/queue/show';
  const mine = shows ? ++presses : 0;
  const data = await command({}, path, body);
  // fetched first: the line above BACK and NEXT says so
  if (shows && data && mine === presses) followShow(data, data.sends, body.id);
  // A row's own Show is free once answered, so it can be chosen again on a slow link.
  // So is a failure: its message is up and the retry cannot wait for the list.
  const free = row || !data;
  if (free) busy.delete(key);
  await loadQueue();
  if (!free) busy.delete(key);
  if (data && data.warning) $('error').textContent = data.warning;
}

// The list is redrawn under the finger, so a double tap must not reach a second item.
let taken = -Infinity; // the last Next or ✕ that counted
function tooSoon() {
  const now = performance.now();
  if (now - taken < 800) return true;
  taken = now;
  return false;
}
let moved = { id: 0, at: -Infinity };
function movedAnother(id) {
  const now = performance.now();
  if (id !== moved.id && now - moved.at < 400) return true;
  moved = { id, at: now };
  return false;
}

// the Library's own icons
const ICONS = { Verses: 'bible', Song: 'hymn', Word: 'dictionary', Canva: 'canva', YouTube: 'youtube' };
function icon(about) {
  const name = ICONS[about.split(' ')[0]] || 'local';
  return document.querySelector(`[data-section="${name}"] .icon`).cloneNode(true);
}

function queueRow(item) {
  const open = el('button', 'qshow', icon(item.about),
    make('b', item.name), make('span', item.about), make('span', item.note, 'qnote'), make('span', '', 'qmark'));
  open.type = 'button';
  open.onclick = () => queueCommand('/api/queue/show', { id: item.id }, undefined, true);
  const small = (text, label, ignored, path, body) => {
    const button = make('button', text, 'qsmall');
    button.type = 'button';
    button.setAttribute('aria-label', `${label}: ${item.name}`);
    button.onclick = () => {
      // a move is keyed on the button: a redraw makes new ones, so the next press counts
      if (!ignored()) queueCommand(path, body, path === '/api/queue/move' ? button : undefined);
    };
    return button;
  };
  const another = () => movedAnother(item.id);
  const row = el('div', 'qrow', open,
    small('▲\uFE0E', 'Move up', another, '/api/queue/move', { id: item.id, up: true }),
    small('▼\uFE0E', 'Move down', another, '/api/queue/move', { id: item.id, up: false }),
    small('✕', 'Remove', tooSoon, '/api/queue/remove', { ids: [item.id] }));
  row.dataset.id = item.id;
  return row;
}

function drawQueue() {
  const { items } = queued;
  const rows = $('queue-items').children;
  // the redraw would drop a keyboard or screen reader back to the top of the page
  const focused = document.activeElement;
  const from = Array.from(rows).indexOf(focused && focused.parentNode);
  const which = from < 0 ? 0 : Array.from(rows[from].children).indexOf(focused);
  const id = from < 0 ? '' : rows[from].dataset.id;
  setChildren($('queue-items'), ...items.map(queueRow));
  if (from >= 0 && rows.length) {
    // the same item; after a removal the next one
    const row = Array.from(rows).find((r) => r.dataset.id === id) || rows[Math.min(from, rows.length - 1)];
    row.children[which].focus({ preventScroll: true });
  }
  $('queue-resting').textContent = queued.resting || '';
  $('queue-resting').hidden = !queued.resting;
  $('queue-empty').hidden = items.length > 0;
  $('queue-clear').hidden = !items.length;
  $('tab-service').textContent = `Service (${items.length})`;
  drawNext();
  markQueue();
}

function drawNext() {
  const { items, next } = queued;
  $('queue-next').disabled = !next;
  $('queue-next').textContent = next ? `Next: ${next.name} ▶\uFE0E`
    : items.length ? 'End of the service' : 'Next item';
}

// which one is on the projector, or on its way there
function markQueue() {
  const media = (onNow && onNow.media) || {};
  for (const row of $('queue-items').children) {
    const id = Number(row.dataset.id);
    let mark = '';
    if (media.queue === id || fetching === id) mark = 'Getting ready…';
    else if (id === queued.on && onNow) {
      if (onNow.blank) mark = 'Hidden: the projector is blank';
      else mark = onNow.kind === 'media' && !media.up ? 'Chosen, not on screen' : 'On screen';
    }
    row.querySelector('.qmark').textContent = mark;
    row.classList.toggle('on', Boolean(mark));
  }
}

$('queue-next').onclick = () => {
  const { next } = queued;
  // the one named on the button, whatever another phone has done meanwhile
  if (next && !tooSoon()) queueCommand('/api/queue/show', { id: next.id });
};
$('queue-clear').onclick = () => {
  const ids = queued.items.map((item) => item.id);
  if (confirm(`Remove all ${ids.length} items from the service?`)) {
    queueCommand('/api/queue/remove', { ids });
  }
};

// ── Back, blank, next ──

for (const id of ['back', 'next']) {
  $(id).onclick = () => command($(id), `/api/${id}`);
}

// Sends what the button says, so a second press cannot undo the first; a double tap counts once.
// The button is never disabled: BLANK does not wait for an earlier answer.
let blanked = -Infinity; // the last press that counted
$('blank').onclick = async () => {
  const now = performance.now();
  if (now - blanked < 800) return;
  blanked = now;
  try {
    await call('POST', '/api/blank', { blank: !$('blank').classList.contains('on') });
    $('error').textContent = '';
  } catch (error) {
    $('error').textContent = error.message;
  }
};

const KEYS = { ArrowLeft: 'back', ArrowRight: 'next', b: 'blank', B: 'blank' };
document.addEventListener('keydown', (event) => {
  const id = KEYS[event.key];
  if (!id || $('app').hidden || event.ctrlKey || event.metaKey || event.altKey) return;
  if (/^(INPUT|SELECT|TEXTAREA)$/.test(event.target.tagName)) return;
  event.preventDefault();
  // a held key would flicker the projector
  if (!event.repeat) $(id).click();
});

// ── On screen ──

let dismissed = ''; // why something failed, once the operator has pressed on

// the line above BACK, BLANK and NEXT: a phone may show nothing else about Canva or YouTube
function drawNow() {
  const shown = onNow;
  if (!shown) return;
  const media = shown.media || {};
  const where = shown.pages > 1 ? ` (${shown.page + 1} of ${shown.pages})` : '';
  const title = shown.title ? titled(shown) + where : '';
  if (!media.note) dismissed = '';
  // the load that Blank itself stopped is no news while the projector is blank
  const stale = shown.blank && / ready was stopped\.$/.test(media.note);
  const reason = !media.loading && !stale && media.note !== dismissed ? media.note : '';
  let text;
  if (media.loading) text = `Getting ready: ${media.loading}…`;
  else if (reason) text = reason;
  else if (shown.blank) text = title ? `PROJECTOR IS BLANK. Hidden: ${title}` : 'PROJECTOR IS BLANK';
  else {
    const off = shown.kind === 'media' && !media.up;
    text = title ? `${off ? 'Not on screen' : 'On screen'}: ${title}` : 'Nothing on the projector';
  }
  // set only when it changes, so it is not read out again and again
  if ($('now').textContent !== text) $('now').textContent = text;
  $('now').classList.toggle('error', Boolean(reason));
}
document.addEventListener('click', () => {
  dismissed = (onNow && onNow.media && onNow.media.note) || '';
  drawNow();
}, true);

function drawLiveRows(shown) {
  drawRows($('live-rows'), shown.rows || [], shown.page, shown.title,
    (page) => command({}, '/api/page', { page, title: onNow.title }));
}

onScreen((shown) => {
  onNow = shown;
  drawMusic();
  drawMedia();
  if (shown.queue !== queueSeen && !$('app').hidden) {
    queueSeen = shown.queue;
    loadQueue();
  }
  markQueue();
  if (shown.media && shown.media.loading) dismissed = '';
  drawNow();
  const where = shown.pages > 1 ? ` (${shown.page + 1} of ${shown.pages})` : '';
  const title = shown.title ? titled(shown) + where : '';
  document.body.classList.toggle('blanked', shown.blank);
  $('blank').textContent = shown.blank ? 'UNBLANK' : 'BLANK';
  $('blank').classList.toggle('on', shown.blank);
  if (shown.blank) {
    const hidden = { hymn: 'These words are', definition: 'These words are', media: 'This item is', file: 'This file is' }[shown.kind] || 'These verses are';
    $('live-note').textContent = title ? `The projector is blank. ${hidden} hidden.` : 'The projector is blank.';
  } else {
    const screens = shown.pages > 1 ? `Screen ${shown.page + 1} of ${shown.pages}` : '';
    const words = [shown.word ? '' : shown.note, screens, shown.warning].filter(Boolean).join(' · ');
    // a definition's note only repeats the screen number
    // Canva and YouTube have no words to draw here, only their name
    $('live-note').textContent = shown.kind === 'media' || shown.kind === 'file' ? title : title ? words : 'Nothing on the projector yet.';
  }
  drawScreen($('live'), shown);
  $('live-name').textContent = shown.title ? titled(shown) : '';
  drawLiveRows(shown);
  fitThumbs();
}, (connected) => {
  document.body.classList.toggle('offline', !connected);
  $('link').textContent = connected ? '' : 'No connection. The projector may have changed.';
});

// ── Settings ──

function drawInfo(info) {
  const names = info.translations.concat(info.saved).map((name) => [name, name]);
  fillSelect($('copy-translation'), info.saved.map((name) => [name, name]), $('copy-translation').value);
  // the picker's own value first: storage may be blocked. An empty "second" is a chosen None.
  const second = $('second').options.length ? $('second').value : load('second') || '';
  fillSelect($('translation'), names, $('translation').value || load('translation') || 'KJV');
  fillSelect($('second'), [['', 'None'], ...names], second);
  $('projector-state').textContent = info.projector_open ? 'The projector window is open.' : 'The projector window is closed.';
  const { monitors } = info;
  $('monitor-row').hidden = monitors.length < 2;
  const usual = monitors.find((m) => !m.primary) || monitors[0];
  const saved = monitors.some((m) => m.name === info.monitor) ? info.monitor : usual && usual.name;
  fillSelect($('monitor'), monitors.map((m) => [m.name, `${m.name} (${m.width}×${m.height})`]), saved);
  sounds = info.sounds;
  drawMusic();
  $('follow-url').textContent = info.follow_url;
  // the address in the query: an open page must not keep the picture of an older one
  const qr = `/qr.svg?u=${encodeURIComponent(info.follow_url)}`;
  if ($('qr').getAttribute('src') !== qr) $('qr').src = qr;
}

async function loadInfo() {
  drawInfo(await call('GET', '/api/info'));
}

function openSettings(open) {
  $('settings').hidden = !open;
  if (!open) {
    $('settings-open').focus();
    return;
  }
  $('settings-close').focus();
  loadInfo().catch((error) => { $('error').textContent = error.message; });
  loadSaved().catch((error) => { $('error').textContent = error.message; });
  checkImport();
}
$('settings-open').onclick = () => openSettings(true);
$('settings-close').onclick = () => openSettings(false);
document.addEventListener('keydown', (event) => {
  if ((event.key === 'Escape' || event.key === 'Esc') && !$('settings').hidden) openSettings(false);
});
// the docks behind it stay out of the keyboard's reach
document.addEventListener('focusin', (event) => {
  if (!$('settings').hidden && $('docks').contains(event.target) && !$('settings').contains(event.target)) {
    $('settings-close').focus();
  }
});

async function setProjector(control, wanted) {
  const info = await command(control, '/api/projector', wanted);
  if (info) drawInfo(info);
}
$('open').onclick = () => setProjector($('open'), { open: true });
$('close').onclick = () => {
  if (confirm($('close-warning').textContent)) setProjector($('close'), { open: false });
};
$('monitor').onchange = async () => {
  const monitor = $('monitor').value;
  try {
    // another phone may have opened or closed it since this panel was drawn
    const { projector_open: open } = await call('GET', '/api/info');
    await setProjector($('monitor'), { open, monitor });
  } catch (error) {
    $('error').textContent = error.message;
  }
};

// ── Greek and Hebrew ──

let wordsAsked = 0; // a slower, older answer is dropped

function resetWords(passage) {
  wordsAsked++;
  $('words').hidden = true;
  setChildren($('words'));
  $('words-open').hidden = !passage;
  if (passage) $('words-open').textContent = passage.book < 40 ? 'Hebrew words' : 'Greek words';
}

async function openWords() {
  const mine = ++wordsAsked;
  const { book, chapter, start, end } = picked.passage;
  $('words').hidden = false;
  setChildren($('words'), make('p', 'Loading…'));
  reveal($('words'), true);
  try {
    const found = await call('GET', `/api/words?book=${book}&chapter=${chapter}&start=${start}&end=${end}`);
    if (mine === wordsAsked) drawWords(found, book < 40);
  } catch (error) {
    if (mine === wordsAsked) setChildren($('words'), make('p', error.message));
  }
}

function drawWords({ note, verses }, hebrew) {
  const list = el('div', '');
  for (const { n, words } of verses) {
    if (verses.length > 1) list.append(make('p', `Verse ${n}`, 'label'));
    if (!words.length) list.append(make('p', note || 'No Greek or Hebrew words for this verse.'));
    for (const word of words) {
      const button = el('button', 'word-row',
        original('span', 'original', word.original, hebrew),
        make('span', `${word.translit} · ${word.gloss} · ${word.strongs}`));
      button.type = 'button';
      button.onclick = () => openDefinition(word.strongs, list);
      list.append(button);
    }
  }
  setChildren($('words'), list);
}

async function openDefinition(strongs, list) {
  const mine = ++wordsAsked;
  // a definition found by searching has no list of words to go back to
  const back = [];
  if (list) {
    const button = make('button', '◀\uFE0E All words');
    button.type = 'button';
    button.onclick = () => {
      wordsAsked++;
      setChildren($('words'), list);
    };
    back.push(button);
  }
  setChildren($('words'), ...back, make('p', 'Loading…'));
  if (list) reveal($('words'), true);
  try {
    const found = await call('GET', `/api/definition?strongs=${encodeURIComponent(strongs)}`);
    if (mine !== wordsAsked) return;
    const show = make('button', 'Go Live');
    show.type = 'button';
    show.id = 'definition-show';
    const sent = make('p', '');
    sent.setAttribute('role', 'status');
    show.onclick = async () => {
      sent.textContent = '';
      if (!await command(show, '/api/show', { definition: found.strongs })) return;
      sent.textContent = 'Sent to the projector';
      showTab('live');
    };
    const queue = make('button', 'Add to Service');
    queue.type = 'button';
    queue.id = 'definition-queue';
    queue.onclick = async () => {
      sent.textContent = '';
      if (await command(queue, '/api/queue/add', { definition: found.strongs })) sent.textContent = 'Added to the service';
    };
    // a definition searched for has the toolbar's buttons; one opened from a verse needs its own
    if (!list) $('preview-name').textContent = found.lemma;
    setChildren($('words'), ...back,
      original('p', 'lemma', found.lemma, found.strongs[0] === 'H'),
      make('p', `${found.translit} · ${found.gloss} · ${found.strongs}`, 'sounds'),
      ...(list ? [el('div', 'row', show, queue), sent] : []),
      ...found.meaning.split('\n').map((line) => make('p', line, 'meaning')));
  } catch (error) {
    if (mine === wordsAsked) setChildren($('words'), ...back, make('p', error.message));
  }
}

$('words-open').onclick = () => {
  if ($('words').hidden) openWords();
  else resetWords(picked.passage);
};

let wordsTimer;

// the download after the first start
async function checkWords() {
  clearTimeout(wordsTimer);
  if ($('app').hidden) return;
  let again = true;
  try {
    const now = await call('GET', '/api/words/status');
    again = now.running;
    $('words-note').textContent = now.running
      ? `Downloading the Greek and Hebrew words: ${now.done} of ${now.total} files`
      : now.message;
  } catch (error) {
    $('words-note').textContent = '';
  }
  clearTimeout(wordsTimer);
  if (again) wordsTimer = setTimeout(checkWords, 3000);
}

// iOS draws its keyboard over the page: shrink the app to the part still in sight
// shortcut: iOS 12 has no visualViewport, so there the keyboard covers the bottom bar until Search is pressed
if (window.visualViewport) {
  const fit = () => {
    const view = window.visualViewport;
    const covered = view.scale < 1.01 && innerHeight - view.height > 100;
    // the menu and tabs make room for what is being typed
    document.body.classList.toggle('typing', covered);
    document.body.style.top = covered ? `${view.offsetTop}px` : '';
    document.body.style.height = covered ? `${view.height}px` : '';
  };
  window.visualViewport.addEventListener('resize', fit);
  window.visualViewport.addEventListener('scroll', fit);
}

start();
