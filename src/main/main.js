'use strict';
const { app, BrowserWindow, Menu, Tray, clipboard, desktopCapturer, ipcMain, nativeImage, screen, session, shell } = require('electron');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const auth = require('./auth');
const { createSystemInjector } = require('./input');
const { openClipboard, valid: validClip } = require('./clipboard');
const { IncomingFiles } = require('./files');
const { Signaling } = require('./signaling');
const { createUpdates } = require('./updates');
const { startServer } = require('../../server/server');

if (process.env.PEERDESK_PROFILE) app.setPath('userData', path.resolve(process.env.PEERDESK_PROFILE));
// Let two PCs on the same network find each other by IP. Otherwise Chromium hides
// local addresses behind mDNS names, which Windows firewalls often block.
app.commandLine.appendSwitch('disable-features', 'WebRtcHideLocalIpsWithMdns');
app.commandLine.appendSwitch('disable-renderer-backgrounding');

const page = (name) => path.join(__dirname, '..', 'renderer', name);
const icon = path.join(__dirname, '..', '..', 'assets', 'icon.png');
let startHidden = process.argv.includes('--hidden');

let mainWindow, overlay, tray, embeddedServer, injector, files;
let serverError = '';
let quitting = false;
const viewers = new Map(); // webContents id -> { sid, to, win }
const lockout = new auth.Lockout();

// ---------------------------------------------------------------- settings
const settingsFile = () => path.join(app.getPath('userData'), 'settings.json');
const ALL_PERMS = { control: true, clipboard: true, files: true, audio: true };
let settings = {
  deviceName: os.hostname(), serverUrl: '', runServer: false, serverPort: 21900,
  allowIncoming: true, unattended: null, startWithWindows: false, autoUpdate: true, reopenHidden: false, recents: [], identities: {},
};
function loadSettings() {
  try { settings = { ...settings, ...JSON.parse(fs.readFileSync(settingsFile(), 'utf8')) }; }
  catch (e) {
    // Keep a damaged file for inspection instead of silently overwriting it.
    if (e.code !== 'ENOENT') { try { fs.renameSync(settingsFile(), settingsFile() + '.damaged'); } catch {} }
  }
}
function saveSettings() {
  fs.mkdirSync(app.getPath('userData'), { recursive: true });
  fs.writeFileSync(settingsFile() + '.tmp', JSON.stringify(settings, null, 2));
  fs.renameSync(settingsFile() + '.tmp', settingsFile());
}

