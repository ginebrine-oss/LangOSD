//! Native controls forward value-only notifications to our UI-thread loop.
//! There are no borrowed Rust objects in GWLP_USERDATA or nested callbacks.
mod colors;
use crate::ui_theme::{self as ui, control_font, px, ui_font};
mod inputs;

use std::{mem::size_of, sync::OnceLock};

use crate::{
    autostart,
    config::{self, Config, Field, Theme},
    instance,
    overlay::{self, Overlay},
    tray::{self, Tray},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::*,
            HiDpi::*,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR, PWSTR, Result, w},
};

const SLIDERS: [(&str, i32, i32); 6] = [
    ("Position X", 0, 100),
    ("Position Y", 0, 100),
    ("Size", 75, 150),
    ("Corner Radius", 0, 100),
    ("Background Opacity", 25, 100),
    ("Duration", 300, 3000),
];
const SLIDER: i32 = 100;
const THEME: i32 = 120;
const FONT: i32 = 121;
const START: i32 = 122;
const RESET: i32 = 123;
const FONT_SWATCH: i32 = 124;
const BG_SWATCH: i32 = 125;
const BORDER: i32 = 126;
const NUMBER: i32 = 300;
const NUMBERS: std::ops::Range<i32> = NUMBER..NUMBER + SLIDERS.len() as i32;
const FONT_HEX: i32 = 306;
const BG_HEX: i32 = 307;
const EDIT_IDS: std::ops::Range<i32> = NUMBER..BG_HEX + 1;
const COLOR_PICKED: u32 = WM_APP + 28;
const COMMAND: u32 = WM_APP + 20;
const SLIDE: u32 = WM_APP + 21;
const HIDE: u32 = WM_APP + 22;
const RESIZE: u32 = WM_APP + 23;
const THEME_CHANGED: u32 = WM_APP + 24;
const RESTORE: u32 = WM_APP + 25;
const OPEN: u32 = WM_APP + 26;
const TRAY_MENU: u32 = WM_APP + 27;
const MOVED: u32 = WM_APP + 29;
const WIDTH: i32 = 820;
const LABEL_WIDTH: i32 = 146;
const RESET_ROW: i32 = 500;
const ROWS: [(i32, Field); 11] = [
    (SLIDER, Field::PositionX),
    (SLIDER + 1, Field::PositionY),
    (SLIDER + 2, Field::Size),
    (SLIDER + 3, Field::CornerRadius),
    (SLIDER + 4, Field::BackgroundOpacity),
    (SLIDER + 5, Field::Duration),
    (THEME, Field::Theme),
    (FONT, Field::Font),
    (FONT_HEX, Field::FontColor),
    (BG_HEX, Field::BackgroundColor),
    (BORDER, Field::ShowBorder),
];
const RESET_IDS: std::ops::Range<i32> = RESET_ROW..RESET_ROW + ROWS.len() as i32;
const RESET_GLYPH: PCWSTR = w!("\u{e777}"); // Reset in Segoe MDL2 Assets
const HEIGHT: i32 = 450;
const CARD: i32 = 386;
const LEFT: i32 = 16;
const RIGHT: i32 = LEFT + CARD + 16;
const BOTTOM: i32 = 386;
fn row_position(i: i32) -> (i32, i32) {
    match i {
        0..=3 => (LEFT, 64 + i * 63),
        5 => (LEFT, 64 + 4 * 63),
        4 => (RIGHT, 64),
        _ => (RIGHT, 138 + (i - 6) * 48),
    }
}
const LIVE_FRAME: usize = 11;
const TRACK_POS: u32 = WM_USER; // TBM_GETPOS
static TASKBAR: OnceLock<u32> = OnceLock::new();

fn style() -> WINDOW_STYLE {
    WS_CLIPCHILDREN | WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
}
// Keep the OS title bar at monitor DPI. Only compact the client area if
// the scaled form would otherwise exceed this monitor's work area.
fn fit_dpi(dpi: u32, width: i32, height: i32) -> u32 {
    let limit = (width * 96 / WIDTH).min(height * 96 / HEIGHT);
    dpi.min(limit.max(1) as u32)
}

fn reset_button_font(dpi: u32, fallback: HFONT) -> HFONT {
    let Ok(font) = control_font(dpi, 13, w!("Segoe MDL2 Assets")) else {
        return fallback;
    };
    // SAFETY: CreateFontW can silently substitute a font. Check the private
    // glyph in a temporary DC before using it on any buttons.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if !dc.is_invalid() {
            let old = SelectObject(dc, font.into());
            let mut glyph = u16::MAX;
            let count =
                GetGlyphIndicesW(dc, RESET_GLYPH, 1, &mut glyph, GGI_MARK_NONEXISTING_GLYPHS);
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            if count == 1 && glyph != u16::MAX && glyph != 0 {
                return font;
            }
        }
        let _ = DeleteObject(font.into());
    }
    fallback
}

