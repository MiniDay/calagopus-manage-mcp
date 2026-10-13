// Local plain-HTTP mirror of the crates.io sparse registry.
//
// Why this exists: on this machine schannel (the Windows system TLS stack) is unusable
// inside the DSH sandbox (`AcquireCredentialsHandle failed: SEC_E_NO_CREDENTIALS`), and
// cargo on Windows is hard-wired to curl+schannel. Node ships its own OpenSSL, so it can
// reach crates.io; cargo cannot. This process bridges the gap:
//
//   cargo --(plain HTTP)--> 127.0.0.1:PORT --(TLS via Node)--> index.crates.io / static.crates.io
//
// Usage:
//   node tools/crates-mirror.mjs            # listens on 127.0.0.1:8799
//   MIRROR_PORT=9000 node tools/crates-mirror.mjs
//
// Then point a cargo project at it with .cargo/config.toml:
//   [source.crates-io]
//   replace-with = "local-crates"
//   [source.local-crates]
//   registry = "sparse+http://127.0.0.1:8799/index/"

import http from 'node:http';
import { Readable } from 'node:stream';

const PORT = Number(process.env.MIRROR_PORT || 8799);
const HOST = process.env.MIRROR_HOST || '127.0.0.1';

const INDEX_UPSTREAM = 'https://index.crates.io';
const CRATES_UPSTREAM = 'https://static.crates.io/crates';

/** Bytes relayed, for the shutdown summary. */
let relayed = 0;
let requests = 0;

function log(...args) {
  process.stdout.write(`[crates-mirror] ${args.join(' ')}\n`);
}

async function proxy(req, res, upstreamUrl) {
  requests += 1;
  const method = req.method === 'HEAD' ? 'GET' : req.method;
  try {
    const upstream = await fetch(upstreamUrl, {
      method,
      redirect: 'follow',
      headers: method === 'GET' ? {} : req.headers,
    });

    const headers = {};
    const contentType = upstream.headers.get('content-type');
    if (contentType) headers['content-type'] = contentType;
    const contentLength = upstream.headers.get('content-length');
    if (contentLength && method === 'GET') headers['content-length'] = contentLength;

    res.writeHead(upstream.status, headers);

    if (upstream.status === 200 && upstream.body) {
      const body = Readable.fromWeb(upstream.body);
      body.on('data', (chunk) => {
        relayed += chunk.length;
      });
      if (req.method === 'HEAD') {
        body.destroy();
        res.end();
        return;
      }
      body.pipe(res);
      body.on('error', (err) => {
        log(`upstream stream error for ${upstreamUrl}: ${err.message}`);
        res.destroy(err);
      });
      return;
    }

    res.end();
  } catch (err) {
    log(`FAIL ${upstreamUrl}: ${err.message}`);
    if (!res.headersSent) res.writeHead(502, { 'content-type': 'text/plain' });
    res.end(`mirror upstream error: ${err.message}`);
  }
}

const server = http.createServer((req, res) => {
  const url = new URL(req.url, `http://${HOST}:${PORT}`);
  const path = url.pathname;

  // cargo asks the sparse registry for its config first; rewrite `dl` so artifact
  // downloads also come back through this plain-HTTP listener instead of HTTPS.
  if (path === '/index/config.json' || path === '/config.json') {
    requests += 1;
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(
      JSON.stringify({
        dl: `http://${HOST}:${PORT}/crates`,
        api: `http://${HOST}:${PORT}/api`,
      }),
    );
    return;
  }

  if (path.startsWith('/index/')) {
    const rest = path.slice('/index'.length) + url.search;
    proxy(req, res, INDEX_UPSTREAM + rest);
    return;
  }

  if (path.startsWith('/crates/')) {
    const rest = path.slice('/crates'.length) + url.search;
    proxy(req, res, CRATES_UPSTREAM + rest);
    return;
  }

  if (path === '/health') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ ok: true, requests, relayed }));
    return;
  }

  res.writeHead(404, { 'content-type': 'text/plain' });
  res.end('not found');
});

server.listen(PORT, HOST, () => {
  log(`listening on http://${HOST}:${PORT}/index/ (${INDEX_UPSTREAM})`);
  log(`artifact base   http://${HOST}:${PORT}/crates/ (${CRATES_UPSTREAM})`);
});

for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    log(`shutting down after ${requests} requests, ${(relayed / 1048576).toFixed(1)} MiB relayed`);
    server.close(() => process.exit(0));
    setTimeout(() => process.exit(0), 1500).unref();
  });
}
