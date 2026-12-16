use std::{
    mem::size_of,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        System::{LibraryLoader::GetModuleHandleW, Registry::*, RemoteDesktop::*},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

use crate::{
    config::{Config, Theme},
    render::{Frame, Renderer},
};

const REFRESH_THEME: u32 = WM_APP + 1;
const REFRESH_MONITOR: u32 = WM_APP + 2;
const FADE_TIMER: usize = 1;
const FADE: Duration = Duration::from_millis(160);
// Stay below one standard 15.625 ms Windows timer quantum. A 16 ms
// request can otherwise round up to two quanta on an idle desktop.
const FRAME_MS: u32 = 15;

pub fn system_light() -> bool {
    let read = |key: PCWSTR| {
        let mut value = 0u32;
        let mut bytes = size_of::<u32>() as u32;
        // SAFETY: RRF_RT_REG_DWORD constrains the value to the supplied u32.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                key,
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&mut bytes),
            )
        };
        (status.is_ok() && bytes == 4 && value <= 1).then_some(value == 1)
    };
    read(w!("AppsUseLightTheme"))
        .or_else(|| read(w!("SystemUsesLightTheme")))
        .unwrap_or(false)
}

pub fn light_theme(theme: Theme) -> bool {
    match theme {
        Theme::System => system_light(),
        Theme::Dark => false,
        Theme::Light => true,
    }
}

struct Geometry {
    size: SIZE,
    pos: POINT,
    dpi: u32,
}

fn geometry(work: RECT, dpi: u32, c: &Config, required_width: f32) -> Geometry {
    let width = (work.right - work.left).max(1);
    let height = (work.bottom - work.top).max(1);
    let density = dpi as f64 / 96.0;
    let scale = (c.scale_percent as f64 / 100.0)
        .min(width as f64 / (100.0 * density))
        .min(height as f64 / (60.0 * density));
    let px = |dip: f64| (dip * scale * density).round() as i32;
    let size = SIZE {
        cx: ((required_width as f64 * density).ceil() as i32)
            .max(px(100.0))
            .clamp(1, width),
        cy: px(60.0).clamp(1, height),
    };
    let offset = |space: i32, percent: f32| {
        let margin = px(12.0).min(space / 2);
        margin + ((space - 2 * margin) as f32 * percent / 100.0).round() as i32
    };
    let pos = POINT {
        x: work.left + offset(width - size.cx, c.pos_x_percent),
        y: work.top + offset(height - size.cy, c.pos_y_percent),
    };
    Geometry { size, pos, dpi }
}

fn placement(target: HWND, config: &Config, required_width: f32) -> Result<Geometry> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: Query the monitor itself, since the foreground application can
    // be DPI-unaware. Our process is per-monitor aware before any HWND exists.
    unsafe {
        let monitor = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err(Error::new(E_FAIL, "GetMonitorInfoW"));
        }
        let (mut x, mut y) = (0, 0);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y)?;
        Ok(geometry(info.rcWork, x, config, required_width))
    }
}

// SourceConstantAlpha affects the complete frame only during fade-out.
fn fade_alpha(elapsed: Duration) -> u8 {
    let remaining = 1.0 - (elapsed.as_secs_f32() / FADE.as_secs_f32()).min(1.0);
    (255.0 * remaining * remaining).round() as u8
}

struct Visible {
    target: HWND,
    text: String,
    frame: Frame,
    pos: POINT,
    // None pins a preview. A new layout replaces the entire transition.
    deadline: Option<Instant>,
    fading: bool,
}