struct Control {
    id: i32,
    hwnd: HWND,
    bounds: [i32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Empty,
    Ready,
    Open,
}

pub struct Settings {
    // Fields drop in declaration order, so NIM_DELETE sees a valid window.
    tray: Tray,
    logs: Option<crate::logs_ui::Logs>,
    window: Window,
    controls: Vec<Control>,
    fonts: Vec<String>,
    config: Config,
    dirty: bool,
    frame_pending: bool,
    show_msg: u32,
    phase: Phase,
    load_state: config::LoadState,
    picking: bool,
}

struct Window {
    hwnd: HWND,
    font: HFONT,
    reset_font: HFONT,
    header: HFONT,
}
impl Window {
    fn release_fonts(&mut self) {
        // SAFETY: The controls were destroyed or switched to new fonts.
        unsafe {
            if !self.header.is_invalid() {
                let _ = DeleteObject(self.header.into());
            }
            if !self.reset_font.is_invalid() && self.reset_font != self.font {
                let _ = DeleteObject(self.reset_font.into());
            }
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: Children no longer use the font after DestroyWindow.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            self.release_fonts();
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
    pub fn new(config: Config, load_state: config::LoadState) -> Result<Self> {
        // SAFETY: Register a top-level (not message-only) window so it can
        // receive Explorer's broadcast even when settings are hidden.
        let show_msg = instance::show_message();
        let restore =
            *TASKBAR.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
        if show_msg == 0 || restore == 0 {
            return Err(Error::from_thread());
        }
        let class_name = if cfg!(test) {
            w!("LangOSD.SettingsTest")
        } else {
            instance::CLASS
        };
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

                lpszClassName: class_name,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0
                && windows::Win32::Foundation::GetLastError()
                    != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
            {
                return Err(Error::from_thread());
            }
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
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
            reset_font: HFONT::default(),
            header: HFONT::default(),
        };
        // SAFETY: Scope the UIPI exceptions to this owner and three pointer-free
        // notifications. Never allow generic commands or internal menu actions.
        for message in [tray::CALLBACK, restore, show_msg] {
            if let Err(error) =
                unsafe { ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None) }
            {
                warn!("[tray] filter {message:#x}: {error}");
            }
        }
        let tray = Tray::new(hwnd)?;
        Ok(Self {
            window,
            tray,
            logs: None,
            config,
            show_msg,
            controls: Vec::new(),
            fonts: Vec::new(),
            dirty: false,
            frame_pending: false,
            phase: Phase::Empty,
            load_state,
            picking: false,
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

    fn add_reset(&mut self, tips: HWND, id: i32, y: i32) -> Result<()> {
        let row = ROWS
            .iter()
            .position(|&(control, _)| control == id)
            .expect("known row");
        let button = self.add(
            RESET_ROW + row as i32,
            w!("BUTTON"),
            "",
            WS_TABSTOP,
            [row_position(row as i32).0 + CARD - 46, y, 28, 27],
        )?;
        // TTF_SUBCLASS relays mouse events without a Rust callback. The
        // tooltip borrows this static string for the lifetime of the owner.
        let tool = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: self.window.hwnd,
            uId: button.0 as usize,
            lpszText: PWSTR(w!("Reset to default").0.cast_mut()),
            ..Default::default()
        };
        if send(tips, TTM_ADDTOOLW, 0, (&raw const tool) as isize) == 0 {
            return Err(Error::new(E_FAIL, "Cannot attach reset tooltip"));
        }
        Ok(())
    }

    fn build(&mut self, osd: &Overlay) -> Result<()> {
        self.build_with(|ui, tips| {
            ui.fonts = osd.families()?;
            ui.create_controls(tips)
        })
    }

    fn build_with(&mut self, create: impl FnOnce(&mut Self, HWND) -> Result<()>) -> Result<()> {
        debug_assert_eq!(self.phase, Phase::Empty);
        // SAFETY: Windows destroys this owned popup with the settings window.
        let tips = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                TOOLTIPS_CLASSW,
                w!(""),
                WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                Some(self.window.hwnd),
                None,
                None,
                None,
            )?
        };
        if let Err(error) = create(self, tips) {
            // Remove tooltip subclasses before destroying their target windows.
            unsafe {
                let _ = DestroyWindow(tips);
                for control in self.controls.drain(..).rev() {
                    let _ = DestroyWindow(control.hwnd);
                }
            }
            self.fonts.clear();
            return Err(error);
        }
        self.phase = Phase::Ready;
        Ok(())
    }

