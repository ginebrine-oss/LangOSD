//! Native controls forward value-only notifications to our UI-thread loop.
//! There are no borrowed Rust objects in GWLP_USERDATA or nested callbacks.
use std::{mem::size_of, sync::OnceLock};

use crate::{
    autostart,
    config::{self, Config, Theme},
    instance,
    overlay::{self, Overlay},
    tray::{self, Tray},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, HiDpi::*, WindowsAndMessaging::*},
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

const SLIDERS: [(&str, i32, i32); 6] = [
    ("Position X", 0, 100),
    ("Position Y", 0, 100),
    ("Size", 75, 150),
    ("Corner Radius", 0, 100),
    ("Opacity", 40, 100),
    ("Duration", 6, 60),
];
const SLIDER: i32 = 100;
const THEME: i32 = 120;
const FONT: i32 = 121;
const START: i32 = 122;
const RESET: i32 = 123;
const COMMAND: u32 = WM_APP + 20;
const SLIDE: u32 = WM_APP + 21;
const HIDE: u32 = WM_APP + 22;
const RESIZE: u32 = WM_APP + 23;
const TITLE: u32 = WM_APP + 24;
const RESTORE: u32 = WM_APP + 25;
const OPEN: u32 = WM_APP + 26;
const TRAY_MENU: u32 = WM_APP + 27;
const WIDTH: i32 = 432;
const HEIGHT: i32 = 374;
const LABEL_RIGHT: u32 = 2;
const ETCHED_LINE: u32 = 0x10;
const LIVE_FRAME: usize = 11;
const TRACK_POS: u32 = WM_USER; // TBM_GETPOS
static TASKBAR: OnceLock<u32> = OnceLock::new();

fn style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
}
fn px(dip: i32, dpi: u32) -> i32 {
    (dip * dpi as i32 + 48) / 96
}

struct Control {
    id: i32,
    hwnd: HWND,
    bounds: [i32; 4],
}

pub struct Settings {
    // Fields drop in declaration order, so NIM_DELETE sees a valid window.
    tray: Tray,
    window: Window,
    controls: Vec<Control>,
    fonts: Vec<String>,
    config: Config,
    dirty: bool,
    frame_pending: bool,
    show_msg: u32,
    open: bool,
}

struct Window {
    hwnd: HWND,
    font: HFONT,
}
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: Children no longer use the font after DestroyWindow.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: Private helper for synchronous control messages only. All
    // pointer arguments are valid until SendMessageW returns.
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

fn alert(hwnd: HWND, text: PCWSTR) {
    unsafe {
        MessageBoxW(Some(hwnd), text, w!("LangOSD"), MB_OK | MB_ICONWARNING);
    }
}

