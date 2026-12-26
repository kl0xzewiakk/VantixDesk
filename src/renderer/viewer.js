'use strict';
// The controlling side: one window per remote PC.
const video = $('#screen');
let pc, ctrl, input, files, clip, me, my, transcript, salt, expectProof;
let accepted = false, ended = false, canControl = false;
let perms = {}, zoom = 'fit', audioOn = false, restarted = false, lostTimer;

const signal = (data) => pd.send('signal', { data });
const signals = serial((e) => end(`Connection failed: ${e.message}`));
const control = serial((e) => end(`Connection failed: ${e.message}`));

// ---------------------------------------------------------------- connecting
function status(title, detail = '') {
  $('#status-title').textContent = title;
  $('#status-detail').textContent = detail;
}

async function start() {
  me = await pd.invoke('viewer-info');
  $('#peer').textContent = me.id;
  status(`Connecting to ${me.id}`);
  my = await pd.invoke('auth-nonce');
  pc = new RTCPeerConnection({ iceServers: await pd.invoke('ice') });
  const picture = pc.addTransceiver('video', { direction: 'recvonly' });
  // Graphics cards encode H.264 themselves: sharper and smoother for far less data.
  const codecs = RTCRtpReceiver.getCapabilities('video').codecs;
  const h264 = (c) => c.mimeType === 'video/H264';
  picture.setCodecPreferences([...codecs.filter(h264), ...codecs.filter((c) => !h264(c))]);
  pc.addTransceiver('audio', { direction: 'recvonly' });
  const stream = new MediaStream();
  pc.ontrack = (e) => {
    stream.addTrack(e.track);
    if (e.track.kind === 'video') e.receiver.jitterBufferTarget = 0; // lowest delay
    video.srcObject = stream;
  };
  pc.onicecandidate = (e) => { if (e.candidate) signal({ kind: 'candidate', candidate: e.candidate.toJSON() }); };
  pc.onconnectionstatechange = onConnectionState;

  ctrl = pc.createDataChannel('ctrl');
  input = pc.createDataChannel('input');
  clip = new ClipboardChannel(pc.createDataChannel('clipboard'), { allowed: () => accepted && perms.clipboard });
  files = new FileTransfer(pc.createDataChannel('files'), { approve: approveFile, onUpdate: onTransfer });
  ctrl.onopen = () => sendJson(ctrl, { t: 'hello', v: PROTOCOL, name: me.name, commit: my.commit });
  ctrl.onmessage = (e) => { const m = parseJson(e.data); if (m) control(() => onControl(m)); };
  ctrl.onclose = () => end('The connection was closed.');

  await pc.setLocalDescription(await pc.createOffer());
  signal({ kind: 'offer', desc: pc.localDescription.toJSON() });
  setTimeout(() => {
    if (ctrl.readyState !== 'open') end('Couldn’t reach that computer. If both are online, their networks may be blocking direct connections; a TURN relay fixes that (see the README).');
  }, 30e3);
}

pd.on('signal', ({ data }) => signals(async () => {
  if (ended) return;
  if (data.kind === 'answer') {
    if (pc.remoteDescription && fingerprint(data.desc) !== fingerprint(pc.remoteDescription)) throw new Error('identity changed');
    await pc.setRemoteDescription(data.desc);
  } else if (data.kind === 'candidate') await pc.addIceCandidate(data.candidate);
  else if (data.kind === 'bye') end(data.reason || 'The other side ended the session.');
  else if (data.kind === 'error') {
    end(data.code === 'offline' ? 'That computer is offline, or the address is wrong.' : 'Too many attempts. Wait a minute and try again.');
  }
}));

async function onConnectionState() {
  const s = pc.connectionState;
  clearTimeout(lostTimer);
  $('#reconnecting').hidden = !(accepted && (s === 'disconnected' || s === 'failed'));
  if (s === 'connected') { restarted = false; return; }
  if (s === 'disconnected' || s === 'failed') {
    if (accepted && !restarted) {
      restarted = true;
      await pc.setLocalDescription(await pc.createOffer({ iceRestart: true }));
      signal({ kind: 'offer', desc: pc.localDescription.toJSON() });
    }
    lostTimer = setTimeout(() => end('The connection was lost.'), 20e3);
  }
}

