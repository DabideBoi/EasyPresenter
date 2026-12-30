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

// Replaces element's content with the screen's verses and reference; hiding a blank screen is the caller's job.
function drawScreen(element, screen) {
  const make = (tag, className, ...children) => {
    const node = document.createElement(tag);
    node.className = className;
    node.append(...children);
    return node;
  };
  if (!screen.columns.length) {
    setChildren(element);
    return;
  }
  const columns = screen.columns.map(({ translation, verses }) => {
    const column = make('section', 'column',
      make('p', 'initials', translation),
      ...verses.map((verse) => make('p', 'verse', make('sup', 'n', verse.n), ' ', verse.text)));
    column.lang = translation === 'ADB1905' ? 'tl' : 'en';
    return column;
  });
  const initials = screen.columns.map((column) => column.translation).join(' · ');
  setChildren(element,
    make('div', 'area', make('div', 'columns', ...columns)),
    make('p', 'reference', `${screen.title} · ${initials}`));
}
