'use strict';
// Shared by the host page and the viewer page.
const PROTOCOL = 2;
const $ = (sel, root = document) => root.querySelector(sel);

function el(tag, props = {}, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === 'class') n.className = v;
    else if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
    else if (k in n) n[k] = v;
    else n.setAttribute(k, v);
  }
  n.append(...children.filter((c) => c !== null && c !== undefined));
  return n;
}

const formatBytes = (n) => {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1000 && i < 4) { n /= 1000; i++; }
  return `${n.toFixed(i && n < 100 ? 1 : 0)} ${units[i]}`;
};
const groupCode = (c) => `${c.slice(0, 3)} ${c.slice(3)}`;

// The DTLS fingerprint identifies one end of the encrypted connection.
function fingerprint(desc) {
  const all = new Set([...desc.sdp.matchAll(/^a=fingerprint:(\S+ \S+)/gim)].map((m) => m[1].toLowerCase()));
  if (all.size !== 1) throw new Error('unexpected connection fingerprint');
  return [...all][0];
}
const makeTranscript = (viewerDesc, hostDesc, viewerNonce, hostNonce) =>
  [fingerprint(viewerDesc), fingerprint(hostDesc), viewerNonce, hostNonce].join('|');

// Runs async handlers strictly one after another.
function serial(onError) {
  let tail = Promise.resolve();
  return (fn) => (tail = tail.then(fn).catch(onError));
}

function sendJson(channel, msg) {
  if (channel?.readyState === 'open') channel.send(JSON.stringify(msg));
}
function parseJson(data) {
  if (typeof data !== 'string' || data.length > 2 * 1024 * 1024) return null;
  try { const m = JSON.parse(data); return m && typeof m === 'object' ? m : null; } catch { return null; }
}

// Clipboard contents, split into parts because one message may only be 256 KB.
class ClipboardChannel {
  static PART = 30000;
  static MAX_PARTS = 1500;

  constructor(channel, { allowed }) {
    this.ch = channel;
    this.run = serial((e) => console.error('clipboard', e));
    channel.onmessage = async (e) => {
      const m = parseJson(e.data);
      if (!m) return;
      if (m.ok) { if (this.waiting?.id === m.ok) this.waiting.done(); return; }
      if (m.i === 0) this.parts = { id: m.id, n: m.n, list: [] };
      const p = this.parts;
      if (!p || p.id !== m.id || m.i !== p.list.length || !(p.n <= ClipboardChannel.MAX_PARTS) || typeof m.d !== 'string') { this.parts = null; return; }
      p.list.push(m.d);
      if (p.list.length < p.n) return;
      this.parts = null;
      if (!allowed()) return;
      try { await pd.invoke('clipboard-write', JSON.parse(p.list.join(''))); } catch (err) { console.error('clipboard', err); }
      sendJson(channel, { ok: m.id });
    };
  }

  // Resolves once the other side has it, or after a few seconds at the latest.
  send(payload) {
    return this.run(async () => {
      const s = JSON.stringify(payload);
      const id = crypto.randomUUID();
      const n = Math.ceil(s.length / ClipboardChannel.PART);
      if (n > ClipboardChannel.MAX_PARTS) return;
      const arrived = new Promise((done) => { this.waiting = { id, done }; });
      for (let i = 0; i < n; i++) {
        while (this.ch.readyState === 'open' && this.ch.bufferedAmount > 4e6) await new Promise((r) => setTimeout(r, 20));
        sendJson(this.ch, { id, i, n, d: s.slice(i * ClipboardChannel.PART, (i + 1) * ClipboardChannel.PART) });
      }
      await Promise.race([arrived, new Promise((r) => setTimeout(r, 5000))]);
    });
  }
}

// Two-way file transfer over one ordered data channel.
class FileTransfer {
  static CHUNK = 64 * 1024;
  static WINDOW = 8 * 1024 * 1024; // most bytes in flight before the other side confirms