async function onControl(m) {
  if (m.t === 'challenge' && !transcript) {
    const hostNonce = String(m.nonce);
    salt = typeof m.salt === 'string' && /^[0-9a-f]{32}$/.test(m.salt) ? m.salt : null;
    transcript = makeTranscript(pc.localDescription, pc.remoteDescription, my.nonce, hostNonce);
    sendJson(ctrl, { t: 'reveal', nonce: my.nonce });
    $('#code').textContent = groupCode(await pd.invoke('auth-sas', transcript));
    $('#verify').hidden = false;
    $('#password-form').hidden = !salt;
    status('Waiting for them to accept', 'Check that both screens show the same code.');
    if (salt) $('#password').focus();
  } else if (m.t === 'password-wrong') {
    expectProof = null; // from here on, only a person accepting on the other side counts
    $('#password-form button').disabled = m.locked;
    $('#password-error').textContent = m.locked ? 'Too many wrong passwords. Wait 10 minutes, or ask them to accept.' : 'Wrong password.';
    $('#password').select();
  } else if (m.t === 'accepted' && transcript && !accepted) {
    // After a password sign-in the other side must prove that it knows it too.
    if (expectProof && m.proof !== expectProof) throw new Error('the other computer could not prove its identity');
    accepted = true;
    canControl = !!m.canControl;
    me.peer = String(m.name || me.id).slice(0, 60);
    $('#peer').textContent = me.peer;
    pd.send('viewer-connected', me.peer);
    document.body.classList.add('live');
    setPerms(m.perms);
    setDisplays(m);
    video.play().catch(() => {});
    setInterval(updateStats, 1000);
    $('#stage').focus();
  } else if (m.t === 'bye') end(m.reason);
  else if (!accepted) return;
  else if (m.t === 'perms') setPerms(m.perms);
  else if (m.t === 'displays') setDisplays(m);
  else if (m.t === 'chat') {
    addChatLine($('#chat-log'), me.peer, String(m.text).slice(0, 4000), false);
    if ($('#side').hidden) togglePanel(true);
  }
}

$('#password-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const button = $('#password-form button');
  $('#password-error').textContent = '';
  button.disabled = true;
  try {
    const r = await pd.invoke('auth-prove', $('#password').value, salt, transcript);
    expectProof = r.expect;
    sendJson(ctrl, { t: 'password', proof: r.proof });
  } finally { button.disabled = false; }
});

function end(reason) {
  if (ended) return;
  ended = true;
  clearTimeout(lostTimer);
  if (document.fullscreenElement) document.exitFullscreen();
  files?.close();
  pc?.close();
  pd.send('clipboard-watch', false);
  document.body.classList.remove('live');
  $('#side').hidden = $('#reconnecting').hidden = true;
  $('#verify').hidden = true;
  status(accepted ? 'Session ended' : 'Couldn’t connect', reason || '');
  $('#end-actions').hidden = false;
  $('#spinner').hidden = true;
}

// ---------------------------------------------------------------- toolbar
function setPerms(p) {
  perms = { control: !!p?.control, clipboard: !!p?.clipboard, files: !!p?.files, audio: !!p?.audio };
  const can = perms.control && canControl;
  $('#view-only').hidden = can;
  $('#stage').classList.toggle('controlling', can);
  $('#keys').disabled = !can;
  $('#send-file').disabled = !perms.files;
  $('#audio').disabled = !perms.audio;
  pd.send('clipboard-watch', perms.clipboard);
}
function setDisplays({ displays, display }) {
  const sel = $('#display');
  sel.replaceChildren(...displays.map((d) => el('option', { value: String(d.id) }, `${d.label} (${d.width}×${d.height})`)));
  sel.value = String(display);
  sel.hidden = displays.length < 2;
}
function layout() {
  const stage = $('#stage');
  video.classList.toggle('actual', zoom === 'actual');
  // One remote pixel per physical pixel on this screen.
  video.style.width = zoom === 'actual' ? `${video.videoWidth / devicePixelRatio}px` : '';
  video.style.height = zoom === 'actual' ? `${video.videoHeight / devicePixelRatio}px` : '';
  stage.classList.toggle('scrolls', zoom === 'actual');
}
video.addEventListener('resize', layout);
const refocus = () => $('#stage').focus();
$('#display').addEventListener('change', (e) => { sendJson(ctrl, { t: 'display', id: Number(e.target.value) }); refocus(); });
$('#quality').addEventListener('change', (e) => { sendJson(ctrl, { t: 'quality', q: e.target.value }); refocus(); });
$('#zoom').addEventListener('click', () => {
  zoom = zoom === 'fit' ? 'actual' : 'fit';
  $('#zoom').textContent = zoom === 'fit' ? 'Actual size' : 'Fit to window';
  layout(); refocus();
});
$('#audio').addEventListener('click', () => {
  audioOn = !audioOn;
  sendJson(ctrl, { t: 'audio', on: audioOn });
  $('#audio').textContent = audioOn ? 'Mute sound' : 'Hear sound';
  refocus();
});
$('#fullscreen').addEventListener('click', async () => {
  if (document.fullscreenElement) return document.exitFullscreen();
  await document.documentElement.requestFullscreen();
  // In full screen, Windows key, Alt+Tab and Esc go to the remote PC.
  await navigator.keyboard?.lock().catch(() => {});
  refocus();
});
document.addEventListener('fullscreenchange', () => {
  const full = !!document.fullscreenElement;
  document.body.classList.toggle('full', full);
  $('#fullscreen').textContent = full ? 'Exit full screen' : 'Full screen';
  if (!full) navigator.keyboard?.unlock();
});
const COMBOS = {
  win: ['MetaLeft'], alttab: ['AltLeft', 'Tab'], altf4: ['AltLeft', 'F4'],
  taskmgr: ['ControlLeft', 'ShiftLeft', 'Escape'], desktop: ['MetaLeft', 'KeyD'], winr: ['MetaLeft', 'KeyR'],
};
$('#keys').addEventListener('change', (e) => {
  const codes = COMBOS[e.target.value];
  e.target.value = '';
  if (codes) {
    for (const code of codes) sendInput({ k: 'key', code, down: true });
    for (const code of [...codes].reverse()) sendInput({ k: 'key', code, down: false });
  }
  refocus();
});
$('#disconnect').addEventListener('click', () => { sendJson(ctrl, { t: 'bye' }); window.close(); });
$('#close').addEventListener('click', () => window.close());
$('#retry').addEventListener('click', () => location.reload());

