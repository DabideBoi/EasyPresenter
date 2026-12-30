'use strict';

// Calls callback with every Screen; onConnection(true/false) follows the link to the server.
function onScreen(callback, onConnection = () => {}) {
  let source;
  let retry;
  function connect() {
    clearTimeout(retry);
    source?.close();
    source = new EventSource('/api/events');
    source.onopen = () => onConnection(true);
    source.onmessage = (event) => {
      onConnection(true);
      callback(JSON.parse(event.data));
    };
    source.onerror = () => {
      onConnection(false);
      // EventSource retries by itself unless the server answered with an error
      if (source.readyState === EventSource.CLOSED) retry = setTimeout(connect, 2000);
    };
  }
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) connect();
  });
  addEventListener('online', connect);
  // shortcut: a link that dies silently goes unnoticed; send timed heartbeat events if phones show stale text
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
    element.replaceChildren();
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
  element.replaceChildren(
    make('div', 'area', make('div', 'columns', ...columns)),
    make('p', 'reference', `${screen.title} · ${initials}`));
}
