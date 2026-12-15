use std::{
    mem::size_of,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{COLORREF, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{Error, HSTRING, Result, w},
};

const DISPLAY_TIME: Duration = Duration::from_millis(900);

pub struct Overlay {
    hwnd: HWND,
    deadline: Option<Instant>,
}

impl Overlay {
    pub fn new() -> Result<Self> {
        let name = w!("RustDev.LayoutOverlay");
        // SAFETY: The class and callback live for the process lifetime. Create
        // one invisible popup on the thread that runs the message loop.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc::<GdiRenderer>),
                hInstance: instance,
                lpszClassName: name,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED,
                name,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;
            let overlay = Self {
                hwnd,
                deadline: None,
            };
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 224, LWA_ALPHA)?;
            Ok(overlay)
        }
    }

    pub fn show(&mut self, target: HWND, code: &str, pinned: bool) -> Result<()> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: The target is only used to query its monitor. The popup is
        // owned by this thread and all calls that show or move it avoid activation.
        unsafe {
            let monitor = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err(Error::new(E_FAIL, "GetMonitorInfoW failed"));
            }
            let (mut dpi, mut vertical) = (96, 96);
            if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical).is_err() {
                dpi = 96;
            }
            let (width, height) = (120 * dpi as i32 / 96, 72 * dpi as i32 / 96);
            let r = info.rcWork;
            let x = r.left + (r.right - r.left - width) / 2;
            let y = r.top + (r.bottom - r.top) * 2 / 3 - height / 2;
            SetWindowTextW(self.hwnd, &HSTRING::from(code))?;
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )?;
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(self.hwnd);
            trace!(
                "[show] {code} target={target:?} x={x} y={y} size={width}x{height} pinned={pinned}"
            );
        }
        self.deadline = (!pinned).then(|| Instant::now() + DISPLAY_TIME);
        Ok(())
    }

    pub fn hide_if_due(&mut self) {
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.deadline = None;
            // SAFETY: This popup is never activated and remains valid while hidden.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            trace!("[hide]");
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: The owner lives on the creating thread.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

trait Renderer {
    fn paint(window: HWND, text: &mut [u16]);
}

unsafe extern "system" fn window_proc<R: Renderer>(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            // The window owns the UTF-16 copy. No borrowed Rust state survives
            // across reentrant messages, including those sent during creation.
            let mut text = [0; 16];
            let len = unsafe { GetWindowTextW(hwnd, &mut text) };
            R::paint(hwnd, &mut text[..len as usize]);
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: Forward the original parameters unchanged.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct GdiRenderer;

impl Renderer for GdiRenderer {
    fn paint(window: HWND, text: &mut [u16]) {
        let mut paint = PAINTSTRUCT::default();
        let mut rect = RECT::default();
        // SAFETY: Pair BeginPaint/EndPaint on this WM_PAINT. DC_BRUSH is
        // borrowed. Restore the old font before deleting the one we created.
        unsafe {
            let dc = BeginPaint(window, &mut paint);
            if !dc.is_invalid() && GetClientRect(window, &mut rect).is_ok() {
                SetDCBrushColor(dc, COLORREF(0x00262220));
                FillRect(dc, &rect, HBRUSH(GetStockObject(DC_BRUSH).0));
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00ffffff));
                let font = CreateFontW(
                    -rect.bottom / 2,
                    0,
                    0,
                    0,
                    FW_SEMIBOLD.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    0,
                    w!("Segoe UI"),
                );
                let old = if font.is_invalid() {
                    HGDIOBJ::default()
                } else {
                    SelectObject(dc, font.into())
                };
                DrawTextW(
                    dc,
                    text,
                    &mut rect,
                    DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX,
                );
                if !old.is_invalid() {
                    SelectObject(dc, old);
                }
                if !font.is_invalid() {
                    let _ = DeleteObject(font.into());
                }
            }
            let _ = EndPaint(window, &paint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use windows::Win32::Foundation::POINT;

    #[test]
    #[ignore = "shows the overlay on an interactive Windows desktop"]
    fn desktop_smoke() -> Result<()> {
        let mut osd = Overlay::new()?;
        // SAFETY: Query only the live popup and the foreground HWND during this test.
        unsafe {
            let target = GetForegroundWindow();
            osd.show(target, "UK", true)?;
            assert!(IsWindowVisible(osd.hwnd).as_bool());
            assert_eq!(GetForegroundWindow(), target);
            assert_ne!(target, osd.hwnd);
            let mut rect = RECT::default();
            GetWindowRect(osd.hwnd, &mut rect)?;
            let point = POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            };
            assert_ne!(WindowFromPoint(point), osd.hwnd);
            assert_eq!(
                MonitorFromWindow(osd.hwnd, MONITOR_DEFAULTTONEAREST),
                MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST)
            );
            assert_eq!(
                SendMessageW(osd.hwnd, WM_MOUSEACTIVATE, None, None).0,
                MA_NOACTIVATE as isize
            );
            sleep(Duration::from_millis(1000));
            osd.hide_if_due();
            assert!(IsWindowVisible(osd.hwnd).as_bool());
            osd.show(target, "EN", false)?;
            sleep(Duration::from_millis(550));
            osd.show(target, "DE", false)?;
            let mut buf = [0u16; 8];
            let n = GetWindowTextW(osd.hwnd, &mut buf);
            assert_eq!(String::from_utf16_lossy(&buf[..n as usize]), "DE");
            sleep(Duration::from_millis(450));
            osd.hide_if_due();
            assert!(IsWindowVisible(osd.hwnd).as_bool());
            sleep(Duration::from_millis(500));
            osd.hide_if_due();
            assert!(!IsWindowVisible(osd.hwnd).as_bool());
        }
        Ok(())
    }
}
