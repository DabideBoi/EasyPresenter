// YouTube refuses an embed address opened directly (error 153), so this local page holds the player.
const query = new URLSearchParams(location.search);
const id = query.get('v') ?? '';
let player;

if (/^[A-Za-z0-9_-]{11}$/.test(id)) {
  const start = Number.parseInt(query.get('start'), 10) || 0;
  player = document.createElement('iframe');
  player.title = 'YouTube video';
  player.allow = 'autoplay; fullscreen';
  player.src = `https://www.youtube.com/embed/${id}?enablejsapi=1&start=${start}`;
  document.body.append(player);
}

// called by the program: playVideo, pauseVideo, seekTo
window.command = (func, args = []) => {
  player?.contentWindow.postMessage(JSON.stringify({ event: 'command', func, args }), 'https://www.youtube.com');
};
