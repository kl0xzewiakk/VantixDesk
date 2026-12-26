'use strict';
// Keeps this device registered with the rendezvous server, reconnecting as needed.
const { EventEmitter } = require('events');
const WebSocket = require('ws');

class Signaling extends EventEmitter {
  // identity: { get(url) -> {id, token}, set(url, {id, token}) }
  constructor(identity) {
    super();
    this.identity = identity;
    this.state = 'unconfigured';
    this.id = null;
    this.ice = [];
    this.url = '';
    this.retry = 0;
  }

  setState(state, detail = '') {
    this.state = state;
    this.detail = detail;
    this.emit('state', { state, detail, id: this.id });
  }

  connect(url) {
    this.disconnect();
    this.url = url;
    if (!url) return this.setState('unconfigured');
    this.open();
  }

  disconnect() {
    clearTimeout(this.timer);
    clearInterval(this.watchdog);
    const ws = this.ws;
    this.ws = null;
    this.id = null;
    if (ws) ws.terminate();
  }

  open() {
    this.setState('connecting');
    let ws;
    try { ws = new WebSocket(this.url, { handshakeTimeout: 8000, maxPayload: 256 * 1024 }); }
    catch { return this.setState('error', 'That server address is not valid.'); }
    this.ws = ws;
    let lastSeen = Date.now();
    ws.on('ping', () => { lastSeen = Date.now(); });
    ws.on('open', () => {
      const me = this.identity.get(this.url);
      ws.send(JSON.stringify({ t: 'register', id: me.id, token: me.token }));
      // The server pings every 25 s; silence means the link is dead.
      this.watchdog = setInterval(() => { if (Date.now() - lastSeen > 70e3) ws.terminate(); }, 10e3);
    });
    ws.on('message', (raw) => {
      if (this.ws !== ws) return;
      lastSeen = Date.now();
      let m;
      try { m = JSON.parse(raw); } catch { return; }
      if (m.t === 'registered') {
        this.retry = 0;
        this.id = m.id;
        this.ice = m.ice || [];
        this.identity.set(this.url, { ...this.identity.get(this.url), id: m.id });
        this.setState('online');
      } else if (m.t === 'ice') {
        this.ice = m.ice || [];
        this.emit('ice');
      } else if (m.t === 'signal') this.emit('signal', m);
      else if (m.t === 'signal-error') this.emit('signal-error', m);
    });
    ws.on('error', () => {});
    ws.on('close', (code) => {
      if (this.ws !== ws) return;
      clearInterval(this.watchdog);
      this.ws = null;
      this.id = null;
      if (code === 4001) return this.setState('error', 'This address was taken over by another copy of the app.');
      this.setState('offline', code === 4029 ? 'The server is limiting new devices. Try again later.' : 'Can’t reach the server. Retrying…');
      this.timer = setTimeout(() => this.open(), Math.min(30e3, 1000 * 2 ** this.retry++));
    });
  }

  send(sid, to, data) {
    if (this.ws?.readyState !== 1 || !this.id) return false;
    this.ws.send(JSON.stringify({ t: 'signal', sid, to, data }));
    return true;
  }

  // Relay credentials expire, so ask for fresh ones at the start of each session.
  freshIce() {
    if (this.ws?.readyState !== 1) return Promise.resolve(this.ice);
    return new Promise((resolve) => {
      const done = () => { clearTimeout(t); this.off('ice', done); resolve(this.ice); };
      const t = setTimeout(done, 2000);
      this.on('ice', done);
      this.ws.send(JSON.stringify({ t: 'ice' }));
    });
  }
}

module.exports = { Signaling };
