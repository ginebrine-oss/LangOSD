use std::mem::size_of;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        Globalization::{GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SISO639LANGNAME},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Input::KeyboardAndMouse::{GetKeyboardLayout, HKL},
            WindowsAndMessaging::{
                EnumChildWindows, GUITHREADINFO, GetClassNameW, GetForegroundWindow,
                GetGUIThreadInfo, GetWindowThreadProcessId, IsChild, IsWindowVisible,
            },
        },
    },
    core::{BOOL, PCWSTR, PWSTR},
};

pub struct ShowLayout {
    pub window: HWND,
    pub code: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Target {
    window: HWND,
    owner: u32,
    input: u32,
}

#[derive(Default)]
struct History(Option<(Target, HKL)>);

impl History {
    // Keep the previous layout across the taskbar popup. A different app
    // resets it even if the new UWP frame does not yet have an input child.
    fn foreground(&mut self, window: HWND, kind: Kind) {
        if kind != Kind::Flyout && self.0.is_some_and(|(prev, _)| prev.window != window) {
            self.0 = None;
        }
    }

    fn observe(&mut self, target: Target, hkl: HKL, preview: bool) -> Option<ShowLayout> {
        // A preview follows the focused layout even on a new baseline.
        // Normal notifications still require a change in the same editor.
        let baseline = self.0.map(|(prev, _)| prev) != Some(target);
        if !(self.changed(target, hkl) || preview && baseline) {
            return None;
        }
        let code = language(hkl).unwrap_or_else(|| {
            trace!("[locale] no ISO code for {hkl:?}");
            "??".into()
        });
        Some(ShowLayout {
            window: target.window,
            code,
        })
    }

    fn changed(&mut self, target: Target, layout: HKL) -> bool {
        let old = self.0.replace((target, layout));
        match old {
            Some((prev, hkl)) if prev == target => {
                if hkl == layout {
                    return false;
                }
                // Only the class and opaque handle identify the foreground window.
                info!(
                    "Layout {} -> {} | {} | {:?}",
                    language(hkl).as_deref().unwrap_or("??"),
                    language(layout).as_deref().unwrap_or("??"),
                    class_name(target.window),
                    target.window
                );
                true
            }
            _ => {
                trace!("[baseline] {target:?} {layout:?}");
                false
            }
        }
    }
}

#[derive(Default)]
pub struct Detector {
    history: History,
    // Resolve shell processes once per foreground transition.
    foreground: Option<(HWND, u32, Kind)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    App,
    Frame,
    Flyout,
}

impl Detector {
    pub fn application(&self) -> Option<HWND> {
        self.foreground
            .and_then(|(window, _, kind)| (kind != Kind::Flyout).then_some(window))
    }

    pub fn poll(&mut self, preview: bool) -> Option<ShowLayout> {
        // SAFETY: HWNDs are borrowed snapshots. Invalid handles are skipped.
        let window = unsafe { GetForegroundWindow() };
        if window.is_invalid() {
            return None;
        }
        let mut pid = 0;
        let owner = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        if owner == 0 {
            return None;
        }

        let kind = match self.foreground {
            Some((hwnd, thread, kind)) if hwnd == window && thread == owner => kind,
            _ => {
                let class = class_name(window);
                if class.is_empty() {
                    return None;
                }
                let kind = classify(&class, pid);
                trace!(
                    "[foreground] {window:?} class={class} tid={owner} transient={}",
                    kind == Kind::Flyout
                );
                self.foreground = Some((window, owner, kind));
                self.history.foreground(window, kind);
                kind
            }
        };
        let input = match kind {
            // Keep the previous sample until the user returns from the taskbar.
            Kind::Flyout => return None,
            Kind::Frame => frame_thread(window, owner, pid)?,
            // Settings and its common dialog can temporarily have no focused
            // child. Their input belongs to the foreground owner thread.
            Kind::App if preview && pid == std::process::id() => owner,
            Kind::App => editor_thread(window, owner)?,
        };
        let target = Target {
            window,
            owner,
            input,
        };
        // SAFETY: A nonzero thread ID avoids querying our own keyboard layout.
        let hkl = unsafe { GetKeyboardLayout(input) };
        if hkl.is_invalid() || unsafe { GetForegroundWindow() } != window {
            return None;
        }
        self.history.observe(target, hkl, preview)
    }
}

fn class_name(window: HWND) -> String {
    let mut buf = [0; 256];
    // SAFETY: Win32 receives a bounded writable UTF-16 buffer.
    let len = unsafe { GetClassNameW(window, &mut buf) };
    String::from_utf16_lossy(&buf[..len as usize])
}

fn classify(class: &str, pid: u32) -> Kind {
    match class {
        "ApplicationFrameWindow" => Kind::Frame,
        "Shell_TrayWnd"
        | "Shell_SecondaryTrayWnd"
        | "NotifyIconOverflowWindow"
        | "TopLevelWindowForOverflowXamlIsland"
        | "ControlCenterWindow"
        | "InputSwitchWnd"
        | "XamlExplorerHostIslandWindow"
        | "#32768" => Kind::Flyout,
        "Windows.UI.Core.CoreWindow"
        | "Windows.UI.Composition.DesktopWindowContentBridge"
        | "Microsoft.UI.Content.DesktopChildSiteBridge"
        | "WinUIDesktopWin32WindowClass"
            if shell_process(pid) =>
        {
            Kind::Flyout
        }
        _ => Kind::App,
    }
}

// A hosted editor (WinUI, XAML, RichEdit) can have its own input thread.
// Query the actual focus instead of picking a child from an inactive tab.
// A transient missing focus must not replace the last editor sample.
fn editor_thread(window: HWND, owner: u32) -> Option<u32> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: The owner comes from the current foreground HWND. Validate
    // the borrowed focus against that window and skip stale handles.
    unsafe {
        if GetGUIThreadInfo(owner, &mut info).is_err() {
            return Some(owner);
        }
        if info.hwndFocus == window {
            return Some(owner);
        }
        if info.hwndFocus.is_invalid() || !IsChild(window, info.hwndFocus).as_bool() {
            return None;
        }
        let thread = GetWindowThreadProcessId(info.hwndFocus, None);
        (thread != 0).then_some(thread)
    }
}

