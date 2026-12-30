'use strict';

const screenElement = document.getElementById('screen');
const status = document.getElementById('status');

let shown;
onScreen(({ song }) => {
  // the music and blanking change the screen, not the song: keep the reader's place
  const next = JSON.stringify(song || null);
  if (next === shown) return;
  shown = next;
  if (!song) {
    setChildren(screenElement, el('p', 'wait', 'No hymn on the screen'));
    scrollTo(0, 0);
    return;
  }
  const sections = el('div', '');
  drawSong(sections, song, song.section);
  setChildren(screenElement, el('h1', '', song.tune ? `${song.title} · tune: ${song.tune}` : song.title), sections);
  if (song.has_score) {
    const score = el('a', 'score', 'Score (PDF)');
    score.href = `/score/${song.id}.pdf`;
    score.target = '_blank';
    screenElement.querySelector('h1').after(score);
  }
  if (song.section) screenElement.querySelector('.current').scrollIntoView(true);
  else scrollTo(0, 0);
}, (connected) => {
  status.textContent = connected ? '' : 'Reconnecting…';
});