  // approve(name, size) -> Promise<boolean>; onUpdate(item) is called on every change.
  constructor(channel, { approve, onUpdate }) {
    this.ch = channel;
    this.approve = approve;
    this.onUpdate = onUpdate;
    this.queue = [];
    this.incoming = null;
    this.outgoing = null;
    channel.binaryType = 'arraybuffer';
    const run = serial((e) => this.failIncoming(e.message));
    channel.addEventListener('message', (e) => {
      // Acks and cancels must not wait behind disk writes or an approval prompt.
      if (typeof e.data === 'string') {
        const m = parseJson(e.data);
        if (!m) return;
        if (['accept', 'reject', 'ack', 'done', 'cancel-in'].includes(m.t)) return this.onSenderMessage(m);
        run(() => this.onReceiverMessage(m));
      } else run(() => this.onChunk(e.data));
    });
    channel.addEventListener('close', () => this.close());
  }

  update(item, patch) { Object.assign(item, patch); this.onUpdate(item); }

  // ---- sending
  send(files) {
    for (const file of files) {
      const item = { id: crypto.randomUUID(), dir: 'out', name: file.name, size: file.size, done: 0, state: 'waiting', file };
      item.cancel = () => this.cancelOut(item);
      this.queue.push(item);
      this.onUpdate(item);
    }
    this.pump();
  }
  async pump() {
    if (this.outgoing || this.ch.readyState !== 'open') return;
    const item = this.queue.shift();
    if (!item) return;
    this.outgoing = item;
    item.wake = () => {};
    sendJson(this.ch, { t: 'offer', id: item.id, name: item.name, size: item.size });
  }
  onSenderMessage(m) {
    const item = this.outgoing;
    if (!item || m.id !== item.id) return;
    if (m.t === 'accept') this.stream(item);
    else if (m.t === 'ack') { this.update(item, { done: Math.min(item.size, Number(m.got) || 0) }); item.wake(); }
    else if (m.t === 'done') this.finishOut(item, 'done');
    else if (m.t === 'reject') this.finishOut(item, 'declined');
    else if (m.t === 'cancel-in') this.finishOut(item, 'failed', m.reason);
  }
  async stream(item) {
    this.update(item, { state: 'active' });
    try {
      for (let pos = 0; pos < item.size;) {
        while (item.state === 'active' && (pos - item.done > FileTransfer.WINDOW || this.ch.bufferedAmount > FileTransfer.WINDOW)) {
          await new Promise((r) => { item.wake = r; setTimeout(r, 200); });
        }
        if (item.state !== 'active' || this.ch.readyState !== 'open') return;
        const data = await item.file.slice(pos, pos + FileTransfer.CHUNK).arrayBuffer();
        if (item.state !== 'active' || this.ch.readyState !== 'open') return;
        if (!data.byteLength) throw new Error('the file changed while sending');
        this.ch.send(data);
        pos += data.byteLength;
      }
      sendJson(this.ch, { t: 'end', id: item.id });
    } catch (e) {
      if (item.state !== 'active') return;
      sendJson(this.ch, { t: 'cancel-out', id: item.id });
      this.finishOut(item, 'failed', e.message);
    }
  }
  finishOut(item, state, error) {
    this.update(item, { state, error, done: state === 'done' ? item.size : item.done });
    item.wake?.();
    this.outgoing = null;
    this.pump();
  }
  cancelOut(item) {
    if (this.outgoing === item) {
      sendJson(this.ch, { t: 'cancel-out', id: item.id });
      this.finishOut(item, 'cancelled');
    } else {
      this.queue = this.queue.filter((q) => q !== item);
      this.update(item, { state: 'cancelled' });
    }
  }