fn shell_process(pid: u32) -> bool {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: The query writes at most len UTF-16 units. Close the owned handle
    // on both success and failure, before inspecting the copied name.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        if result.is_err() {
            return false;
        }
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    matches!(
        path.rsplit('\\')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "textinputhost.exe"
            | "shellexperiencehost.exe"
            | "shellhost.exe"
            | "inputswitchhost.exe"
            | "inputswitch.exe"
    )
}

struct Children {
    host_pid: u32,
    core: Option<u32>,
    other: Option<u32>,
}

unsafe extern "system" fn visit(child: HWND, param: LPARAM) -> BOOL {
    // SAFETY: EnumChildWindows calls us synchronously with the unique pointer
    // supplied by frame_thread. The stack object outlives every callback.
    let found = unsafe { &mut *(param.0 as *mut Children) };
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(child, Some(&mut pid)) };
    if tid != 0 && pid != found.host_pid && unsafe { IsWindowVisible(child) }.as_bool() {
        if class_name(child) == "Windows.UI.Core.CoreWindow" {
            found.core = Some(tid);
            return BOOL(0);
        }
        found.other.get_or_insert(tid);
    }
    BOOL(1)
}

fn frame_thread(window: HWND, owner: u32, host_pid: u32) -> Option<u32> {
    let mut found = Children {
        host_pid,
        core: None,
        other: None,
    };
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: All output storage is initialized and local to this synchronous call.
    unsafe {
        if GetGUIThreadInfo(owner, &mut info).is_ok() && IsChild(window, info.hwndFocus).as_bool() {
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(info.hwndFocus, Some(&mut pid));
            if thread != 0 && pid != host_pid {
                return Some(thread);
            }
        }
        let _ = EnumChildWindows(Some(window), Some(visit), LPARAM((&raw mut found) as isize));
    }
    found.core.or(found.other)
}

fn language(hkl: HKL) -> Option<String> {
    let lang_id = (hkl.0 as usize & 0xffff) as u32;
    let mut locale = [0; 85];
    let mut code = [0; 16];
    // SAFETY: The low word is a LANGID with the default sort order. Only pass
    // the locale pointer after LCIDToLocaleName writes a terminated name.
    unsafe {
        if LCIDToLocaleName(lang_id, Some(&mut locale), 0) <= 1 {
            return None;
        }
        let n = GetLocaleInfoEx(
            PCWSTR(locale.as_ptr()),
            LOCALE_SISO639LANGNAME,
            Some(&mut code),
        );
        iso_code(&code, n)
    }
}

