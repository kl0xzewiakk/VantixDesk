'use strict';
// Keeps installed copies up to date from this project's GitHub releases.
// The release workflow writes the repository into app-update.yml; copies built by
// hand don't have that file and never look for updates.
const { app } = require('electron');
const fs = require('fs');
const path = require('path');

const FIRST_CHECK = 5e3;
const CHECK_EVERY = 60 * 60e3;

// auto(): is automatic updating on?  busy(): would a restart interrupt someone?
function createUpdates({ auto, busy, onChange, beforeInstall }) {
  const state = { status: 'unavailable', version: null };
  const set = (status, version = state.version) => { Object.assign(state, { status, version }); onChange(); };
  if (!app.isPackaged || !fs.existsSync(path.join(process.resourcesPath, 'app-update.yml'))) {
    return { state, start() {}, check() {}, install() {} };
  }

  const { autoUpdater } = require('electron-updater');
  state.status = 'idle';
  autoUpdater.autoDownload = true;
  autoUpdater.autoInstallOnAppQuit = true;
  autoUpdater.on('checking-for-update', () => set('checking'));
  autoUpdater.on('update-not-available', () => set('current'));
  autoUpdater.on('update-available', (i) => set('downloading', i.version));
  autoUpdater.on('update-downloaded', (i) => set('ready', i.version));
  autoUpdater.on('error', (e) => { console.error('update', e.message); if (state.status !== 'ready') set('failed'); });

  const check = () => {
    if (!['checking', 'downloading', 'ready'].includes(state.status)) autoUpdater.checkForUpdates().catch(() => {});
  };
  const install = () => {
    if (state.status !== 'ready') return;
    beforeInstall();
    autoUpdater.quitAndInstall(true, true); // no questions, start again afterwards
  };
  return {
    state, check, install,
    start() {
      setTimeout(() => { if (auto()) check(); }, FIRST_CHECK);
      setInterval(() => { if (auto()) check(); }, CHECK_EVERY);
      setInterval(() => { if (state.status === 'ready' && auto() && !busy()) install(); }, 5e3);
    },
  };
}

module.exports = { createUpdates };
