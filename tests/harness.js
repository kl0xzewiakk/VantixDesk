'use strict';
// Starts real copies of the app for the tests that need them.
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

async function launch(name, port, seed, env) {
  const profile = path.join(work, name);
  const downloads = path.join(work, `${name}-downloads`);
  fs.mkdirSync(profile, { recursive: true });
  fs.writeFileSync(path.join(profile, 'settings.json'), JSON.stringify(seed || { deviceName: name, serverUrl: `ws://127.0.0.1:${port}/` }));
  const app = await _electron.launch({
    ...(process.env.APP_EXE ? { executablePath: process.env.APP_EXE, args: [] } : { args: [root] }),
    env: { ...process.env, PEERDESK_PROFILE: profile, PEERDESK_DOWNLOADS: downloads, PEERDESK_SERVER_HOST: '127.0.0.1', PEERDESK_TEST_CLIPBOARD: '1', ...env },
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

// Accepts the waiting request and waits until the picture is there.
async function acceptSession(host, v) {
  await host.win.waitForSelector('.asking');
  await host.win.click('.asking >> button:text-is("Accept")');
  await until('video', () => v.evaluate(() => document.querySelector('#screen').videoWidth > 100));
}
async function shutDown(apps, server) {
  await Promise.all(apps.map((a) => Promise.race([a.evaluate(({ app }) => app.quit()).catch(() => {}), sleep(3000)])));
  await sleep(500);
  for (const a of apps) { try { a.process().kill(); } catch {} }
  await server.close();
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
module.exports = { launch, openViewer, acceptSession, shutDown, until, sleep, step, dump, startServer, work, shots };
