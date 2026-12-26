'use strict';
// PeerDesk rendezvous server.
// Hands out 9-digit addresses and passes connection set-up messages between two
// devices. Screen, input, files and chat never go through it: those travel over
// an encrypted WebRTC connection between the devices.
const http = require('http');
const https = require('https');
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const { WebSocketServer } = require('ws');

const sha256 = (s) => crypto.createHash('sha256').update(s).digest('hex');
const SID = /^[0-9a-f-]{36}$/;
const ID = /^[1-9]\d{8}$/;

class Limiter {
  constructor(max, windowMs) { this.max = max; this.windowMs = windowMs; this.hits = new Map(); }
  allow(key) {
    const now = Date.now();
    const h = this.hits.get(key);
    if (!h || now > h.reset) { this.hits.set(key, { n: 1, reset: now + this.windowMs }); return true; }
    return ++h.n <= this.max;
  }
  sweep() { const now = Date.now(); for (const [k, h] of this.hits) if (now > h.reset) this.hits.delete(k); }
}

function startServer(opts = {}) {
  const port = opts.port ?? 21900;
  const dataFile = opts.dataFile;
  const trustProxy = !!opts.trustProxy;
  const log = opts.log || (() => {});
  const stunUrls = opts.stunUrls ?? ['stun:stun.l.google.com:19302'];

  let devices = {}; // address -> sha256(token)
  if (dataFile && fs.existsSync(dataFile)) devices = JSON.parse(fs.readFileSync(dataFile, 'utf8'));
  let saveTimer = null;
  const saveNow = () => {
    clearTimeout(saveTimer); saveTimer = null;
    if (!dataFile) return;
    fs.mkdirSync(path.dirname(dataFile), { recursive: true });
    fs.writeFileSync(dataFile + '.tmp', JSON.stringify(devices));
    fs.renameSync(dataFile + '.tmp', dataFile);
  };
  const save = () => { if (!saveTimer) saveTimer = setTimeout(saveNow, 200); };

  const online = new Map(); // address -> socket
  const newDevices = new Limiter(opts.maxNewDevicesPerHour ?? 30, 3600e3);
  const calls = new Limiter(opts.maxCallsPerMinute ?? 30, 60e3);
  const messages = new Limiter(3000, 60e3);

  function iceServers() {
    const list = stunUrls.length ? [{ urls: stunUrls }] : [];
    if (opts.turnUrls?.length && opts.turnSecret) {
      // Time-limited credentials, as used by coturn's use-auth-secret mode.
      const username = `${Math.floor(Date.now() / 1000) + 12 * 3600}:peerdesk`;
      const credential = crypto.createHmac('sha1', opts.turnSecret).update(username).digest('base64');
      list.push({ urls: opts.turnUrls, username, credential });
    }
    return list;
  }

  const onRequest = (req, res) => {
    res.writeHead(req.url === '/health' ? 200 : 404, { 'content-type': 'text/plain' });
    res.end(req.url === '/health' ? 'ok' : 'PeerDesk rendezvous server');
  };
  const server = opts.tls ? https.createServer(opts.tls, onRequest) : http.createServer(onRequest);
  const wss = new WebSocketServer({ server, maxPayload: 128 * 1024 });
  const send = (ws, msg) => { if (ws.readyState === 1) ws.send(JSON.stringify(msg)); };

  function register(ws, msg) {
    if (ws.address) return;
    if (typeof msg.token !== 'string' || msg.token.length < 32 || msg.token.length > 128) return ws.close(4000, 'bad token');
    const hash = sha256(msg.token);
    let id = ID.test(msg.id) && devices[msg.id] === hash ? msg.id : null;
    if (!id) {
      if (!newDevices.allow(ws.ip)) return ws.close(4029, 'too many new devices');
      do id = String(crypto.randomInt(100000000, 1000000000)); while (devices[id]);
      devices[id] = hash;
      save();
    }
    const old = online.get(id);
    if (old) old.close(4001, 'replaced');
    ws.address = id;
    online.set(id, ws);
    send(ws, { t: 'registered', id, ice: iceServers() });
    log(`online ${id} (${online.size} connected)`);
  }

  wss.on('connection', (ws, req) => {
    const fwd = trustProxy && req.headers['x-forwarded-for'];
    ws.ip = fwd ? String(fwd).split(',').pop().trim() : req.socket.remoteAddress;
    ws.alive = true;
    const authTimer = setTimeout(() => { if (!ws.address) ws.close(4000, 'not registered'); }, 10e3);
    ws.on('pong', () => { ws.alive = true; });
    ws.on('error', () => {});
    ws.on('message', (raw) => {
      let msg;
      try { msg = JSON.parse(raw); } catch { return ws.close(4000, 'bad message'); }
      if (!msg || typeof msg !== 'object') return ws.close(4000, 'bad message');
      if (msg.t === 'register') return register(ws, msg);
      if (!ws.address) return ws.close(4000, 'not registered');
      if (!messages.allow(ws.address)) return ws.close(4029, 'too many messages');
      if (msg.t === 'ice') return send(ws, { t: 'ice', ice: iceServers() });
      if (msg.t === 'signal') {
        if (!SID.test(msg.sid) || !ID.test(msg.to) || !msg.data) return;
        const fail = (code) => send(ws, { t: 'signal-error', sid: msg.sid, code });
        if (msg.data.kind === 'offer' && !calls.allow(ws.ip)) return fail('rate-limited');
        const peer = online.get(msg.to);
        if (!peer) return fail('offline');
        send(peer, { t: 'signal', sid: msg.sid, from: ws.address, data: msg.data });
      }
    });
    ws.on('close', () => {
      clearTimeout(authTimer);
      if (ws.address && online.get(ws.address) === ws) online.delete(ws.address);
    });
  });

  const heartbeat = setInterval(() => {
    for (const ws of wss.clients) {
      if (!ws.alive) { ws.terminate(); continue; }
      ws.alive = false;
      ws.ping();
    }
    newDevices.sweep(); calls.sweep(); messages.sweep();
  }, 25e3);

  return new Promise((resolve, reject) => {
    wss.on('error', () => {}); // re-emitted from the http server, handled below
    server.once('error', (err) => { clearInterval(heartbeat); reject(err); });
    server.listen(port, opts.host, () => {
      log(`listening on port ${server.address().port}`);
      resolve({
        port: server.address().port,
        close: () => new Promise((done) => {
          clearInterval(heartbeat);
          if (saveTimer) saveNow();
          for (const ws of wss.clients) ws.terminate();
          wss.close();
          server.close(done);
        }),
      });
    });
  });
}

module.exports = { startServer };

if (require.main === module) {
  const env = process.env;
  const list = (v) => v.split(',').map((s) => s.trim()).filter(Boolean);
  startServer({
    port: Number(env.PORT || 21900),
    host: env.HOST || undefined,
    dataFile: env.DATA_FILE || path.join(__dirname, 'data', 'devices.json'),
    trustProxy: env.TRUST_PROXY === '1',
    stunUrls: env.STUN_URLS === undefined ? undefined : list(env.STUN_URLS),
    turnUrls: env.TURN_URLS ? list(env.TURN_URLS) : [],
    turnSecret: env.TURN_SECRET,
    tls: env.TLS_CERT && env.TLS_KEY
      ? { cert: fs.readFileSync(env.TLS_CERT), key: fs.readFileSync(env.TLS_KEY) } : undefined,
    log: (m) => console.log(new Date().toISOString(), m),
  }).then((s) => {
    const stop = () => s.close().then(() => process.exit(0));
    process.on('SIGINT', stop);
    process.on('SIGTERM', stop);
  }).catch((e) => { console.error(e.message); process.exit(1); });
}
