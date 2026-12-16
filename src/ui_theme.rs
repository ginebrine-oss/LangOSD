use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::Registry::*,
        UI::{Controls::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

pub fn px(dip: i32, dpi: u32) -> i32 {
    (dip * dpi as i32 + 48) / 96
}

pub(crate) fn control_font(dpi: u32, height: i32, family: PCWSTR) -> Result<HFONT> {
    make_font(dpi, height, family, FW_NORMAL)
}
fn make_font(dpi: u32, height: i32, family: PCWSTR, weight: FONT_WEIGHT) -> Result<HFONT> {
    // SAFETY: Win32 copies the face name. The caller owns the font.
    unsafe {
        let font = CreateFontW(
            -px(height, dpi),
            0,
            0,
            0,
            weight.0 as i32,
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
            return Err(Error::new(E_FAIL, "Cannot create UI font"));
        }
        Ok(font)
    }
}

pub(crate) fn ui_font(dpi: u32, header: bool) -> Result<HFONT> {
    let (size, weight) = if header {
        (17, FW_SEMIBOLD)
    } else {
        (14, FW_NORMAL)
    };
    let face = w!("Segoe UI Variable Text");
    if let Ok(font) = make_font(dpi, size, face, weight) {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if !dc.is_invalid() {
                let old = SelectObject(dc, font.into());
                let mut name = [0u16; 64];
                GetTextFaceW(dc, Some(&mut name));
                SelectObject(dc, old);
                let _ = DeleteDC(dc);
                if name.starts_with(face.as_wide()) {
                    return Ok(font);
                }
            }
            let _ = DeleteObject(font.into());
        }
    }
    make_font(dpi, size, w!("Segoe UI"), weight)
}

pub struct Palette {
    pub light: bool,
    pub bg: COLORREF,
    pub card: COLORREF,
    pub edge: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub accent: COLORREF,
}

fn palette(light: bool, raw: Option<u32>) -> Palette {
    let gray = |n: u32| COLORREF(n * 0x010101);
    // DWM stores AABBGGRR. COLORREF needs only the lower three bytes.
    let accent =
        COLORREF(
            raw.map(|v| v & 0xffffff)
                .unwrap_or(if light { 0xd47800 } else { 0xffcd60 }),
        );
    let [bg, card, edge, text, muted] = if light {
        [0xf3, 0xff, 0xe2, 0x1a, 0x66]
    } else {
        [0x20, 0x2b, 0x3a, 0xf3, 0xa6]
    };
    Palette {
        light,
        bg: gray(bg),
        card: gray(card),
        edge: gray(edge),
        text: gray(text),
        muted: gray(muted),
        accent,
    }
}

pub fn apply(hwnd: HWND, combos: &[i32]) {
    apply_mode(hwnd, combos, crate::overlay::system_light());
}

pub(crate) fn apply_mode(hwnd: HWND, combos: &[i32], light: bool) {
    // Store only a value on each top-level HWND, never a borrowed Rust pointer.
    unsafe {
        let mut raw = 0u32;
        let mut bytes = 4;
        let ok = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut raw).cast()),
            Some(&mut bytes),
        );
        let p = palette(light, (ok.is_ok() && bytes == 4).then_some(raw));
        let value = p.accent.0 | if light { 1 << 24 } else { 2 << 24 };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, value as isize);
        let dark = i32::from(!light);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            4,
        );
        let mut child = GetWindow(hwnd, GW_CHILD);
        while let Ok(c) = child {
            let theme = if light {
                PCWSTR::null()
            } else if combos.contains(&GetDlgCtrlID(c)) {
                w!("DarkMode_CFD")
            } else {
                w!("DarkMode_Explorer")
            };
            if SetWindowTheme(c, theme, None).is_err() {
                let _ = SetWindowTheme(c, None, None);
            }
            child = GetWindow(c, GW_HWNDNEXT);
        }
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME,
        );
    }
}

pub fn current(hwnd: HWND) -> Palette {
    let v = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u32;
    palette(v >> 24 == 1, (v != 0).then_some(v))
}

