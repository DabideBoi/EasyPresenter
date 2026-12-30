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

let shown;
onScreen((screen) => {
  // the whole song and the music are for other pages, and must not move the reader
  delete screen.song;
  delete screen.music;
  // a reconnect sends the same screen again: keep the reader's place and do not read it out twice
  const next = JSON.stringify(screen);
  if (next === shown) return;
  shown = next;
  if (screen.blank || (!screen.columns.length && !screen.lines)) {
    const wait = document.createElement('p');
    wait.className = 'wait';
    wait.textContent = 'Please wait';
    setChildren(screenElement, wait);
  } else {
    drawScreen(screenElement, screen);
    // on a phone the reference goes first, to find the place in one's own Bible
    screenElement.prepend(screenElement.querySelector('.reference'));
  }
  scrollTo(0, 0);
}, (connected) => {
  status.textContent = connected ? '' : 'Reconnecting…';
});
