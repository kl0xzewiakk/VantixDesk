'use strict';
// Types and copies through a real session into a real text box on the "remote" side.
// The host uses the real Windows clipboard (restored afterwards), the guest has a
// separate one, as on two PCs. Keys are only sent while the test's own text box has
// the focus, so nothing is typed into your other programs.
const assert = require('node:assert/strict');
const { launch, openViewer, acceptSession, shutDown, until, sleep, step, startServer } = require('./harness');

(async () => {
  const server = await startServer({ port: 0, host: '127.0.0.1', stunUrls: [] });
  const apps = [];
  let restore = async () => {};
  try {
    const [host, guest] = await Promise.all([
      launch('Host PC', server.port, null, { PEERDESK_TEST_CLIPBOARD: '' }), launch('Guest PC', server.port)]);
    apps.push(host.app, guest.app);
    // Keep every format of what the user had copied.
    const kept = await host.app.evaluate(async ({ clipboard }) => {
      globalThis.saved = [];
      for (const item of await clipboard.read()) {
        const data = {};
        for (const t of item.types) if (['text/plain', 'text/html', 'image/png'].includes(t)) data[t] = await item.getType(t);
        if (item.types.length && !Object.keys(data).length) return false;
        if (Object.keys(data).length) globalThis.saved.push(data);
      }
      return true;
    });
    if (!kept) throw new Error('Your clipboard holds something this test can’t put back (such as copied files). Copy some text and run it again.');
    restore = () => host.app.evaluate(({ clipboard, ClipboardItem }) => (globalThis.saved.length
      ? clipboard.write(globalThis.saved.map((d) => new ClipboardItem(d))) : clipboard.clear()));
    const realImage = () => host.app.evaluate(async ({ clipboard }) => {
      const item = (await clipboard.read()).find((i) => i.types.includes('image/png'));
      return item && Buffer.from(await (await item.getType('image/png')).arrayBuffer()).readUInt32BE(16);
    });

    const v = await openViewer(guest, host.id);
    await acceptSession(host, v);
    await host.app.evaluate(async ({ BrowserWindow, screen }) => {
      const b = screen.getPrimaryDisplay().bounds;
      const win = new BrowserWindow({ x: b.x + 300, y: b.y + 300, width: 700, height: 300, frame: false, alwaysOnTop: true, skipTaskbar: true });
      win.setAlwaysOnTop(true, 'screen-saver', 2);
      globalThis.box = win;
      await win.loadURL('data:text/html,<body style="margin:0"><textarea id=t style="width:100vw;height:100vh;font:20px sans-serif" spellcheck=false>');
    });
    const text = () => host.app.evaluate(() => globalThis.box.webContents.executeJavaScript('t.value'));
    const clear = () => host.app.evaluate(() => globalThis.box.webContents.executeJavaScript('t.value = ""'));
    const focused = () => host.app.evaluate(() => globalThis.box.isFocused());
    const safely = async (fn) => { if (!(await focused())) throw new Error('the test text box lost the focus, stopped typing'); await fn(); };

    // Click into the text box through the session, which also gives it the focus.
    const at = await v.evaluate(([x, y]) => {
      const s = document.querySelector('#screen'), r = s.getBoundingClientRect();
      const k = Math.min(r.width / s.videoWidth, r.height / s.videoHeight), w = s.videoWidth * k, h = s.videoHeight * k;
      return [r.left + (r.width - w) / 2 + (x / 1920) * w, r.top + (r.height - h) / 2 + (y / 1080) * h];
    }, [650, 450]);
    await v.mouse.move(...at); await sleep(150);
    await v.mouse.down(); await v.mouse.up();
    await until('text box focused by a remote click', focused);
    step('a click arrives and focuses the window under it');

    const type = async (keys) => { for (const k of keys) { await safely(() => v.keyboard.press(k)); await sleep(12); } };
    const letters = [...'abcdefghijklmnopqrstuvwxyz'].map((c) => `Key${c.toUpperCase()}`);
    const digits = [...'1234567890'].map((d) => `Digit${d}`);
    await type([...letters, 'Space', ...digits]);
    await until('letters and digits', async () => (await text()).length === 37);
    const plain = await text();
    assert.equal([...plain.slice(0, 26)].sort().join(''), 'abcdefghijklmnopqrstuvwxyz');
    step(`typed: ${plain}`);

    await clear();
    await type(['Shift+KeyH', 'KeyE', 'KeyL', 'KeyL', 'KeyO', 'Comma', 'Period', 'Minus', 'Enter', 'KeyX', 'Backspace', 'Tab']);
    await sleep(200);
    step(`Shift, punctuation, Enter and Backspace: ${JSON.stringify(await text())}`);
    assert.match(await text(), /^Hello,\.-\n$/);
    // Tab moved the focus inside the page; go back
    await host.app.evaluate(() => globalThis.box.webContents.executeJavaScript('t.focus()'));

    await clear();
    await type(['KeyA', 'KeyB', 'KeyC', 'ArrowLeft', 'ArrowLeft', 'KeyX', 'Delete', 'Home', 'KeyY', 'End', 'KeyZ']);
    await until('arrow keys', async () => (await text()) === 'yaxcz');
    step('arrows, Home, End and Delete');

    await clear();
    await safely(async () => {
      await v.keyboard.down('ControlLeft'); await v.keyboard.down('AltRight');
      for (const k of ['KeyA', 'KeyL', 'KeyZ']) await v.keyboard.press(k);
      await v.keyboard.up('ControlLeft'); await v.keyboard.up('AltRight');
    });
    await sleep(200);
    step(`AltGr + A, L, Z gives ${JSON.stringify(await text())} on this keyboard layout`);
    // Typing still works after using the toolbar
    await clear();
    await v.click('#zoom'); await v.click('#zoom');
    await type(['KeyO', 'KeyK']);
    await until('typing after a toolbar click', async () => (await text()) === 'ok');
    step('typing still works after clicking the toolbar');

    // ---- my PC -> their PC
    const mine = (p) => guest.app.evaluate((_e, x) => globalThis.testClipboard.write(x), p);
    const got = () => guest.app.evaluate(() => globalThis.testClipboard.read());
    await clear();
    await mine({ text: 'Zażółć gęślą jaźń 🙂' });
    await type(['Control+KeyV']); // straight away, no waiting
    await until('pasted text', async () => (await text()) === 'Zażółć gęślą jaźń 🙂');
    step('copy here, paste there, even when pasting immediately');

    const long = 'Long text ąęł 0123456789\n'.repeat(40000);
    await clear();
    await mine({ text: long });
    await type(['Control+KeyV']);
    await until('long text', async () => (await text()).length === long.length, 15e3);
    step(`${(long.length / 1e6).toFixed(0)} million characters paste completely`);

    // ---- their PC -> my PC
    await clear();
    await type(['KeyR', 'KeyE', 'KeyM', 'KeyO', 'KeyT', 'KeyE', 'Control+KeyA', 'Control+KeyC']);
    await until('copied text arrives', async () => (await got())?.text === 'remote');
    step('copy there, paste here');

    // ---- images, both ways
    const png = await host.app.evaluate(({ nativeImage }) => {
      const b = Buffer.alloc(1200 * 800 * 4); let x = 1;
      for (let i = 0; i < b.length; i += 4) { x = (x * 48271) % 2147483647; b[i] = x; b[i + 1] = x >> 8; b[i + 2] = x >> 16; b[i + 3] = 255; }
      return nativeImage.createFromBitmap(b, { width: 1200, height: 800 }).toPNG().toString('base64');
    });
    await mine({ png });
    await until('image there', async () => (await realImage()) === 1200, 15e3);
    await host.app.evaluate(({ clipboard, ClipboardItem, nativeImage }, p) => {
      const small = nativeImage.createFromBuffer(Buffer.from(p, 'base64')).resize({ width: 300, height: 200 }).toPNG();
      return clipboard.write([new ClipboardItem({ 'image/png': new Blob([small], { type: 'image/png' }) })]);
    }, png);
    await until('image here', async () => { const p = (await got())?.png; return p && Buffer.from(p, 'base64').readUInt32BE(16) === 300; }, 15e3);
    step('images copy both ways');

    // ---- permission off
    await host.win.click('.perms >> text=Share copied text and images');
    await sleep(300);
    await mine({ text: 'must not arrive' }); await sleep(800);
    assert.notEqual(await host.app.evaluate(({ clipboard }) => clipboard.readText()), 'must not arrive');
    step('nothing is shared when that permission is off');
    console.log('\nTyping and clipboard checks passed.');
  } catch (e) {
    console.error('\nFAILED:', e.message);
    process.exitCode = 1;
  } finally {
    await restore().catch(() => {});
    await shutDown(apps, server);
    process.exit();
  }
})();
