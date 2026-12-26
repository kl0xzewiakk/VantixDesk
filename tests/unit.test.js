'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const WebSocket = require('ws');
const auth = require('../src/main/auth');
const { createInjector, toAbsolute } = require('../src/main/input');
const { IncomingFiles, safeName } = require('../src/main/files');
const { startServer } = require('../server/server');

const token = () => crypto.randomBytes(32).toString('hex');
const tmp = (t) => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), 'peerdesk-'));
  t.after(() => fs.rmSync(d, { recursive: true, force: true }));
  return d;
};
async function client(port, reg) {
  const ws = new WebSocket(`ws://127.0.0.1:${port}`);
  const inbox = [], waiting = [];
  ws.on('message', (d) => { const m = JSON.parse(d); const w = waiting.shift(); if (w) w(m); else inbox.push(m); });
  await new Promise((r, j) => { ws.on('open', r); ws.on('error', j); });
  const next = () => (inbox.length ? Promise.resolve(inbox.shift()) : new Promise((r) => waiting.push(r)));
  const send = (m) => ws.send(JSON.stringify(m));
  const closed = new Promise((r) => ws.on('close', r));
  send({ t: 'register', ...reg });
  return { ws, next, send, closed };
}

test('server keeps an address for its owner and refuses it to others', async (t) => {
  const dataFile = path.join(tmp(t), 'd.json');
  let s = await startServer({ port: 0, dataFile });
  const mine = token();
  const a = await client(s.port, { token: mine });
  const { id } = await a.next();
  assert.match(id, /^[1-9]\d{8}$/);
  await s.close();
  s = await startServer({ port: 0, dataFile }); // survives a restart
  t.after(() => s.close());
  assert.equal((await (await client(s.port, { id, token: mine })).next()).id, id);
  assert.notEqual((await (await client(s.port, { id, token: token() })).next()).id, id);
  assert.ok(!fs.readFileSync(dataFile, 'utf8').includes(mine), 'token is not stored in the clear');
});

test('server relays with the true sender and reports offline peers', async (t) => {
  const s = await startServer({ port: 0, maxCallsPerMinute: 2 });
  t.after(() => s.close());
  const a = await client(s.port, { token: token() }), b = await client(s.port, { token: token() });
  const ida = (await a.next()).id, idb = (await b.next()).id;
  const sid = crypto.randomUUID();
  a.send({ t: 'signal', sid, to: idb, from: '999999999', data: { kind: 'offer' } });
  assert.deepEqual(await b.next(), { t: 'signal', sid, from: ida, data: { kind: 'offer' } });
  a.send({ t: 'signal', sid, to: '100000000', data: { kind: 'offer' } });
  assert.equal((await a.next()).code, 'offline');
  a.send({ t: 'signal', sid, to: idb, data: { kind: 'offer' } });
  assert.equal((await a.next()).code, 'rate-limited');
});

test('server drops clients that send before registering', async (t) => {
  const s = await startServer({ port: 0 });
  t.after(() => s.close());
  const c = await client(s.port, { token: 'short' });
  assert.equal(await c.closed, 4000);
});

test('verification code depends on every part; commitment binds the nonce', () => {
  assert.match(auth.sas('a|b|c|d'), /^\d{6}$/);
  assert.notEqual(auth.sas('a|b|c|d'), auth.sas('a|x|c|d'));
  const n = auth.newNonce();
  assert.ok(auth.verifyCommit(auth.commit(n), n));
  assert.ok(!auth.verifyCommit(auth.commit(n), auth.newNonce()));
});

test('password proofs are bound to role and connection', async () => {
  await assert.rejects(auth.makePassword('short'));
  const { salt, key } = await auth.makePassword('correct horse battery');
  assert.equal(await auth.deriveKey('correct horse battery', salt), key);
  const p = auth.proof('viewer', key, 't1');
  assert.notEqual(p, auth.proof('viewer', key, 't2'));
  assert.notEqual(p, auth.proof('host', key, 't1'));
});

test('lockout blocks a caller after 5 failures, then expires', () => {
  let now = 0;
  const l = new auth.Lockout({ now: () => now });
  for (let i = 0; i < 5; i++) { assert.ok(!l.locked('a')); l.fail('a'); }
  assert.ok(l.locked('a'));
  assert.ok(!l.locked('b'));
  now = 11 * 60e3;
  assert.ok(!l.locked('a'));
});

test('pointer maps to the right pixel on any monitor', () => {
  const desk = { x: -1920, y: 0, width: 3840, height: 1080 };
  assert.deepEqual(toAbsolute(0, 0, { x: -1920, y: 0, width: 1920, height: 1080 }, desk), [0, 0]);
  assert.deepEqual(toAbsolute(1, 1, { x: 0, y: 0, width: 1920, height: 1080 }, desk), [65535, 65535]);
  assert.deepEqual(toAbsolute(9, -9, { x: 0, y: 0, width: 1920, height: 1080 }, desk), [65535, 0]);
});

test('injector ignores bad input and releases held keys', () => {
  const sent = [];
  const i = createInjector({ sendInput: (b) => sent.push(b), desktop: () => ({ x: 0, y: 0, width: 100, height: 100 }) });
  const rect = { x: 0, y: 0, width: 100, height: 100 };
  for (const bad of [null, 5, {}, { k: 'key', code: '__proto__', down: true }, { k: 'key', code: 'Nope', down: true },
    { k: 'button', b: 'toString', down: true }, { k: 'key', code: 'KeyA', down: false }, { k: 'move', x: NaN, y: 1 }]) i.handle(bad, rect);
  assert.equal(sent.length, 0);
  i.handle({ k: 'key', code: 'ArrowUp', down: true }, rect);
  i.handle({ k: 'button', b: 0, down: true, x: 0.5, y: 0.5 }, rect);
  sent.length = 0;
  i.releaseAll();
  assert.equal(sent.length, 2);
  assert.equal(sent[0].readUInt16LE(10), 0x48);
  assert.equal(sent[0].readUInt32LE(12), 0x8 | 0x1 | 0x2);
  assert.equal(sent[1].readUInt32LE(20), 0x4);
});

test('incoming file names cannot escape or overwrite', async (t) => {
  assert.equal(safeName('..\\..\\Windows\\evil.exe'), 'evil.exe');
  assert.equal(safeName('../..'), 'file');
  assert.equal(safeName('a:b?.txt'), 'a_b_.txt');
  assert.equal(safeName('CON.txt'), '_CON.txt');
  assert.equal(safeName('x.txt. .'), 'x.txt');
  const dir = tmp(t);
  const f = new IncomingFiles(dir);
  fs.writeFileSync(path.join(dir, 'a.txt'), 'old');
  const h = await f.begin(1, 'a.txt', 3);
  await assert.rejects(f.write(2, h, Buffer.from('x')), /no such/);
  await f.write(1, h, Buffer.from('ne'));
  await assert.rejects(f.write(1, h, Buffer.from('www')), /more data/);
  await f.write(1, h, Buffer.from('w'));
  assert.equal(path.basename(await f.end(1, h)), 'a (1).txt');
  assert.equal(fs.readFileSync(path.join(dir, 'a.txt'), 'utf8'), 'old');
  const h2 = await f.begin(1, 'b.txt', 3);
  await assert.rejects(f.end(1, h2), /incomplete/);
  assert.ok(!fs.existsSync(path.join(dir, 'b.txt')));
});
