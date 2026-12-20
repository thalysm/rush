// Quebrado de propósito: lança na primeira metade e nunca responde na outra.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', e => e.waitUntil(self.clients.claim()));
self.addEventListener('fetch', e => {
  if (e.request.mode === 'navigate') e.respondWith(new Promise(() => {}));
  else e.respondWith(new Promise(() => {}));
});
