//! The bar at the top of the controlled PC's screen. It has its own thread and plain
//! Windows drawing, so it keeps working whatever the main window is doing.
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const UPDATE: u32 = WM_APP + 1;
const W: i32 = 440;
const H: i32 = 40;
const BUTTON: i32 = 110;

static TEXT: Mutex<Option<String>> = Mutex::new(None);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static VISIBLE: AtomicBool = AtomicBool::new(false);
static ON_STOP: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
}

/// Shows the text, or hides the bar. Returns once it is on the screen.
pub fn set(text: Option<String>) {
    *TEXT.lock().unwrap() = text;
    let h = WINDOW.load(Ordering::SeqCst);
    if h != 0 {
        unsafe { SendMessageTimeoutW(HWND(h as *mut _), UPDATE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, None); }
    }
}

pub fn start(on_stop: impl Fn() + Send + Sync + 'static) {
    let _ = ON_STOP.set(Box::new(on_stop));
    let (ready, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("VantixDeskBar");
        let c = WNDCLASSW {
            lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default()
        };
        RegisterClassW(&c);
        let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!("VantixDesk session"), WS_POPUP, 0, 0, W, H, None, None, Some(module.into()), None);
        if let Ok(h) = h {
            WINDOW.store(h.0 as isize, Ordering::SeqCst);
            SetTimer(Some(h), 1, 2000, None);
        }
        let _ = ready.send(());
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
    let _ = wait.recv();
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            UPDATE | WM_TIMER => {
                let show = TEXT.lock().unwrap().is_some();
                if show {
                    // Repeated by the timer, in case another window went on top.
                    let x = (GetSystemMetrics(SM_CXSCREEN) - W) / 2;
                    let ok = SetWindowPos(h, Some(HWND_TOPMOST), x, 0, W, H, SWP_NOACTIVATE | SWP_SHOWWINDOW).is_ok();
                    VISIBLE.store(ok, Ordering::SeqCst);
                    if msg == UPDATE { let _ = InvalidateRect(Some(h), None, false); }
                } else if VISIBLE.swap(false, Ordering::SeqCst) || msg == UPDATE {
                    let _ = ShowWindow(h, SW_HIDE);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if (lp.0 & 0xffff) as i16 as i32 > W - BUTTON && !crate::quiet() && let Some(f) = ON_STOP.get() { crate::log("Disconnect clicked on the bar"); f(); }
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE => LRESULT(0),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let fill = |r: RECT, c: u32| { let b = CreateSolidBrush(COLORREF(c)); FillRect(dc, &r, b); let _ = DeleteObject(b.into()); };
                fill(RECT { left: 0, top: 0, right: W, bottom: H }, 0x00e03f6d); // violet, as BGR
                fill(RECT { left: W - BUTTON, top: 5, right: W - 6, bottom: H - 5 }, 0x00ffffff);
                let font = CreateFontW(-16, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, PCWSTR(w!("Segoe UI").0));
                let old = SelectObject(dc, font.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00ffffff));
                let mut t: Vec<u16> = TEXT.lock().unwrap().clone().unwrap_or_default().encode_utf16().collect();
                let flags = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
                DrawTextW(dc, &mut t, &mut RECT { left: 14, top: 0, right: W - BUTTON - 10, bottom: H }, flags);
                SetTextColor(dc, COLORREF(0x001e26b3));
                let mut t: Vec<u16> = "Disconnect".encode_utf16().collect();
                DrawTextW(dc, &mut t, &mut RECT { left: W - BUTTON, top: 0, right: W - 6, bottom: H }, flags | DT_CENTER);
                SelectObject(dc, old);
                let _ = DeleteObject(font.into());
                let _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}
