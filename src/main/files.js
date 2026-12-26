'use strict';
// Writes incoming files to disk. Names come from the other device and are not trusted.
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

function safeName(name) {
  let n = String(name).split(/[\\/]/).pop()
    .replace(/[<>:"|?*\u0000-\u001f\u202a-\u202e\u2066-\u2069]/g, '_')
    .replace(/[. ]+$/, '');
  if (!n || /^\.+$/.test(n)) n = 'file';
  if (/^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(n)) n = `_${n}`;
  if (n.length > 180) {
    const ext = path.extname(n).slice(0, 20);
    n = n.slice(0, 180 - ext.length) + ext;
  }
  return n;
}

class IncomingFiles {
  constructor(dir) { this.dir = dir; this.open = new Map(); }

  async begin(owner, name, size) {
    if (!Number.isSafeInteger(size) || size < 0) throw new Error('bad size');
    await fs.promises.mkdir(this.dir, { recursive: true });
    const base = safeName(name);
    const ext = path.extname(base);
    const stem = base.slice(0, base.length - ext.length);
    for (let i = 0; i < 1000; i++) {
      const file = path.join(this.dir, i ? `${stem} (${i})${ext}` : base);
      try {
        const fh = await fs.promises.open(file, 'wx'); // never overwrite
        const handle = crypto.randomUUID();
        this.open.set(handle, { fh, file, size, got: 0, owner });
        return handle;
      } catch (e) { if (e.code !== 'EEXIST') throw e; }
    }
    throw new Error('too many files with this name');
  }

  get(owner, handle) {
    const f = this.open.get(handle);
    if (!f || f.owner !== owner) throw new Error('no such transfer');
    return f;
  }

  async write(owner, handle, data) {
    const f = this.get(owner, handle);
    const buf = Buffer.from(data);
    if (f.got + buf.length > f.size) throw new Error('more data than announced');
    f.got += buf.length;
    await f.fh.writeFile(buf);
  }

  async end(owner, handle) {
    const f = this.get(owner, handle);
    if (f.got !== f.size) { await this.abort(owner, handle); throw new Error('file is incomplete'); }
    this.open.delete(handle);
    await f.fh.close();
    return f.file;
  }

  async abort(owner, handle) {
    const f = this.get(owner, handle);
    this.open.delete(handle);
    await f.fh.close().catch(() => {});
    await fs.promises.unlink(f.file).catch(() => {});
  }

  abortAll(owner) {
    for (const [h, f] of this.open) if (f.owner === owner) this.abort(owner, h).catch(() => {});
  }
}

module.exports = { IncomingFiles, safeName };
