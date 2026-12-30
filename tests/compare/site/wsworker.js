// A dedicated worker, or a service worker, that opens the WebSocket of its
// `u` parameter; used by tests/differential/ws_matrix.py.
const say = word => self.clients
  ? clients.matchAll({ includeUncontrolled: true }).then(pages => pages.forEach(page => page.postMessage(word)))
  : postMessage(word);
if (self.clients) {
  skipWaiting();
  addEventListener('activate', event => event.waitUntil(clients.claim()));
}
const sock = new WebSocket(new URLSearchParams(location.search).get('u'));
sock.onopen = () => { sock.send('hi'); say('open'); };
sock.onclose = () => say('closed');
onmessage = event => {
  const text = String(event.data);
  if (text === 'close') sock.close();
  else if (text.startsWith('send:')) sock.send(text.slice(5));
};
