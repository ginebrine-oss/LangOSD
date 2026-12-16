//! Modeless viewer. Only the owning UI thread touches these controls.
//! The logger has no HWND and never calls back into Win32 while locked.
use crate::{
    logger, tray,
    ui_theme::{self as ui, control_font, px, ui_font},
};
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::{DataExchange::GetClipboardSequenceNumber, LibraryLoader::GetModuleHandleW},
        UI::{
            Controls::{Dialogs::*, *},
            HiDpi::*,
            Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR, PWSTR, Result, w},
};

const EDIT: i32 = 1_001;
const VERBOSE: i32 = 1_002;
const STATUS: i32 = 1_003;
const COPY: i32 = 1_004;
const SAVE: i32 = 1_005;
const CLEAR: i32 = 1_006;
const ACTION: u32 = WM_APP + 41;
const STYLE_CHANGED: u32 = WM_APP + 42;
const EXPORTED: u32 = WM_APP + 43;
const TICK: usize = 1;
const LIMIT: usize = logger::CAPACITY * logger::LINE_LIMIT;
const CLASS: PCWSTR = w!("LangOSD.Logs");

fn send(hwnd: HWND, m: u32, w: usize, l: isize) -> isize {
    // All pointer arguments are borrowed for this synchronous send only.
    unsafe { SendMessageW(hwnd, m, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

fn positions(r: RECT, dpi: u32) -> [(i32, i32, i32, i32, i32); 6] {
    let p = |n| px(n, dpi);
    let y = r.bottom - p(44);
    let right = r.right - p(14);
    let buttons = right - p(258);
    [
        (EDIT, p(14), p(14), right - p(14), y - p(26)),
        (VERBOSE, p(16), y, p(92), p(30)),
        (STATUS, p(111), y + p(6), (buttons - p(115)).max(0), p(23)),
        (COPY, buttons, y, p(80), p(30)),
        (SAVE, buttons + p(89), y, p(80), p(30)),
        (CLEAR, buttons + p(178), y, p(80), p(30)),
    ]
}

fn arrange(hwnd: HWND) {
    // WM_SIZE may run during the system's nested resize loop. Look up
    // child HWNDs directly, without borrowing any Rust window state.
    unsafe {
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r).is_err() || r.bottom == 0 {
            return;
        }
        for (id, x, y, width, height) in positions(r, GetDpiForWindow(hwnd)) {
            if let Ok(child) = GetDlgItem(Some(hwnd), id) {
                let _ = MoveWindow(child, x, y, width, height, true);
            }
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Only inspect message-owned pointers for this call. Commands
    // crossing to the outer message pump carry numeric IDs, never pointers.
    unsafe {
        match msg {
            WM_SIZE => arrange(hwnd),
            WM_GETMINMAXINFO if lp.0 != 0 => {
                let dpi = GetDpiForWindow(hwnd).max(96);
                let size = &mut (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize;
                size.x = px(548, dpi);
                size.y = px(270, dpi);
            }
            WM_DPICHANGED if lp.0 != 0 => {
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                crate::events::defer(hwnd, STYLE_CHANGED, 1, 0);
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                crate::events::defer(hwnd, STYLE_CHANGED, 0, 0);
            }
            WM_CLOSE => {
                crate::events::defer(hwnd, ACTION, 0, 0);
            }
            WM_COMMAND if wp.0 >> 16 == BN_CLICKED as usize => {
                crate::events::defer(hwnd, ACTION, wp.0, 0);
            }
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let dc = HDC(wp.0 as _);
                FillRect(dc, &r, ui::brush(dc, ui::current(hwnd).bg));
                return LRESULT(1);
            }
            WM_NOTIFY if lp.0 != 0 && (*(lp.0 as *const NMHDR)).code == NM_CUSTOMDRAW => {
                let n = &*(lp.0 as *const NMCUSTOMDRAW);
                let id = n.hdr.idFrom as i32;
                if n.dwDrawStage == CDDS_PREPAINT && matches!(id, VERBOSE | COPY | SAVE | CLEAR) {
                    let p = ui::current(hwnd);
                    p.button(n, p.bg, false, id == VERBOSE, |v| {
                        px(v, GetDpiForWindow(hwnd))
                    });
                    return LRESULT(CDRF_SKIPDEFAULT as isize);
                }
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT => {
                let p = ui::current(hwnd);
                let id = GetDlgCtrlID(HWND(lp.0 as _));
                return ui::colors(
                    HDC(wp.0 as _),
                    if id == STATUS { p.muted } else { p.text },
                    if id == EDIT { p.card } else { p.bg },
                );
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

fn mono_font(dpi: u32) -> Result<HFONT> {
    let font = control_font(dpi, 13, w!("Cascadia Mono"))?;
    // CreateFontW silently substitutes a missing face. Check the selected
    // face, restoring the previous object before freeing the temporary DC.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if !dc.is_invalid() {
            let old = SelectObject(dc, font.into());
            let mut name = [0u16; 64];
            GetTextFaceW(dc, Some(&mut name));
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            if name.starts_with(w!("Cascadia Mono").as_wide()) {
                return Ok(font);
            }
        }
        let _ = DeleteObject(font.into());
    }
    control_font(dpi, 13, w!("Consolas"))
}

pub struct Logs {
    hwnd: HWND,
    edit: HWND,
    fonts: [HFONT; 2],
    last: logger::Snapshot,
    feedback: Option<Instant>,
    exporting: bool,
}

impl Drop for Logs {
    fn drop(&mut self) {
        // Destroy child controls before releasing their fonts.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            for font in self.fonts {
                if !font.is_invalid() {
                    let _ = DeleteObject(font.into());
                }
            }
        }
    }
}

impl Logs {
    pub fn new() -> Result<Self> {
        // SAFETY: Register once per process. A failed child creation drops
        // the partially built owner; later attempts may reuse its class.
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hIcon: tray::icon(GetSystemMetrics(SM_CXICON))?,

                ..Default::default()
            };
            if RegisterClassW(&class) == 0
                && windows::Win32::Foundation::GetLastError()
                    != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
            {
                return Err(Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                w!("LangOSD Logs"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                800,
                450,
                None,
                None,
                Some(instance),
                None,
            )?;
            let mut view = Self {
                hwnd,
                edit: HWND::default(),
                fonts: [HFONT::default(); 2],
                last: logger::Snapshot {
                    revision: 0,
                    lines: Vec::new(),
                },
                feedback: None,
                exporting: false,
            };
            let add = |id: i32, kind: PCWSTR, title: PCWSTR, style: WINDOW_STYLE| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    kind,
                    title,
                    style | WS_CHILD | WS_VISIBLE,
                    0,
                    0,
                    1,
                    1,
                    Some(hwnd),
                    Some(HMENU(id as usize as _)),
                    None,
                    None,
                )
            };
            view.edit = add(
                EDIT,
                w!("EDIT"),
                w!(""),
                WS_TABSTOP
                    | WS_VSCROLL
                    | WS_HSCROLL
                    | WINDOW_STYLE(
                        (ES_MULTILINE
                            | ES_AUTOVSCROLL
                            | ES_AUTOHSCROLL
                            | ES_READONLY
                            | ES_NOHIDESEL) as u32,
                    ),
            )?;
            send(view.edit, EM_SETLIMITTEXT, LIMIT, 0);
            let checkbox = add(
                VERBOSE,
                w!("BUTTON"),
                w!("Verbose"),
                WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            )?;
            send(checkbox, BM_SETCHECK, logger::verbose() as usize, 0);
            add(STATUS, w!("STATIC"), w!(""), WINDOW_STYLE(0))?;
            for (id, label) in [
                (COPY, w!("Copy")),
                (SAVE, w!("Save...")),
                (CLEAR, w!("Clear")),
            ] {
                add(id, w!("BUTTON"), label, WS_TABSTOP)?;
            }
            let dpi = GetDpiForWindow(hwnd);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                .as_bool()
            {
                let r = info.rcWork;
                let (w, h) = (
                    px(854, dpi).min(r.right - r.left),
                    px(496, dpi).min(r.bottom - r.top),
                );
                SetWindowPos(
                    hwnd,
                    None,
                    (r.right + r.left - w) / 2,
                    (r.bottom + r.top - h) / 2,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )?;
            }
            view.scale()?;
            Ok(view)
        }
    }

    fn scale(&mut self) -> Result<()> {
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd);
            let icon = tray::icon(GetSystemMetricsForDpi(SM_CXSMICON, dpi))?;
            send(self.hwnd, WM_SETICON, 0, icon.0 as isize);
            for i in 0..2 {
                let font = if i == 0 {
                    mono_font(dpi)?
                } else {
                    ui_font(dpi, false)?
                };
                for id in EDIT..=CLEAR {
                    if (i == 0) == (id == EDIT)
                        && let Ok(child) = GetDlgItem(Some(self.hwnd), id)
                    {
                        send(child, WM_SETFONT, font.0 as usize, 1);
                    }
                }
                let old = std::mem::replace(&mut self.fonts[i], font);
                if !old.is_invalid() {
                    let _ = DeleteObject(old.into());
                }
            }
        }
        arrange(self.hwnd);
        Ok(())
    }

    fn apply_theme(&self) {
        ui::apply(self.hwnd, &[]);
    }
    pub fn open(&mut self) -> Result<()> {
        self.apply_theme();
        self.refresh()?;
        unsafe {
            if SetTimer(Some(self.hwnd), TICK, 125, None) == 0 {
                return Err(Error::from_thread());
            }
            // A launcher may set STARTF_USESHOWWINDOW with SW_HIDE. Make
            // the first explicit tray request visible even in that case.
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            }
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            )?;
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.edit));
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn test_theme_and_hide(&mut self, light: bool) -> Result<()> {
        ui::apply_mode(self.hwnd, &[], light);
        self.scale()?;
        self.hide();
        Ok(())
    }

    fn hide(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TICK);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn status(&mut self, text: &str) -> Result<()> {
        self.feedback = Some(Instant::now());
        unsafe { SetWindowTextW(GetDlgItem(Some(self.hwnd), STATUS)?, &HSTRING::from(text)) }
    }

    fn selection(&self) -> (u32, u32) {
        let (mut start, mut end) = (0u32, 0u32);
        // EM_GETSEL's packed return truncates offsets above 64K.
        send(
            self.edit,
            EM_GETSEL,
            (&raw mut start) as usize,
            (&raw mut end) as isize,
        );
        (start, end)
    }

    fn refresh(&mut self) -> Result<()> {
        let Some(next) = logger::snapshot(self.last.revision) else {
            return Ok(());
        };
        let edit = self.edit;
        let first = send(edit, EM_GETFIRSTVISIBLELINE, 0, 0);
        let left = unsafe { GetScrollPos(edit, SB_HORZ) };
        let (a, b) = self.selection();
        let mut scroll = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            ..Default::default()
        };
        let bottom = unsafe { GetScrollInfo(edit, SB_VERT, &mut scroll) }.is_err()
            || scroll.nPos + scroll.nPage as i32 > scroll.nMax;
        let removed = (self.last.lines.len() + (next.revision - self.last.revision) as usize)
            .saturating_sub(next.lines.len());
        let offset = self
            .last
            .lines
            .iter()
            .take(removed)
            .map(|s| s.encode_utf16().count() as u32)
            .sum();
        let text = next.lines.concat();
        // One paint for the entire batch. No soft wrap: a ring record is
        // one edit line, even when the window is resized.
        send(edit, WM_SETREDRAW, 0, 0);
        let result = unsafe { SetWindowTextW(edit, &HSTRING::from(text)) };
        if result.is_ok() {
            send(
                edit,
                EM_SETSEL,
                a.saturating_sub(offset) as usize,
                b.saturating_sub(offset) as isize,
            );
            if (bottom && a == b) || self.last.lines.is_empty() {
                send(edit, WM_VSCROLL, SB_BOTTOM.0 as usize, 0);
            } else {
                let wanted = (first - removed as isize).max(0);
                let current = send(edit, EM_GETFIRSTVISIBLELINE, 0, 0);
                send(edit, EM_LINESCROLL, 0, wanted - current);
            }
            if left > 0 {
                send(
                    edit,
                    WM_HSCROLL,
                    SB_THUMBPOSITION.0 as usize | ((left as usize) << 16),
                    0,
                );
            }
            self.last = next;
        }
        send(edit, WM_SETREDRAW, 1, 0);
        unsafe {
            let _ = InvalidateRect(Some(edit), None, false);
        }
        result
    }

    fn copy(&mut self) -> Result<()> {
        self.refresh()?;
        if self.last.lines.is_empty() {
            return self.status("No entries");
        }
        let (a, b) = self.selection();
        let before = unsafe { GetClipboardSequenceNumber() };
        send(self.edit, WM_SETREDRAW, 0, 0);
        send(self.edit, EM_SETSEL, 0, -1);
        // Let the Unicode EDIT own the clipboard transfer, including
        // allocation, the NUL terminator and error handling.
        send(self.edit, WM_COPY, 0, 0);
        send(self.edit, EM_SETSEL, a as usize, b as isize);
        send(self.edit, WM_SETREDRAW, 1, 0);
        unsafe {
            let _ = InvalidateRect(Some(self.edit), None, false);
        }
        if unsafe { GetClipboardSequenceNumber() } != before {
            self.status("Copied")
        } else {
            self.status("Copy failed")
        }
    }

    fn action(&mut self, id: i32) -> Result<()> {
        match id {
            0 => self.hide(),
            VERBOSE => {
                let checked = send(
                    unsafe { GetDlgItem(Some(self.hwnd), VERBOSE)? },
                    BM_GETCHECK,
                    0,
                    0,
                ) == 1;
                logger::set_verbose(checked);
                info!("Verbose {}", if checked { "on" } else { "off" });
                self.refresh()?;
            }
            COPY => self.copy()?,
            CLEAR => {
                logger::clear();
                self.refresh()?;
                self.status("Cleared")?;
            }
            SAVE if !self.exporting => {
                self.refresh()?;
                if self.last.lines.is_empty() {
                    return self.status("No entries");
                }
                export(self.hwnd, self.last.lines.concat())?;
                self.exporting = true;
            }
            _ => (),
        }
        Ok(())
    }

    pub fn handle(&mut self, msg: &MSG) -> Result<bool> {
        if msg.hwnd == self.hwnd {
            match msg.message {
                ACTION => self.action(msg.wParam.0 as i32)?,
                WM_KEYDOWN if msg.wParam.0 == 27 => self.hide(),
                STYLE_CHANGED => {
                    self.apply_theme();
                    if msg.wParam.0 == 1 {
                        self.scale()?;
                    }
                }
                EXPORTED => {
                    self.exporting = false;
                    match msg.wParam.0 {
                        1 => self.status("Saved")?,
                        2 => self.status("Save failed")?,
                        _ => (),
                    }
                }
                WM_TIMER if msg.wParam.0 == TICK => {
                    if self
                        .feedback
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
                    {
                        self.feedback = None;
                        unsafe {
                            SetWindowTextW(GetDlgItem(Some(self.hwnd), STATUS)?, w!(""))?;
                        }
                    }
                    if !unsafe { IsIconic(self.hwnd) }.as_bool() {
                        self.refresh()?;
                    }
                }
                _ => return Ok(false),
            }
            return Ok(true);
        }
        if (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message)
            && unsafe { IsChild(self.hwnd, msg.hwnd) }.as_bool()
        {
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 == 27 {
                    self.hide();
                    return Ok(true);
                }
                if msg.hwnd == self.edit
                    && msg.wParam.0 == 65
                    && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0
                {
                    send(self.edit, EM_SETSEL, 0, -1);
                    return Ok(true);
                }
            }
            return Ok(unsafe { IsDialogMessageW(self.hwnd, msg) }.as_bool());
        }
        Ok(false)
    }
}

