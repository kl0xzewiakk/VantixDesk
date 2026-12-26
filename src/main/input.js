'use strict';
// Mouse and keyboard injection through the Win32 SendInput API.
const keymap = require('./keymap');

const SIZE = 40; // sizeof(INPUT) on 64-bit Windows
const MOUSE = { MOVE: 0x1, WHEEL: 0x800, HWHEEL: 0x1000, VIRTUALDESK: 0x4000, ABSOLUTE: 0x8000 };
const BUTTONS = { // DOM button -> [down flag, up flag, data]
  0: [0x2, 0x4, 0], 1: [0x20, 0x40, 0], 2: [0x8, 0x10, 0], 3: [0x80, 0x100, 1], 4: [0x80, 0x100, 2],
};
const KEY = { EXTENDED: 0x1, UP: 0x2, SCANCODE: 0x8 };

function mouseInput(dx, dy, data, flags) {
  const b = Buffer.alloc(SIZE);
  b.writeInt32LE(dx, 8);
  b.writeInt32LE(dy, 12);
  b.writeInt32LE(data, 16);
  b.writeUInt32LE(flags, 20);
  return b;
}

function keyInput(scan, up) {
  const b = Buffer.alloc(SIZE);
  b.writeUInt32LE(1, 0);
  b.writeUInt16LE(scan & 0xff, 10);
  b.writeUInt32LE(KEY.SCANCODE | (scan > 0xff ? KEY.EXTENDED : 0) | (up ? KEY.UP : 0), 12);
  return b;
}

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

// Position within a display (0..1) -> SendInput's 0..65535 virtual desktop space.
function toAbsolute(x, y, rect, desk) {
  const px = rect.x + clamp(x, 0, 1) * (rect.width - 1);
  const py = rect.y + clamp(y, 0, 1) * (rect.height - 1);
  return [
    Math.round(((Math.round(px) - desk.x) * 65535) / Math.max(1, desk.width - 1)),
    Math.round(((Math.round(py) - desk.y) * 65535) / Math.max(1, desk.height - 1)),
  ];
}

function createInjector({ sendInput, desktop }) {
  const heldKeys = new Set();
  const heldButtons = new Set();

  function button(n, down) {
    const [d, u, data] = BUTTONS[n];
    if (down) heldButtons.add(n); else heldButtons.delete(n);
    sendInput(mouseInput(0, 0, data, down ? d : u));
  }
  function key(code, down) {
    if (down) heldKeys.add(code); else heldKeys.delete(code);
    sendInput(keyInput(keymap[code], !down));
  }

  return {
    // ev comes from the other device, so every field is checked here.
    handle(ev, rect) {
      if (!ev || typeof ev !== 'object') return;
      if (Number.isFinite(ev.x) && Number.isFinite(ev.y) && rect) {
        const [ax, ay] = toAbsolute(ev.x, ev.y, rect, desktop());
        sendInput(mouseInput(ax, ay, 0, MOUSE.MOVE | MOUSE.ABSOLUTE | MOUSE.VIRTUALDESK));
      }
      if (ev.k === 'button' && Number.isInteger(ev.b) && Object.hasOwn(BUTTONS, ev.b)) {
        // A release without a matching press would be a stray click-up.
        if (ev.down || heldButtons.has(ev.b)) button(ev.b, !!ev.down);
      } else if (ev.k === 'wheel') {
        const dy = Math.round(clamp(Number(ev.dy) || 0, -2400, 2400));
        const dx = Math.round(clamp(Number(ev.dx) || 0, -2400, 2400));
        if (dy) sendInput(mouseInput(0, 0, -dy, MOUSE.WHEEL));
        if (dx) sendInput(mouseInput(0, 0, dx, MOUSE.HWHEEL));
      } else if (ev.k === 'key' && typeof ev.code === 'string' && keymap[ev.code]) {
        if (ev.down || heldKeys.has(ev.code)) key(ev.code, !!ev.down);
      }
    },
    // Called whenever control ends, so no key stays stuck down.
    releaseAll() {
      for (const code of [...heldKeys]) key(code, false);
      for (const b of [...heldButtons]) button(b, false);
    },
  };
}

function createSystemInjector() {
  if (process.platform !== 'win32') return null;
  const koffi = require('koffi');
  const user32 = koffi.load('user32.dll');
  const SendInput = user32.func('uint32_t __stdcall SendInput(uint32_t count, void *inputs, int size)');
  const GetSystemMetrics = user32.func('int __stdcall GetSystemMetrics(int index)');
  return createInjector({
    sendInput: (buf) => SendInput(1, buf, SIZE),
    desktop: () => ({
      x: GetSystemMetrics(76), y: GetSystemMetrics(77),
      width: GetSystemMetrics(78), height: GetSystemMetrics(79),
    }),
  });
}

module.exports = { createInjector, createSystemInjector, toAbsolute };