fn contrast(fg: u32, bg: u32) -> f64 {
    static LINEAR: [f64; 256] = include!(concat!(env!("OUT_DIR"), "/srgb.rs"));
    let luminance = |rgb: u32| {
        let linear = |shift: u32| LINEAR[((rgb >> shift) & 255) as usize];
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    };
    let (a, b) = (luminance(fg), luminance(bg));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[derive(Default)]
struct ContrastCheck(Option<(u32, u32, bool)>);
impl ContrastCheck {
    fn low(&mut self, fg: u32, bg: u32, light: bool) -> Option<f64> {
        let key = (fg, bg, light);
        if self.0.replace(key) == Some(key) {
            return None;
        }
        let ratio = contrast(fg, bg);
        (ratio < 2.0).then_some(ratio)
    }
}

pub struct Overlay {
    hwnd: HWND,
    renderer: Renderer,
    config: Config,
    visible: Option<Visible>,
    light: bool,
    contrast: ContrastCheck,
    session_notifications: bool,
}

impl Overlay {
    pub fn new() -> Result<Self> {
        let renderer = Renderer::new()?;
        let name = w!("LangOSD.Overlay");
        // SAFETY: No borrowed Rust pointers are installed in the window. The
        // class callback lives for the process and is always called on this thread.
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: name,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0
                && windows::Win32::Foundation::GetLastError()
                    != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
            {
                return Err(Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED,
                name,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;
            let session_notifications =
                match WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) {
                    Ok(()) => true,
                    Err(e) => {
                        warn!("Session notifications unavailable: {e}");
                        false
                    }
                };
            Ok(Self {
                session_notifications,
                contrast: ContrastCheck::default(),
                hwnd,
                renderer,
                config: Config::default(),
                visible: None,
                light: system_light(),
            })
        }
    }

    pub fn families(&self) -> Result<Vec<String>> {
        self.renderer.families()
    }

    pub fn update_config(&mut self, config: Config) -> Result<()> {
        self.config = config.validated();
        self.check_contrast();
        self.refresh()
    }

    fn check_contrast(&mut self) {
        let light = light_theme(self.config.theme);
        let (fg, bg) = self.config.colors(light);
        if let Some(ratio) = self.contrast.low(fg, bg, light) {
            warn!(
                "Low OSD contrast ({ratio:.1}:1): fg=#{fg:06X} on bg=#{bg:06X} (theme={})",
                if light { "Light" } else { "Dark" }
            );
        }
    }

    pub fn preview_on(&mut self, target: HWND) -> Result<()> {
        let current = crate::detector::Detector::default().poll(true);
        self.display(target, current.as_ref().map_or("??", |s| &s.code), true)
    }

    pub fn pinned(&self) -> bool {
        self.visible.as_ref().is_some_and(|v| v.deadline.is_none())
    }

    pub fn set_preview(&mut self, enabled: bool) -> Result<()> {
        if enabled {
            // SAFETY: The transient foreground handle is only a monitor hint.
            self.preview_on(unsafe { GetForegroundWindow() })?;
        } else if self.pinned() {
            self.hide();
        }
        Ok(())
    }

    pub fn dismiss(&mut self) {
        if self.visible.is_some() && !self.pinned() {
            self.hide();
        }
    }

    pub fn foreground(&mut self, window: HWND) {
        if self.visible.as_ref().is_some_and(|v| v.target != window) {
            self.dismiss();
        }
    }

    pub fn expire(&mut self) {
        if self
            .visible
            .as_ref()
            .and_then(|v| v.deadline)
            .is_some_and(|t| t.elapsed() >= FADE)
        {
            self.hide();
        }
    }

    pub fn follow_monitor(&mut self, settings: HWND) -> Result<()> {
        let monitor = |hwnd| unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if self.pinned() && monitor(self.hwnd) != monitor(settings) {
            self.refresh()?;
        }
        Ok(())
    }

    pub fn show(&mut self, target: HWND, code: &str) -> Result<()> {
        if let Some(v) = &self.visible
            && v.deadline.is_none()
        {
            // Keep the settings monitor and pinned lifetime across app changes.
            if code != v.text {
                self.display(v.target, code, true)?;
            }
            return Ok(());
        }
        self.display(target, code, false)
    }

    fn render(&self, target: HWND, text: &str) -> Result<(Frame, POINT)> {
        let c = &self.config;
        let (layout, width) =
            self.renderer
                .layout(text, &c.font_family, c.scale_percent as f32 / 100.0)?;
        let g = placement(target, c, width)?;
        let light = light_theme(c.theme);
        let (fg, bg) = c.colors(light);
        trace!(
            "[draw] {text} light={light} fg=#{fg:06X} bg=#{bg:06X} alpha={}% border={} dpi={} pos={},{} size={}x{}",
            c.opacity_percent,
            if c.show_border { "on" } else { "off" },
            g.dpi,
            g.pos.x,
            g.pos.y,
            g.size.cx,
            g.size.cy
        );
        // draw builds a fresh software target each time. Retry one lost
        // target immediately so the current notification is not dropped.
        let draw = || self.renderer.draw(&layout, g.size, g.dpi, c, light);
        let frame = match draw() {
            Err(e) if e.code() == windows::Win32::Foundation::D2DERR_RECREATE_TARGET => {
                warn!("Direct2D target lost; retrying once");
                let frame = draw()?;
                info!("Direct2D target recreated");
                frame
            }
            result => result?,
        };
        Ok((frame, g.pos))
    }

    fn display(&mut self, target: HWND, text: &str, pinned: bool) -> Result<()> {
        let (frame, pos) = self.render(target, text)?;
        frame.present(self.hwnd, pos, fade_alpha(Duration::ZERO))?;
        // SAFETY: SWP_NOACTIVATE applies even on the very first show. No
        // SetLayeredWindowAttributes call may interfere with per-pixel alpha.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            )?;
        }
        let ms = self.config.duration_ms;
        let deadline = (!pinned).then(|| Instant::now() + Duration::from_millis(ms.into()));
        self.visible = Some(Visible {
            target,
            text: text.into(),
            frame,
            pos,
            deadline,
            fading: false,
        });
        if pinned {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), FADE_TIMER);
            }
        } else {
            self.arm(ms)?;
        }
        trace!("[show] {text} pinned={pinned}");
        Ok(())
    }

    fn refresh(&mut self) -> Result<()> {
        if let Some(v) = &self.visible {
            // The CLI preview can outlive the console that started it.
            let anchor = if unsafe { IsWindow(Some(v.target)) }.as_bool() {
                v.target
            } else {
                self.hwnd
            };
            let (frame, pos) = self.render(anchor, &v.text)?;
            let elapsed = v.deadline.map_or(Duration::ZERO, |t| t.elapsed());
            frame.present(self.hwnd, pos, fade_alpha(elapsed))?;
            if let Some(v) = &mut self.visible {
                v.frame = frame;
                v.pos = pos;
            }
        }
        Ok(())
    }

    fn arm(&mut self, delay: u32) -> Result<()> {
        // SAFETY: Reusing the HWND/ID replaces any outstanding fade timer.
        if unsafe { SetTimer(Some(self.hwnd), FADE_TIMER, delay, None) } == 0 {
            let error = Error::from_thread();
            self.hide();
            return Err(error);
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<()> {
        let Some(v) = &mut self.visible else {
            return Ok(());
        };
        let Some(deadline) = v.deadline else {
            return Ok(());
        };
        // A queued WM_TIMER can belong to a previous layout. Recheck wall time.
        let now = Instant::now();
        if now < deadline {
            return self.arm((deadline - now).as_millis().max(1) as u32);
        }
        let elapsed = now - deadline;
        if elapsed >= FADE {
            self.hide();
            return Ok(());
        }
        let alpha = fade_alpha(elapsed);
        if let Err(error) = v.frame.present(self.hwnd, v.pos, alpha) {
            self.hide();
            return Err(error);
        }
        trace!("[fade] alpha={alpha}");
        if !v.fading {
            v.fading = true;
            self.arm(FRAME_MS)?;
        }
        Ok(())
    }

    fn hide(&mut self) {
        // SAFETY: No callback holds a reference to the frame being released.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), FADE_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = None;
        trace!("[hide]");
    }

    pub fn resets_input(&self, msg: &MSG) -> bool {
        msg.hwnd == self.hwnd
            && msg.message == REFRESH_MONITOR
            && matches!(
                msg.wParam.0 as u32,
                WM_POWERBROADCAST | WM_WTSSESSION_CHANGE
            )
    }

    pub fn handle(&mut self, msg: &MSG) -> Result<bool> {
        if msg.hwnd != self.hwnd {
            return Ok(false);
        }
        match msg.message {
            REFRESH_THEME => {
                let light = system_light();
                if self.light != light {
                    self.light = light;
                    info!("Windows theme: {}", if light { "Light" } else { "Dark" });
                }
                self.check_contrast();
                if self.config.theme == Theme::System {
                    self.refresh()?;
                }
            }
            REFRESH_MONITOR => {
                self.refresh()?;
                let reason = match msg.wParam.0 as u32 {
                    WM_POWERBROADCAST => "Resume",
                    WM_WTSSESSION_CHANGE => "Session unlock",
                    WM_DISPLAYCHANGE => "Display change",
                    _ => "DPI change",
                };
                info!(
                    "{reason} | Direct2D target {}",
                    if self.visible.is_some() {
                        "recreated"
                    } else {
                        "will be created on next draw"
                    }
                );
            }
            WM_TIMER if msg.wParam.0 == FADE_TIMER => self.tick()?,
            _ => return Ok(false),
        }
        Ok(true)
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: DestroyWindow also removes the window timer on the owner thread.
        unsafe {
            if self.session_notifications {
                let _ = WTSUnRegisterSessionNotification(self.hwnd);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Post a value-only message to avoid borrowing Overlay reentrantly
    // from calls such as UpdateLayeredWindow or a synchronous settings broadcast.
    unsafe {
        let refresh = match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
            WM_SETTINGCHANGE | WM_THEMECHANGED => REFRESH_THEME,
            WM_WTSSESSION_CHANGE if wp.0 as u32 == WTS_SESSION_UNLOCK => REFRESH_MONITOR,
            WM_DPICHANGED | WM_DISPLAYCHANGE => REFRESH_MONITOR,
            WM_POWERBROADCAST if wp.0 as u32 == PBT_APMRESUMEAUTOMATIC => REFRESH_MONITOR,
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        };
        crate::events::defer(hwnd, refresh, msg as usize, 0);
        LRESULT(isize::from(msg == WM_POWERBROADCAST))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_warns_only_on_transitions() {
        assert!((contrast(0, 0xffffff) - 21.0).abs() < 1e-9);
        assert_eq!(contrast(0x123456, 0x123456), 1.0);
        assert!((contrast(0x777777, 0xffffff) - 4.478).abs() < 0.001);
        let mut check = ContrastCheck::default();
        let mut c = Config {
            font_color: Some(0xecf9f9),
            show_border: false,
            ..Config::default()
        };
        let (fg, bg) = c.colors(true);
        assert_eq!(bg, 0xf7f7f8);
        assert!(check.low(fg, bg, true).is_some());
        c.opacity_percent = 25;
        assert_eq!(c.colors(true), (fg, bg));
        assert!(check.low(fg, bg, true).is_none());
        assert!(check.low(fg, bg, false).is_some());
        assert!(check.low(fg, 0, false).is_none());
        assert!(check.low(fg, bg, true).is_some());
    }

    #[test]
    fn safe_margin_even_on_negative_coordinates() {
        let work = RECT {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 840,
        };
        for dpi in [96, 120, 144, 192] {
            for scale in [75, 100, 130, 150] {
                for p in [0.0, 50.0, 100.0] {
                    let g = geometry(
                        work,
                        dpi,
                        &Config {
                            scale_percent: scale,
                            pos_x_percent: p,
                            pos_y_percent: p,
                            ..Config::default()
                        },
                        scale as f32,
                    );
                    let margin = ((12 * u32::from(scale) * dpi + 4800) / 9600) as i32;
                    assert!(g.pos.x >= work.left + margin && g.pos.y >= work.top + margin);
                    assert!(g.pos.x + g.size.cx <= work.right - margin);
                    assert!(g.pos.y + g.size.cy <= work.bottom - margin);
                    if p == 100.0 {
                        assert_eq!(g.pos.x + g.size.cx, work.right - margin);
                        assert_eq!(g.pos.y + g.size.cy, work.bottom - margin);
                    }
                }
            }
        }
    }

    #[test]
    fn quadratic_fade_is_monotone_and_bounded() {
        assert_eq!(fade_alpha(Duration::ZERO), 255);
        assert_eq!(fade_alpha(FADE / 2), 64);
        assert_eq!(fade_alpha(FADE), 0);
        assert_eq!(fade_alpha(FADE * 3), 0);
        let mut prev = 255;
        for ms in 0..=165 {
            let alpha = fade_alpha(Duration::from_millis(ms));
            assert!(alpha <= prev);
            prev = alpha;
        }
    }

    fn pump(osd: &mut Overlay, ms: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut msg = MSG::default();
        while Instant::now() < end {
            // SAFETY: Only dispatch messages from the current test thread.
            unsafe {
                if let Some(event) = crate::events::inbox().next() {
                    osd.handle(&event)?;
                } else if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if !osd.handle(&msg)? {
                        DispatchMessageW(&msg);
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "opens a real layered window on the interactive desktop"]
    fn desktop_smoke() -> Result<()> {
        // SAFETY: This thread owns the window. The string sent with
        // WM_SETTINGCHANGE is static and remains live through SendMessageW.
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let mut osd = Overlay::new()?;
            let target = GetForegroundWindow();
            osd.set_preview(true)?;
            osd.foreground(HWND(42usize as _));
            assert!(osd.pinned());
            for code in ["EN", "RU", "WW", "UK"] {
                osd.show(HWND::default(), code)?;
                let v = osd.visible.as_ref().unwrap();
                assert_eq!(v.text, code);
                assert_eq!(v.target, target);
                assert!(v.deadline.is_none() && !v.fading);
            }
            assert_eq!(target, GetForegroundWindow());
            assert!(IsWindowVisible(osd.hwnd).as_bool());
            let mut r = RECT::default();
            GetWindowRect(osd.hwnd, &mut r)?;
            let point = POINT {
                x: (r.left + r.right) / 2,
                y: (r.top + r.bottom) / 2,
            };
            assert_ne!(WindowFromPoint(point), osd.hwnd);
            assert_eq!(
                SendMessageW(osd.hwnd, WM_MOUSEACTIVATE, None, None).0,
                MA_NOACTIVATE as isize
            );
            pump(&mut osd, 50)?;
            let pixels = |o: &Overlay| o.visible.as_ref().unwrap().frame.pixels().as_ptr();
            let before = pixels(&osd);
            SendMessageW(
                osd.hwnd,
                WM_SETTINGCHANGE,
                None,
                Some(LPARAM(w!("ImmersiveColorSet").0 as isize)),
            );
            pump(&mut osd, 50)?;
            assert_ne!(before, pixels(&osd));
            let config = Config {
                duration_ms: 300,
                opacity_percent: 25,
                pos_y_percent: 25.0,
                scale_percent: 130,
                theme: Theme::Light,
                ..Config::default()
            };
            osd.update_config(config)?;
            let mut moved = RECT::default();
            GetWindowRect(osd.hwnd, &mut moved)?;
            assert!(moved.top < r.top && moved.right - moved.left > r.right - r.left);
            pump(&mut osd, 500)?;
            assert!(IsWindowVisible(osd.hwnd).as_bool());
            osd.set_preview(false)?;
            assert!(!IsWindowVisible(osd.hwnd).as_bool());
            osd.show(target, "EN")?;
            osd.foreground(target);
            assert!(osd.visible.is_some());
            osd.foreground(HWND(42usize as _));
            assert!(!IsWindowVisible(osd.hwnd).as_bool());
            osd.show(target, "KOK")?;
            osd.visible.as_mut().unwrap().deadline = Some(Instant::now() - FADE);
            osd.expire();
            assert!(osd.visible.is_none());
            osd.show(target, "EN")?;
            let first = pixels(&osd);
            pump(&mut osd, 380)?;
            assert!(osd.visible.as_ref().unwrap().fading);
            assert_eq!(first, pixels(&osd));
            osd.show(target, "UK")?;
            pump(&mut osd, 160)?;
            let v = osd.visible.as_ref().unwrap();
            assert_eq!(v.text, "UK");
            assert!(!v.fading);
            assert!(IsWindowVisible(osd.hwnd).as_bool());
            pump(&mut osd, 400)?;
            assert!(!IsWindowVisible(osd.hwnd).as_bool());
        }
        Ok(())
    }
}
