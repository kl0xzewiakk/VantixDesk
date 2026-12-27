//! Mouse and keyboard: injecting on the controlled PC, catching on the controlling one.
use crate::net::Input;
use std::collections::HashSet;
use std::sync::atomic::{AtomicI32, AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Marks events that VantixDesk made itself, so the keyboard hook never sends them on.
const MARK: usize = 0x5044_4b31;

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Position within a screen (0..1) to SendInput's 0..65535 over the whole desktop.
fn to_absolute(x: f32, y: f32, r: Rect, desk: Rect) -> (i32, i32) {
    let one = |v: f32, start: i32, size: i32, d0: i32, d: i32| {
        let px = start + (v.clamp(0.0, 1.0) as f64 * (size - 1) as f64).round() as i32;
        (((px - d0) as f64 * 65535.0) / (d - 1).max(1) as f64).round() as i32
    };
    (one(x, r.x, r.w, desk.x, desk.w), one(y, r.y, r.h, desk.y, desk.h))
}

#[derive(Default)]
pub struct Injector {
    keys: HashSet<u16>,
    buttons: HashSet<u8>,
}

impl Injector {
    pub fn handle(&mut self, ev: Input, rect: Rect) {
        match ev {
            Input::Move { x, y } => move_to(x, y, rect),
            Input::Button { b, down, x, y } => {
                move_to(x, y, rect);
                // A release without its press would be a stray click.
                if b < 5 && (if down { self.buttons.insert(b) } else { self.buttons.remove(&b) }) {
                    button(b, down);
                }
            }
            Input::Wheel { dx, dy } => {
                if dy != 0 {
                    mouse(0, 0, dy.clamp(-2400, 2400), MOUSEEVENTF_WHEEL);
                }
                if dx != 0 {
                    mouse(0, 0, dx.clamp(-2400, 2400), MOUSEEVENTF_HWHEEL);
                }
            }
            Input::Key { scan, down } => {
                if !matches!(scan & 0xff00, 0 | 0xe000) || scan & 0xff == 0 {
                    return;
                }
                let known = if down { self.keys.insert(scan) || true } else { self.keys.remove(&scan) };
                if known {
                    key(scan, down);
                }
            }
        }
    }
    /// While an administrator window was in front, Windows also threw away the releases.
    /// Without this, Ctrl or Shift would stay down and spoil every later click.
    pub fn unstick(&mut self) {
        for (vk, scan) in [(VK_LSHIFT, 0x2a), (VK_RSHIFT, 0x36), (VK_LCONTROL, 0x1d), (VK_RCONTROL, 0xe01d), (VK_LMENU, 0x38), (VK_RMENU, 0xe038), (VK_LWIN, 0xe05b), (VK_RWIN, 0xe05c)] {
            if !self.keys.contains(&scan) && unsafe { GetAsyncKeyState(vk.0 as i32) } < 0 {
                key(scan, false);
            }
        }
        for (vk, b) in [(VK_LBUTTON, 0), (VK_RBUTTON, 1), (VK_MBUTTON, 2)] {
            if !self.buttons.contains(&b) && unsafe { GetAsyncKeyState(vk.0 as i32) } < 0 {
                button(b, false);
            }
        }
    }
    /// So no key or button stays stuck when control ends for any reason.
    pub fn release_all(&mut self) {
        for k in self.keys.drain() {
            key(k, false);
        }
        for b in self.buttons.drain() {
            button(b, false);
        }
    }
}
impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// In tests, what would have been pressed is only written down.
#[cfg(feature = "testing")]
pub static DRY: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn send(input: INPUT) {
    #[cfg(feature = "testing")]
    if std::env::var_os("VANTIXDESK_DRY_INPUT").is_some() {
        let text = unsafe {
            if input.r#type == INPUT_KEYBOARD {
                let k = input.Anonymous.ki;
                format!("key {} {}", k.wScan, k.dwFlags.0)
            } else {
                let m = input.Anonymous.mi;
                format!("mouse {} {} {} {}", m.dx, m.dy, m.mouseData as i32, m.dwFlags.0)
            }
        };
        DRY.lock().unwrap().push(text);
        return;
    }
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}
fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) {
    let mi = MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MARK };
    send(INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } });
}
fn move_to(x: f32, y: f32, rect: Rect) {
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    let desk = unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    };
    let (ax, ay) = to_absolute(x, y, rect, desk);
    mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
}
fn button(b: u8, down: bool) {
    let (d, u, data) = match b {
        0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        1 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        b => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, b as i32 - 2),
    };
    mouse(0, 0, data, if down { d } else { u });
}
fn key(scan: u16, down: bool) {
    let mut flags = KEYEVENTF_SCANCODE;
    if scan > 0xff {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan & 0xff, dwFlags: flags, time: 0, dwExtraInfo: MARK };
    send(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } });
}

