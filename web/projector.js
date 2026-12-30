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

// ── Local files ──

const fileElement = document.getElementById('file');
let clip = null; // the file on screen: {serial, order, sought, at, node, bad}
let seen = false; // a first screen has arrived

function report(state) {
  if (!clip || viewer) return;
  clip.told = Date.now();
  const { node } = clip;
  fetch('/api/report/file', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      serial: clip.serial,
      order: clip.order,
      state,
      at: node.currentTime || 0,
      length: node.duration || 0,
      silent: node.currentTime > 3 && node.webkitAudioDecodedByteCount === 0,
    }),
  }).catch(() => {});
}

function dropFile() {
  if (!clip) return;
  const { node } = clip;
  clip = null;
  node.onerror = node.onloadedmetadata = node.onpause = node.onended = node.onplaying = node.ontimeupdate = null;
  if (node.pause) {
    node.pause();
    node.removeAttribute('src');
    node.load();
  }
  setChildren(fileElement);
}

function openFile({ file, video, serial, sought, at }) {
  const node = document.createElement(video ? 'video' : 'img');
  clip = { serial, sought, at, node, order: null, bad: false, told: 0 };
  const broken = () => {
    clip.bad = true;
    node.hidden = true;
    report('unplayable');
  };
  node.onerror = broken;
  if (video) {
    node.preload = 'auto';
    node.setAttribute('playsinline', '');
    node.onloadedmetadata = () => {
      // a picture format the browser lacks can still play as sound alone
      if (!node.videoWidth) {
        broken();
        return;
      }
      node.currentTime = clip.at;
      report('ready');
    };
    node.onplaying = () => report('playing');
    // said only while the picture moves on: a browser can claim to play and stand still
    node.ontimeupdate = () => {
      if (!node.paused && Date.now() - clip.told > 900) report('playing');
    };
    node.onpause = () => {
      if (node.paused && !node.ended && node.readyState) report('paused');
    };
    node.onended = () => {
      fileElement.hidden = true;
      report('ended');
    };
  } else {
    node.alt = '';
  }
  // a viewer gets its picture in followFile, and no video
  if (!viewer) node.src = `/file/${file}`;
  setChildren(fileElement, node);
}

function followFile(file, blank) {
  const first = !seen;
  seen = true;
  if (!file) {
    dropFile();
    fileElement.hidden = true;
    return;
  }
  if (!clip || clip.serial !== file.serial) {
    dropFile();
    openFile(file);
  }
  const { node } = clip;
  clip.at = file.at;
  fileElement.hidden = blank || file.state === 'ended';
  // the server gives a viewer the picture only while it is not blanked
  if (viewer && !file.video && !blank && !node.getAttribute('src')) node.src = `/file/${file.file}`;
  if (!file.video || viewer) return;
  if (file.sought !== clip.sought) {
    clip.sought = file.sought;
    if (node.readyState) node.currentTime = file.at;
  }
  if (file.order === clip.order) return;
  clip.order = file.order;
  const wanted = !blank && (file.state === 'starting' || file.state === 'playing');
  if (clip.bad) {
    report('unplayable');
  } else if (wanted && !first) {
    const mine = clip;
    const order = file.order;
    const started = node.play();
    if (started) {
      started.catch(() => {
        if (clip === mine && clip.order === order) report(node.error ? 'unplayable' : 'refused');
      });
    }
  } else {
    node.pause();
    // a page opened while it played stays still: nothing starts by itself
    if (wanted) report('reloaded');
    else if (node.readyState) report('paused');
  }
}

addEventListener('resize', fit);
onScreen((screen) => {
  followFile(screen.file, screen.blank);
  follow(screen.music);
  drawScreen(screenElement, screen);
  // visibility, not display: a blank screen must still be measurable
  screenElement.style.visibility = screen.blank ? 'hidden' : '';
  fit();
});
