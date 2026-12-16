//! Native controls forward value-only notifications to our UI-thread loop.
//! There are no borrowed Rust objects in GWLP_USERDATA or nested callbacks.
mod colors;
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
        Graphics::{Dwm::*, Gdi::*},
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
const TITLE: u32 = WM_APP + 24;
const RESTORE: u32 = WM_APP + 25;
const OPEN: u32 = WM_APP + 26;
const TRAY_MENU: u32 = WM_APP + 27;
const WIDTH: i32 = 488;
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
const HEIGHT: i32 = 432;
const ROW_STEP: i32 = 32;
fn row_y(i: i32) -> i32 {
    14 + ROW_STEP * i
}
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

// Keep the OS title bar at monitor DPI. Only compact the client area if
// the scaled form would otherwise exceed this monitor's work area.
fn fit_dpi(dpi: u32, width: i32, height: i32) -> u32 {
    let limit = (width * 96 / WIDTH).min(height * 96 / HEIGHT);
    dpi.min(limit.max(1) as u32)
}

pub(crate) fn control_font(dpi: u32, height: i32, family: PCWSTR) -> Result<HFONT> {
    // SAFETY: Win32 copies the face name. The caller owns the font.
    unsafe {
        let font = CreateFontW(
            -px(height, dpi),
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
            family,
        );
        if font.is_invalid() {
            return Err(Error::new(E_FAIL, "Cannot create settings font"));
        }
        Ok(font)
    }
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
    open: bool,
    picking: bool,
}

struct Window {
    hwnd: HWND,
    font: HFONT,
    reset_font: HFONT,
}
impl Window {
    fn release_fonts(&mut self) {
        // SAFETY: The controls were destroyed or switched to new fonts.
        unsafe {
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
            reset_font: HFONT::default(),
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
            open: false,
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
            [442, y, 26, 25],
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
        self.fonts = osd.families()?;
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
        for (i, (label, lo, hi)) in SLIDERS.iter().enumerate() {
            let i = i as i32;
            let y = row_y(i);
            self.add(
                200 + i,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [20, y + 4, LABEL_WIDTH, 23],
            )?;
            let slider = self.add(
                SLIDER + i,
                TRACKBAR_CLASSW,
                "",
                WS_TABSTOP | WINDOW_STYLE(TBS_NOTICKS),
                [170, y, 171, 27],
            )?;
            send(slider, TBM_SETRANGE, 1, (*lo | (*hi << 16)) as isize);
            send(slider, TBM_SETPAGESIZE, 0, if i == 5 { 100 } else { 5 });
            if i == 5 {
                send(slider, TBM_SETLINESIZE, 0, 50);
            }
            self.add_edit(NUMBER + i, [349, y + 1, 51, 23])?;
            self.add(
                320 + i,
                w!("STATIC"),
                if i == 5 { "ms" } else { "%" },
                WINDOW_STYLE(0),
                [406, y + 3, 26, 23],
            )?;
            self.add_reset(tips, SLIDER + i, y)?;
        }
        let combo = WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32);
        for (id, label, y) in [(THEME, "Theme", row_y(6)), (FONT, "Font", row_y(7))] {
            self.add(
                id + 100,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [20, y + 4, LABEL_WIDTH, 23],
            )?;
            self.add(id, w!("COMBOBOX"), "", combo, [170, y, 260, 260])?;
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
            let y = row_y(row);
            self.add(
                200 + row,
                w!("STATIC"),
                label,
                WINDOW_STYLE(0),
                [20, y + 3, LABEL_WIDTH, 23],
            )?;
            self.add(
                button,
                w!("BUTTON"),
                label,
                WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                [170, y, 25, 25],
            )?;
            self.add_edit(edit, [205, y + 1, 134, 23])?;
            self.add_reset(tips, edit, y)?;
        }
        self.add(
            BORDER,
            w!("BUTTON"),
            "Show Border",
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            [170, row_y(10), 200, 25],
        )?;
        self.add_reset(tips, BORDER, row_y(10))?;
        self.add(
            400,
            w!("STATIC"),
            "",
            WINDOW_STYLE(ETCHED_LINE),
            [0, 372, WIDTH, 2],
        )?;
        self.add(
            START,
            w!("BUTTON"),
            "Start with Windows",
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            [20, 390, 214, 26],
        )?;
        self.add(
            RESET,
            w!("BUTTON"),
            "Reset to Defaults",
            WS_TABSTOP,
            [WIDTH - 170, 387, 150, 32],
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

            let font = control_font(client_dpi, 14, w!("Segoe UI"))?;
            let reset_font = reset_button_font(client_dpi, font);
            for c in &self.controls {
                let face = if RESET_IDS.contains(&c.id) {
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
        let first = self.controls.is_empty();
        if first {
            self.build(osd)?;
        }
        self.sync_start();
        self.title();
        if !self.open {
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
        self.open = true;
        osd.preview_on(self.window.hwnd)
    }

    fn save(&mut self) {
        if self.dirty {
            if let Err(e) = config::save(&self.config) {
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
                WM_KEYDOWN if msg.wParam.0 == 27 && self.open => self.close(osd)?,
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
                    if self.open && (0..=0xffffff).contains(&msg.lParam.0) {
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
                TITLE if self.open => {
                    self.title();
                    self.sync_swatches();
                }
                _ => return Ok(false),
            }
            return Ok(true);
        }
        if self.open && (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) {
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
            m if m >= 0xc000 && m == instance::show_message() => (OPEN, 0), // synchronous single-instance request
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
                reset_font: HFONT::default(),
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
    fn controls_fit_at_supported_scales() {
        for dpi in [96, 120, 144, 192] {
            // SAFETY: Restore the original selection before releasing the
            // same font used by layout. No physical monitor change required.
            unsafe {
                let dc = CreateCompatibleDC(None);
                assert!(!dc.is_invalid());
                let font = control_font(dpi, 14, w!("Segoe UI")).unwrap();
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
            assert!(px(349, dpi) + px(51, dpi) < px(406, dpi));
            assert!(px(406, dpi) + px(26, dpi) < px(442, dpi));
            assert!(px(442, dpi) + px(26, dpi) < px(WIDTH, dpi));
            assert!(px(row_y(10), dpi) + px(25, dpi) < px(372, dpi));
            assert!(px(387, dpi) + px(32, dpi) < px(HEIGHT, dpi));
            for i in 0..10 {
                assert!(px(row_y(i), dpi) + px(27, dpi) < px(row_y(i + 1), dpi));
            }
        }
    }
}