function normaliseServer(input) {
  let s = String(input || '').trim();
  if (!s) return '';
  s = s.replace(/^http(s?):\/\//i, 'ws$1://');
  const bare = !/^wss?:\/\//i.test(s);
  if (bare) s = `ws://${s}`;
  let u;
  try { u = new URL(s); } catch { throw new Error('That server address is not valid.'); }
  if (bare && !u.port) u.port = '21900';
  return u.href;
}

// ---------------------------------------------------------------- signaling
const signaling = new Signaling({
  get(url) {
    if (!settings.identities[url]) {
      settings.identities[url] = { id: null, token: crypto.randomBytes(32).toString('hex') };
      saveSettings();
    }
    return settings.identities[url];
  },
  set(url, identity) { settings.identities[url] = identity; saveSettings(); },
});
const toMain = (ch, data) => { if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send(ch, data); };
const viewerBySid = (sid) => [...viewers.values()].find((v) => v.sid === sid);

signaling.on('state', () => pushState());
signaling.on('signal', (m) => {
  const v = viewerBySid(m.sid);
  if (v) { if (v.to === m.from) v.win.webContents.send('signal', { data: m.data }); return; }
  if (!settings.allowIncoming && m.data?.kind === 'offer') {
    return signaling.send(m.sid, m.from, { kind: 'bye', reason: 'This device is not accepting connections.' });
  }
  toMain('signal', { sid: m.sid, from: m.from, data: m.data });
});
signaling.on('signal-error', (m) => viewerBySid(m.sid)?.win.webContents.send('signal', { data: { kind: 'error', code: m.code } }));

async function applyServer() {
  if (embeddedServer) { await embeddedServer.close(); embeddedServer = null; }
  serverError = '';
  if (settings.runServer) {
    try {
      embeddedServer = await startServer({
        port: settings.serverPort, host: process.env.PEERDESK_SERVER_HOST, dataFile: path.join(app.getPath('userData'), 'server-devices.json'),
      });
    } catch (e) {
      serverError = e.code === 'EADDRINUSE'
        ? `Port ${settings.serverPort} is already in use by another program.` : e.message;
    }
    signaling.connect(`ws://127.0.0.1:${settings.serverPort}/`);
  } else signaling.connect(settings.serverUrl);
}

// ---------------------------------------------------------------- updates
const updates = createUpdates({
  auto: () => settings.autoUpdate,
  busy: () => !!overlay || viewers.size > 0 || mainWindow.isFocused(),
  onChange: () => pushState(),
  beforeInstall() {
    settings.reopenHidden = !mainWindow.isVisible(); // come back the way we were
    saveSettings();
    quitting = true;
  },
});

// ---------------------------------------------------------------- state for the UI
function lanAddresses() {
  return Object.values(os.networkInterfaces()).flat()
    .filter((a) => a.family === 'IPv4' && !a.internal && !a.address.startsWith('169.254.'))
    .map((a) => a.address);
}
const publicState = () => ({
  id: signaling.id, status: signaling.state, statusDetail: signaling.detail || '',
  deviceName: settings.deviceName, serverUrl: settings.serverUrl, runServer: settings.runServer,
  serverPort: settings.serverPort, serverError, lan: settings.runServer ? lanAddresses() : [],
  allowIncoming: settings.allowIncoming, hasPassword: !!settings.unattended,
  startWithWindows: settings.startWithWindows, recents: settings.recents,
  autoUpdate: settings.autoUpdate, update: updates.state,
  version: app.getVersion(), canBeControlled: !!injector, downloads: files.dir,
});
const pushState = () => toMain('state', publicState());

async function listDisplays() {
  const sources = await desktopCapturer.getSources({ types: ['screen'], thumbnailSize: { width: 0, height: 0 } });
  const primary = screen.getPrimaryDisplay().id;
  return screen.getAllDisplays().map((d, i) => {
    const r = physicalRect(d);
    const src = sources.find((s) => s.display_id === String(d.id)) || (sources.length === 1 ? sources[0] : null);
    return { id: d.id, label: `Screen ${i + 1}`, primary: d.id === primary, width: r.width, height: r.height, sourceId: src?.id };
  }).filter((d) => d.sourceId);
}
function physicalRect(d) {
  if (process.platform === 'win32') return screen.dipToScreenRect(null, d.bounds);
  const s = d.scaleFactor;
  return { x: d.bounds.x * s, y: d.bounds.y * s, width: Math.round(d.bounds.width * s), height: Math.round(d.bounds.height * s) };
}

// ---------------------------------------------------------------- windows
const webPreferences = () => ({
  preload: path.join(__dirname, 'preload.js'), sandbox: true, contextIsolation: true,
  nodeIntegration: false, backgroundThrottling: false, spellcheck: false,
  autoplayPolicy: 'no-user-gesture-required',
});

function createMainWindow() {
  mainWindow = new BrowserWindow({
    width: 940, height: 700, minWidth: 720, minHeight: 540, show: !startHidden, icon,
    title: 'PeerDesk', autoHideMenuBar: true, webPreferences: webPreferences(),
  });
  mainWindow.loadFile(page('index.html'));
  mainWindow.on('close', (e) => {
    if (quitting) return;
    e.preventDefault();
    mainWindow.hide(); // stay reachable from the tray
  });
  // If the page that runs host sessions dies, nobody may keep control of the PC.
  mainWindow.webContents.on('render-process-gone', () => {
    injector?.releaseAll(); hostClipboard = false; updateOverlay([]); updateClipboardWatch();
    if (!quitting) mainWindow.reload();
  });
}
function showMain() { if (mainWindow.isMinimized()) mainWindow.restore(); mainWindow.show(); mainWindow.focus(); }

function openViewer(id) {
  const existing = [...viewers.values()].find((v) => v.to === id);
  if (existing) { existing.win.show(); return existing.win.focus(); }
  const win = new BrowserWindow({
    width: 1280, height: 800, minWidth: 640, minHeight: 420, icon, backgroundColor: '#12161c',
    title: `${formatId(id)} – PeerDesk`, autoHideMenuBar: true, webPreferences: webPreferences(),
  });
  const wcId = win.webContents.id;
  viewers.set(wcId, { sid: crypto.randomUUID(), to: id, win, clipboard: false });
  win.on('page-title-updated', (e) => e.preventDefault());
  win.on('closed', () => {
    const v = viewers.get(wcId);
    signaling.send(v.sid, v.to, { kind: 'bye' });
    viewers.delete(wcId);
    files.abortAll(wcId);
    updateClipboardWatch();
  });
  win.loadFile(page('viewer.html'));
}
const formatId = (id) => id.replace(/(\d{3})(?=\d)/g, '$1 ');

// A small always-on-top bar that is visible for as long as someone is connected.
function updateOverlay(names) {
  if (!names.length) { overlay?.destroy(); overlay = null; return; }
  const text = names.length === 1 ? `${names[0]} is connected to this PC` : `${names.length} people are connected to this PC`;
  if (overlay) return overlay.webContents.send('overlay', text);
  const area = screen.getPrimaryDisplay().workArea;
  overlay = new BrowserWindow({
    width: 420, height: 44, x: Math.round(area.x + (area.width - 420) / 2), y: area.y, show: false,
    frame: false, resizable: false, minimizable: false, maximizable: false, skipTaskbar: true,
    alwaysOnTop: true, focusable: false, title: 'PeerDesk session', webPreferences: webPreferences(),
  });
  const win = overlay;
  win.setAlwaysOnTop(true, 'screen-saver');
  win.on('close', (e) => { if (!quitting) { e.preventDefault(); toMain('stop-all'); } });
  win.webContents.on('did-finish-load', () => { if (win.isDestroyed()) return; win.webContents.send('overlay', text); win.showInactive(); });
  win.loadFile(page('overlay.html'));
}

// ---------------------------------------------------------------- clipboard sync
let clip;
let hostClipboard = false;
let clipTimer = null;
let clipSeq = 0;
function updateClipboardWatch() {
  const wanted = hostClipboard || [...viewers.values()].some((v) => v.clipboard);
  if (wanted && !clipTimer) {
    clipSeq = clip.sequence();
    clipTimer = setInterval(checkClipboard, 150);
  } else if (!wanted && clipTimer) { clearInterval(clipTimer); clipTimer = null; }
}
// Clipboard access is asynchronous; one at a time keeps our own writes from being
// mistaken for something the user copied.
let clipTail = Promise.resolve();
function clipTurn(fn) {
  const result = clipTail.then(fn);
  clipTail = result.catch((e) => console.error('clipboard', e.message));
  return result;
}
let checking = false;
function checkClipboard() {
  if (checking || clip.sequence() === clipSeq) return;
  checking = true;
  clipTurn(sendClipboard).catch(() => {}).finally(() => { checking = false; });
}
async function sendClipboard() {
  const seq = clip.sequence();
  if (seq === clipSeq) return;
  const payload = await clip.read(); // if another program has it open, the next check tries again
  clipSeq = seq;
  if (!payload) return;
  if (hostClipboard) toMain('clipboard', payload);
  for (const v of viewers.values()) if (v.clipboard) { v.clipSeq = seq; v.win.webContents.send('clipboard', payload); }
}

// ---------------------------------------------------------------- IPC
const isMain = (e) => mainWindow && e.sender === mainWindow.webContents;
const viewerOf = (e) => viewers.get(e.sender.id);
const onlyMain = (fn) => (e, ...a) => { if (!isMain(e)) throw new Error('not allowed'); return fn(...a); };

function registerIpc() {
  const { handle, on } = ipcMain;
  const h = handle.bind(ipcMain), o = on.bind(ipcMain);

  h('state', onlyMain(publicState));
  h('settings', onlyMain(async (patch) => {
    if (typeof patch.deviceName === 'string') settings.deviceName = patch.deviceName.trim().slice(0, 60) || os.hostname();
    if (typeof patch.allowIncoming === 'boolean') settings.allowIncoming = patch.allowIncoming;
    if (typeof patch.startWithWindows === 'boolean') {
      settings.startWithWindows = patch.startWithWindows;
      app.setLoginItemSettings({
        openAtLogin: patch.startWithWindows,
        // Portable builds unpack to a temp folder, so point at the original file.
        path: process.env.PORTABLE_EXECUTABLE_FILE || process.execPath,
        args: app.isPackaged ? ['--hidden'] : [app.getAppPath(), '--hidden'],
      });
    }
    if (typeof patch.autoUpdate === 'boolean') settings.autoUpdate = patch.autoUpdate;
    const serverChange = 'serverUrl' in patch || 'runServer' in patch;
    if ('serverUrl' in patch) settings.serverUrl = normaliseServer(patch.serverUrl);
    if (typeof patch.runServer === 'boolean') settings.runServer = patch.runServer;
    saveSettings();
    if (serverChange) await applyServer();
    pushState();
  }));
  h('update-check', onlyMain(() => updates.check()));
  h('update-install', onlyMain(() => updates.install()));
  h('password', onlyMain(async (pw) => {
    settings.unattended = pw === null ? null : await auth.makePassword(pw);
    saveSettings(); pushState();
  }));
  h('connect', onlyMain((raw) => {
    const id = String(raw).replace(/\D/g, '');
    if (!/^[1-9]\d{8}$/.test(id)) throw new Error('An address has 9 digits.');
    if (id === signaling.id) throw new Error('That is this computer’s own address.');
    if (signaling.state !== 'online') throw new Error('Not connected to a server yet.');
    openViewer(id);
  }));
  h('forget', onlyMain((id) => { settings.recents = settings.recents.filter((r) => r.id !== id); saveSettings(); pushState(); }));
  h('copy', onlyMain((text) => clipboard.writeText(String(text))));

  h('ice', () => signaling.freshIce());
  o('signal', (e, m) => {
    const v = viewerOf(e);
    if (v) signaling.send(v.sid, v.to, m.data);
    else if (isMain(e)) signaling.send(m.sid, m.to, m.data);
  });
  h('viewer-info', (e) => {
    const v = viewerOf(e);
    v.sid = crypto.randomUUID(); // a retry is a new session
    return { id: formatId(v.to), name: settings.deviceName };
  });
  o('viewer-connected', (e, name) => {
    const v = viewerOf(e);
    if (!v) return;
    name = String(name).slice(0, 60);
    v.win.setTitle(`${name} – PeerDesk`);
    settings.recents = [{ id: v.to, name, at: Date.now() }, ...settings.recents.filter((r) => r.id !== v.to)].slice(0, 12);
    saveSettings(); pushState();
  });
  h('fullscreen', (e, want) => {
    const w = viewerOf(e)?.win;
    if (w) w.setFullScreen(want ?? !w.isFullScreen());
    return w?.isFullScreen();
  });

  // Authentication. Keys stay in this process.
  h('auth-nonce', () => { const nonce = auth.newNonce(); return { nonce, commit: auth.commit(nonce) }; });
  h('auth-verify-commit', (_e, c, n) => auth.verifyCommit(c, n));
  h('auth-sas', (_e, transcript) => auth.sas(transcript));
  h('auth-salt', onlyMain(() => settings.unattended?.salt || null));
  h('auth-prove', async (_e, password, salt, transcript) => {
    const key = await auth.deriveKey(password, salt);
    return { proof: auth.proof('viewer', key, transcript), expect: auth.proof('host', key, transcript) };
  });
  h('auth-check', onlyMain((from, proof, transcript) => {
    if (!settings.unattended) return { ok: false };
    if (lockout.locked(from)) return { ok: false, locked: true };
    const { key } = settings.unattended;
    if (!auth.safeEqual(proof, auth.proof('viewer', key, transcript))) {
      lockout.fail(from);
      return { ok: false, locked: lockout.locked(from) };
    }
    return { ok: true, proof: auth.proof('host', key, transcript), perms: ALL_PERMS };
  }));

  // Host side
  h('displays', onlyMain(listDisplays));
  let rectCache = { id: null };
  const refresh = () => { rectCache = { id: null }; toMain('displays-changed'); };
  for (const ev of ['display-added', 'display-removed', 'display-metrics-changed']) screen.on(ev, refresh);
  o('input', (e, displayId, ev) => {
    if (!isMain(e) || !injector || !overlay) return; // control only while the session bar is up
    if (rectCache.id !== displayId) {
      const d = screen.getAllDisplays().find((x) => x.id === displayId);
      rectCache = { id: displayId, rect: d && physicalRect(d) };
    }
    injector.handle(ev, rectCache.rect);
  });
  o('release-input', (e) => { if (isMain(e)) injector?.releaseAll(); });
  o('host-sessions', (e, names) => { if (isMain(e)) updateOverlay(names); });
  o('attention', (e) => { if (isMain(e)) { showMain(); mainWindow.flashFrame(true); } });
  o('overlay-stop', (e) => { if (overlay && e.sender === overlay.webContents) toMain('stop-all'); });

  // Clipboard
  o('clipboard-watch', (e, wanted) => {
    const v = viewerOf(e);
    if (v) v.clipboard = !!wanted; else if (isMain(e)) hostClipboard = !!wanted;
    updateClipboardWatch();
  });
  h('clipboard-write', (e, raw) => clipTurn(async () => {
    const v = viewerOf(e);
    const payload = validClip(raw);
    if (!(isMain(e) ? hostClipboard : v?.clipboard) || !payload) return;
    await clip.write(payload);
    clipSeq = clip.sequence(); // do not send it straight back
    if (v) v.clipSeq = clipSeq;
  }));
  // Asked for just before a paste. Covers things copied before the session began.
  h('clipboard-current', (e) => clipTurn(async () => {
    const v = viewerOf(e);
    if (!v?.clipboard || v.clipSeq === clip.sequence()) return null;
    v.clipSeq = clipSeq = clip.sequence();
    return clip.read();
  }));

  // Files
  h('file-begin', (e, name, size) => files.begin(e.sender.id, name, size));
  h('file-write', (e, handle, data) => files.write(e.sender.id, handle, data));
  h('file-end', (e, handle) => files.end(e.sender.id, handle));
  h('file-abort', (e, handle) => files.abort(e.sender.id, handle));
  h('open-downloads', async () => {
    await fs.promises.mkdir(files.dir, { recursive: true });
    return shell.openPath(files.dir);
  });
}

// ---------------------------------------------------------------- start-up
if (!app.requestSingleInstanceLock()) app.quit();
else {
  app.on('second-instance', () => mainWindow && showMain());
  app.on('before-quit', () => { quitting = true; injector?.releaseAll(); });
  app.on('window-all-closed', () => {});
  app.on('web-contents-created', (_e, wc) => {
    // Reloading the same page is fine (that is what Try again does); going elsewhere is not.
    wc.on('will-navigate', (e) => { if (e.url !== wc.getURL()) e.preventDefault(); });
    wc.setWindowOpenHandler(() => ({ action: 'deny' }));
  });
  app.whenReady().then(async () => {
    app.setAppUserModelId('app.peerdesk.desktop');
    Menu.setApplicationMenu(null); // so Ctrl+W, Ctrl+R etc. reach the remote PC
    loadSettings();
    if (settings.reopenHidden) { startHidden = true; settings.reopenHidden = false; saveSettings(); }
    files = new IncomingFiles(process.env.PEERDESK_DOWNLOADS || path.join(app.getPath('downloads'), 'PeerDesk'));
    try { injector = createSystemInjector(); } catch (e) { console.error('Input control unavailable:', e); }
    // Only the main window may capture the screen; viewer windows get full screen and key capture.
    const mayUse = (wc, perm) => (wc && mainWindow && wc === mainWindow.webContents
      ? ['display-capture'] : ['fullscreen', 'keyboardLock']).includes(perm);
    session.defaultSession.setPermissionRequestHandler((wc, perm, cb) => cb(mayUse(wc, perm)));
    session.defaultSession.setPermissionCheckHandler((wc, perm) => mayUse(wc, perm));
    clip = openClipboard();
    registerIpc();
    createMainWindow();
    tray = new Tray(nativeImage.createFromPath(icon).resize({ width: 16, height: 16 }));
    tray.setToolTip('PeerDesk');
    tray.setContextMenu(Menu.buildFromTemplate([
      { label: 'Open PeerDesk', click: showMain },
      { label: 'Disconnect everyone', click: () => toMain('stop-all') },
      { type: 'separator' },
      { label: 'Quit', click: () => app.quit() },
    ]));
    tray.on('click', showMain);
    await applyServer();
    pushState();
    updates.start();
  });
}