// Stock DC objects follow the supplied DC's lifetime. No per-paint allocations.
pub fn brush(dc: HDC, color: COLORREF) -> HBRUSH {
    unsafe {
        SetDCBrushColor(dc, color);
        HBRUSH(GetStockObject(DC_BRUSH).0)
    }
}
pub fn colors(dc: HDC, text: COLORREF, bg: COLORREF) -> LRESULT {
    unsafe {
        SetTextColor(dc, text);
        SetBkColor(dc, bg);
    }
    LRESULT(brush(dc, bg).0 as isize)
}
pub fn round(dc: HDC, r: RECT, d: i32, fill: COLORREF, line: COLORREF) {
    unsafe {
        let old = SelectObject(dc, brush(dc, fill).into());
        let pen = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, line);
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, d, d);
        SelectObject(dc, pen);
        SelectObject(dc, old);
    }
}
pub fn inset(mut r: RECT, n: i32) -> RECT {
    r.left += n;
    r.top += n;
    r.right -= n;
    r.bottom -= n;
    r
}

impl Palette {
    pub fn button(
        &self,
        n: &NMCUSTOMDRAW,
        bg: COLORREF,
        flat: bool,
        check: bool,
        unit: impl Fn(i32) -> i32,
    ) {
        unsafe {
            let dc = n.hdc;
            let saved = SaveDC(dc);
            let hot = n.uItemState.0 & (CDIS_HOT.0 | CDIS_SELECTED.0) != 0;
            let mut r = n.rc;
            FillRect(dc, &r, brush(dc, bg));
            if check {
                let side = unit(16);
                let top = (r.bottom - side) / 2;
                let mut box_r = RECT {
                    left: 1,
                    top,
                    right: 1 + side,
                    bottom: top + side,
                };
                let checked = SendMessageW(n.hdr.hwndFrom, BM_GETCHECK, None, None).0 != 0;
                let color = if checked {
                    self.accent
                } else if hot {
                    self.edge
                } else {
                    self.card
                };
                round(
                    dc,
                    box_r,
                    unit(7),
                    color,
                    if checked { color } else { self.muted },
                );
                if checked {
                    let v = color.0;
                    let ink = if (v & 255) * 3 + ((v >> 8) & 255) * 6 + (v >> 16) > 1350 {
                        0
                    } else {
                        0xffffff
                    };
                    SetTextColor(dc, COLORREF(ink));
                    SetBkMode(dc, TRANSPARENT);
                    let mut tick = [0x2713];
                    DrawTextW(
                        dc,
                        &mut tick,
                        &mut box_r,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
                r.left += unit(24);
            } else if !flat || hot {
                let fill = if hot {
                    if self.light { self.bg } else { self.edge }
                } else {
                    self.card
                };
                round(dc, r, unit(10), fill, if flat { fill } else { self.edge });
            }
            let mut buf = [0u16; 64];
            let len = GetWindowTextW(n.hdr.hwndFrom, &mut buf) as usize;
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(
                dc,
                if (flat && !hot) || n.uItemState.0 & CDIS_DISABLED.0 != 0 {
                    self.muted
                } else {
                    self.text
                },
            );
            let align = if check { DT_LEFT } else { DT_CENTER };
            DrawTextW(
                dc,
                &mut buf[..len],
                &mut r,
                align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            if n.uItemState.0 & CDIS_FOCUS.0 != 0 {
                let _ = DrawFocusRect(dc, &inset(n.rc, 2));
            }
            let _ = RestoreDC(dc, saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accent_byte_order_and_defaults() {
        assert_eq!(palette(false, Some(0xff123456)).accent.0, 0x123456);
        assert_eq!(palette(true, None).accent.0, 0xd47800);
        assert_eq!(palette(false, None).accent.0, 0xffcd60);
    }
    #[test]
    fn surfaces_and_text() {
        for (light, expected) in [
            (true, [0xf3f3f3, 0xffffff, 0xe2e2e2, 0x1a1a1a, 0x666666]),
            (false, [0x202020, 0x2b2b2b, 0x3a3a3a, 0xf3f3f3, 0xa6a6a6]),
        ] {
            let p = palette(light, None);
            assert_eq!(
                [p.bg, p.card, p.edge, p.text, p.muted].map(|c| c.0),
                expected
            );
        }
    }
}
