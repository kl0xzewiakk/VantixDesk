'use strict';
// Home window.
let hostState = {};
const formatId = (id) => id.replace(/(\d{3})(?=\d)/g, '$1 ');

function render(s) {
  hostState = s;
  const configured = s.runServer || !!s.serverUrl;
  $('#setup').hidden = configured;
  $('#home').hidden = !configured;
  const words = { online: 'Ready', connecting: 'Connecting…', offline: 'Offline', error: 'Offline', unconfigured: 'Not set up' };
  $('#status').textContent = words[s.status];
  $('#status').dataset.state = s.status;
  $('#my-id').textContent = s.id ? formatId(s.id) : '– – –';
  $('#copy-id').disabled = !s.id;
  $('#my-hint').textContent = s.serverError || s.statusDetail || (!s.id ? 'Connecting to the server…'
    : !s.allowIncoming ? 'Incoming connections are turned off in Settings.'
      : s.canBeControlled ? 'Give this address to someone you trust so they can ask to connect.'
        : 'Others can see this screen, but mouse and keyboard control only works on Windows.');
  $('#lan').hidden = !s.lan.length || !!s.serverError;
  $('#lan').textContent = `Server is running here. On other computers in this network, enter: ${s.lan.join(' or ')}`;
  $('#recents-section').hidden = !configured || !s.recents.length;
  $('#recents').replaceChildren(...s.recents.map((r) => el('div', { class: 'recent' },
    el('button', { class: 'recent-main', onclick: () => connect(r.id) }, el('strong', {}, r.name), el('span', { class: 'muted' }, formatId(r.id))),
    el('button', { class: 'link', 'aria-label': `Forget ${r.name}`, onclick: () => pd.invoke('forget', r.id) }, 'Forget'))));

  const u = s.update;
  $('#update-banner').hidden = u.status !== 'ready';
  $('#update-banner span').textContent = `PeerDesk ${u.version} is ready. It installs by itself when nobody is connected and this window is not in use.`;
  $('#s-update').checked = s.autoUpdate;
  $('#s-update').disabled = $('#s-update-check').disabled = u.status === 'unavailable';
  $('#s-update-status').textContent = {
    unavailable: 'This copy was not installed from a GitHub release, so it can’t update itself.',
    idle: '', checking: 'Checking…', current: 'You have the newest version.', failed: 'Couldn’t check for updates. Trying again later.',
    downloading: `Downloading ${u.version}…`, ready: `Version ${u.version} is ready to install.`,
  }[u.status];

  $('#s-incoming').checked = s.allowIncoming;
  $('#s-startup').checked = s.startWithWindows;
  $('#s-run').checked = s.runServer;
  $('#s-server').disabled = $('#s-server-form button').disabled = s.runServer;
  if (document.activeElement !== $('#s-server')) $('#s-server').value = s.runServer ? '' : s.serverUrl;
  if (document.activeElement !== $('#s-name')) $('#s-name').value = s.deviceName;
  $('#s-password-save').textContent = s.hasPassword ? 'Change password' : 'Set password';
  $('#s-password-clear').hidden = !s.hasPassword;
  if (s.serverError) $('#s-server-error').textContent = s.serverError;
  $('#version').textContent = `PeerDesk ${s.version}. Free software under the MIT licence.`;
}

async function connect(id) {
  $('#connect-error').textContent = '';
  try { await pd.invoke('connect', id); } catch (e) { $('#connect-error').textContent = e.message; }
}
$('#connect').addEventListener('submit', (e) => { e.preventDefault(); connect($('#peer-id').value); });
$('#peer-id').addEventListener('input', (e) => {
  if (e.target.selectionStart !== e.target.value.length) return;
  e.target.value = formatId(e.target.value.replace(/\D/g, '').slice(0, 9));
});
$('#copy-id').addEventListener('click', async () => {
  await pd.invoke('copy', hostState.id);
  $('#copy-id').textContent = 'Copied';
  setTimeout(() => { $('#copy-id').textContent = 'Copy'; }, 1500);
});

$('#setup-host').addEventListener('click', () => pd.invoke('settings', { runServer: true }));
$('#setup-join').addEventListener('submit', (e) => {
  e.preventDefault();
  pd.invoke('settings', { serverUrl: $('#setup-url').value }).catch((err) => { $('#setup-join .error').textContent = err.message; });
});