// A common dialog has a modal message pump. Keep it off the detector
// thread and pass an immutable snapshot taken at the time of the click.
fn export(owner: HWND, text: String) -> Result<()> {
    let inbox = crate::events::inbox();
    let owner = owner.0 as usize;
    std::thread::Builder::new()
        .name("log-export".into())
        .spawn(move || {
            let hwnd = HWND(owner as _);
            let mut path = vec![0u16; 32768];
            for (dst, c) in path.iter_mut().zip(logger::export_name().encode_utf16()) {
                *dst = c;
            }
            let mut dialog = OPENFILENAMEW {
                lStructSize: size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: hwnd,
                lpstrFilter: w!("Log files (*.log)\0*.log\0Text files (*.txt)\0*.txt\0"),
                nFilterIndex: 1,
                lpstrFile: PWSTR(path.as_mut_ptr()),
                nMaxFile: path.len() as u32,
                lpstrDefExt: w!("log"),
                lpstrTitle: w!("Save LangOSD Logs"),
                Flags: OFN_EXPLORER
                    | OFN_OVERWRITEPROMPT
                    | OFN_PATHMUSTEXIST
                    | OFN_NOCHANGEDIR
                    | OFN_DONTADDTORECENT,
                ..Default::default()
            };
            // SAFETY: The filter is double NUL terminated. Windows borrows the
            // local UTF-16 buffer only until the call returns.
            let status = if unsafe { GetSaveFileNameW(&mut dialog) }.as_bool() {
                let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
                match crate::config::atomic_write(
                    std::path::Path::new(&OsString::from_wide(&path[..end])),
                    text.as_bytes(),
                ) {
                    Ok(()) => 1,
                    Err(e) => {
                        error!("Log export failed: {:?}", e.kind());
                        2
                    }
                }
            } else {
                let code = unsafe { CommDlgExtendedError() }.0;
                if code == 0 {
                    0
                } else {
                    error!("Save dialog failed: {code:#x}");
                    2
                }
            };
            inbox.complete(hwnd, EXPORTED, status, 0);
        })
        .map_err(|_| Error::new(windows::Win32::Foundation::E_FAIL, "Cannot start export"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_completion_survives_nested_dispatch() -> Result<()> {
        let mut logs = Logs::new()?;
        logs.exporting = true;
        let inbox = crate::events::inbox();
        let worker = inbox.clone();
        let owner = logs.hwnd.0 as usize;
        std::thread::spawn(move || worker.complete(HWND(owner as _), EXPORTED, 1, 0))
            .join()
            .unwrap();
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(logs.hwnd), WM_NULL, WM_NULL, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        while let Some(event) = inbox.next() {
            logs.handle(&event)?;
        }
        assert!(!logs.exporting && logs.feedback.is_some());
        Ok(())
    }

    #[test]
    fn rows_fit_minimum_and_default_sizes() {
        for dpi in [96, 120, 144, 192] {
            for (width, height) in [(520, 210), (824, 436)] {
                let r = RECT {
                    right: px(width, dpi),
                    bottom: px(height, dpi),
                    ..Default::default()
                };
                let rows = positions(r, dpi);
                for (_, x, y, w, h) in rows {
                    assert!(
                        w > 0 && h > 0 && x >= 0 && y >= 0 && x + w <= r.right && y + h <= r.bottom
                    );
                }
                let (_, _, y, _, h) = rows[0];
                assert!(y + h < rows[1].2);
                for pair in rows[1..].windows(2) {
                    assert!(pair[0].1 + pair[0].3 < pair[1].1);
                }
            }
        }
    }
}