let last = { bytes: 0, at: 0 };
async function updateStats() {
  if (ended) return;
  const r = await pc.getStats();
  let v, pair, local, remote;
  r.forEach((s) => {
    if (s.type === 'inbound-rtp' && s.kind === 'video') v = s;
    if (s.type === 'transport' && s.selectedCandidatePairId) pair = r.get(s.selectedCandidatePairId);
  });
  if (!v || !pair) return;
  local = r.get(pair.localCandidateId); remote = r.get(pair.remoteCandidateId);
  const mbps = last.at ? ((v.bytesReceived - last.bytes) * 8) / (v.timestamp - last.at) / 1000 : 0;
  last = { bytes: v.bytesReceived, at: v.timestamp };
  const relayed = local?.candidateType === 'relay' || remote?.candidateType === 'relay';
  $('#stats').textContent = [
    relayed ? 'Relayed' : 'Direct', `${Math.round((pair.currentRoundTripTime || 0) * 1000)} ms`,
    `${Math.round(v.framesPerSecond || 0)} fps`, `${mbps.toFixed(1)} Mbit/s`,
  ].join(' · ');
}

// ---------------------------------------------------------------- mouse and keyboard
const live = () => accepted && !ended && perms.control && canControl;
let held = null; // input waiting for the clipboard to arrive first
const sendInput = (ev) => { if (live()) { if (held) held.push(ev); else sendJson(input, ev); } };

// Copying and pasting quickly must not paste the previous contents.
async function pasteAfterSync() {
  if (held || !perms.clipboard) return;
  held = [];
  try {
    const payload = await pd.invoke('clipboard-current');
    if (payload) clip.send(payload);
    await clip.run(() => {}); // everything sent so far has arrived
  } finally {
    const queue = held;
    held = null;
    for (const ev of queue) sendInput(ev);
  }
}

