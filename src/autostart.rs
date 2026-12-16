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
const APPROVED: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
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

fn startup_approved(data: Option<&[u8]>) -> bool {
    data.and_then(|bytes| bytes.first()) != Some(&0x03)
}

fn read_approval() -> Result<Option<Vec<u8>>> {
    // Read the entire REG_BINARY value without assuming a fixed record size.
    let query = |buf, bytes: &mut u32| unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED,
            VALUE,
            RRF_RT_REG_BINARY,
            None,
            buf,
            Some(bytes),
        )
    };
    let mut bytes = 0;
    let status = query(None, &mut bytes);
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    status.ok()?;
    let mut data = vec![0u8; bytes as usize];
    if bytes != 0 {
        let status = query(Some(data.as_mut_ptr().cast()), &mut bytes);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        status.ok()?;
        data.truncate(bytes as usize);
    }
    Ok(Some(data))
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
        return Ok(false);
    }
    let approved = startup_approved(read_approval()?.as_deref());
    if !approved {
        info!("Autostart disabled in Task Manager (StartupApproved)");
    }
    Ok(approved)
}

fn delete_value(key: PCWSTR) -> Result<()> {
    // Delete only the LangOSD value, never the key or other startup entries.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, VALUE) };
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        status.ok()
    }
}

pub fn set(enabled: bool) -> Result<()> {
    if enabled {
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
            .ok()?;
        }
    } else {
        delete_value(RUN)?;
    }
    delete_value(APPROVED)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn task_manager_disables_only_on_leading_03() {
        assert!(!startup_approved(Some(&[0x03])));
        assert!(!startup_approved(Some(&[0x03, 0x02, 0, 0])));
        assert!(startup_approved(Some(&[0x02, 0x03])));
        assert!(startup_approved(Some(&[0x06])));
        assert!(startup_approved(Some(&[0x00])));
    }

    #[test]
    fn missing_or_empty_approval_allows_startup() {
        assert!(startup_approved(None));
        assert!(startup_approved(Some(&[])));
    }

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
