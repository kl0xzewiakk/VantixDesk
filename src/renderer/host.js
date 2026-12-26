'use strict';
// The controlled side: one HostSession per connected (or asking) device.

const QUALITY = {
  sharp: { hint: 'detail', bitrate: 40e6, fps: 30 },
  balanced: { hint: 'detail', bitrate: 20e6, fps: 60 },
  fast: { hint: 'detail', bitrate: 3e6, fps: 15 },
};
// WebRTC assumes a 0.3 Mbit/s link until it has measured it, which makes the first
// seconds unreadable. Start higher; it still slows down by itself if that is too much.
const START_KBPS = 8000;
function withStartBitrate(desc) {
  const sections = desc.sdp.split(/(?=^m=)/m).map((s) => {
    if (!s.startsWith('m=video')) return s;
    for (const [, pt] of [...s.matchAll(/^a=rtpmap:(\d+) (?:VP8|VP9|H264|AV1)\//gim)]) {
      const extra = `x-google-start-bitrate=${START_KBPS}`;
      const fmtp = new RegExp(`^(a=fmtp:${pt} [^\\r\\n]*)`, 'm');
      s = fmtp.test(s) ? s.replace(fmtp, `$1;${extra}`)
        : s.replace(new RegExp(`^(a=rtpmap:${pt} [^\\r\\n]*\\r\\n)`, 'm'), `$1a=fmtp:${pt} ${extra}\r\n`);
    }
    return s;
  });
  return { type: desc.type, sdp: sections.join('') };
}
const MAX_WAITING = 3;
const hostSessions = new Map();

class HostSession {
  constructor(sid, from) {
    this.sid = sid;
    this.from = from;
    this.name = from;
    this.state = 'negotiating'; // -> asking -> active -> ended
    this.perms = { control: false, clipboard: false, files: false, audio: false };
    this.quality = 'balanced';
    this.wantAudio = false;
    this.signals = serial((e) => this.end(`Connection failed: ${e.message}`));
    this.control = serial((e) => this.end(`Connection failed: ${e.message}`));
    this.media = serial((e) => this.captureFailed(e));
    this.timeout = setTimeout(() => this.end('No answer.'), 90e3);
  }

  signal(data) { pd.send('signal', { sid: this.sid, to: this.from, data }); }

  onSignal(data) {
    this.signals(async () => {
      if (this.state === 'ended') return;
      if (data.kind === 'offer') await this.onOffer(data.desc);
      else if (data.kind === 'candidate') await this.pc?.addIceCandidate(data.candidate);
      else if (data.kind === 'bye') this.end('They disconnected.', false);
    });
  }

  async onOffer(desc) {
    if (this.pc) {
      // Only a restart of the same encrypted connection is allowed.
      if (fingerprint(desc) !== fingerprint(this.pc.remoteDescription)) throw new Error('identity changed');
    } else {
      this.pc = new RTCPeerConnection({ iceServers: await pd.invoke('ice') });
      this.pc.onicecandidate = (e) => { if (e.candidate) this.signal({ kind: 'candidate', candidate: e.candidate.toJSON() }); };
      this.pc.onconnectionstatechange = () => this.onConnectionState();
      this.pc.ondatachannel = (e) => this.onChannel(e.channel);
    }
    await this.pc.setRemoteDescription(withStartBitrate(desc));
    // Senders are set up now but stay empty until the session is accepted.
    for (const t of this.pc.getTransceivers()) t.direction = 'sendonly';
    await this.pc.setLocalDescription(await this.pc.createAnswer());
    this.signal({ kind: 'answer', desc: this.pc.localDescription.toJSON() });
  }

  onConnectionState() {
    const s = this.pc.connectionState;
    clearTimeout(this.lost);
    if (s === 'connected') return;
    pd.send('release-input');
    if (s === 'disconnected' || s === 'failed') this.lost = setTimeout(() => this.end('Connection lost.'), 20e3);
    else if (s === 'closed') this.end('Connection closed.');
  }

  onChannel(ch) {
    if (ch.label === 'ctrl') {
      this.ctrl = ch;
      ch.onmessage = (e) => { const m = parseJson(e.data); if (m) this.control(() => this.onControl(m)); };
      ch.onclose = () => this.end('They disconnected.', false);
    } else if (ch.label === 'input') {
      ch.onmessage = (e) => {
        if (this.state !== 'active' || !this.perms.control || !this.display) return;
        const m = parseJson(e.data);
        if (m) pd.send('input', this.display.id, m);
      };
    } else if (ch.label === 'clipboard') {
      this.clip = new ClipboardChannel(ch, { allowed: () => this.state === 'active' && this.perms.clipboard });
    } else if (ch.label === 'files') {
      this.files = new FileTransfer(ch, {
        approve: async () => this.state === 'active' && this.perms.files,
        onUpdate: (item) => this.onTransfer?.(item),
      });
    }
  }

  async onControl(m) {
    if (this.state === 'negotiating') {
      if (m.t === 'hello' && !this.commit) {
        if (m.v !== PROTOCOL) return this.end('The two PeerDesk versions are not compatible.');
        this.commit = String(m.commit);
        this.name = String(m.name || '').trim().slice(0, 60) || this.from;
        this.nonce = (await pd.invoke('auth-nonce')).nonce;
        this.salt = await pd.invoke('auth-salt');
        sendJson(this.ctrl, { t: 'challenge', nonce: this.nonce, salt: this.salt });
      } else if (m.t === 'reveal' && this.commit && !this.transcript) {
        const nonce = String(m.nonce);
        if (!(await pd.invoke('auth-verify-commit', this.commit, nonce))) throw new Error('verification failed');
        this.transcript = makeTranscript(this.pc.remoteDescription, this.pc.localDescription, nonce, this.nonce);
        this.code = await pd.invoke('auth-sas', this.transcript);
        this.state = 'asking';
        pd.send('attention');
        renderSessions();
      }
      return;
    }
    if (this.state === 'asking') {
      if (m.t === 'password') {
        const r = await pd.invoke('auth-check', this.from, String(m.proof), this.transcript);
        if (r.ok) await this.accept(r.perms, r.proof);
        else sendJson(this.ctrl, { t: 'password-wrong', locked: !!r.locked });
      }
      return;
    }
    if (this.state !== 'active') return;
    if (m.t === 'display') {
      const d = this.displays.find((x) => x.id === m.id);
      if (d) { this.display = d; pd.send('release-input'); this.capture(); }
    } else if (m.t === 'quality' && Object.hasOwn(QUALITY, m.q)) { this.quality = m.q; this.media(() => this.applyQuality()); }
    else if (m.t === 'audio') { this.wantAudio = !!m.on; this.capture(); }
    else if (m.t === 'release') pd.send('release-input');
    else if (m.t === 'chat') this.onChat?.(this.name, String(m.text).slice(0, 4000), false);
  }

  async accept(perms, proof) {
    if (this.state !== 'asking') return;
    this.state = 'active';
    clearTimeout(this.timeout);
    this.perms = { ...perms };
    sessionsChanged(); // shows the on-screen bar before any picture is sent
    await this.loadDisplays();
    sendJson(this.ctrl, {
      t: 'accepted', proof, name: hostState.deviceName, perms: this.perms,
      displays: this.publicDisplays(), display: this.display.id, canControl: hostState.canBeControlled,
    });
    this.capture();
  }

  async loadDisplays() {
    this.displays = await pd.invoke('displays');
    if (!this.displays.length) throw new Error('no screen available to share');
    this.display = this.displays.find((d) => d.id === this.display?.id)
      || this.displays.find((d) => d.primary) || this.displays[0];
  }
  publicDisplays() { return this.displays.map(({ id, label, primary, width, height }) => ({ id, label, primary, width, height })); }

  async displaysChanged() {
    if (this.state !== 'active') return;
    await this.loadDisplays();
    sendJson(this.ctrl, { t: 'displays', displays: this.publicDisplays(), display: this.display.id });
    this.capture();
  }

  capture() { this.media(() => this.startCapture()); }

  async startCapture() {
    if (this.state !== 'active') return;
    const audio = this.wantAudio && this.perms.audio;
    const d = this.display;
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: audio ? { mandatory: { chromeMediaSource: 'desktop' } } : false,
      video: { mandatory: {
        chromeMediaSource: 'desktop', chromeMediaSourceId: d.sourceId,
        maxWidth: d.width, maxHeight: d.height, maxFrameRate: 60,
      } },
    });
    if (this.state !== 'active') return stream.getTracks().forEach((t) => t.stop());
    const old = this.stream;
    this.stream = stream;
    const [videoT, audioT] = ['video', 'audio'].map((k) => this.pc.getTransceivers().find((t) => t.receiver.track.kind === k));
    await videoT.sender.replaceTrack(stream.getVideoTracks()[0]);
    await audioT?.sender.replaceTrack(stream.getAudioTracks()[0] || null);
    old?.getTracks().forEach((t) => t.stop());
    this.captureRetried = false;
    stream.getVideoTracks()[0].onended = () => { if (this.stream === stream) this.captureFailed(new Error('screen capture stopped')); };
    await this.applyQuality();
  }
  captureFailed(e) {
    if (this.state !== 'active') return;
    console.error('capture', e);
    if (this.captureRetried) return this.end('The screen can’t be captured right now.');
    this.captureRetried = true;
    setTimeout(() => this.displaysChanged().catch((err) => this.end(err.message)), 1500);
  }

  async applyQuality() {
    const sender = this.pc.getTransceivers().find((t) => t.receiver.track.kind === 'video').sender;
    if (!sender.track) return;
    const q = QUALITY[this.quality];
    sender.track.contentHint = q.hint;
    const p = sender.getParameters();
    if (!p.encodings?.length) return;
    p.degradationPreference = 'maintain-resolution'; // a lower resolution makes text unreadable
    Object.assign(p.encodings[0], { maxBitrate: q.bitrate, maxFramerate: q.fps });
    await sender.setParameters(p);
  }

  setPerm(name, on) {
    this.perms[name] = on;
    if (name === 'control' && !on) pd.send('release-input');
    if (name === 'audio') this.capture();
    sendJson(this.ctrl, { t: 'perms', perms: this.perms });
    sessionsChanged();
  }
  sendChat(text) { sendJson(this.ctrl, { t: 'chat', text }); this.onChat?.('You', text, true); }

  end(reason, tell = true) {
    if (this.state === 'ended') return;
    this.state = 'ended';
    clearTimeout(this.timeout);
    clearTimeout(this.lost);
    pd.send('release-input');
    if (tell) {
      sendJson(this.ctrl, { t: 'bye', reason });
      this.signal({ kind: 'bye', reason });
    }
    this.stream?.getTracks().forEach((t) => t.stop());
    this.files?.close();
    const pc = this.pc;
    if (pc) { pc.onconnectionstatechange = null; setTimeout(() => pc.close(), 300); } // let "bye" leave first
    hostSessions.delete(this.sid);
    sessionsChanged();
  }
}

function sessionsChanged() {
  const active = [...hostSessions.values()].filter((s) => s.state === 'active');
  pd.send('host-sessions', active.map((s) => s.name));
  pd.send('clipboard-watch', active.some((s) => s.perms.clipboard));
  renderSessions();
}

pd.on('signal', ({ sid, from, data }) => {
  let s = hostSessions.get(sid);
  if (s) { if (s.from === from) s.onSignal(data); return; }
  if (data.kind !== 'offer') return;
  if ([...hostSessions.values()].filter((x) => x.state !== 'active').length >= MAX_WAITING) {
    return pd.send('signal', { sid, to: from, data: { kind: 'bye', reason: 'That device is busy. Try again in a minute.' } });
  }
  s = new HostSession(sid, from);
  hostSessions.set(sid, s);
  s.onSignal(data);
});
pd.on('clipboard', (payload) => {
  for (const s of hostSessions.values()) if (s.state === 'active' && s.perms.clipboard) s.clip?.send(payload);
});
pd.on('displays-changed', () => { for (const s of hostSessions.values()) s.displaysChanged().catch((e) => s.end(e.message)); });
pd.on('stop-all', () => { for (const s of [...hostSessions.values()]) s.end('The other side ended the session.'); });