fn iso_code(code: &[u16], n: i32) -> Option<String> {
    if !(3..=4).contains(&n) {
        return None;
    }
    let (nul, letters) = code.get(..n as usize)?.split_last()?;
    let text = String::from_utf16(letters).ok()?;
    (*nul == 0 && text.bytes().all(|b| b.is_ascii_alphabetic())).then(|| text.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: usize) -> Target {
        Target {
            window: HWND(id as _),
            owner: 7,
            input: 7,
        }
    }

    const EN: HKL = HKL(0x04090409usize as _);
    const UK: HKL = HKL(0x00020422usize as _);

    #[test]
    fn same_window_only_and_no_duplicates() {
        let mut h = History::default();
        assert!(!h.changed(target(1), EN));
        assert!(!h.changed(target(1), EN));
        assert!(h.changed(target(1), UK));
        assert!(!h.changed(target(1), UK));
        assert!(h.changed(target(1), EN));
    }

    #[test]
    fn only_confirmed_app_windows_can_dismiss_an_osd() {
        let mut d = Detector::default();
        assert!(d.application().is_none());
        let window = target(1).window;
        for kind in [Kind::Flyout, Kind::Frame, Kind::App] {
            d.foreground = Some((window, 1, kind));
            assert_eq!(d.application(), (kind != Kind::Flyout).then_some(window));
        }
    }

    #[test]
    fn alt_tab_between_different_layouts_is_silent() {
        let mut h = History::default();
        assert!(!h.changed(target(1), EN));
        assert!(!h.changed(target(2), UK));
        assert!(!h.changed(target(1), EN));
    }

    #[test]
    fn notepad_follows_the_editor_with_a_stable_owner() {
        for name in [
            "Notepad",
            "CabinetWClass",
            "WinUIDesktopWin32WindowClass",
            "CustomEditor",
        ] {
            assert!(classify(name, 0) == Kind::App);
        }
        let mut history = History::default();
        let editor = Target {
            input: 12,
            ..target(1)
        };
        assert!(!history.changed(editor, EN));
        // A shell popup suspends sampling without replacing the input thread.
        history.foreground(target(2).window, Kind::Flyout);
        history.foreground(editor.window, Kind::App);
        assert!(history.changed(editor, UK));
        assert!(!history.changed(editor, UK));
        assert!(!history.changed(target(2), EN));
    }

    #[test]
    fn pinned_preview_tracks_layout_across_apps_without_normal_alt_tab_events() {
        let mut h = History::default();
        let ru = HKL(0x04190419usize as _);
        assert_eq!(h.observe(target(1), EN, true).unwrap().code, "EN");
        assert!(h.observe(target(1), EN, true).is_none());
        assert_eq!(h.observe(target(1), UK, true).unwrap().code, "UK");
        h.foreground(target(3).window, Kind::Flyout);
        assert_eq!(h.observe(target(1), ru, true).unwrap().code, "RU");
        assert_eq!(h.observe(target(2), EN, true).unwrap().code, "EN");
        assert!(h.observe(target(1), UK, false).is_none());
        assert_eq!(h.observe(target(1), EN, false).unwrap().code, "EN");
    }

    #[test]
    fn new_frame_child_starts_with_a_fresh_baseline() {
        let mut h = History::default();
        assert!(!h.changed(target(1), EN));
        assert!(!h.changed(
            Target {
                input: 10,
                ..target(1)
            },
            UK
        ));
    }

    #[test]
    fn taskbar_change_is_reported_once_but_cancel_is_silent() {
        let mut history = History::default();
        let app = target(1);
        assert!(!history.changed(app, EN));
        for layout in [EN, UK] {
            history.foreground(target(2).window, Kind::Flyout);
            history.foreground(app.window, Kind::App);
            assert_eq!(history.changed(app, layout), layout == UK);
            assert!(!history.changed(app, layout));
        }
    }

    #[test]
    fn unready_frame_breaks_the_old_baseline() {
        let mut history = History::default();
        assert!(!history.changed(target(1), EN));
        history.foreground(target(2).window, Kind::Frame);
        assert!(!history.changed(target(1), UK));
    }

    #[test]
    fn taskbar_and_app_classes_are_distinct() {
        assert!(classify("Shell_TrayWnd", 0) == Kind::Flyout);
        assert!(classify("Shell_SecondaryTrayWnd", 0) == Kind::Flyout);
        assert!(classify("ApplicationFrameWindow", 0) == Kind::Frame);
        assert!(classify("CASCADIA_HOSTING_WINDOW_CLASS", 0) == Kind::App);
    }

    #[test]
    fn iso_lengths_and_unknown_preview() {
        for (raw, expected) in [
            ("uk\0", Some("UK")),
            ("kok\0", Some("KOK")),
            ("x\0", None),
            ("abcd\0", None),
            ("a1\0", None),
            ("abc", None),
        ] {
            let units = raw.encode_utf16().collect::<Vec<_>>();
            assert_eq!(iso_code(&units, units.len() as i32).as_deref(), expected);
        }
        assert_eq!(
            History::default()
                .observe(target(1), HKL(0xffffusize as _), true)
                .unwrap()
                .code,
            "??"
        );
    }

    #[test]
    fn locale_codes_use_the_low_word() {
        assert_eq!(language(EN).as_deref(), Some("EN"));
        assert_eq!(language(UK).as_deref(), Some("UK"));
        assert_eq!(language(HKL(0x04070407usize as _)).as_deref(), Some("DE"));
        assert_eq!(language(HKL(0x04190419usize as _)).as_deref(), Some("RU"));
    }
}
