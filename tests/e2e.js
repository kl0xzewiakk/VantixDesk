'use strict';
// Runs two real copies of the app on this PC and drives a full session between
// them. It captures the real screen, briefly moves the real mouse pointer (and
// puts it back), and presses only F24. Your clipboard text is restored.
// SHOTS=<dir> saves screenshots of the app windows.
const { _electron } = require('playwright-core');
const assert = require('node:assert/strict');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { startServer } = require('../server/server');

const root = path.join(__dirname, '..');
const work = fs.mkdtempSync(path.join(os.tmpdir(), 'peerdesk-e2e-'));
const shots = process.env.SHOTS;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, fn, ms = 8e3) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try { const v = await fn(); if (v) return v; } catch (e) { last = e; }
    await sleep(100);
  }
  throw new Error(`Timed out: ${what}${last ? ` (${last.message})` : ''}`);
}
// Runs inside a page: what does each side think is going on?
async function dump() {
  const conns = typeof hostSessions !== 'undefined' ? [...hostSessions.values()].map((s) => s.pc) : typeof pc !== 'undefined' ? [pc] : [];
  const out = { page: location.pathname.split('/').pop(), text: document.body.innerText.slice(0, 300), conns: [] };
  if (typeof hostSessions !== 'undefined') out.sessions = [...hostSessions.values()].map((s) => ({ state: s.state, displays: s.displays, tracks: s.stream?.getTracks().map((t) => [t.kind, t.readyState, t.muted, JSON.stringify(t.getSettings())]) }));
  for (const c of conns.filter(Boolean)) {
    const stats = [];
    (await c.getStats()).forEach((x) => { if (/bound-rtp|media-source/.test(x.type)) stats.push({ type: x.type, kind: x.kind, frames: x.framesEncoded ?? x.framesDecoded ?? x.frames, bytes: x.bytesSent ?? x.bytesReceived, codec: x.encoderImplementation ?? x.decoderImplementation }); });
    out.conns.push({ state: c.connectionState, dirs: c.getTransceivers().map((t) => [t.receiver.track.kind, t.direction, t.currentDirection, !!t.sender.track]), stats });
  }
  return out;
}
const step = (s) => console.log(`ok  ${s}`);

async function launch(name, port, seed) {
  const profile = path.join(work, name);
  const downloads = path.join(work, `${name}-downloads`);
  fs.mkdirSync(profile, { recursive: true });
  fs.writeFileSync(path.join(profile, 'settings.json'), JSON.stringify(seed || { deviceName: name, serverUrl: `ws://127.0.0.1:${port}/` }));
  const app = await _electron.launch({
    ...(process.env.APP_EXE ? { executablePath: process.env.APP_EXE, args: [] } : { args: [root] }),
    env: { ...process.env, PEERDESK_PROFILE: profile, PEERDESK_DOWNLOADS: downloads, PEERDESK_SERVER_HOST: '127.0.0.1' },
  });
  app.context().setDefaultTimeout(8000);
  const win = await app.firstWindow();
  win.on('pageerror', (e) => console.log(`[${name}] page error:`, e.message));
  win.on('console', (m) => { if (m.type() === 'error') console.log(`[${name}]`, m.text()); });
  if (seed) return { app, win };
  await until(`${name} online`, async () => (await win.textContent('#status')) === 'Ready');
  return { app, win, downloads, id: await win.textContent('#my-id') };
}
async function openViewer(from, id) {
  const opened = from.app.waitForEvent('window');
  await from.win.fill('#peer-id', id);
  await from.win.click('#connect button');
  const v = await opened;
  // Both ends share one pointer here. Without this, moving it over the viewer window
  // would send a new position, move it again, and so on.
  await from.app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => w.setIgnoreMouseEvents(true)));
  v.on('pageerror', (e) => console.log('[viewer] page error:', e.message));
  v.on('console', (m) => { if (m.type() === 'error') console.log('[viewer]', m.text()); });
  return v;
}

