'use strict';

const screenElement = document.getElementById('screen');
const smaller = document.getElementById('smaller');
const larger = document.getElementById('larger');
const theme = document.getElementById('theme');
const status = document.getElementById('status');

// storage can be blocked on a phone; the page then just forgets the choice
function load(key) {
  try { return localStorage.getItem(key); } catch (error) { return null; }
}
function save(key, value) {
  try { localStorage.setItem(key, value); } catch (error) { /* not remembered */ }
}

let size;
function setSize(wanted) {
  size = Math.min(72, Math.max(20, wanted));
  screenElement.style.fontSize = `${size}px`;
  smaller.disabled = size === 20;
  larger.disabled = size === 72;
}
function setTheme(name) {
  document.documentElement.dataset.theme = name;
  theme.textContent = name === 'dark' ? 'Light' : 'Dark';
}

setSize(Number(load('size')) || 28);
setTheme(load('theme') || (matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark'));

smaller.onclick = () => { setSize(size - 4); save('size', size); };
larger.onclick = () => { setSize(size + 4); save('size', size); };
theme.onclick = () => {
  const name = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
  setTheme(name);
  save('theme', name);
};

// the Canva slide or a file's picture; a video, or a design without a slide number, is only watched
function drawMediaScreen({ kind, title, picture }) {
  const watch = () => el('p', 'wait', 'Watch the main screen');
  if (picture === 'video') {
    setChildren(screenElement, watch());
    return;
  }
  const image = el('img', 'slide');
  image.alt = kind === 'file' ? title : `Slide: ${title}`;
  image.onerror = () => { if (image.parentNode) setChildren(screenElement, watch()); };
  image.src = kind === 'file' ? `/file/${picture}` : `/slide.jpg?v=${picture}`;
  setChildren(screenElement, el('p', 'reference', title), image);
}

let shown;
onScreen((screen) => {
  // the whole song and the music are for other pages, and must not move the reader
  delete screen.song;
  delete screen.music;
  delete screen.queue;
  // of Canva and YouTube only what is drawn here counts, or each notice would move the reader
  const media = screen.media;
  delete screen.media;
  // a video's place changes every second and is not drawn here
  const { file } = screen;
  delete screen.file;
  if (screen.kind === 'file') screen.picture = file.video ? 'video' : file.file;
  if (screen.kind === 'media') screen.picture = media.up ? (media.youtube ? 'video' : media.picture || 'video') : '';
  // a reconnect sends the same screen again: keep the reader's place and do not read it out twice
  const next = JSON.stringify(screen);
  if (next === shown) return;
  shown = next;
  if (screen.picture && !screen.blank) {
    drawMediaScreen(screen);
  } else if (screen.blank || (!screen.columns.length && !screen.lines)) {
    setChildren(screenElement, el('p', 'wait', 'Please wait'));
  } else {
    drawScreen(screenElement, screen);
    // on a phone the reference goes first, to find the place in one's own Bible
    screenElement.prepend(screenElement.querySelector('.reference'));
  }
  scrollTo(0, 0);
}, (connected) => {
  status.textContent = connected ? '' : 'Reconnecting…';
});
