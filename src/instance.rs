use std::{thread, time::Duration};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, SetLastError,
        },
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
            RegisterWindowMessageW,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

pub const CLASS: PCWSTR = w!("LangOSD.Settings");
const MUTEX: PCWSTR = w!("Local\\LangOSD_SingleInstance_Mutex");

pub struct Instance(HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: We own the handle, not the mutex's lock.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn acquire(name: PCWSTR) -> Result<(Instance, bool)> {
    // SAFETY: Check last error immediately, including on successful opens.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let handle = CreateMutexW(None, false, name)?;
        let primary = GetLastError() != ERROR_ALREADY_EXISTS;
        Ok((Instance(handle), primary))
    }
}

pub fn show_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("LangOSD_ShowSettings")) }
}

pub fn enter() -> Result<Option<Instance>> {
    let (guard, primary) = acquire(MUTEX)?;
    if primary {
        return Ok(Some(guard));
    }
    let msg = show_message();
    if msg == 0 {
        return Err(Error::from_thread());
    }
    // A second launch can race the first window's creation.
    for _ in 0..60 {
        // SAFETY: Send only a registered, pointer-free message to our own class.
        unsafe {
            if let Ok(hwnd) = FindWindowW(CLASS, None) {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                PostMessageW(Some(hwnd), msg, Default::default(), Default::default())?;
                info!("Single instance: sent Settings request");
                return Ok(None);
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    warn!("Single instance: timed out waiting for the Settings window");
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn second_handle_and_relaunch() -> Result<()> {
        let name =
            windows::core::HSTRING::from(format!("Local\\LangOSD.Test.{}", std::process::id()));
        let key = PCWSTR(name.as_ptr());
        let (first, primary) = acquire(key)?;
        assert!(primary);
        assert!(!acquire(key)?.1);
        drop(first);
        assert!(acquire(key)?.1);
        Ok(())
    }
}