    fn create_controls(&mut self, tips: HWND) -> Result<()> {
        for (id, x, label) in [(400, LEFT, "Layout && Timing"), (401, RIGHT, "Appearance")] {
            self.add(
                id,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [x + 20, 31, CARD - 40, 28],
            )?;
        }
        for (i, (label, lo, hi)) in SLIDERS.iter().enumerate() {
            let i = i as i32;
            let (x, y) = row_position(i);
            self.add(
                200 + i,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [x + 20, y + 3, LABEL_WIDTH + 30, 23],
            )?;
            let slider = self.add(
                SLIDER + i,
                TRACKBAR_CLASSW,
                "",
                WS_TABSTOP | WINDOW_STYLE(TBS_NOTICKS),
                [x + 14, y + 27, CARD - 28, 30],
            )?;
            send(slider, TBM_SETRANGE, 1, (*lo | (*hi << 16)) as isize);
            send(slider, TBM_SETPAGESIZE, 0, if i == 5 { 100 } else { 5 });
            if i == 5 {
                send(slider, TBM_SETLINESIZE, 0, 50);
            }
            self.add_edit(NUMBER + i, [x + CARD - 138, y + 1, 54, 24])?;
            self.add(
                320 + i,
                w!("STATIC"),
                if i == 5 { "ms" } else { "%" },
                WINDOW_STYLE(0),
                [x + CARD - 78, y + 3, 26, 23],
            )?;
            self.add_reset(tips, SLIDER + i, y)?;
        }
        let combo = WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32);
        for (id, label, y) in [
            (THEME, "Theme", row_position(6).1),
            (FONT, "Font", row_position(7).1),
        ] {
            self.add(
                id + 100,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [RIGHT + 20, y + 3, 90, 23],
            )?;
            self.add(id, w!("COMBOBOX"), "", combo, [RIGHT + 116, y, 216, 260])?;
            self.add_reset(tips, id, y)?;
        }
        for name in ["System", "Dark", "Light"] {
            self.add_item(THEME, name)?;
        }
        self.add_item(FONT, "Default")?;
        for name in &self.fonts {
            self.add_item(FONT, name)?;
        }
        for (row, label, edit, button) in [
            (8, "Font Color", FONT_HEX, FONT_SWATCH),
            (9, "Background Color", BG_HEX, BG_SWATCH),
        ] {
            let y = row_position(row).1;
            self.add(
                200 + row,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [RIGHT + 20, y + 3, LABEL_WIDTH, 23],
            )?;
            self.add(
                button,
                w!("BUTTON"),
                label,
                WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                [RIGHT + 183, y, 27, 27],
            )?;
            self.add_edit(edit, [RIGHT + 221, y + 1, 111, 24])?;
            self.add_reset(tips, edit, y)?;
        }
        self.add(
            BORDER,
            w!("BUTTON"),
            "Show Border",
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            [RIGHT + 20, row_position(10).1, 200, 27],
        )?;
        self.add_reset(tips, BORDER, row_position(10).1)?;
        self.add(
            START,
            w!("BUTTON"),
            "Start with Windows",
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            [20, 405, 214, 26],
        )?;
        self.add(
            RESET,
            w!("BUTTON"),
            "Reset to Defaults",
            WS_TABSTOP,
            [WIDTH - 174, 402, 158, 32],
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
            let mut r = RECT::default();
            AdjustWindowRectExForDpi(&mut r, style(), false, WINDOW_EX_STYLE(0), dpi)?;
            let (frame_w, frame_h) = (r.right - r.left, r.bottom - r.top);
            let mut old = RECT::default();
            GetWindowRect(hwnd, &mut old)?;
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let has_work = GetMonitorInfoW(monitor, &mut info).as_bool();
            let a = info.rcWork;
            let client_dpi = if has_work {
                fit_dpi(dpi, a.right - a.left - frame_w, a.bottom - a.top - frame_h)
            } else {
                dpi
            };
            let unit = |v| px(v, client_dpi);
            let (w, h) = (unit(WIDTH) + frame_w, unit(HEIGHT) + frame_h);
            let position = |prev: i32, low: i32, high: i32| {
                if !has_work {
                    prev
                } else if center {
                    low + (high - low).max(0) / 2
                } else {
                    prev.clamp(low, high.max(low))
                }
            };
            let origin = (
                position(old.left, a.left, a.right - w),
                position(old.top, a.top, a.bottom - h),
            );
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

            let font = ui_font(client_dpi, false)?;
            let header = ui_font(client_dpi, true).unwrap_or_default();
            let reset_font = reset_button_font(client_dpi, font);
            for c in &self.controls {
                let face = if matches!(c.id, 400 | 401) && !header.is_invalid() {
                    header
                } else if RESET_IDS.contains(&c.id) {
                    let glyph = if reset_font == font {
                        w!("↺")
                    } else {
                        RESET_GLYPH
                    };
                    let _ = SetWindowTextW(c.hwnd, glyph);
                    reset_font
                } else {
                    font
                };
                send(c.hwnd, WM_SETFONT, face.0 as usize, 0);
            }
            self.window.release_fonts();
            self.window.header = header;
            self.window.font = font;
            self.window.reset_font = reset_font;
            for c in &self.controls {
                let [x, y, w, h] = c.bounds.map(unit);
                MoveWindow(c.hwnd, x, y, w, h, true)?;
            }
            let _ = InvalidateRect(Some(hwnd), None, true);
            trace!("[settings] dpi={dpi} font families={}", self.fonts.len());
        }
        Ok(())
    }

