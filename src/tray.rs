use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, Result, w},
};

pub const CALLBACK: u32 = WM_APP + 10;
pub const RETRY: usize = 10;
pub const SETTINGS: u32 = 1;
pub const EXIT: u32 = 2;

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

pub struct Tray(NOTIFYICONDATAW);

impl Tray {
    pub fn new(hwnd: HWND) -> Result<Self> {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uCallbackMessage: CALLBACK,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            hIcon: icon(unsafe { GetSystemMetrics(SM_CXSMICON) })?,
            ..Default::default()
        };
        for (dst, unit) in data.szTip.iter_mut().zip("LangOSD".encode_utf16()) {
            *dst = unit;
        }
        let tray = Self(data);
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
                let _ = KillTimer(Some(self.0.hWnd), RETRY);
            } else {
                SetTimer(Some(self.0.hWnd), RETRY, 2000, None);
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
                AppendMenuW(menu, MF_STRING, SETTINGS as usize, w!("Settings"))?;
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                AppendMenuW(menu, MF_STRING, EXIT as usize, w!("Exit"))?;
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
