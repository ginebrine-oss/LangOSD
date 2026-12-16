use std::{os::windows::ffi::OsStrExt, path::Path};

use windows::{
    Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        System::Registry::*,
    },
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

fn matches_path(value: &[u16], path: &Path) -> bool {
    let value = value.strip_suffix(&[0]).unwrap_or(value);
    let value = match value {
        [34, middle @ .., 34] => middle,
        _ => value,
    };
    let actual: Vec<_> = path.as_os_str().encode_wide().collect();
    !value.is_empty()
        && !value.contains(&0)
        && unsafe { CompareStringOrdinal(value, &actual, true) == CSTR_EQUAL }
}

pub fn enabled() -> Result<bool> {
    let mut bytes = 0;
    // RegGetValueW supplies a terminator. Never use a partially filled buffer
    // if the value grows or disappears between the size and data queries.
    let query = |buf, bytes: &mut u32| unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            RRF_RT_REG_SZ,
            None,
            buf,
            Some(bytes),
        )
    };
    let status = query(None, &mut bytes);
    if status == ERROR_FILE_NOT_FOUND || (status.is_ok() && bytes <= 2) {
        return Ok(false);
    }
    status.ok()?;
    if bytes > 65536 {
        info!("Autostart command too long for an executable path");
        return Ok(false);
    }
    let mut value = vec![0u16; bytes.div_ceil(2) as usize + 1];
    bytes = (value.len() * 2) as u32;
    let status = query(Some(value.as_mut_ptr().cast()), &mut bytes);
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    status.ok()?;
    let matched = bytes.is_multiple_of(2)
        && matches_path(&value[..bytes as usize / 2], &std::env::current_exe()?);
    if !matched {
        info!("Stale autostart path: Run entry does not match this executable");
    }
    Ok(matched)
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
    fn exact_run_path_ignores_case_and_optional_quotes() {
        let path = Path::new(r"C:\Тест User\Release\LangOSD.exe");
        assert!(matches_path(&command(path), path));
        for (s, expected) in [
            (r"c:\тест user\release\langosd.exe", true),
            (r#""C:\Тест User\debug\LangOSD.exe""#, false),
            (r#""C:\Тест User\Release\LangOSD.exe" --preview"#, false),
            ("", false),
        ] {
            assert_eq!(
                matches_path(&s.encode_utf16().collect::<Vec<_>>(), path),
                expected
            );
        }
    }

    #[test]
    fn run_command_is_quoted_and_terminated() {
        let path = r"C:\Users\Тест User\LangOSD\langosd.exe";
        let data = command(Path::new(path));
        assert_eq!(String::from_utf16(&data).unwrap(), format!("\"{path}\"\0"));
    }
}