    fn apply_theme(&self) {
        ui::apply(self.window.hwnd, &[THEME, FONT]);
    }

    fn sync_swatches(&self) {
        let (fg, bg) = self.config.colors(overlay::light_theme(self.config.theme));
        colors::update(self.control(FONT_SWATCH), fg);
        colors::update(self.control(BG_SWATCH), bg);
    }

    fn sync(&self) -> Result<()> {
        let c = &self.config;
        self.sync_numbers()?;
        self.sync_edit(FONT_HEX)?;
        self.sync_edit(BG_HEX)?;
        self.sync_swatches();
        send(
            self.control(BORDER),
            BM_SETCHECK,
            usize::from(c.show_border),
            0,
        );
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

    fn sync_resets(&self) {
        let defaults = Config::default();
        let any = self.config != defaults;
        // SAFETY: All controls are owned by this UI thread. Inspect the
        // child's own style because its parent may still be hidden on open.
        unsafe {
            for (i, &(control, field)) in ROWS.iter().enumerate() {
                let changed = field.changed(&self.config, &defaults);
                let button = self.control(RESET_ROW + i as i32);
                let visible = GetWindowLongW(button, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
                if changed != visible {
                    if !changed && GetFocus() == button {
                        let _ = SetFocus(Some(self.control(control)));
                    }
                    let _ = ShowWindow(button, if changed { SW_SHOWNA } else { SW_HIDE });
                }
            }
            let reset = self.control(RESET);
            if !any && GetFocus() == reset {
                let _ = SetFocus(Some(self.control(SLIDER)));
            }
            let _ = EnableWindow(reset, any);
        }
    }

    fn sync_start(&self) {
        let status = autostart::enabled();
        let check = self.control(START);
        unsafe {
            let _ = EnableWindow(check, status.is_ok());
        }
        send(check, BM_SETCHECK, usize::from(status.unwrap_or(false)), 0);
    }

    fn open(&mut self, osd: &mut Overlay) -> Result<()> {
        let first = self.phase == Phase::Empty;
        if first {
            self.build(osd)?;
        }
        self.sync_start();
        self.apply_theme();
        if self.phase != Phase::Open {
            self.sync()?;
            self.sync_resets();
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
        self.phase = Phase::Open;
        osd.preview_on(self.window.hwnd)
    }

    fn save(&mut self) {
        if self.dirty {
            if let Err(e) = self.load_state.save(&self.config) {
                error!("Cannot save config.toml: {e}");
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
        if self.phase != Phase::Open {
            return Ok(());
        }
        let focus = unsafe { GetFocus() };
        if let Some(edit) = self
            .controls
            .iter()
            .find(|c| c.hwnd == focus && EDIT_IDS.contains(&c.id))
        {
            self.commit_edit(edit.id, osd)?;
        }
        self.save();
        if self.frame_pending {
            self.apply_frame(osd)?;
        }
        self.phase = Phase::Ready;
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
        inputs::set_number(&mut self.config, i as usize, pos);
        self.sync_edit(NUMBER + i)?;
        self.sync_resets();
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
            (id, EN_KILLFOCUS) if EDIT_IDS.contains(&id) => return self.commit_edit(id, osd),
            (id @ (FONT_SWATCH | BG_SWATCH), BN_CLICKED) => {
                if !self.picking {
                    let (fg, bg) = self.config.colors(overlay::light_theme(self.config.theme));
                    colors::choose(
                        self.window.hwnd,
                        id,
                        if id == FONT_SWATCH { fg } else { bg },
                    )?;
                    self.picking = true;
                }
                return Ok(());
            }
            (BORDER, BN_CLICKED) => {
                self.config.show_border = send(self.control(BORDER), BM_GETCHECK, 0, 0) == 1;
            }
            (THEME, CBN_SELCHANGE) => {
                self.config.theme = match send(self.control(THEME), CB_GETCURSEL, 0, 0) {
                    1 => Theme::Dark,
                    2 => Theme::Light,
                    _ => Theme::System,
                };
                self.sync_swatches();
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
            (id, BN_CLICKED) if RESET_IDS.contains(&id) => {
                ROWS[(id - RESET_ROW) as usize].1.reset(&mut self.config);
                self.sync()?;
            }
            (START, BN_CLICKED) => {
                let checked = send(self.control(START), BM_GETCHECK, 0, 0) == 1;
                let result = autostart::set(checked);
                if let Err(e) = result {
                    error!("Start with Windows enabled={checked} failed: {e}");
                    alert(
                        self.window.hwnd,
                        w!("Could not update the Windows startup entry."),
                    );
                } else {
                    info!("Start with Windows enabled={checked}");
                }
                self.sync_start();
                return Ok(());
            }
            (id, _) if id == IDCANCEL.0 => return self.close(osd),
            _ => return Ok(()),
        }
        self.finish_change(osd)
    }

    fn finish_change(&mut self, osd: &mut Overlay) -> Result<()> {
        self.sync_resets();
        self.dirty = true;
        self.save();
        self.apply_frame(osd)
    }

    pub fn handle(&mut self, msg: &MSG, osd: &mut Overlay) -> Result<bool> {
        if let Some(logs) = &mut self.logs
            && logs.handle(msg)?
        {
            return Ok(true);
        }
        let hwnd = self.window.hwnd;
        if msg.hwnd == hwnd {
            match msg.message {
                m if m == self.show_msg => {
                    info!("Single instance: Settings requested");
                    self.open(osd)?;
                }
                OPEN => self.open(osd)?,
                RESTORE => {
                    info!("TaskbarCreated: restoring tray icon");
                    self.tray.restore();
                }
                WM_TIMER if msg.wParam.0 == LIVE_FRAME && self.frame_pending => {
                    self.apply_frame(osd)?
                }
                WM_KEYDOWN if msg.wParam.0 == 27 && self.phase == Phase::Open => self.close(osd)?,
                WM_TIMER if msg.wParam.0 == tray::RETRY => self.tray.restore(),
                TRAY_MENU => match self.tray.menu()? {
                    tray::SETTINGS => self.open(osd)?,
                    tray::LOGS => {
                        if self.logs.is_none() {
                            self.logs = Some(crate::logs_ui::Logs::new()?);
                        }
                        if let Some(logs) = &mut self.logs {
                            logs.open()?;
                        }
                    }
                    tray::EXIT => {
                        self.save();
                        unsafe {
                            PostQuitMessage(0);
                        }
                    }
                    _ => (),
                },
                COLOR_PICKED if self.picking => {
                    self.picking = false;
                    if self.phase == Phase::Open && (0..=0xffffff).contains(&msg.lParam.0) {
                        let rgb = Some(msg.lParam.0 as u32);
                        let id = match msg.wParam.0 as i32 {
                            FONT_SWATCH => {
                                self.config.font_color = rgb;
                                FONT_HEX
                            }
                            BG_SWATCH => {
                                self.config.background_color = rgb;
                                BG_HEX
                            }
                            _ => return Ok(true),
                        };
                        self.sync_edit(id)?;
                        self.sync_swatches();
                        self.finish_change(osd)?;
                    }
                }
                HIDE => self.close(osd)?,
                COMMAND if self.phase == Phase::Open => self.command(msg.wParam.0, osd)?,
                SLIDE if self.phase == Phase::Open => self.slide(
                    msg.lParam.0 as i32,
                    (msg.wParam.0 & 0xffff) as u32 == TB_ENDTRACK,
                    osd,
                )?,
                RESIZE if self.phase == Phase::Open => {
                    self.layout(false)?;
                    osd.update_config(self.config.clone())?;
                }
                MOVED if self.phase == Phase::Open => osd.follow_monitor(hwnd)?,
                THEME_CHANGED => {
                    self.apply_theme();
                    if self.phase == Phase::Open {
                        self.sync_swatches();
                    }
                }
                _ => return Ok(false),
            }
            return Ok(true);
        }
        if self.phase == Phase::Open && (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) {
            // Handle edit keys before IsDialogMessageW translates Enter
            // into a default button click or Escape into IDCANCEL.
            if msg.message == WM_KEYDOWN && matches!(msg.wParam.0, 13 | 27 | 65) {
                let id = unsafe { GetDlgCtrlID(msg.hwnd) };
                if EDIT_IDS.contains(&id) && msg.hwnd == self.control(id) {
                    return self.edit_key(id, msg.wParam.0, osd);
                }
            }
            // SAFETY: Let the dialog manager implement keyboard navigation,
            // including Esc/IDCANCEL and normal combo-box drop-down behavior.
            return Ok(unsafe { IsDialogMessageW(hwnd, msg) }.as_bool());
        }
        Ok(false)
    }
}

fn client_unit(hwnd: HWND) -> impl Fn(i32) -> i32 {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    let dpi = ((r.right * 96 + WIDTH / 2) / WIDTH).max(1) as u32;
    move |v| px(v, dpi)
}
fn paint_cards(hwnd: HWND, dc: HDC) {
    let p = ui::current(hwnd);
    let u = client_unit(hwnd);
    unsafe {
        let saved = SaveDC(dc);
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        FillRect(dc, &r, ui::brush(dc, p.bg));
        for x in [LEFT, RIGHT] {
            ui::round(
                dc,
                RECT {
                    left: u(x),
                    top: u(16),
                    right: u(x + CARD),
                    bottom: u(BOTTOM),
                },
                u(18),
                p.card,
                p.edge,
            );
        }
        let _ = RestoreDC(dc, saved);
    }
}
fn custom(hwnd: HWND, n: &NMCUSTOMDRAW) -> bool {
    let id = n.hdr.idFrom as i32;
    let u = client_unit(hwnd);
    let p = ui::current(hwnd);
    if RESET_IDS.contains(&id) || matches!(id, RESET | START | BORDER) {
        p.button(
            n,
            if matches!(id, START | RESET) {
                p.bg
            } else {
                p.card
            },
            RESET_IDS.contains(&id),
            matches!(id, START | BORDER),
            u,
        );
    } else if (SLIDER..SLIDER + 6).contains(&id) {
        // Keep native range, hit testing and keyboard behavior. The actual thumb
        // rectangle already includes Windows' endpoint margins and rounding.
        unsafe {
            let bar = n.hdr.hwndFrom;
            let dc = n.hdc;
            let saved = SaveDC(dc);
            let mut r = RECT::default();
            let _ = GetClientRect(bar, &mut r);
            FillRect(dc, &r, ui::brush(dc, p.card));
            let mut thumb = RECT::default();
            send(bar, TBM_GETTHUMBRECT, 0, (&raw mut thumb) as isize);
            let x = (thumb.left + thumb.right) / 2;
            let y = r.bottom / 2;
            let radius = u(10).min((thumb.right - thumb.left) / 2 + 1);
            let track = RECT {
                left: radius,
                top: y - u(2),
                right: r.right - radius,
                bottom: y + u(2),
            };
            let gray = if p.light { 0xb0b0b0 } else { 0x525252 };
            let rail = windows::Win32::Foundation::COLORREF(gray);
            ui::round(dc, track, u(4), rail, rail);
            if x > radius {
                ui::round(dc, RECT { right: x, ..track }, u(4), p.accent, p.accent);
            }
            let circle = |a| RECT {
                left: x - a,
                top: y - a,
                right: x + a,
                bottom: y + a,
            };
            let hot = windows::Win32::UI::Input::KeyboardAndMouse::GetCapture() == bar
                || thumb_hot(bar, &thumb);
            ui::round(dc, circle(radius), 2 * radius, p.bg, p.muted);
            let dot = (radius - u(if hot { 1 } else { 2 })).max(2);
            ui::round(dc, circle(dot), 2 * dot, p.accent, p.accent);
            if GetFocus() == bar {
                let _ = DrawFocusRect(dc, &ui::inset(r, 1));
            }
            let _ = RestoreDC(dc, saved);
        }
    } else {
        return false;
    }
    true
}
fn thumb_hot(bar: HWND, thumb: &RECT) -> bool {
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        GetCursorPos(&mut pt).is_ok()
            && ScreenToClient(bar, &mut pt).as_bool()
            && PtInRect(thumb, pt).as_bool()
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
                if tray::should_log_event(lp) {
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
                }
                match tray::click(wp, lp) {
                    Some(tray::Click::Settings) => (OPEN, 0),
                    Some(tray::Click::Menu) => (TRAY_MENU, 0),
                    None => return LRESULT(0),
                }
            }
            WM_DRAWITEM if matches!(wp.0 as i32, FONT_SWATCH | BG_SWATCH) && lp.0 != 0 => {
                // SAFETY: Win32 lends this structure only for this paint call.
                colors::draw(&*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_CLOSE => (HIDE, 0),
            WM_COMMAND if matches!((wp.0 >> 16) as u32, EN_CHANGE | EN_UPDATE) => {
                return LRESULT(0);
            }
            WM_COMMAND => (COMMAND, 0),
            WM_HSCROLL if lp.0 != 0 => {
                let bar = HWND(lp.0 as _);
                let _ = InvalidateRect(Some(bar), None, false);
                (SLIDE, GetDlgCtrlID(bar) as isize)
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
                (RESIZE, 0)
            }
            WM_EXITSIZEMOVE => (MOVED, 0),
            WM_SETTINGCHANGE | WM_THEMECHANGED => (THEME_CHANGED, 0),
            WM_ERASEBKGND => {
                paint_cards(hwnd, HDC(wp.0 as _));
                return LRESULT(1);
            }
            WM_NOTIFY if lp.0 != 0 && (*(lp.0 as *const NMHDR)).code == NM_CUSTOMDRAW => {
                let n = &*(lp.0 as *const NMCUSTOMDRAW);
                if n.dwDrawStage == CDDS_PREPAINT && custom(hwnd, n) {
                    return LRESULT(CDRF_SKIPDEFAULT as isize);
                }
                return LRESULT(0);
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let id = GetDlgCtrlID(HWND(lp.0 as _));
                let p = ui::current(hwnd);
                let bg = if matches!(id, START | RESET) || msg == WM_CTLCOLOREDIT {
                    p.bg
                } else {
                    p.card
                };
                return ui::colors(
                    HDC(wp.0 as _),
                    if (320..326).contains(&id) {
                        p.muted
                    } else {
                        p.text
                    },
                    bg,
                );
            }
            m if TASKBAR.get() == Some(&m) => (RESTORE, 0),
            m if m >= 0xc000 && m == instance::show_message() => (OPEN, 0), // synchronous single-instance request
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        };
        crate::events::defer(hwnd, event, wp.0 & 0xffff_ffff, data);
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_theme_nested_picker_and_failed_build_recovery() -> Result<()> {
        let mut osd = Overlay::new()?;
        let mut ui = Settings::new(Config::default(), config::LoadState::Loaded)?;
        let hwnd = ui.window.hwnd;
        let inbox = crate::events::inbox();
        for message in [WM_SETTINGCHANGE, WM_THEMECHANGED] {
            unsafe {
                SendMessageW(hwnd, message, None, None);
            }
        }
        ui.picking = true;
        let owner = hwnd.0 as usize;
        let worker = inbox.clone();
        std::thread::spawn(move || {
            worker.complete(HWND(owner as _), COLOR_PICKED, FONT_SWATCH as usize, -1);
        })
        .join()
        .unwrap();
        // Simulate a foreign pump draining all wake-ups before Settings::handle.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(hwnd), WM_NULL, WM_NULL, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        let mut themes = 0;
        while let Some(msg) = inbox.next() {
            if msg.message == THEME_CHANGED {
                themes += 1;
            }
            if !ui.handle(&msg, &mut osd)? {
                osd.handle(&msg)?;
            }
        }
        assert!(themes >= 2 && !ui.picking);
        assert_eq!(ui.phase, Phase::Empty);
        assert!(ui.controls.is_empty());
        assert_ne!(unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) }, 0);
        let mut handles = [HWND::default(); 2];
        let failure = ui.build_with(|ui, tips| {
            handles[0] = tips;
            ui.add_reset(tips, SLIDER, 64)?;
            handles[1] = ui.control(RESET_ROW);
            Err(Error::new(
                E_FAIL,
                "injected failure after tooltip attachment",
            ))
        });
        assert!(failure.is_err());
        for h in handles {
            assert!(!h.is_invalid() && !unsafe { IsWindow(Some(h)) }.as_bool());
        }
        assert_eq!(ui.phase, Phase::Empty);
        assert!(ui.controls.is_empty());
        ui.build(&osd)?;
        assert_eq!(ui.phase, Phase::Ready);
        ui.sync()?;
        ui.sync_resets();
        ui.layout(true)?;
        Ok(())
    }

    #[test]
    #[ignore = "opens Settings, Logs and preview repeatedly on the interactive desktop"]
    fn gui_resources_smoke() -> Result<()> {
        use windows::Win32::System::Threading::{
            GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
        };
        let counts = || unsafe {
            [GR_GDIOBJECTS, GR_USEROBJECTS].map(|kind| GetGuiResources(GetCurrentProcess(), kind))
        };
        let mut osd = Overlay::new()?;
        let mut ui = Settings::new(Config::default(), config::LoadState::Loaded)?;
        let mut logs = crate::logs_ui::Logs::new()?;
        let mut baseline = [0; 2];
        for i in 0..36 {
            ui.open(&mut osd)?;
            logs.open()?;
            let light = i % 2 == 0;
            ui::apply_mode(ui.window.hwnd, &[THEME, FONT], light);
            logs.test_theme_and_hide(light)?;
            osd.update_config(Config {
                theme: if light { Theme::Light } else { Theme::Dark },
                ..Config::default()
            })?;
            ui.close(&mut osd)?;
            while let Some(event) = crate::events::inbox().next() {
                if !logs.handle(&event)? && !ui.handle(&event, &mut osd)? {
                    osd.handle(&event)?;
                }
            }
            if i == 5 {
                baseline = counts();
            }
        }
        let end = counts();
        eprintln!("GDI/USER after warmup {baseline:?}, final {end:?}");
        for (a, b) in baseline.into_iter().zip(end) {
            assert!(a > 0 && b > 0 && b <= a + 4);
        }
        Ok(())
    }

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
                reset_font: HFONT::default(),
                header: HFONT::default(),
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
                // PeekMessage delivers nonqueued notifications even if a
                // nested loop consumes the corresponding wake-up.
                let _ = PeekMessageW(&mut msg, Some(hwnd), WM_NULL, WM_NULL, PM_REMOVE);
                if let Some(event) = crate::events::inbox().next() {
                    events.push(event.message);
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
    fn reset_availability_matches_all_eleven_fields() {
        let defaults = Config::default();
        let mut c = Config {
            pos_x_percent: 1.0,
            pos_y_percent: 2.0,
            scale_percent: 120,
            corner_radius_percent: 70,
            opacity_percent: 25,
            duration_ms: 620,
            theme: Theme::Light,
            font_family: "Consolas".into(),
            font_color: Some(0xff0000),
            background_color: Some(0),
            show_border: false,
        };
        for (i, (_, field)) in ROWS.iter().enumerate() {
            assert_ne!(c, defaults);
            assert!(field.changed(&c, &defaults));
            field.reset(&mut c);
            assert_eq!(c != defaults, i + 1 < ROWS.len());
        }
        assert_eq!(c, defaults);
    }

    #[test]
    fn compact_form_fits_short_work_areas() {
        for dpi in [96, 120, 144, 192] {
            for (w, h) in [(1250, 660), (900, 720), (1920, 980), (2560, 1400)] {
                let client = fit_dpi(dpi, w, h);
                assert!(px(WIDTH, client) <= w && px(HEIGHT, client) <= h);
                assert_eq!(client == dpi, px(WIDTH, dpi) <= w && px(HEIGHT, dpi) <= h);
            }
        }
    }

    #[test]
    fn card_geometry() {
        for dpi in [96, 120, 144, 192] {
            let p = |v| px(v, dpi);
            assert!(p(LEFT + CARD) < p(RIGHT) && p(RIGHT + CARD) < p(WIDTH) && p(BOTTOM) < p(402));
            for i in 0..11 {
                let (x, y) = row_position(i);
                let end = p(y) + p(if i < 6 { 57 } else { 27 });
                assert!(p(y) > p(59) && end < p(BOTTOM));
                for j in 0..11 {
                    let (other, next) = row_position(j);
                    if x == other && next > y {
                        assert!(end < p(next));
                    }
                }
                assert!(
                    p(x + CARD - 138) + p(54) < p(x + CARD - 78)
                        && p(x + CARD - 78) + p(26) < p(x + CARD - 46)
                );
            }
        }
    }
    #[test]
    fn controls_fit_at_supported_scales() {
        for dpi in [96, 120, 144, 192] {
            // SAFETY: Restore the original selection before releasing the
            // same font used by layout. No physical monitor change required.
            unsafe {
                let dc = CreateCompatibleDC(None);
                assert!(!dc.is_invalid());
                let font = ui_font(dpi, false).unwrap();
                let old = SelectObject(dc, font.into());
                let labels = SLIDERS.iter().map(|&(label, _, _)| (label, LABEL_WIDTH));
                for (text, width) in labels.chain([
                    ("Theme", LABEL_WIDTH),
                    ("Font", LABEL_WIDTH),
                    ("Font Color", LABEL_WIDTH),
                    ("Background Color", LABEL_WIDTH),
                    ("Show Border", 160),
                    ("#FFFFFF", 122),
                    ("3000", 43),
                    ("ms", 26),
                    ("Reset to Defaults", 140),
                    ("Start with Windows", 180),
                ]) {
                    let mut size = windows::Win32::Foundation::SIZE::default();
                    assert!(
                        GetTextExtentPoint32W(
                            dc,
                            &text.encode_utf16().collect::<Vec<_>>(),
                            &mut size
                        )
                        .as_bool()
                    );
                    assert!(
                        size.cx <= px(width, dpi) && size.cy <= px(23, dpi),
                        "{text} at {dpi} DPI"
                    );
                }
                SelectObject(dc, old);
                let _ = DeleteObject(font.into());
                let _ = DeleteDC(dc);
            }
        }
    }
}
