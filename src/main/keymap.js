'use strict';
// KeyboardEvent.code -> PC scan code (set 1). Values above 0xff carry the E0 prefix.
// Scan codes describe physical keys, so the controlled PC's own layout decides
// which character comes out.
const map = {
  Escape: 0x01, Minus: 0x0c, Equal: 0x0d, Backspace: 0x0e, Tab: 0x0f,
  BracketLeft: 0x1a, BracketRight: 0x1b, Enter: 0x1c, ControlLeft: 0x1d,
  Semicolon: 0x27, Quote: 0x28, Backquote: 0x29, ShiftLeft: 0x2a, Backslash: 0x2b,
  Comma: 0x33, Period: 0x34, Slash: 0x35, ShiftRight: 0x36, NumpadMultiply: 0x37,
  AltLeft: 0x38, Space: 0x39, CapsLock: 0x3a, ScrollLock: 0x46,
  Numpad7: 0x47, Numpad8: 0x48, Numpad9: 0x49, NumpadSubtract: 0x4a,
  Numpad4: 0x4b, Numpad5: 0x4c, Numpad6: 0x4d, NumpadAdd: 0x4e,
  Numpad1: 0x4f, Numpad2: 0x50, Numpad3: 0x51, Numpad0: 0x52, NumpadDecimal: 0x53,
  IntlBackslash: 0x56, F11: 0x57, F12: 0x58, IntlRo: 0x73, IntlYen: 0x7d,
  KanaMode: 0x70, Convert: 0x79, NonConvert: 0x7b, NumpadComma: 0x7e, NumpadEqual: 0x59,
  NumpadEnter: 0xe01c, ControlRight: 0xe01d, NumpadDivide: 0xe035, PrintScreen: 0xe037,
  AltRight: 0xe038, NumLock: 0x45, Home: 0xe047, ArrowUp: 0xe048, PageUp: 0xe049,
  ArrowLeft: 0xe04b, ArrowRight: 0xe04d, End: 0xe04f, ArrowDown: 0xe050, PageDown: 0xe051,
  Insert: 0xe052, Delete: 0xe053, MetaLeft: 0xe05b, MetaRight: 0xe05c, ContextMenu: 0xe05d,
  AudioVolumeMute: 0xe020, AudioVolumeDown: 0xe02e, AudioVolumeUp: 0xe030,
  MediaTrackNext: 0xe019, MediaTrackPrevious: 0xe010, MediaStop: 0xe024, MediaPlayPause: 0xe022,
};
'1234567890'.split('').forEach((c, i) => { map[`Digit${c}`] = 0x02 + i; });
'QWERTYUIOP'.split('').forEach((c, i) => { map[`Key${c}`] = 0x10 + i; });
'ASDFGHJKL'.split('').forEach((c, i) => { map[`Key${c}`] = 0x1e + i; });
'ZXCVBNM'.split('').forEach((c, i) => { map[`Key${c}`] = 0x2c + i; });
for (let i = 1; i <= 10; i++) map[`F${i}`] = 0x3a + i;
for (let i = 13; i <= 23; i++) map[`F${i}`] = 0x64 + (i - 13);
map.F24 = 0x76;

module.exports = Object.freeze(Object.assign(Object.create(null), map));