  // ---- receiving
  async onReceiverMessage(m) {
    if (m.t === 'offer') {
      if (this.incoming) return sendJson(this.ch, { t: 'reject', id: m.id });
      const name = String(m.name).slice(0, 255);
      const size = Number(m.size);
      if (!Number.isSafeInteger(size) || size < 0 || !(await this.approve(name, size))) {
        return sendJson(this.ch, { t: 'reject', id: m.id });
      }
      const item = { id: m.id, dir: 'in', name, size, done: 0, acked: 0, state: 'active' };
      item.cancel = () => this.failIncoming('cancelled', 'cancelled');
      this.incoming = item;
      item.handle = await pd.invoke('file-begin', name, size);
      this.onUpdate(item);
      sendJson(this.ch, { t: 'accept', id: m.id });
    } else if (m.t === 'end' && this.incoming?.id === m.id) {
      const item = this.incoming;
      const saved = await pd.invoke('file-end', item.handle);
      this.incoming = null;
      this.update(item, { state: 'done', done: item.size, saved });
      sendJson(this.ch, { t: 'done', id: m.id });
    } else if (m.t === 'cancel-out' && this.incoming?.id === m.id) {
      const item = this.incoming;
      this.incoming = null;
      this.update(item, { state: 'cancelled' });
      await pd.invoke('file-abort', item.handle);
    }
  }
  async onChunk(data) {
    const item = this.incoming;
    if (!item) return; // tail of a cancelled transfer
    await pd.invoke('file-write', item.handle, data);
    item.done += data.byteLength;
    if (item.done - item.acked >= 512 * 1024 || item.done === item.size) {
      item.acked = item.done;
      sendJson(this.ch, { t: 'ack', id: item.id, got: item.done });
      this.onUpdate(item);
    }
  }
  failIncoming(reason, state = 'failed') {
    const item = this.incoming;
    if (!item) return;
    this.incoming = null;
    sendJson(this.ch, { t: 'cancel-in', id: item.id, reason });
    if (item.handle) pd.invoke('file-abort', item.handle).catch(() => {});
    this.update(item, { state, error: reason });
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.failIncoming('disconnected');
    for (const item of [this.outgoing, ...this.queue]) {
      if (item) { this.update(item, { state: 'failed', error: 'disconnected' }); item.wake?.(); }
    }
    this.outgoing = null;
    this.queue = [];
  }
}

// One row per transfer, updated in place.
function transferList(container) {
  const rows = new Map();
  const words = { waiting: 'Waiting', declined: 'Declined', cancelled: 'Cancelled', done: 'Done' };
  return (item) => {
    let r = rows.get(item);
    if (!r) {
      r = { bar: el('progress', { max: 1, value: 0 }), status: el('span', { class: 'muted' }) };
      r.cancel = el('button', { class: 'link', onclick: () => item.cancel() }, 'Cancel');
      r.row = el('div', { class: 'transfer' },
        el('div', { class: 'transfer-name', title: item.name }, `${item.dir === 'out' ? '↑' : '↓'} ${item.name}`), r.bar,
        el('div', { class: 'transfer-foot' }, r.status, r.cancel));
      rows.set(item, r);
      container.prepend(r.row);
    }
    r.bar.value = item.size ? item.done / item.size : item.state === 'done' ? 1 : 0;
    r.status.textContent = item.state === 'active' ? `${formatBytes(item.done)} of ${formatBytes(item.size)}`
      : item.state === 'failed' ? `Failed: ${item.error || 'connection lost'}`
        : item.state === 'done' && item.dir === 'in' ? 'Saved in Downloads › PeerDesk' : words[item.state];
    r.row.dataset.state = item.state;
    r.cancel.hidden = !['waiting', 'active'].includes(item.state);
    r.bar.hidden = !['waiting', 'active'].includes(item.state);
  };
}

function addChatLine(log, who, text, mine) {
  log.append(el('div', { class: `chat-line${mine ? ' mine' : ''}` }, el('span', { class: 'muted' }, who), el('p', {}, text)));
  log.scrollTop = log.scrollHeight;
}