(async () => {
  const server = await startServer({ port: 0, host: '127.0.0.1', stunUrls: [] });
  const apps = [];
  let restore = async () => {};
  try {
    const host = await launch('Host PC', server.port); apps.push(host.app);
    const guest = await launch('Guest PC', server.port); apps.push(guest.app);
    const shot = async (page, name) => { if (shots) await page.screenshot({ path: path.join(shots, `${name}.png`) }); };
    step(`two devices registered: ${host.id}, ${guest.id}`);
    await shot(host.win, '1-home');

    const clip = await host.app.evaluate(({ clipboard }) => clipboard.readText());
    const cursor = () => host.app.evaluate(({ screen }) => screen.getCursorScreenPoint());
    const start = await cursor();
    let seen;
    restore = () => host.app.evaluate(({ clipboard }, t) => { if (t) clipboard.writeText(t); }, clip);

    // Declining
    let v = await openViewer(guest, host.id);
    await host.win.waitForSelector('.asking');
    await host.win.click('.asking >> button:text-is("Decline")');
    await v.waitForSelector('#end-actions', { state: 'visible' });
    assert.match(await v.textContent('#status-detail'), /declined/);
    step('declining a request ends it');

    // Try again, then accept with matching codes
    await v.click('#retry');
    await host.win.waitForSelector('.asking');
    const code = await host.win.textContent('.asking .code');
    await until('viewer code', async () => (await v.textContent('#code')) === code);
    assert.equal(await v.evaluate(() => document.querySelector('#screen').videoWidth), 0, 'no picture before accepting');
    await shot(host.win, '2-request');
    await shot(v, '3-waiting');
    await host.win.click('.asking >> button:text-is("Accept")');
    step(`both sides show code ${code}; nothing was shared before accepting`);

    const size = await until('video', () => v.evaluate(() => {
      const s = document.querySelector('#screen'); return s.videoWidth > 100 && [s.videoWidth, s.videoHeight];
    }));
    const bright = await until('non-black picture', () => v.evaluate(() => {
      const c = document.createElement('canvas'); c.width = 64; c.height = 36;
      const x = c.getContext('2d'); x.drawImage(document.querySelector('#screen'), 0, 0, 64, 36);
      return Math.max(...x.getImageData(0, 0, 64, 36).data.filter((_, i) => i % 4 !== 3));
    }));
    step(`live screen arrives at ${size.join('×')} (brightest pixel ${bright})`);
    await until('session bar', async () => {
      const w = host.app.windows().find((p) => p.url().endsWith('overlay.html'));
      return w && /Guest PC is connected/.test(await w.textContent('#text'));
    });
    step('the controlled PC shows the session bar');

    // Mouse: hover the video at known positions, check the real cursor.
    const primary = await host.app.evaluate(({ screen }) => screen.getPrimaryDisplay().bounds);
    for (const [fx, fy] of [[0.25, 0.3], [0.7, 0.6]]) {
      const at = await v.evaluate(([x, y]) => {
        const s = document.querySelector('#screen'), r = s.getBoundingClientRect();
        const k = Math.min(r.width / s.videoWidth, r.height / s.videoHeight), w = s.videoWidth * k, h = s.videoHeight * k;
        return { x: r.left + (r.width - w) / 2 + x * w, y: r.top + (r.height - h) / 2 + y * h };
      }, [fx, fy]);
      await v.mouse.move(at.x, at.y);
      const want = { x: primary.x + fx * primary.width, y: primary.y + fy * primary.height };
      await until(`cursor at ${want.x},${want.y}`, async () => {
        const c = await cursor(); seen = c;
        return Math.abs(c.x - want.x) <= 4 && Math.abs(c.y - want.y) <= 4;
      }, 5000).catch((e) => { throw new Error(`${e.message}, it is at ${JSON.stringify(seen)}`); });
    }
    step('moving over the picture moves the real pointer to the same spot');

    // Keyboard: F24 does nothing in Windows, but its state is observable.
    const koffi = require('koffi');
    const keyState = koffi.load('user32.dll').func('short __stdcall GetAsyncKeyState(int key)');
    const f24 = () => (keyState(0x87) & 0x8000) !== 0;
    const press = (type) => v.evaluate((t) => document.querySelector('#stage').dispatchEvent(
      new KeyboardEvent(t, { code: 'F24', key: 'F24', bubbles: true, cancelable: true })), type);
    await press('keydown'); await until('F24 down', f24, 5000);
    await press('keyup'); await until('F24 up', () => !f24(), 5000);
    await press('keydown'); await until('F24 down again', f24, 5000);
    await host.win.click('.perms >> text=Use mouse and keyboard');
    await until('F24 released when control is revoked', () => !f24(), 5000);
    await until('view-only tag', () => v.isVisible('#view-only'));
    const parked = await cursor();
    await v.mouse.move(500, 400); await sleep(500);
    const after = await cursor();
    assert.ok(Math.abs(after.x - parked.x) < 3 && Math.abs(after.y - parked.y) < 3, 'pointer moved without permission');
    await host.win.click('.perms >> text=Use mouse and keyboard');
    step('keys work, and revoking control releases them and blocks input');

    // Files both ways, with contents checked
    const big = path.join(work, 'big.bin');
    fs.writeFileSync(big, crypto.randomBytes(30 * 1024 * 1024));
    const empty = path.join(work, 'empty.txt'); fs.writeFileSync(empty, '');
    const hash = (f) => crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
    const t0 = Date.now();
    await v.setInputFiles('#file-picker', [big, empty]);
    await until('files on host', () => host.win.evaluate(() => document.querySelectorAll('.transfer[data-state=done]').length === 2), 60e3);
    const secs = (Date.now() - t0) / 1000;
    assert.equal(hash(path.join(host.downloads, 'big.bin')), hash(big));
    assert.equal(fs.statSync(path.join(host.downloads, 'empty.txt')).size, 0);
    await host.win.click('.active-session >> button:text-is("Send file")');
    await host.win.setInputFiles('#file-picker', [big]);
    await v.click('.ask >> button:text-is("Save file")');
    await until('file on guest', () => v.evaluate(() => document.querySelectorAll('.transfer[data-state=done]').length === 3), 60e3);
    assert.equal(hash(path.join(guest.downloads, 'big.bin')), hash(big));
    step(`30 MB each way, byte-identical (${(30 / secs).toFixed(0)} MB/s)`);

    // Clipboard messages. Both copies share one real clipboard here, so check the
    // host receives the text the guest side sends.
    const word = `peerdesk-${Date.now()}`;
    await v.evaluate((t) => sendJson(ctrl, { t: 'clipboard', text: t }), word);
    await until('clipboard', async () => (await host.app.evaluate(({ clipboard }) => clipboard.readText())) === word, 5000);
    step('copied text reaches the other PC');

    // Chat
    await v.fill('#chat-input', 'Hello from guest'); await v.press('#chat-input', 'Enter');
    await host.win.waitForSelector('.chat-line >> text=Hello from guest');
    await host.win.fill('.active-session input[aria-label=Message]', 'Hi from host');
    await host.win.press('.active-session input[aria-label=Message]', 'Enter');
    await v.waitForSelector('.chat-line >> text=Hi from host');
    step('chat works both ways');

    // Sound, quality, other screens
    await v.evaluate(() => { document.querySelector('#screen').muted = true; }); // avoid an echo loop
    await v.click('#audio');
    await until('audio', () => v.evaluate(async () => {
      let n = 0; (await pc.getStats()).forEach((s) => { if (s.type === 'inbound-rtp' && s.kind === 'audio') n = s.packetsReceived; }); return n > 20;
    }));
    step('sound arrives');
    for (const q of ['sharp', 'fast', 'balanced']) { await v.selectOption('#quality', q); await sleep(400); }
    const ids = await v.evaluate(() => [...document.querySelector('#display').options].map((o) => o.value));
    if (ids.length > 1) {
      const before = await v.evaluate(() => document.querySelector('#screen').getVideoPlaybackQuality().totalVideoFrames);
      const current = await v.inputValue('#display');
      const other = ids.find((i) => i !== current);
      await v.selectOption('#display', other);
      await until('host switched', () => host.win.evaluate((i) => String([...hostSessions.values()][0].display.id) === i, other));
      await until('frames after switch', async () => (await v.evaluate(() => document.querySelector('#screen').getVideoPlaybackQuality().totalVideoFrames)) > before + 5);
      await v.selectOption('#display', current);
      step(`switching between ${ids.length} screens works`);
    } else step('one screen only, switching not exercised');
    await sleep(2500);
    step(`status: ${await v.textContent('#stats')}`);
    await shot(v, '4-session'); await shot(host.win, '5-host-session');

    // Host ends it from the session bar
    const bar = host.app.windows().find((p) => p.url().endsWith('overlay.html'));
    await bar.click('#stop');
    await until('viewer told', async () => /ended the session/.test(await v.textContent('#status-detail')));
    await until('bar gone', () => !host.app.windows().some((p) => p.url().endsWith('overlay.html')));
    await v.close();
    step('Disconnect on the session bar ends everything');

    // First start: nothing configured, then run the built-in server
    const fresh = await launch('Fresh PC', 0, { serverPort: 21987 }); apps.push(fresh.app);
    await fresh.win.click('#setup-host');
    await until('own server', async () => (await fresh.win.textContent('#status')) === 'Ready' && /enter: \d/.test(await fresh.win.textContent('#lan')));
    await shot(fresh.win, '7-own-server');
    step('a fresh install can run its own server with one click');

    // Unattended access
    await host.win.click('#open-settings');
    await host.win.fill('#s-password', 'correct horse battery');
    await host.win.click('#s-password-save');
    await until('password saved', async () => /saved/.test(await host.win.textContent('#s-password-status')));
    await shot(host.win, '6-settings');
    await host.win.click('#settings >> button:text-is("Done")');
    v = await openViewer(guest, host.id);
    await v.fill('#password', 'wrong password!'); await v.click('#password-form button');
    await until('wrong password', async () => /Wrong/.test(await v.textContent('#password-error')));
    await v.fill('#password', 'correct horse battery'); await v.click('#password-form button');
    await until('unattended video', () => v.evaluate(() => document.querySelector('#screen').videoWidth > 100));
    step('access password works, a wrong one is refused');
    await v.close();
    await until('host session closed', () => host.win.evaluate(() => hostSessions.size === 0));
    step('closing the window ends the session on the other side');

    // Offline
    const gone = await openViewer(guest, '100 000 000');
    await until('offline message', async () => /offline/.test(await gone.textContent('#status-detail')));
    step('an unknown address says so');

    // Put the pointer back
    await host.app.evaluate(() => {});
    koffi.load('user32.dll').func('bool __stdcall SetCursorPos(int x, int y)')(start.x, start.y);
    console.log('\nAll end-to-end checks passed.');
  } catch (e) {
    console.error('\nFAILED:', e.message);
    for (const a of apps) for (const p of a.windows()) await Promise.race([p.evaluate(dump).then((d) => console.error(JSON.stringify(d, null, 1))).catch(() => {}), sleep(2000)]);
    process.exitCode = 1;
  } finally {
    await restore().catch(() => {});
    for (const a of apps) await Promise.race([a.evaluate(({ app }) => app.quit()).catch(() => {}), sleep(3000)]);
    await sleep(1000);
    for (const a of apps) { try { a.process().kill(); } catch {} }
    await server.close();
    fs.rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    process.exit();
  }
})();
