#!/usr/bin/env node
// Serve `ui/web/dist` and forward `/api/` to a fixture server, so that the web build can run in
// Chrome without the real stack. The proxy adds the fixture bearer token, because the browser
// sends a cookie and the fixture only knows the token.
//
//   cargo run -p perry-fixture -- 7701
//   node ui/web/scripts/serve-fixture.mjs [port=7800] [fixture=http://127.0.0.1:7701]
//
// Import `serve` to start it from another script. Node 22.
import http from 'node:http';
import net from 'node:net';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const TOKEN = 'fixture-token';
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm', '.css': 'text/css' };

export function serve(port = 7800, fixture = 'http://127.0.0.1:7701') {
  const dist = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../dist');
  const target = new URL(fixture);
  const server = http.createServer(async (req, res) => {
    if (req.url.startsWith('/api/')) {
      const headers = { ...req.headers, host: target.host, authorization: `Bearer ${TOKEN}` };
      const up = http.request({ host: target.hostname, port: target.port, path: req.url, method: req.method, headers }, (r) => {
        res.writeHead(r.statusCode, r.headers);
        r.pipe(res);
      });
      up.on('error', () => res.writeHead(502).end());
      req.pipe(up);
      return;
    }
    const name = req.url.split('?')[0].split('#')[0];
    const file = path.join(dist, name === '/' ? 'index.html' : path.normalize(name).replace(/^(\.\.[/\\])+/, ''));
    try {
      const body = await readFile(file);
      res.writeHead(200, { 'content-type': MIME[path.extname(file)] ?? 'application/octet-stream' });
      res.end(body);
    } catch {
      res.writeHead(404).end();
    }
  });
  server.on('upgrade', (req, socket, head) => {
    const up = net.connect(Number(target.port), target.hostname, () => {
      const lines = [`${req.method} ${req.url} HTTP/1.1`, `host: ${target.host}`, `authorization: Bearer ${TOKEN}`];
      for (let i = 0; i < req.rawHeaders.length; i += 2) {
        const k = req.rawHeaders[i].toLowerCase();
        if (k !== 'host' && k !== 'authorization') lines.push(`${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}`);
      }
      up.write(lines.join('\r\n') + '\r\n\r\n');
      up.write(head);
      socket.pipe(up);
      up.pipe(socket);
    });
    up.on('error', () => socket.destroy());
    socket.on('error', () => up.destroy());
  });
  return new Promise((resolve) => server.listen(port, '127.0.0.1', () => resolve(server)));
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const port = Number(process.argv[2] ?? 7800);
  await serve(port, process.argv[3] ?? 'http://127.0.0.1:7701');
  console.log(`http://127.0.0.1:${port}/`);
}
