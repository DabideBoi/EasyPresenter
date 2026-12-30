'use strict';

// the server pings every 15 s, so this much silence means the link is dead
const SILENCE = 40000;

// Element.replaceChildren is missing on older phones
function setChildren(element, ...children) {
  element.textContent = '';
  element.append(...children);
}

// Calls callback with every Screen; onConnection(true/false) follows the link to the server.
function onScreen(callback, onConnection = () => {}) {
  let source;
  let retry;
  let silence;
  // phones drop Wi-Fi without any error, and a connection attempt can hang for minutes
  function heard() {
    clearTimeout(silence);
    silence = setTimeout(() => {
      onConnection(false);
      connect();
    }, SILENCE);
  }
  function connect() {
    clearTimeout(retry);
    if (source) source.close();
    heard();
    source = new EventSource('/api/events');
    source.addEventListener('ping', heard);
    source.onopen = () => {
      heard();
      onConnection(true);
    };
    source.onmessage = (event) => {
      heard();
      onConnection(true);
      callback(JSON.parse(event.data));
    };
    source.onerror = () => {
      onConnection(false);
      // EventSource retries by itself unless the server answered with an error
      if (source.readyState === EventSource.CLOSED) retry = setTimeout(connect, 2000);
    };
  }
  // after sleep or a new Wi-Fi the screen shown may be old until the server answers
  function rejoin() {
    onConnection(false);
    connect();
  }
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) rejoin();
  });
  addEventListener('online', rejoin);
  addEventListener('offline', () => onConnection(false));
  connect();
}

function el(tag, className, ...children) {
  const node = document.createElement(tag);
  node.className = className;
  node.append(...children);
  return node;
}

// Replaces element's content with the screen's verses or hymn lines and the line that names them;
// hiding a blank screen is the caller's job.
function drawScreen(element, screen) {
  if (!screen.columns.length && !screen.lines) {
    setChildren(element);
    return;
  }
  const columns = screen.word
    ? [definitionColumn(screen)]
    : screen.lines
    ? [el('section', 'column hymn', ...screen.lines.map((line) => el('p', 'line', line || '\u00a0')))]
    : screen.columns.map(({ translation, verses }) => {
      const column = el('section', 'column',
        el('p', 'initials', translation),
        ...joinedVerses(verses).map((verse) => el('p', 'verse', el('sup', 'n', verse.n), ' ', verse.text)));
      column.lang = translation === 'ADB1905' || translation === 'MBBTAG' ? 'tl' : 'en';
      return column;
    });
  const initials = screen.columns.map((column) => column.translation).join(' · ');
  setChildren(element,
    el('div', 'area', el('div', 'columns', ...columns)),
    el('p', 'reference', [screen.title, screen.note || initials].filter(Boolean).join(' · ')));
}

// A verse joined to the one before has no text of its own: its number goes there, as "16-17".
function joinedVerses(verses) {
  const joined = [];
  for (const { n, text } of verses) {
    const last = joined[joined.length - 1];
    if (!text && last) last.n = `${last.first}-${n}`;
    else joined.push({ n, first: n, text });
  }
  return joined;
}

// A Greek or Hebrew word; only Hebrew runs right to left.
function original(tag, className, text, hebrew) {
  const node = el(tag, className, text);
  node.lang = hebrew ? 'he' : 'el';
  if (hebrew) node.dir = 'rtl';
  return node;
}

function definitionColumn({ word, lines }) {
  return el('section', 'column definition',
    original('p', 'lemma', word.lemma, word.hebrew),
    el('p', 'sounds', `${word.translit} · ${word.gloss}`),
    ...lines.map((line) => el('p', 'meaning', line)));
}

// A lyrics line with each chord over the letter it starts on; words are never broken.
function chordLine({ text, chords }) {
  if (!chords.length) return el('p', 'line', text || '\u00a0');
  const letters = Array.from(text);
  const at = new Map();
  for (const [place, chord] of chords) at.set(place, at.has(place) ? `${at.get(place)} ${chord}` : chord);
  const length = Math.max(letters.length, ...chords.map(([place]) => place + 1));
  const line = el('p', 'line chorded');
  let word;
  let part;
  for (let i = 0; i < length; i++) {
    const letter = letters[i] || ' ';
    if (!word || (letters[i - 1] === ' ' && letter !== ' ')) {
      word = el('span', 'word');
      line.append(word);
      part = undefined;
    }
    if (!part || at.has(i)) {
      part = el('span', 'text');
      word.append(el('span', 'part', el('b', 'chord', at.get(i) || ''), part));
    }
    part.append(letter);
  }
  return line;
}

// The whole of a hymn; the section at `current` is marked.
function drawSong(element, song, current) {
  setChildren(element, ...song.sections.map((section, i) => el('section',
    i === current ? 'stanza current' : 'stanza',
    el('p', 'label', section.label),
    ...section.lines.map(chordLine))));
}
