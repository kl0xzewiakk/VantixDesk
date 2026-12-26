'use strict';
const { contextBridge, ipcRenderer } = require('electron');

const INVOKE = new Set([
  'state', 'settings', 'update-check', 'update-install', 'password', 'connect', 'forget', 'copy', 'ice', 'viewer-info', 'fullscreen',
  'auth-nonce', 'auth-verify-commit', 'auth-sas', 'auth-salt', 'auth-prove', 'auth-check',
  'clipboard-write', 'clipboard-current', 'displays', 'file-begin', 'file-write', 'file-end', 'file-abort', 'open-downloads',
]);
const SEND = new Set([
  'signal', 'viewer-connected', 'input', 'release-input', 'host-sessions', 'attention',
  'overlay-stop', 'clipboard-watch',
]);
const RECEIVE = new Set(['state', 'signal', 'clipboard', 'displays-changed', 'stop-all', 'overlay']);

const check = (set, ch) => { if (!set.has(ch)) throw new Error(`Unknown channel ${ch}`); };

contextBridge.exposeInMainWorld('pd', {
  invoke: async (ch, ...args) => {
    check(INVOKE, ch);
    try { return await ipcRenderer.invoke(ch, ...args); }
    catch (e) { throw new Error(e.message.replace(/^Error invoking remote method '[^']*': (\w*Error: )?/, '')); }
  },
  send: (ch, ...args) => { check(SEND, ch); ipcRenderer.send(ch, ...args); },
  on: (ch, fn) => { check(RECEIVE, ch); ipcRenderer.on(ch, (_e, ...args) => fn(...args)); },
});
