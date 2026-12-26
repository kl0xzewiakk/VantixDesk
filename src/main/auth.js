'use strict';
// Session authentication.
//
// Both devices exchange nonces over the already-encrypted data channel, with the
// viewer committing to its nonce before it sees the host's. A 6-digit code is
// derived from the nonces and both DTLS fingerprints. If the rendezvous server
// tried to sit in the middle, the fingerprints (and so the codes) would differ,
// and the commitment stops it from searching for a pair of codes that match.
const crypto = require('crypto');

const SCRYPT = { N: 32768, r: 8, p: 1, maxmem: 64 * 1024 * 1024 };
const MIN_PASSWORD = 10;

const newNonce = () => crypto.randomBytes(32).toString('hex');
const commit = (nonce) => crypto.createHash('sha256').update(`peerdesk-commit|${nonce}`).digest('hex');

function safeEqual(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string') return false;
  const x = Buffer.from(a), y = Buffer.from(b);
  return x.length === y.length && crypto.timingSafeEqual(x, y);
}

const verifyCommit = (commitment, nonce) => safeEqual(commitment, commit(nonce));

function sas(transcript) {
  const n = crypto.createHash('sha256').update(`peerdesk-sas|${transcript}`).digest().readBigUInt64BE(0);
  return String(n % 1000000n).padStart(6, '0');
}

const deriveKey = (password, salt) => new Promise((resolve, reject) => {
  crypto.scrypt(password.normalize('NFKC'), Buffer.from(salt, 'hex'), 32, SCRYPT,
    (err, key) => (err ? reject(err) : resolve(key.toString('hex'))));
});

async function makePassword(password) {
  if (typeof password !== 'string' || password.length < MIN_PASSWORD) {
    throw new Error(`Use at least ${MIN_PASSWORD} characters.`);
  }
  const salt = crypto.randomBytes(16).toString('hex');
  return { salt, key: await deriveKey(password, salt) };
}

const proof = (role, key, transcript) =>
  crypto.createHmac('sha256', Buffer.from(key, 'hex')).update(`peerdesk-${role}|${transcript}`).digest('hex');

// Slows down password guessing, per calling address and overall.
class Lockout {
  constructor({ perCaller = 5, total = 30, windowMs = 10 * 60e3, now = Date.now } = {}) {
    Object.assign(this, { perCaller, total, windowMs, now, failures: [] });
  }
  locked(caller) {
    const since = this.now() - this.windowMs;
    this.failures = this.failures.filter((f) => f.at > since);
    return this.failures.length >= this.total
      || this.failures.filter((f) => f.caller === caller).length >= this.perCaller;
  }
  fail(caller) { this.failures.push({ caller, at: this.now() }); }
}

module.exports = { MIN_PASSWORD, newNonce, commit, verifyCommit, sas, deriveKey, makePassword, proof, safeEqual, Lockout };
