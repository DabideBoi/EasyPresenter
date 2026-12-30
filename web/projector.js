'use strict';

const screenElement = document.getElementById('screen');

// Largest text that shows whole; runs in the same task as the redraw, so nothing flashes.
// shortcut: text that overflows even at 24px is cut off; no KJV or ADB1905 page came near it at 1024x768 and up.
function fit() {
  const area = screenElement.querySelector('.area');
  if (!area) return;
  const columns = area.firstElementChild;
  const fits = () => columns.offsetHeight <= area.clientHeight
    && [...columns.children].every((column) => column.scrollWidth <= column.clientWidth);
  const largest = (from) => {
    let low = from;
    let high = Math.max(low, area.clientHeight);
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      columns.style.fontSize = `${middle}px`;
      if (fits()) low = middle;
      else high = middle - 1;
    }
    columns.style.fontSize = `${low}px`;
  };
  // a lyric line stays whole, unless that takes text smaller than the reference line's
  if (columns.querySelector('.line')) {
    const readable = Math.ceil(Math.max(24, 0.045 * Math.min(innerWidth, innerHeight)));
    columns.classList.add('nowrap');
    columns.style.fontSize = `${readable}px`;
    if (fits()) {
      largest(readable);
      return;
    }
    columns.classList.remove('nowrap');
  }
  largest(24);
}

// ── Accompaniment ──

// Only the church computer's own page plays: one opened by a network address is a viewer, and
// the server takes neither its music requests nor its reports.
const viewer = !/^(localhost|127\.[\d.]+|\[::1\])$/.test(location.hostname);

const audio = new Audio();
let current = null; // the number of the Play last acted on, while it is still wanted
let opened = false;
let told = 0;

function tell(state) {
  if (current === null) return;
  told = Date.now();
  fetch('/api/report', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ serial: current, state }),
  }).catch(() => {});
}
// "playing" is said only while the sound moves on: a browser can claim to play and stand still
audio.ontimeupdate = () => {
  if (!audio.paused && audio.currentTime > 0 && Date.now() - told > 3000) tell('playing');
};
audio.onended = () => tell('ended');
audio.onerror = () => {
  if (audio.getAttribute('src')) tell('refused');
};

function follow(music) {
  if (viewer) return;
  const wanted = music && (music.state === 'starting' || music.state === 'playing') ? music : null;
  const serial = wanted ? wanted.serial : null;
  const first = !opened;
  opened = true;
  if (serial === current) return;
  audio.pause();
  audio.removeAttribute('src');
  audio.load();
  current = serial;
  told = 0;
  if (!wanted) return;
  // a page opened during the music stays silent: nothing starts by itself
  if (first) {
    tell('reloaded');
    return;
  }
  audio.src = `/music/${wanted.hymn}.wav?verses=${wanted.verses}&instrument=${wanted.instrument}`;
  const started = audio.play();
  if (started) started.catch(() => { if (current === serial) tell('refused'); });
}

addEventListener('resize', fit);
onScreen((screen) => {
  follow(screen.music);
  drawScreen(screenElement, screen);
  // visibility, not display: a blank screen must still be measurable
  screenElement.style.visibility = screen.blank ? 'hidden' : '';
  fit();
});
