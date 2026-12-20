// Service Worker da página de verificação.
let navs = 0;
self.addEventListener('install', e => {
  e.waitUntil(caches.open('sw-verificacao').then(c =>
    c.put('precache.txt', new Response('guardado no install', { headers: { 'x-from': 'cache' } })))
    .then(() => self.skipWaiting()));
});
self.addEventListener('activate', e => e.waitUntil(self.clients.claim()));
self.addEventListener('fetch', e => {
  const url = new URL(e.request.url);
  if (e.request.mode === 'navigate') { navs++; return; }
  if (url.pathname.endsWith('/virtual.txt')) {
    e.respondWith(new Response('resposta do service worker', { headers: { 'content-type': 'text/plain' } }));
  } else if (url.pathname.endsWith('/precache.txt')) {
    e.respondWith(caches.match(e.request));
  }
});
self.addEventListener('message', e => {
  if (e.data === 'navs') e.source.postMessage({ re: 'navs', v: navs });
});
