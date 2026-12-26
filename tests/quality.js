'use strict';
// Measures the picture. Shows a window full of small text on the real screen and
// compares what the viewer receives with the original, pixel by pixel.
// CODEC=VP9 (or H264, AV1) and HINT=motion try other settings.
const assert = require('node:assert/strict');
const { launch, openViewer, acceptSession, shutDown, until, sleep, step, dump, startServer } = require('./harness');

const W = 900, H = 600;
const pageHtml = `<body style="margin:0;background:#fff"><canvas id=c width=${W} height=${H} style="display:block"></canvas><script>
const x = c.getContext('2d'); let n = 0;
function draw(off) { x.fillStyle = '#fff'; x.fillRect(0,0,${W},${H}); x.fillStyle = '#111'; x.font = '12px Segoe UI';
  for (let i = 0; i < 42; i++) x.fillText(('Line ' + (i + off) + ' The quick brown fox jumps over the lazy dog 0123456789 {}[]() ').repeat(3), 4, 12 + i * 14); }
draw(0); let run = false; (function f() { if (run) draw(++n); requestAnimationFrame(f); })();
</script>`;

(async () => {
  const server = await startServer({ port: 0, host: '127.0.0.1', stunUrls: [] });
  const apps = [];
  try {
    const [host, guest] = await Promise.all([launch('Host PC', server.port), launch('Guest PC', server.port)]);
    apps.push(host.app, guest.app);
    if (process.env.CODEC) {
      await guest.app.context().addInitScript((codec) => {
        const add = RTCPeerConnection.prototype.addTransceiver;
        RTCPeerConnection.prototype.addTransceiver = function (kind, o) {
          const t = add.call(this, kind, o);
          if (kind === 'video') {
            const all = RTCRtpReceiver.getCapabilities('video').codecs, is = (c) => c.mimeType === `video/${codec}`;
            t.setCodecPreferences([...all.filter(is), ...all.filter((c) => !is(c))]);
          }
          return t;
        };
      }, process.env.CODEC);
    }
    if (process.env.HINT) await host.win.evaluate((h) => { QUALITY.balanced.hint = h; }, process.env.HINT);

    const ref = await host.app.evaluate(async ({ BrowserWindow, screen }, [html, w, h]) => {
      const area = screen.getPrimaryDisplay().bounds;
      const win = new BrowserWindow({ x: area.x + 200, y: area.y + 200, width: w, height: h, frame: false, focusable: false, skipTaskbar: true, resizable: false, alwaysOnTop: true });
      win.setAlwaysOnTop(true, 'screen-saver', 2);
      win.setIgnoreMouseEvents(true);
      globalThis.pattern = win;
      await win.loadURL('data:text/html,' + encodeURIComponent(html));
      return (await win.webContents.capturePage()).toDataURL();
    }, [pageHtml, W, H]);

    const v = await openViewer(guest, host.id);
    await acceptSession(host, v);
    const t0 = Date.now();
    // Mean brightness error per pixel, 0 (identical) to 255.
    const error = () => v.evaluate(async ([url, w, h]) => {
      const s = document.querySelector('#screen');
      const img = new Image(); img.src = url; await img.decode();
      const grab = (src, ...a) => {
        const c = document.createElement('canvas'); c.width = w; c.height = h;
        const g = c.getContext('2d'); g.drawImage(src, ...a); return g.getImageData(0, 0, w, h).data;
      };
      const k = s.videoWidth / 1920; // smaller than 1 if the stream was scaled down
      const a = grab(img, 0, 0, w, h), b = grab(s, 200 * k, 200 * k, w * k, h * k, 0, 0, w, h);
      let sum = 0;
      for (let i = 0; i < a.length; i += 4) sum += Math.abs(a[i + 1] - b[i + 1]);
      return { err: +(sum / (w * h)).toFixed(2), size: `${s.videoWidth}x${s.videoHeight}` };
    }, [ref, W, H]);
    await v.evaluate(() => {
      const img = Image; void img;
    });
    const early = await error();
    console.log(`    first picture after ${Date.now() - t0} ms:`, early);
    await sleep(2500);
    const settled = await error();
    console.log('    after 2.5 s:', settled);

    const frames = () => v.evaluate(async () => {
      let r; (await pc.getStats()).forEach((x) => { if (x.type === 'inbound-rtp' && x.kind === 'video') r = { n: x.framesDecoded, b: x.bytesReceived, t: x.timestamp }; }); return r;
    });
    await host.app.evaluate(() => globalThis.pattern.webContents.executeJavaScript('run = true'));
    await sleep(1500);
    const a = await frames(); await sleep(4000); const b = await frames();
    const fps = ((b.n - a.n) * 1000) / (b.t - a.t), mbps = ((b.b - a.b) * 8) / (b.t - a.t) / 1000;
    const codec = await host.win.evaluate(async () => {
      const c = [...hostSessions.values()][0].pc; let o; const st = await c.getStats();
      st.forEach((x) => { if (x.type === 'outbound-rtp' && x.kind === 'video') o = `${st.get(x.codecId)?.mimeType} ${x.encoderImplementation}`; }); return o;
    });
    const moving = await v.evaluate(() => `${document.querySelector('#screen').videoWidth}x${document.querySelector('#screen').videoHeight}`);
    console.log(`    text changing on every frame: ${fps.toFixed(0)} fps, ${mbps.toFixed(1)} Mbit/s, ${moving}, ${codec}`);
    await host.app.evaluate(() => globalThis.pattern.webContents.executeJavaScript('run = false; draw(0)'));
    const again = await until('picture sharp again', async () => { const e = await error(); return e.err < 3 && e; }, 5000).catch(error);
    console.log('    after motion stops:', again);

    assert.equal(early.size, '1920x1080', 'full resolution from the first moment');
    assert.equal(moving, '1920x1080', 'full resolution during motion');
    assert.ok(settled.err < 3, `text differs from the original by ${settled.err}`);
    assert.ok(again.err < 3, `text stays blurry after motion: ${again.err}`);
    assert.ok(fps > 15, `only ${fps.toFixed(0)} fps`);
    step('the picture is full resolution and small text matches the original');
  } catch (e) {
    console.error('\nFAILED:', e.message);
    process.exitCode = 1;
    if (process.env.DUMP) for (const a of apps) for (const p of a.windows()) console.error(JSON.stringify(await p.evaluate(dump).catch(() => null)));
  } finally {
    await shutDown(apps, server);
    process.exit();
  }
})();
