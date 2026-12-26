'use strict';
// Draws assets/icon.png (512x512) without any image library.
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');

const N = 512, S = 3;
const box = (x, y, cx, cy, hw, hh, r) => {
  const dx = Math.abs(x - cx) - hw + r, dy = Math.abs(y - cy) - hh + r;
  return Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) + Math.min(Math.max(dx, dy), 0) <= r;
};
function colour(x, y) {
  if (box(x, y, 316, 312, 112, 84, 22)) return [255, 255, 255];     // front screen
  if (box(x, y, 316, 312, 132, 104, 38)) return [15, 118, 110];     // gap around it
  if (box(x, y, 206, 206, 122, 92, 24)) return [153, 226, 213];     // back screen
  if (box(x, y, 256, 256, 248, 248, 108)) return [15, 118, 110];
  return null;
}
const raw = Buffer.alloc(N * (N * 4 + 1));
for (let y = 0; y < N; y++) for (let x = 0; x < N; x++) {
  let r = 0, g = 0, b = 0, a = 0;
  for (let j = 0; j < S; j++) for (let i = 0; i < S; i++) {
    const c = colour(x + (i + 0.5) / S, y + (j + 0.5) / S);
    if (c) { r += c[0]; g += c[1]; b += c[2]; a++; }
  }
  const o = y * (N * 4 + 1) + 1 + x * 4;
  if (a) { raw[o] = r / a; raw[o + 1] = g / a; raw[o + 2] = b / a; raw[o + 3] = (a / (S * S)) * 255; }
}
const chunk = (type, data) => {
  const body = Buffer.concat([Buffer.from(type), data]);
  const len = Buffer.alloc(4), crc = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  crc.writeUInt32BE(zlib.crc32(body));
  return Buffer.concat([len, body, crc]);
};
const head = Buffer.alloc(13);
head.writeUInt32BE(N, 0); head.writeUInt32BE(N, 4); head[8] = 8; head[9] = 6;
const out = path.join(__dirname, '..', 'assets', 'icon.png');
fs.mkdirSync(path.dirname(out), { recursive: true });
fs.writeFileSync(out, Buffer.concat([
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0)),
]));
console.log('wrote', out);
