// The Perry service worker (design-v7 section 8).
//
// build-web.sh fills in the version and the list of files. The list has the app files: the
// hashed JS and wasm files, the manifest and the icons. The worker never caches an API answer
// and never touches a request to another origin (the other servers of the user).
//
// - App files: cache first. A new build has new names, so a cached file is never old.
// - Pages: network first. The served mode needs the answer of the server (the sign-in
//   redirect). Without a network, the worker gives the cached shell. The app then starts and
//   shows its servers as not connected.
"use strict";

const VERSION = "__SW_VERSION__";
const PRECACHE = ["__SW_PRECACHE__"];
const SCOPE = self.registration.scope;
// Cache Storage belongs to the origin, so the name has the scope: two Perry clients under
// different path prefixes of one host (GitHub Pages) keep their own caches.
const CACHE_PREFIX = "perry-app:" + SCOPE + ":";
const CACHE = CACHE_PREFIX + VERSION;
const SHELL = new URL("./", SCOPE).href;
const ASSETS = new Set(PRECACHE.map((path) => new URL(path, SCOPE).href));

self.addEventListener("install", (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(CACHE);
      await Promise.all(
        PRECACHE.map(async (path) => {
          const url = new URL(path, SCOPE).href;
          // `manual`: a redirect (the sign-in of a served client) is not a file of the app.
          const response = await fetch(new Request(url, { cache: "reload", redirect: "manual" }));
          if (response.ok) {
            await cache.put(url, response);
          } else if (url !== SHELL) {
            throw new Error("cannot cache " + url + ": " + response.status);
          }
        }),
      );
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
      for (const name of await caches.keys()) {
        if (name.startsWith(CACHE_PREFIX) && name !== CACHE) {
          await caches.delete(name);
        }
      }
      await self.clients.claim();
    })(),
  );
});

async function pageRequest(request) {
  try {
    const response = await fetch(request);
    if (response.ok && !response.redirected && response.url === SHELL) {
      const cache = await caches.open(CACHE);
      await cache.put(SHELL, response.clone());
    }
    return response;
  } catch (error) {
    const cached = await caches.match(SHELL, { cacheName: CACHE });
    if (cached) {
      return cached;
    }
    throw error;
  }
}

async function assetRequest(request) {
  const cached = await caches.match(request, { cacheName: CACHE });
  return cached || fetch(request);
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") {
    return;
  }
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) {
    return;
  }
  if (request.mode === "navigate") {
    if (url.href.startsWith(SCOPE)) {
      event.respondWith(pageRequest(request));
    }
    return;
  }
  if (ASSETS.has(url.href)) {
    event.respondWith(assetRequest(request));
  }
});
