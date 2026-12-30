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
  $('error').textContent = '';
  loadInfo().catch((error) => { $('error').textContent = error.message; });
  // the search text survives a sign-out, so its results come back
  if ($('q').value.trim()) searchSoon(0);
  if (!$('preview').hidden && !ready) openPreview(picked);
}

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

async function runSearch(q, mine) {
  let found = [];
  let note;
  try {
    found = await call('GET', `/api/search?q=${encodeURIComponent(q)}`);
    note = found.length ? '' : 'No verses found';
  } catch (error) {
    note = error.message;
  }
  // an older, slower answer must not replace a newer one
  if (mine !== asked) return;
  $('search-note').textContent = note;
  setChildren($('results'), ...found.map(resultButton));
}

function resultButton({ passage, title, preview }) {
  const button = make('button', '', 'result');
  button.type = 'button';
  button.append(make('b', title), ' ', make('span', preview));
  button.onclick = () => {
    for (const other of $('results').children) other.classList.remove('picked');
    button.classList.add('picked');
    $('q').blur();
    openPreview(passage);
    $('preview').scrollIntoView(true);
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
    if (!$('preview').hidden) openPreview(picked);
  };
}

// ── Preview and show ──

let picked; // the passage tapped last
let ready; // what Show sends: exactly what the preview displays
let previews = 0;
let showing = false; // a Show is on its way

function closePreview() {
  previews++;
  ready = undefined;
  $('preview').hidden = true;
}

async function openPreview(passage) {
  const mine = ++previews;
  picked = passage;
  ready = undefined;
  $('preview').hidden = false;
  $('preview-title').textContent = NOT_SENT;
  $('show').disabled = true;
  $('preview-note').textContent = 'Loading…';
  setChildren($('preview-screen'));
  try {
    // the pickers are empty if the list could not be fetched at sign-in
    if (!$('translation').value) await loadInfo();
    const translations = chosen();
    const query = `book=${passage.book}&chapter=${passage.chapter}&start=${passage.start}&end=${passage.end}`
      + `&translations=${encodeURIComponent(translations.join(','))}`;
    const shown = await call('GET', `/api/preview?${query}`);
    if (mine !== previews) return;
    drawScreen($('preview-screen'), shown);
    $('preview-note').textContent = shown.pages > 1
      ? `Too long for one screen: this is 1 of ${shown.pages}. After Show, NEXT moves on.` : '';
    ready = { passage, translations };
    $('show').disabled = showing;
  } catch (error) {
    if (mine === previews) $('preview-note').textContent = error.message;
  }
}

$('show').onclick = async () => {
  if (!ready || showing) return;
  const mine = previews;
  showing = true;
  const sent = await command($('show'), '/api/show', ready);
  showing = false;
  // another result may have been tapped while this one was on its way
  $('show').disabled = !ready;
  if (sent && mine === previews) $('preview-title').textContent = 'Sent to the projector';
};

// ── Back, blank, next ──

for (const id of ['back', 'blank', 'next']) {
  $(id).onclick = () => command($(id), `/api/${id}`);
}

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

onScreen((shown) => {
  const where = shown.pages > 1 ? ` (${shown.page + 1} of ${shown.pages})` : '';
  const title = shown.title ? shown.title + where : '';
  document.body.classList.toggle('blanked', shown.blank);
  $('blank').textContent = shown.blank ? 'UNBLANK' : 'BLANK';
  $('blank').classList.toggle('on', shown.blank);
  if (shown.blank) {
    $('now').textContent = title ? `PROJECTOR IS BLANK. Hidden: ${title}` : 'PROJECTOR IS BLANK';
    $('live-note').textContent = title ? 'The projector is blank. These verses are hidden.' : 'The projector is blank.';
  } else {
    $('now').textContent = title ? `On screen: ${title}` : 'Nothing on the projector';
    const screens = shown.pages > 1 ? `Screen ${shown.page + 1} of ${shown.pages}` : '';
    $('live-note').textContent = title ? screens : 'Nothing on the projector yet.';
  }
  drawScreen($('live'), shown);
}, (connected) => {
  document.body.classList.toggle('offline', !connected);
  $('link').textContent = connected ? '' : 'No connection. The projector may have changed.';
});

// ── Settings ──

function drawInfo(info) {
  const names = info.translations.map((name) => [name, name]);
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
  $('follow-url').textContent = info.follow_url;
  $('qr').src = '/qr.svg';
}

async function loadInfo() {
  drawInfo(await call('GET', '/api/info'));
}

$('settings').addEventListener('toggle', () => {
  if ($('settings').open) loadInfo().catch((error) => { $('error').textContent = error.message; });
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

// iOS draws its keyboard over the page: shrink the app to the part still in sight
// shortcut: iOS 12 has no visualViewport, so there the keyboard covers the bottom bar until Search is pressed
if (window.visualViewport) {
  const fit = () => {
    const view = window.visualViewport;
    const covered = view.scale < 1.01 && innerHeight - view.height > 100;
    document.body.style.top = covered ? `${view.offsetTop}px` : '';
    document.body.style.height = covered ? `${view.height}px` : '';
  };
  window.visualViewport.addEventListener('resize', fit);
  window.visualViewport.addEventListener('scroll', fit);
}

start();
