use std::{os::windows::ffi::OsStrExt, path::Path};

use windows::{
    Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*},
    core::{PCWSTR, Result, w},
};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("LangOSD");

fn command(path: &Path) -> Vec<u16> {
    // Preserve the Windows path verbatim, including non-UTF-8 file names.
    std::iter::once(34)
        .chain(path.as_os_str().encode_wide())
        .chain([34, 0])
        .collect()
}

pub fn enabled() -> Result<bool> {
    let mut bytes = 0;
    // SAFETY: A size-only query does not read any other startup entries.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    status.ok()?;
    Ok(bytes > 2)
}

pub fn set(enabled: bool) -> Result<()> {
    if !enabled {
        // SAFETY: Delete only our named value, never the Run key itself.
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, VALUE) };
        return if status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            status.ok()
        };
    }
    let value = command(&std::env::current_exe()?);
    // SAFETY: The byte count includes both quotes and the trailing UTF-16 NUL.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            (value.len() * 2) as u32,
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn run_command_is_quoted_and_terminated() {
        let path = r"C:\Users\Тест User\LangOSD\langosd.exe";
        let data = command(Path::new(path));
        assert_eq!(String::from_utf16(&data).unwrap(), format!("\"{path}\"\0"));
    }
}