// ---------------------------------------------------------------- the controlling side
/// Set while the remote picture has the focus. Only then are keys caught.
pub static CATCH_KEYS: AtomicBool = AtomicBool::new(false);
pub static TOGGLE_FULLSCREEN: AtomicBool = AtomicBool::new(false);
/// The other PC has several screens, so Ctrl+Alt+Left/Right switch between them.
pub static SEVERAL_SCREENS: AtomicBool = AtomicBool::new(false);
/// How many screens to go forward (or back).
pub static SWITCH_SCREEN: AtomicI32 = AtomicI32::new(0);
/// An arrow key that switched is still down: its repeats must not switch again.
static ARROW_DOWN: AtomicBool = AtomicBool::new(false);

struct Hook {
    out: UnboundedSender<(u16, bool)>,
    held: Mutex<HashSet<u16>>,
    /// Makes the window look at the switches above.
    wake: Box<dyn Fn() + Send + Sync>,
}
static HOOK: OnceLock<Hook> = OnceLock::new();

/// Sends every key to `out`, including the Windows key and Alt+Tab, and keeps them
/// from this PC, while CATCH_KEYS is set.
pub fn start_hook(out: UnboundedSender<(u16, bool)>, wake: impl Fn() + Send + Sync + 'static) {
    #[cfg(feature = "testing")]
    if std::env::var_os("VANTIXDESK_NO_HOOK").is_some() {
        return;
    }
    // The window library asks Windows for raw input. While that is on, Windows does not
    // call keyboard hooks of the same program, so take it back; nothing here uses it.
    let raw = [2, 6].map(|usage| RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: RIDEV_REMOVE, hwndTarget: HWND::default() });
    if let Err(e) = unsafe { RegisterRawInputDevices(&raw, size_of::<RAWINPUTDEVICE>() as u32) } {
        crate::log(&format!("raw input stays on: {e}"));
    }
    if HOOK.set(Hook { out, held: Mutex::default(), wake: Box::new(wake) }).is_err() {
        return;
    }
    std::thread::spawn(|| unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        if let Err(e) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(module.into()), 0) {
            crate::log(&format!("keyboard hook failed: {e}"));
            return;
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {}
    });
}

/// Never take keys from another program, even if this window noticed too late that it lost the focus.
fn in_front() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)); }
    pid == std::process::id()
}

unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 && let Some(hook) = HOOK.get() {
            let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
            let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            // AltGr comes with an invented left Ctrl (0x21d). The other PC invents its own.
            let real = k.dwExtraInfo != MARK && k.scanCode != 0 && k.scanCode < 0x100;
            let scan = k.scanCode as u16 | if k.flags.contains(LLKHF_EXTENDED) { 0xe000 } else { 0 };
            let mut held = hook.held.lock().unwrap_or_else(|e| e.into_inner());
            let arrow = real && matches!(scan, 0xe04b | 0xe04d);
            if arrow && !down && ARROW_DOWN.swap(false, Ordering::Relaxed) {
                return LRESULT(1);
            }
            if CATCH_KEYS.load(Ordering::Relaxed) && in_front() && k.dwExtraInfo != MARK {
                if real {
                    let ctrl_alt = held.contains(&0x1d) && held.contains(&0x38);
                    if down && scan == 0x1c && ctrl_alt {
                        TOGGLE_FULLSCREEN.store(true, Ordering::Relaxed);
                        (hook.wake)();
                        return LRESULT(1);
                    }
                    if down && arrow && (ARROW_DOWN.load(Ordering::Relaxed) || ctrl_alt && SEVERAL_SCREENS.load(Ordering::Relaxed)) {
                        if !ARROW_DOWN.swap(true, Ordering::Relaxed) {
                            SWITCH_SCREEN.fetch_add(if scan == 0xe04d { 1 } else { -1 }, Ordering::Relaxed);
                            (hook.wake)();
                        }
                        return LRESULT(1);
                    }
                    if down { held.insert(scan); } else { held.remove(&scan); }
                    let _ = hook.out.send((scan, down));
                }
                return LRESULT(1);
            }
            // Pressed while caught, released after: the other PC needs the release.
            if !down && real && held.remove(&scan) {
                let _ = hook.out.send((scan, false));
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointer_lands_on_the_right_pixel() {
        let desk = Rect { x: -1920, y: 0, w: 3840, h: 1080 };
        assert_eq!(to_absolute(0.0, 0.0, Rect { x: -1920, y: 0, w: 1920, h: 1080 }, desk), (0, 0));
        assert_eq!(to_absolute(1.0, 1.0, Rect { x: 0, y: 0, w: 1920, h: 1080 }, desk), (65535, 65535));
        assert_eq!(to_absolute(9.0, -9.0, Rect { x: 0, y: 0, w: 1920, h: 1080 }, desk), (65535, 0));
    }
}