impl Settings {
    pub fn new(config: Config) -> Result<Self> {
        // SAFETY: Register a top-level (not message-only) window so it can
        // receive Explorer's broadcast even when settings are hidden.
        let show_msg = instance::show_message();
        let restore =
            *TASKBAR.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
        if show_msg == 0 || restore == 0 {
            return Err(Error::from_thread());
        }
        let hwnd = unsafe {
            if !InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            })
            .as_bool()
            {
                return Err(Error::from_thread());
            }
            let module = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: module,
                hIcon: tray::icon(GetSystemMetrics(SM_CXICON))?,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: instance::CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                instance::CLASS,
                w!("LangOSD Settings"),
                style(),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(module),
                None,
            )?
        };
        let window = Window {
            hwnd,
            font: HFONT::default(),
        };
        // SAFETY: Scope the UIPI exceptions to this owner and three pointer-free
        // notifications. Never allow generic commands or internal menu actions.
        for message in [tray::CALLBACK, restore, show_msg] {
            if let Err(error) =
                unsafe { ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None) }
            {
                trace!("[tray] filter {message:#x}: {error}");
            }
        }
        let tray = Tray::new(hwnd)?;
        Ok(Self {
            window,
            tray,
            config,
            show_msg,
            controls: Vec::new(),
            fonts: Vec::new(),
            dirty: false,
            frame_pending: false,
            open: false,
        })
    }

    fn control(&self, id: i32) -> HWND {
        self.controls
            .iter()
            .find(|c| c.id == id)
            .expect("known control ID")
            .hwnd
    }

    fn add(
        &mut self,
        id: i32,
        class: PCWSTR,
        label: &str,
        flags: WINDOW_STYLE,
        bounds: [i32; 4],
    ) -> Result<HWND> {
        // SAFETY: System controls copy the caption and take the child ID as HMENU.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(label),
                WS_CHILD | WS_VISIBLE | flags,
                bounds[0],
                bounds[1],
                bounds[2],
                bounds[3],
                Some(self.window.hwnd),
                Some(HMENU(id as usize as _)),
                None,
                None,
            )?
        };
        self.controls.push(Control { id, hwnd, bounds });
        Ok(hwnd)
    }

    fn build(&mut self, osd: &Overlay) -> Result<()> {
        self.fonts = osd.families()?;
        for (i, (label, lo, hi)) in SLIDERS.iter().enumerate() {
            let i = i as i32;
            let y = 16 + i * 35;
            self.add(
                200 + i,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [20, y + 4, 111, 23],
            )?;
            let slider = self.add(
                SLIDER + i,
                TRACKBAR_CLASSW,
                "",
                WS_TABSTOP | WINDOW_STYLE(TBS_NOTICKS),
                [128, y, 216, 27],
            )?;
            send(slider, TBM_SETRANGE, 1, (*lo | (*hi << 16)) as isize);
            send(slider, TBM_SETPAGESIZE, 0, if i == 5 { 2 } else { 5 });
            self.add(
                300 + i,
                w!("STATIC"),
                "",
                WINDOW_STYLE(LABEL_RIGHT),
                [346, y + 4, 66, 23],
            )?;
        }
        let combo = WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32);
        for (id, label, y) in [(THEME, "Theme", 230), (FONT, "Font", 267)] {
            self.add(
                id + 100,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [20, y + 4, 107, 23],
            )?;
            self.add(id, w!("COMBOBOX"), "", combo, [128, y, 284, 260])?;
        }
        for name in ["System", "Dark", "Light"] {
            self.add_item(THEME, name)?;
        }
        self.add_item(FONT, "Default")?;
        for name in &self.fonts {
            self.add_item(FONT, name)?;
        }
        self.add(
            400,
            w!("STATIC"),
            "",
            WINDOW_STYLE(ETCHED_LINE),
            [0, 310, WIDTH, 2],
        )?;
        self.add(
            START,
            w!("BUTTON"),
            "Start with Windows",
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            [20, 329, 214, 26],
        )?;
        self.add(
            RESET,
            w!("BUTTON"),
            "Reset to Defaults",
            WS_TABSTOP,
            [262, 326, 150, 32],
        )?;
        Ok(())
    }

    fn add_item(&self, id: i32, text: &str) -> Result<()> {
        let text = HSTRING::from(text);
        if send(self.control(id), CB_ADDSTRING, 0, text.as_ptr() as isize) < 0 {
            return Err(Error::new(E_FAIL, "Cannot add a list item"));
        }
        Ok(())
    }

    fn layout(&mut self, center: bool) -> Result<()> {
        let hwnd = self.window.hwnd;
        // SAFETY: Use the window's DPI for client and nonclient sizes. All
        // controls switch to the new font before the old font is released.
        unsafe {
            let dpi = GetDpiForWindow(hwnd).max(96);
            let unit = |v| px(v, dpi);
            let mut r = RECT {
                right: unit(WIDTH),
                bottom: unit(HEIGHT),
                ..Default::default()
            };
            AdjustWindowRectExForDpi(&mut r, style(), false, WINDOW_EX_STYLE(0), dpi)?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let mut old = RECT::default();
            GetWindowRect(hwnd, &mut old)?;
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut origin = (old.left, old.top);
            if center && GetMonitorInfoW(monitor, &mut info).as_bool() {
                let a = info.rcWork;
                origin = (
                    a.left + (a.right - a.left - w).max(0) / 2,
                    a.top + (a.bottom - a.top - h).max(0) / 2,
                );
            }
            SetWindowPos(
                hwnd,
                None,
                origin.0,
                origin.1,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
            let icon = tray::icon(GetSystemMetricsForDpi(SM_CXSMICON, dpi))?;
            send(hwnd, WM_SETICON, 0, icon.0 as isize);
            let font = CreateFontW(
                -unit(14),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            if font.is_invalid() {
                return Err(Error::new(E_FAIL, "Cannot create settings font"));
            }
            for c in &self.controls {
                send(c.hwnd, WM_SETFONT, font.0 as usize, 0);
            }
            if !self.window.font.is_invalid() {
                let _ = DeleteObject(self.window.font.into());
            }
            self.window.font = font;
            for c in &self.controls {
                let [x, y, w, h] = c.bounds.map(unit);
                MoveWindow(c.hwnd, x, y, w, h, true)?;
            }
            let _ = InvalidateRect(Some(hwnd), None, true);
            trace!("[settings] dpi={dpi} font families={}", self.fonts.len());
        }
        Ok(())
    }

    fn title(&self) {
        let dark = i32::from(!overlay::system_light());
        // SAFETY: DWM reads one BOOL synchronously. Older systems may ignore it.
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.window.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of::<i32>() as u32,
            );
        }
    }

    fn value_label(&self, index: i32, pos: i32) -> Result<()> {
        let text = if index == 5 {
            format!("{} ms", pos * 50)
        } else {
            format!("{pos}%")
        };
        unsafe { SetWindowTextW(self.control(300 + index), &HSTRING::from(text)) }
    }

    fn sync(&self) -> Result<()> {
        let c = &self.config;
        let values = [
            c.pos_x_percent.round() as i32,
            c.pos_y_percent.round() as i32,
            c.scale_percent as i32,
            c.corner_radius_percent as i32,
            c.opacity_percent as i32,
            ((c.duration_ms + 25) / 50) as i32,
        ];
        for (i, pos) in values.into_iter().enumerate() {
            send(self.control(SLIDER + i as i32), TBM_SETPOS, 1, pos as isize);
            self.value_label(i as i32, pos)?;
        }
        let theme = match c.theme {
            Theme::System => 0,
            Theme::Dark => 1,
            Theme::Light => 2,
        };
        send(self.control(THEME), CB_SETCURSEL, theme, 0);
        let index = self
            .fonts
            .iter()
            .position(|name| name.eq_ignore_ascii_case(&c.font_family))
            .map_or(0, |i| i + 1);
        send(self.control(FONT), CB_SETCURSEL, index, 0);
        Ok(())
    }

    fn sync_start(&self) {
        let status = autostart::enabled();
        let check = self.control(START);
        unsafe {
            let _ =
                windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(check, status.is_ok());
        }
        send(check, BM_SETCHECK, usize::from(status.unwrap_or(false)), 0);
    }

    fn open(&mut self, osd: &mut Overlay) -> Result<()> {
        let first = self.controls.is_empty();
        if first {
            self.build(osd)?;
        }
        self.sync_start();
        self.title();
        if !self.open {
            self.sync()?;
            self.layout(first)?;
        }
        // SAFETY: Only an explicit settings request activates this window.
        unsafe {
            SetWindowPos(
                self.window.hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            )?;
            let _ = SetForegroundWindow(self.window.hwnd);
        }
        self.open = true;
        osd.preview_on(self.window.hwnd)
    }

    fn save(&mut self) {
        if self.dirty {
            if let Err(e) = config::save(&self.config) {
                trace!("[error] save: {e}");
                alert(
                    self.window.hwnd,
                    w!("Could not save config.toml. Check the permissions for the LangOSD folder."),
                );
            } else {
                self.dirty = false;
            }
        }
    }

    fn close(&mut self, osd: &mut Overlay) -> Result<()> {
        self.save();
        if self.frame_pending {
            self.apply_frame(osd)?;
        }
        self.open = false;
        unsafe {
            let _ = ShowWindow(self.window.hwnd, SW_HIDE);
        }
        osd.set_preview(false)
    }

    fn slide(&mut self, id: i32, end: bool, osd: &mut Overlay) -> Result<()> {
        let i = id - SLIDER;
        if !(0..6).contains(&i) {
            return Ok(());
        }
        let pos = send(self.control(id), TRACK_POS, 0, 0) as i32;
        match i {
            0 => self.config.pos_x_percent = pos as f32,
            1 => self.config.pos_y_percent = pos as f32,
            2 => self.config.scale_percent = pos as u16,
            3 => self.config.corner_radius_percent = pos as u8,
            4 => self.config.opacity_percent = pos as u8,
            5 => self.config.duration_ms = (pos * 50) as u32,
            _ => unreachable!(),
        }
        self.value_label(i, pos)?;
        self.dirty = true;
        if end {
            self.save();
            return self.apply_frame(osd);
        }
        // Coalesce rapid thumb notifications into one draw per timer tick.
        // Never restart an outstanding timer, or dragging could starve it.
        if !self.frame_pending {
            self.frame_pending =
                unsafe { SetTimer(Some(self.window.hwnd), LIVE_FRAME, 15, None) } != 0;
            if !self.frame_pending {
                return self.apply_frame(osd);
            }
        }
        Ok(())
    }

    fn apply_frame(&mut self, osd: &mut Overlay) -> Result<()> {
        if self.frame_pending {
            unsafe {
                let _ = KillTimer(Some(self.window.hwnd), LIVE_FRAME);
            }
            self.frame_pending = false;
        }
        osd.update_config(self.config.clone())
    }

    fn command(&mut self, wp: usize, osd: &mut Overlay) -> Result<()> {
        let id = (wp & 0xffff) as i32;
        let code = (wp >> 16) as u32;
        match (id, code) {
            (THEME, CBN_SELCHANGE) => {
                self.config.theme = match send(self.control(THEME), CB_GETCURSEL, 0, 0) {
                    1 => Theme::Dark,
                    2 => Theme::Light,
                    _ => Theme::System,
                }
            }
            (FONT, CBN_SELCHANGE) => {
                let index = send(self.control(FONT), CB_GETCURSEL, 0, 0);
                self.config.font_family = self
                    .fonts
                    .get((index - 1) as usize)
                    .cloned()
                    .unwrap_or_default();
            }
            (RESET, BN_CLICKED) => {
                self.config = Config::default();
                self.sync()?;
            }
            (START, BN_CLICKED) => {
                let checked = send(self.control(START), BM_GETCHECK, 0, 0) == 1;
                if let Err(e) = autostart::set(checked) {
                    trace!("[error] startup: {e}");
                    alert(
                        self.window.hwnd,
                        w!("Could not update the Windows startup entry."),
                    );
                }
                self.sync_start();
                return Ok(());
            }
            (id, _) if id == IDCANCEL.0 => return self.close(osd),
            _ => return Ok(()),
        }
        self.dirty = true;
        self.save();
        self.apply_frame(osd)
    }

    pub fn handle(&mut self, msg: &MSG, osd: &mut Overlay) -> Result<bool> {
        let hwnd = self.window.hwnd;
        if msg.hwnd == hwnd {
            match msg.message {
                m if m == self.show_msg || m == OPEN => self.open(osd)?,
                RESTORE => self.tray.restore(),
                WM_TIMER if msg.wParam.0 == LIVE_FRAME && self.frame_pending => {
                    self.apply_frame(osd)?
                }
                WM_KEYDOWN if msg.wParam.0 == 27 && self.open => self.close(osd)?,
                WM_TIMER if msg.wParam.0 == tray::RETRY => self.tray.restore(),
                TRAY_MENU => match self.tray.menu()? {
                    tray::SETTINGS => self.open(osd)?,
                    tray::EXIT => {
                        self.save();
                        unsafe {
                            PostQuitMessage(0);
                        }
                    }
                    _ => (),
                },
                HIDE => self.close(osd)?,
                COMMAND if self.open => self.command(msg.wParam.0, osd)?,
                SLIDE if self.open => self.slide(
                    msg.lParam.0 as i32,
                    (msg.wParam.0 & 0xffff) as u32 == TB_ENDTRACK,
                    osd,
                )?,
                RESIZE if self.open => {
                    self.layout(false)?;
                    osd.update_config(self.config.clone())?;
                }
                TITLE if self.open => self.title(),
                _ => return Ok(false),
            }
            return Ok(true);
        }
        if self.open && (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) {
            // SAFETY: Let the dialog manager implement keyboard navigation,
            // including Esc/IDCANCEL and normal combo-box drop-down behavior.
            return Ok(unsafe { IsDialogMessageW(hwnd, msg) }.as_bool());
        }
        Ok(false)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Extract transient data synchronously. Forward only numeric IDs
    // to the outer event loop; Win32 may re-enter this procedure at any time.
    unsafe {
        let (event, data) = match msg {
            // Explorer can notify WndProc directly during GetMessageW. Never
            // enter a modal menu here. Both sent and dispatched callbacks
            // become a single private event handled by the outer UI loop.
            tray::CALLBACK => {
                trace!(
                    "[tray] wparam={:#x} loword={:#x} hiword={:#x} lparam={:#x} loword={:#x} hiword={:#x} send_flags={:#x}",
                    wp.0,
                    wp.0 as u16,
                    (wp.0 >> 16) as u16,
                    lp.0,
                    lp.0 as u16,
                    (lp.0 >> 16) as u16,
                    InSendMessageEx(None)
                );
                match tray::click(wp, lp) {
                    Some(tray::Click::Settings) => (OPEN, 0),
                    Some(tray::Click::Menu) => (TRAY_MENU, 0),
                    None => return LRESULT(0),
                }
            }
            WM_CLOSE => (HIDE, 0),
            WM_COMMAND => (COMMAND, 0),
            WM_HSCROLL if lp.0 != 0 => (SLIDE, GetDlgCtrlID(HWND(lp.0 as _)) as isize),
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
                (RESIZE, 0)
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => (TITLE, 0),
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let dc = HDC(wp.0 as _);
                SetBkMode(dc, TRANSPARENT);
                return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
            }
            m if TASKBAR.get() == Some(&m) => (RESTORE, 0),
            m if m >= 0xc000 && m == instance::show_message() => (OPEN, 0),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        };
        let _ = PostMessageW(Some(hwnd), event, WPARAM(wp.0 & 0xffff_ffff), LPARAM(data));
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_notify_bypasses_the_queue_but_wndproc_forwards_each_action_once() -> Result<()> {
        use std::{
            thread,
            time::{Duration, Instant},
        };
        // SAFETY: This private hidden window uses the production window proc.
        // The sender gets only its numeric HWND, never a Rust pointer. It
        // finishes before the owning thread destroys the window.
        unsafe {
            let name = w!("LangOSD.TrayRoutingTest");
            let module = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                hInstance: module,
                lpfnWndProc: Some(window_proc),
                lpszClassName: name,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                name,
                w!(""),
                style(),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module),
                None,
            )?;
            let owner = Window {
                hwnd,
                font: HFONT::default(),
            };
            let handle = hwnd.0 as usize;
            // SendNotifyMessageW from a different thread reproduces the
            // ISMEX_NOTIFY path observed with Explorer. PostMessage alone
            // would have passed even with the old queue-only receiver.
            thread::spawn(move || {
                for event in [
                    WM_RBUTTONDOWN,
                    WM_RBUTTONUP,
                    WM_LBUTTONDOWN,
                    WM_LBUTTONUP,
                    WM_LBUTTONDBLCLK,
                    WM_LBUTTONUP,
                ] {
                    SendNotifyMessageW(
                        HWND(handle as _),
                        tray::CALLBACK,
                        WPARAM(1),
                        LPARAM(event as isize),
                    )
                    .unwrap();
                }
            })
            .join()
            .unwrap();
            let mut events = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut msg = MSG::default();
            loop {
                // PeekMessage delivers nonqueued notifications first, even
                // though its filter selects only our two internal messages.
                if PeekMessageW(&mut msg, Some(hwnd), OPEN, TRAY_MENU, PM_REMOVE).as_bool() {
                    events.push(msg.message);
                } else if events.len() >= 2 || Instant::now() >= deadline {
                    break;
                } else {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            drop(owner);
            UnregisterClassW(name, Some(module))?;
            assert_eq!(events, [TRAY_MENU, OPEN]);
        }
        Ok(())
    }

    #[test]
    fn controls_fit_at_supported_scales() {
        for dpi in [96, 120, 144, 192] {
            assert!(px(346, dpi) + px(66, dpi) < px(WIDTH, dpi));
            assert!(px(326, dpi) + px(32, dpi) < px(HEIGHT, dpi));
            assert!(px(16 + 5 * 35, dpi) + px(27, dpi) < px(230, dpi));
        }
    }
}