function position(e) {
  const r = video.getBoundingClientRect();
  if (!video.videoWidth) return null;
  const s = Math.min(r.width / video.videoWidth, r.height / video.videoHeight);
  const w = video.videoWidth * s, h = video.videoHeight * s;
  const x = (e.clientX - r.left - (r.width - w) / 2) / w;
  const y = (e.clientY - r.top - (r.height - h) / 2) / h;
  return { x, y, inside: x >= 0 && x <= 1 && y >= 0 && y <= 1 };
}
const stage = $('#stage');
let move = null;
const pressed = new Set();
function flushMove() {
  if (move) sendInput({ k: 'move', x: move.x, y: move.y });
  move = null;
}
stage.addEventListener('pointermove', (e) => {
  const p = position(e);
  if (!p || (!p.inside && !e.buttons)) return;
  if (!move) setTimeout(flushMove, 8); // at most ~120 positions a second
  move = p;
});
stage.addEventListener('mousedown', (e) => {
  const p = position(e);
  stage.focus();
  e.preventDefault();
  if (!p?.inside) return;
  move = null;
  pressed.add(e.button);
  sendInput({ k: 'button', b: e.button, down: true, x: p.x, y: p.y });
});
window.addEventListener('mouseup', (e) => {
  if (!pressed.delete(e.button)) return;
  const p = position(e);
  move = null;
  e.preventDefault();
  sendInput({ k: 'button', b: e.button, down: false, x: p.x, y: p.y });
});
stage.addEventListener('pointerdown', (e) => stage.setPointerCapture(e.pointerId));
stage.addEventListener('contextmenu', (e) => e.preventDefault());
stage.addEventListener('wheel', (e) => {
  if (!live()) return;
  if (zoom === 'actual' && e.altKey) return; // Alt+wheel scrolls the view itself
  e.preventDefault();
  const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1;
  sendInput({ k: 'wheel', dx: e.deltaX * unit * 1.2, dy: e.deltaY * unit * 1.2 });
}, { passive: false });
for (const type of ['keydown', 'keyup']) {
  // Listen on the whole window, so typing works wherever you last clicked. Only
  // the chat box, the password box and the menus keep their own keys.
  window.addEventListener(type, (e) => {
    if (!live() || !e.code || e.target.closest?.('input, textarea, select')) return;
    e.preventDefault();
    e.stopPropagation();
    const paste = (e.code === 'KeyV' && e.ctrlKey) || (e.code === 'Insert' && e.shiftKey);
    if (type === 'keydown' && paste && !e.repeat) pasteAfterSync();
    // Windows reports PrintScreen only on release.
    if (e.code === 'PrintScreen' && type === 'keyup') sendInput({ k: 'key', code: e.code, down: true });
    sendInput({ k: 'key', code: e.code, down: type === 'keydown' });
  }, true);
}
// Keys released while this window is not focused would otherwise stay held remotely.
const release = () => { pressed.clear(); move = null; if (held) held = []; if (accepted) sendJson(ctrl, { t: 'release' }); };
stage.addEventListener('blur', release);
window.addEventListener('blur', release);

// ---------------------------------------------------------------- clipboard, files, chat
pd.on('clipboard', (payload) => { if (accepted && perms.clipboard) clip.send(payload); });

function togglePanel(open = $('#side').hidden) { $('#side').hidden = !open; }
$('#panel').addEventListener('click', () => { togglePanel(); if (!$('#side').hidden) $('#chat-input').focus(); else refocus(); });

const showTransfer = transferList($('#transfers'));
function onTransfer(item) { showTransfer(item); if (item.state === 'waiting') togglePanel(true); }
function approveFile(name, size) {
  togglePanel(true);
  return new Promise((resolve) => {
    const answer = (ok) => { card.remove(); resolve(ok); };
    const card = el('div', { class: 'ask' },
      el('p', {}, `${me.peer} wants to send you “${name}” (${formatBytes(size)}).`),
      el('div', { class: 'row' },
        el('button', { class: 'primary', onclick: () => answer(true) }, 'Save file'),
        el('button', { onclick: () => answer(false) }, 'Decline')));
    $('#transfers').prepend(card);
  });
}
$('#send-file').addEventListener('click', () => $('#file-picker').click());
$('#file-picker').addEventListener('change', (e) => { files.send([...e.target.files]); e.target.value = ''; });
document.addEventListener('dragover', (e) => { e.preventDefault(); e.dataTransfer.dropEffect = accepted && perms.files ? 'copy' : 'none'; });
document.addEventListener('drop', (e) => {
  e.preventDefault();
  if (!accepted || !perms.files) return;
  const dropped = [...e.dataTransfer.items].filter((i) => i.kind === 'file');
  const folders = dropped.filter((i) => i.webkitGetAsEntry()?.isDirectory).length;
  files.send(dropped.filter((i) => !i.webkitGetAsEntry()?.isDirectory).map((i) => i.getAsFile()));
  if (folders) { togglePanel(true); addChatLine($('#chat-log'), 'PeerDesk', 'Folders can’t be sent. Zip them first.', false); }
});
$('#open-downloads').addEventListener('click', () => pd.invoke('open-downloads'));
$('#chat-form').addEventListener('submit', (e) => {
  e.preventDefault();
  const text = $('#chat-input').value.trim();
  if (!text || !accepted) return;
  sendJson(ctrl, { t: 'chat', text });
  addChatLine($('#chat-log'), 'You', text, true);
  $('#chat-input').value = '';
});

start().catch((e) => end(e.message));