// ---------------------------------------------------------------- settings
$('#open-settings').addEventListener('click', () => $('#settings').showModal());
$('#s-name').addEventListener('change', (e) => pd.invoke('settings', { deviceName: e.target.value }));
$('#s-incoming').addEventListener('change', (e) => pd.invoke('settings', { allowIncoming: e.target.checked }));
$('#s-startup').addEventListener('change', (e) => pd.invoke('settings', { startWithWindows: e.target.checked }));
$('#s-update').addEventListener('change', (e) => pd.invoke('settings', { autoUpdate: e.target.checked }));
$('#s-update-check').addEventListener('click', () => pd.invoke('update-check'));
$('#update-banner button').addEventListener('click', () => pd.invoke('update-install'));
$('#s-run').addEventListener('change', (e) => { $('#s-server-error').textContent = ''; pd.invoke('settings', { runServer: e.target.checked }); });
$('#s-server-form').addEventListener('submit', (e) => {
  e.preventDefault();
  $('#s-server-error').textContent = '';
  pd.invoke('settings', { serverUrl: $('#s-server').value }).catch((err) => { $('#s-server-error').textContent = err.message; });
});
$('#s-password-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    await pd.invoke('password', $('#s-password').value);
    $('#s-password').value = '';
    $('#s-password-status').textContent = 'Password saved.';
  } catch (err) { $('#s-password-status').textContent = err.message; }
});
$('#s-password-clear').addEventListener('click', async () => {
  await pd.invoke('password', null);
  $('#s-password-status').textContent = 'Password removed.';
});

// ---------------------------------------------------------------- incoming sessions
const PERMS = { control: 'Use mouse and keyboard', clipboard: 'Share copied text and images', files: 'Send files to this computer', audio: 'Hear this computer' };
const cards = new Map();
let pickFor = null;

function permChecks(onchange) {
  const boxes = {};
  const node = el('div', { class: 'perms' }, ...Object.entries(PERMS).map(([k, label]) => {
    boxes[k] = el('input', { type: 'checkbox', checked: true, onchange: () => onchange?.(k, boxes[k].checked) });
    return el('label', { class: 'check' }, boxes[k], ` ${label}`);
  }));
  return { node, values: () => Object.fromEntries(Object.entries(boxes).map(([k, b]) => [k, b.checked])), boxes };
}

function askCard(s) {
  const perms = permChecks();
  return el('section', { class: 'card asking' },
    el('h1', {}, `${s.name} wants to connect`),
    el('p', { class: 'muted' }, `Address ${formatId(s.from)}. Names can be faked, so ask them to read out their code. Accept only if it is:`),
    el('div', { class: 'code' }, groupCode(s.code)), perms.node,
    el('div', { class: 'row' },
      el('button', { class: 'primary', onclick: () => s.control(() => s.accept(perms.values())) }, 'Accept'),
      el('button', { onclick: () => s.end('They declined the connection.') }, 'Decline')));
}
function activeCard(s) {
  const perms = permChecks((k, on) => s.setPerm(k, on));
  for (const k in perms.boxes) perms.boxes[k].checked = s.perms[k];
  const log = el('div', { class: 'chat-log' });
  const transfers = el('div', { class: 'transfers' });
  const text = el('input', { 'aria-label': 'Message', placeholder: 'Write a message', maxLength: 4000 });
  s.onChat = (who, msg, mine) => { addChatLine(log, who, msg, mine); if (!mine) pd.send('attention'); };
  s.onTransfer = transferList(transfers);
  return el('section', { class: 'card active-session' },
    el('div', { class: 'row spread' }, el('h1', {}, `${s.name} is connected`),
      el('button', { class: 'danger', onclick: () => s.end('The other side ended the session.') }, 'Disconnect')),
    perms.node, log,
    el('form', { class: 'row', onsubmit: (e) => { e.preventDefault(); if (text.value.trim()) s.sendChat(text.value.trim()); text.value = ''; } },
      text, el('button', {}, 'Send'),
      el('button', { type: 'button', onclick: () => { pickFor = s; $('#file-picker').click(); } }, 'Send file')),
    transfers);
}
$('#file-picker').addEventListener('change', (e) => { pickFor?.files?.send([...e.target.files]); e.target.value = ''; });

function renderSessions() {
  for (const [sid, c] of cards) if (!hostSessions.has(sid)) { c.node.remove(); cards.delete(sid); }
  for (const s of hostSessions.values()) {
    const c = cards.get(s.sid);
    if (s.state === 'negotiating' || c?.state === s.state) continue;
    c?.node.remove();
    const node = s.state === 'asking' ? askCard(s) : activeCard(s);
    cards.set(s.sid, { state: s.state, node });
    $('#sessions').prepend(node);
  }
}

pd.on('state', render);
pd.invoke('state').then(render);
