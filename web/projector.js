'use strict';

const screenElement = document.getElementById('screen');

// Largest text from 24px up that shows whole; runs in the same task as the redraw, so nothing flashes.
// shortcut: text that overflows even at 24px is cut off; no KJV or ADB1905 page came near it at 1024x768 and up.
function fit() {
  const area = screenElement.querySelector('.area');
  if (!area) return;
  const columns = area.firstElementChild;
  const fits = () => columns.offsetHeight <= area.clientHeight
    && [...columns.children].every((column) => column.scrollWidth <= column.clientWidth);
  let low = 24;
  let high = Math.max(low, area.clientHeight);
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    columns.style.fontSize = `${middle}px`;
    if (fits()) low = middle;
    else high = middle - 1;
  }
  columns.style.fontSize = `${low}px`;
}

addEventListener('resize', fit);
onScreen((screen) => {
  drawScreen(screenElement, screen);
  // visibility, not display: a blank screen must still be measurable
  screenElement.style.visibility = screen.blank ? 'hidden' : '';
  fit();
});
