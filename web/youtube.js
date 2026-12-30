// YouTube refuses an embed address opened directly (error 153), so this local page holds the player.
const YOUTUBE = 'https://www.youtube.com';
const query = new URLSearchParams(location.search);
const id = query.get('v') ?? '';
const start = Number.parseInt(query.get('start'), 10) || 0;
let player;

const send = (message) => player?.contentWindow.postMessage(JSON.stringify(message), YOUTUBE);

// called by the program: playVideo, pauseVideo, seekTo
window.command = (func, args = []) => send({ event: 'command', func, args });

// window.state is read by the program: unset until the player answers.
const STATES = { '-1': 'paused', 0: 'ended', 1: 'playing', 2: 'paused', 3: 'loading', 5: 'paused' };

if (/^[A-Za-z0-9_-]{11}$/.test(id)) {
  player = document.createElement('iframe');
  player.title = 'YouTube video';
  player.allow = 'autoplay; fullscreen';
  player.src = `${YOUTUBE}/embed/${id}?enablejsapi=1&start=${start}`;
  document.body.append(player);

  // the player says nothing until greeted, and is not listening until it has loaded
  const greeting = setInterval(() => send({ event: 'listening', id: 1, channel: 'widget' }), 250);
  let greeted = false;

  addEventListener('message', (event) => {
    if (event.origin !== YOUTUBE || event.source !== player.contentWindow) return;
    let data;
    try {
      data = JSON.parse(event.data);
    } catch {
      return;
    }
    if (!greeted) {
      greeted = true;
      clearInterval(greeting);
      for (const name of ['onStateChange', 'onError']) window.command('addEventListener', [name]);
    }
    if (data.event === 'onError') {
      // 101, 150 and 153: the owner forbids embedding, so use the normal watch page
      if ([101, 150, 153].includes(data.info)) {
        const leave = window.leave ?? ((url) => location.replace(url));
        leave(`${YOUTUBE}/watch?v=${id}&t=${start}s`);
      } else {
        window.state = `error:${data.info}`;
      }
      return;
    }
    const state = STATES[typeof data.info === 'number' ? data.info : data.info?.playerState];
    if (state) window.state = state;
    else if (data.event === 'onReady') window.state ??= 'paused';
  });
}
