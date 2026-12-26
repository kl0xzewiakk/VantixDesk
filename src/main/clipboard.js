'use strict';
// One interface over the system clipboard: text, formatted text and images.
const { ClipboardItem, clipboard, nativeImage } = require('electron');

const MAX_TEXT = 4 * 1024 * 1024;
const MAX_PNG = 32 * 1024 * 1024; // base64 characters

function valid(p) {
  if (!p || typeof p !== 'object') return null;
  const str = (v, max) => (typeof v === 'string' && v.length > 0 && v.length <= max ? v : undefined);
  const out = { text: str(p.text, MAX_TEXT), html: str(p.html, MAX_TEXT), png: str(p.png, MAX_PNG) };
  if (out.text) delete out.png; else delete out.html;
  return out.text || out.png ? out : null;
}

function systemClipboard() {
  let sequence, poll = () => {};
  if (process.platform === 'win32') {
    // Goes up on every copy, so the content is only read when something changed.
    sequence = require('koffi').load('user32.dll').func('uint32_t __stdcall GetClipboardSequenceNumber()');
  } else {
    let n = 0, last = null;
    poll = async () => { const t = await clipboard.readText(); if (t !== last) { last = t; n++; } };
    setInterval(poll, 500);
    sequence = () => n;
  }
  return {
    sequence,
    async read() {
      const items = await clipboard.read();
      const get = async (type) => {
        const item = items.find((i) => i.types.includes(type));
        return item && item.getType(type);
      };
      const text = await (await get('text/plain'))?.text();
      if (text) return valid({ text, html: await (await get('text/html'))?.text() });
      const png = await get('image/png');
      return png ? valid({ png: Buffer.from(await png.arrayBuffer()).toString('base64') }) : null;
    },
    async write(p) {
      const data = {};
      if (p.text) {
        data['text/plain'] = new Blob([p.text], { type: 'text/plain' });
        if (p.html) data['text/html'] = new Blob([p.html], { type: 'text/html' });
      } else {
        const bytes = Buffer.from(p.png, 'base64');
        if (nativeImage.createFromBuffer(bytes).isEmpty()) return; // not a picture
        data['image/png'] = new Blob([bytes], { type: 'image/png' });
      }
      await clipboard.write([new ClipboardItem(data)]);
      await poll();
    },
  };
}

// The end-to-end test runs both ends on one PC, where they would share one
// clipboard and prove nothing. It gives each copy of the app its own instead.
function testClipboard() {
  let n = 1, value = null;
  const c = { sequence: () => n, read: async () => value, write: async (p) => { value = p; n++; } };
  globalThis.testClipboard = c;
  return c;
}

module.exports = {
  valid,
  openClipboard: () => (process.env.PEERDESK_TEST_CLIPBOARD ? testClipboard() : systemClipboard()),
};
