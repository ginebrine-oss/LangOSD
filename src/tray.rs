use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

const ICON_ID: u32 = 1;
pub const CALLBACK: u32 = WM_APP + 10;
pub const RETRY: usize = 10;
pub const SETTINGS: u32 = 1;
pub const EXIT: u32 = 2;
pub const LOGS: u32 = 3;
fn populate(menu: HMENU) -> Result<()> {
    // SAFETY: The caller owns the menu. Win32 copies the static labels.
    unsafe {
        AppendMenuW(menu, MF_STRING, SETTINGS as usize, w!("Settings"))?;
        AppendMenuW(menu, MF_STRING, LOGS as usize, w!("Logs"))?;
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        AppendMenuW(menu, MF_STRING, EXIT as usize, w!("Exit"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Menu,
    Settings,
}

pub fn should_log_event(lp: LPARAM) -> bool {
    matches!(
        lp.0 as u16 as u32,
        WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_LBUTTONDBLCLK
            | WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_RBUTTONDBLCLK
            | WM_CONTEXTMENU
    )
}

pub fn click(wp: WPARAM, lp: LPARAM) -> Option<Click> {
    let event = lp.0 as u16 as u32;
    let packed_id = (lp.0 >> 16) as u16 as u32;
    // We register the legacy protocol: wParam = uID, lParam = event.
    // For v4 the nonzero ID occupies HIWORD(lParam) and wParam is a point.
    // Choose exactly one menu trigger per protocol, even if both events arrive.
    let menu_event = match packed_id {
        0 if wp.0 == ICON_ID as usize => WM_RBUTTONUP,
        ICON_ID => WM_CONTEXTMENU,
        _ => return None,
    };
    match event {
        WM_LBUTTONDBLCLK => Some(Click::Settings),
        e if e == menu_event => Some(Click::Menu),
        _ => None,
    }
}

pub fn icon(size: i32) -> Result<HICON> {
    // SAFETY: Resource 101 is linked by build.rs. LR_SHARED gives Windows
    // lifetime ownership, including icons used by the window class.
    unsafe {
        let module = HINSTANCE(GetModuleHandleW(None)?.0);
        let image = LoadImageW(
            Some(module),
            PCWSTR(101usize as _),
            IMAGE_ICON,
            size,
            size,
            LR_SHARED,
        )?;
        Ok(HICON(image.0))
    }
}

pub struct Tray(NOTIFYICONDATAW, std::cell::Cell<bool>);

impl Tray {
    pub fn new(hwnd: HWND) -> Result<Self> {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uCallbackMessage: CALLBACK,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            hIcon: icon(unsafe { GetSystemMetrics(SM_CXSMICON) })?,
            ..Default::default()
        };
        for (dst, unit) in data.szTip.iter_mut().zip("LangOSD".encode_utf16()) {
            *dst = unit;
        }
        let tray = Self(data, std::cell::Cell::new(false));
        #[cfg(not(test))]
        tray.restore();
        Ok(tray)
    }

    pub fn restore(&self) {
        // SAFETY: Explorer copies the notification data synchronously. The
        // retry timer exists only while Explorer is unavailable at login.
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &self.0).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &self.0).as_bool()
            {
                if self.1.replace(false) {
                    info!("Tray icon restored after retry");
                }
                let _ = KillTimer(Some(self.0.hWnd), RETRY);
            } else {
                if !self.1.replace(true) {
                    warn!("Explorer unavailable; retrying tray icon");
                }
                if SetTimer(Some(self.0.hWnd), RETRY, 2000, None) == 0 {
                    error!("Tray retry timer failed: {}", Error::from_thread());
                }
            }
        }
    }

    pub fn menu(&self) -> Result<u32> {
        let hwnd = self.0.hWnd;
        // SAFETY: The temporary menu stays valid until TrackPopupMenu returns.
        // Use the returned command so no control IDs are confused with menu IDs.
        unsafe {
            let menu = CreatePopupMenu()?;
            let result = (|| {
                populate(menu)?;
                let mut pt = POINT::default();
                GetCursorPos(&mut pt)?;
                let _ = SetForegroundWindow(hwnd);
                let command = TrackPopupMenu(
                    menu,
                    TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                    pt.x,
                    pt.y,
                    None,
                    hwnd,
                    None,
                )
                .0 as u32;
                let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                Ok(command)
            })();
            let _ = DestroyMenu(menu);
            result
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: The UI owner drops Tray before destroying its HWND.
        unsafe {
            let _ = KillTimer(Some(self.0.hWnd), RETRY);
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_menu_has_independent_logs_command() -> Result<()> {
        unsafe {
            let menu = CreatePopupMenu()?;
            populate(menu)?;
            assert_eq!(GetMenuItemCount(Some(menu)), 4);
            for (pos, id) in [(0, SETTINGS), (1, LOGS), (3, EXIT)] {
                assert_eq!(GetMenuItemID(menu, pos), id);
            }
            assert_ne!(GetMenuState(menu, 2, MF_BYPOSITION) & MF_SEPARATOR.0, 0);
            let mut label = [0; 16];
            let n = GetMenuStringW(menu, LOGS, Some(&mut label), MF_BYCOMMAND);
            assert_eq!(String::from_utf16_lossy(&label[..n as usize]), "Logs");
            DestroyMenu(menu)?;
        }
        Ok(())
    }

    #[test]
    fn log_skips_mouse_moves_in_both_protocols() {
        for high in [0, ICON_ID << 16] {
            assert!(!should_log_event(LPARAM((high | WM_MOUSEMOVE) as isize)));
            for event in [WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_CONTEXTMENU] {
                assert!(should_log_event(LPARAM((high | event) as isize)));
            }
        }
    }

    #[test]
    fn legacy_and_packed_notifications_emit_one_menu_per_click() {
        let point = WPARAM((1323 << 16) | (-120i16 as u16 as usize));
        for (wp, high) in [(WPARAM(1), 0), (point, ICON_ID << 16)] {
            let events = [
                WM_RBUTTONDOWN,
                WM_RBUTTONUP,
                WM_CONTEXTMENU,
                WM_LBUTTONDOWN,
                WM_LBUTTONUP,
                WM_LBUTTONDBLCLK,
                WM_LBUTTONUP,
            ];
            let actions: Vec<_> = events
                .into_iter()
                .filter_map(|event| click(wp, LPARAM((high | event) as isize)))
                .collect();
            assert_eq!(actions, [Click::Menu, Click::Settings]);
        }
        assert_eq!(click(WPARAM(2), LPARAM(WM_RBUTTONUP as isize)), None);
        assert_eq!(
            click(point, LPARAM(((2 << 16) | WM_CONTEXTMENU) as isize)),
            None
        );
    }
}
