//! Direct2D draws into a top-down premultiplied BGRA surface.
//! GDI only allocates the memory DC required by UpdateLayeredWindow.
use crate::config::Config;
use std::{mem::size_of, ptr};

use windows::{
    Win32::{
        Foundation::{COLORREF, E_FAIL, HWND, POINT, RECT, SIZE},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
    },
    core::{BOOL, Error, PCWSTR, Result, w},
};
use windows_numerics::Vector2;

pub struct Frame {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    size: SIZE,
    #[cfg(test)]
    bits: *mut u8,
}

impl Frame {
    fn new(size: SIZE) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.cx,
                biHeight: -size.cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        // SAFETY: The DIB owns its backing memory. Keep it selected for the
        // lifetime of the frame, and undo partial construction on failure.
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                return Err(Error::new(E_FAIL, "CreateCompatibleDC"));
            }
            let previous = SelectObject(dc, bitmap.into());
            if previous.is_invalid() {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bitmap.into());
                return Err(Error::new(E_FAIL, "SelectObject"));
            }
            Ok(Self {
                dc,
                bitmap,
                previous,
                size,
                #[cfg(test)]
                bits: bits.cast(),
            })
        }
    }

    pub fn present(&self, hwnd: HWND, position: POINT, alpha: u8) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: The entire DIB and all input structures outlive this call.
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&position),
                Some(&self.size),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: Restore the borrowed original bitmap before deleting ours.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    family: PCWSTR,
    fonts: IDWriteFontCollection,
}

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let channel = |shift: u32| ((rgb >> shift) & 255) as f32 / 255.0;
    D2D1_COLOR_F {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a,
    }
}

impl Renderer {
    pub fn new() -> Result<Self> {
        // SAFETY: Factories and all resulting COM objects stay on the UI thread.
        // The family names are static NUL-terminated literals.
        unsafe {
            let d2d = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dwrite.GetSystemFontCollection(&mut fonts, false)?;
            let variable = w!("Segoe UI Variable Display");
            let mut exists = BOOL(0);
            let fonts = fonts.ok_or_else(|| Error::new(E_FAIL, "Font collection unavailable"))?;
            fonts.FindFamilyName(variable, &mut 0, &mut exists)?;
            let family = if exists.as_bool() {
                variable
            } else {
                w!("Segoe UI")
            };
            trace!("[font] variable_display={}", exists.as_bool());
            Ok(Self {
                d2d,
                dwrite,
                family,
                fonts,
            })
        }
    }

    pub fn families(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        // SAFETY: DirectWrite supplies the family count and lengths in UTF-16
        // units excluding the terminator. Prefer the English display name.
        unsafe {
            for i in 0..self.fonts.GetFontFamilyCount() {
                let labels = self.fonts.GetFontFamily(i)?.GetFamilyNames()?;
                let mut index = 0;
                let mut exists = BOOL(0);
                labels.FindLocaleName(w!("en-US"), &mut index, &mut exists)?;
                if !exists.as_bool() {
                    index = 0;
                }
                let len = labels.GetStringLength(index)? as usize;
                let mut buffer = vec![0; len + 1];
                labels.GetString(index, &mut buffer)?;
                names.push(String::from_utf16_lossy(&buffer[..len]));
            }
        }
        names.sort_by_cached_key(|name| name.to_lowercase());
        names.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
        Ok(names)
    }

    pub fn layout(&self, text: &str, family: &str, scale: f32) -> Result<(IDWriteTextLayout, f32)> {
        let name = windows::core::HSTRING::from(family);
        let mut exists = BOOL(0);
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: Both strings live through format/layout creation. The layout
        // owns the glyph data and is reused for the final draw.
        unsafe {
            let face = if !family.is_empty()
                && self
                    .fonts
                    .FindFamilyName(&name, &mut 0, &mut exists)
                    .is_ok()
                && exists.as_bool()
            {
                PCWSTR(name.as_ptr())
            } else {
                self.family
            };
            let format = self.dwrite.CreateTextFormat(
                face,
                &self.fonts,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                30.0 * scale,
                w!("en-US"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let layout =
                self.dwrite
                    .CreateTextLayout(&text, &format, 100.0 * scale, 60.0 * scale)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let ink = layout.GetOverhangMetrics()?;
            let width = metrics
                .width
                .max(metrics.layoutWidth + ink.left + ink.right);
            let padding = 24.0 * scale;
            Ok((layout, (100.0 * scale).max(width + 2.0 * padding)))
        }
    }

    pub fn draw(
        &self,
        layout: &IDWriteTextLayout,
        size: SIZE,
        dpi: u32,
        config: &Config,
        light: bool,
    ) -> Result<Frame> {
        let frame = Frame::new(size)?;
        let dpi = dpi as f32;
        let width = size.cx as f32 * 96.0 / dpi;
        let height = size.cy as f32 * 96.0 / dpi;
        let bounds = RECT {
            right: size.cx,
            bottom: size.cy,
            ..Default::default()
        };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            ..Default::default()
        };
        // Supply straight RGBA to Direct2D. Its premultiplied target applies
        // alpha once, including grayscale coverage at the glyph boundaries.
        let alpha = f32::from(config.opacity_percent) / 100.0;
        let (fg, bg) = config.colors(light);
        // Weighted sRGB brightness keeps the stroke subtle even when a
        // custom background has the opposite brightness to the theme.
        let brightness = 299 * (bg >> 16) + 587 * ((bg >> 8) & 255) + 114 * (bg & 255);
        let edge = if brightness >= 128_000 {
            color(0, 0.12 * alpha)
        } else {
            color(0xffffff, 0.14 * alpha)
        };
        let radius = config.corner_radius_percent;
        let shape = |inset: f32| {
            let r = (height * 0.5 * (radius as f32 / 100.0) - inset).max(0.0);
            D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: inset,
                    top: inset,
                    right: width - inset,
                    bottom: height - inset,
                },
                radiusX: r,
                radiusY: r,
            }
        };
        // SAFETY: The DC remains bound to a live DIB until after EndDraw.
        // All fallible resource creation precedes BeginDraw. Recreating the
        // small DC target per new image also avoids retaining a lost target.
        unsafe {
            let target = self.d2d.CreateDCRenderTarget(&props)?;
            target.BindDC(frame.dc, &bounds)?;
            target.SetDpi(dpi, dpi);
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let background = target.CreateSolidColorBrush(&color(bg, alpha), None)?;
            let border = config
                .show_border
                .then(|| target.CreateSolidColorBrush(&edge, None))
                .transpose()?;
            let foreground = target.CreateSolidColorBrush(&color(fg, 1.0), None)?;
            layout.SetMaxWidth(width)?;
            layout.SetMaxHeight(height)?;
            // Center the visible uppercase glyphs, excluding line-leading and descender space.
            let ink = layout.GetOverhangMetrics()?;
            let snap = |dip: f32| (dip * dpi / 96.0).round() * 96.0 / dpi;
            let origin = Vector2 {
                x: snap((ink.left - ink.right) * 0.5),
                y: snap((ink.top - ink.bottom) * 0.5),
            };
            target.BeginDraw();
            target.Clear(Some(&color(0, 0.0)));
            target.FillRoundedRectangle(&shape(0.0), &background);
            if let Some(border) = border {
                target.DrawRoundedRectangle(&shape(0.5), &border, 1.0, None);
            }
            target.DrawTextLayout(origin, layout, &foreground, D2D1_DRAW_TEXT_OPTIONS_NONE);
            target.EndDraw(None, None)?;
        }
        Ok(frame)
    }
}

#[cfg(test)]
impl Frame {
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: EndDraw completed. No writer can access this top-down
        // 32-bit bitmap while the borrowed slice is in use.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.size.cx * self.size.cy * 4) as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_selection_and_wide_layout() -> Result<()> {
        let renderer = Renderer::new()?;
        let names = renderer.families()?;
        assert!(!names.is_empty());
        assert!(
            names
                .windows(2)
                .all(|pair| pair[0].to_lowercase() < pair[1].to_lowercase())
        );
        assert_eq!(
            renderer.layout("UK", "NonexistentLangOSDFont", 1.0)?.1,
            renderer.layout("UK", "", 1.0)?.1
        );
        for scale in [0.75, 1.0, 1.5] {
            for family in ["Consolas", "Segoe UI", "Impact"] {
                let (layout, width) = renderer.layout("WW", family, scale)?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                unsafe { layout.GetMetrics(&mut metrics)? };
                assert!(width >= 100.0 * scale && width >= metrics.width + 48.0 * scale);
            }
            assert!(renderer.layout("WW", "Segoe UI", scale)?.1 > 100.0 * scale);
        }
        Ok(())
    }

    #[test]
    fn transparent_plate_preserves_opaque_text_and_antialiasing() -> Result<()> {
        let renderer = Renderer::new()?;
        for dpi in [96, 120, 144, 192] {
            let size = SIZE {
                cx: (100 * dpi / 96) as i32,
                cy: (60 * dpi / 96) as i32,
            };
            let w = size.cx as usize;
            let h = size.cy as usize;
            for light in [false, true] {
                for percent in [25, 40, 92, 100] {
                    let (layout, _) = renderer.layout("UK", "", 1.0)?;
                    let frame = renderer.draw(
                        &layout,
                        size,
                        dpi,
                        &Config {
                            opacity_percent: percent,
                            ..Config::default()
                        },
                        light,
                    )?;
                    let pixels = frame.pixels().as_chunks::<4>().0;
                    let alpha = (255.0 * f32::from(percent) / 100.0).round() as u8;
                    let bg = pixels[h / 2 * w + w / 8];
                    assert!(bg[3].abs_diff(alpha) <= 1, "{bg:?} at {percent}%");
                    let rgb = if light { [248, 247, 247] } else { [34, 31, 30] };
                    for (value, channel) in bg[..3].iter().zip(rgb) {
                        let expected = (channel as f32 * f32::from(percent) / 100.0).round() as u8;
                        assert!(value.abs_diff(expected) <= 1, "background {bg:?}");
                    }
                    let text = if light {
                        [27, 25, 24, 255]
                    } else {
                        [246, 244, 243, 255]
                    };
                    let mut solid = 0;
                    let mut smooth = 0;
                    for (i, p) in pixels.iter().enumerate() {
                        assert!(p[..3].iter().all(|c| *c <= p[3]));
                        let (x, y) = (i % w, i / w);
                        if (w / 5..4 * w / 5).contains(&x) && (h / 5..4 * h / 5).contains(&y) {
                            solid += usize::from(*p == text);
                            smooth += usize::from(p[3] > bg[3] && p[3] < 255);
                        }
                    }
                    assert!(solid > 8, "no solid glyphs at {dpi} DPI, {percent}%");
                    if percent < 100 {
                        assert!(smooth > 0);
                    }
                    assert_eq!(pixels[0], [0; 4]);
                    let edge = pixels[w / 2][3];
                    let stroke = if light { 0.12 } else { 0.14 };
                    let expected = f32::from(alpha)
                        + (255.0 - f32::from(alpha)) * stroke * f32::from(percent) / 100.0;
                    assert!(
                        edge.abs_diff(expected.round() as u8) <= 2,
                        "edge {edge} expected {expected}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn custom_colors_without_border_keep_clean_edges() -> Result<()> {
        let renderer = Renderer::new()?;
        for dpi in [96, 120, 144, 192] {
            let size = SIZE {
                cx: (100 * dpi / 96) as i32,
                cy: (60 * dpi / 96) as i32,
            };
            let w = size.cx as usize;
            let (layout, _) = renderer.layout("EN", "", 1.0)?;
            for opacity_percent in [25, 100] {
                let mut config = Config {
                    font_color: Some(0x0149fa),
                    background_color: Some(0xff8040),
                    show_border: false,
                    opacity_percent,
                    ..Config::default()
                };
                let frame = renderer.draw(&layout, size, dpi, &config, false)?;
                let pixels = frame.pixels().as_chunks::<4>().0;
                let bg = pixels[w / 2];
                assert_eq!(bg, pixels[w * 5 + w / 2]);
                if opacity_percent == 25 {
                    assert_eq!(bg, [16, 32, 64, 64]);
                }
                assert!(pixels.contains(&[250, 73, 1, 255]));
                assert_eq!(pixels[0], [0; 4]);
                assert!(pixels[..w * 8].iter().any(|p| p[3] > 0 && p[3] < bg[3]));
                config.show_border = true;
                let bordered = renderer.draw(&layout, size, dpi, &config, false)?;
                assert!(bordered.pixels()[4 * (w / 2) + 2] < bg[2]);
            }
        }
        Ok(())
    }

    #[test]
    fn premultiplied_corners_and_centered_ink() -> Result<()> {
        let renderer = Renderer::new()?;
        for dpi in [96, 120, 144, 192] {
            let w = (100 * dpi / 96) as i32;
            let h = (60 * dpi / 96) as i32;
            for light in [false, true] {
                let (layout, _) = renderer.layout("UK", "", 1.0)?;
                let frame = renderer.draw(
                    &layout,
                    SIZE { cx: w, cy: h },
                    dpi,
                    &Config {
                        opacity_percent: 100,
                        ..Config::default()
                    },
                    light,
                )?;
                let data = frame.pixels();
                assert_eq!(&data[..4], &[0; 4]);
                let bg = if light {
                    [248, 247, 247, 255]
                } else {
                    [34, 31, 30, 255]
                };
                let i = (w * (h / 2) + w / 8) as usize * 4;
                assert_eq!(&data[i..i + 4], &bg);
                let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
                let mut partial = 0;
                for (i, p) in data.as_chunks::<4>().0.iter().enumerate() {
                    assert!(p[..3].iter().all(|&v| v <= p[3]), "not premultiplied {p:?}");
                    if p[3] > 0 && p[3] < 255 {
                        partial += 1;
                    }
                    if p[3] == 255 && (if light { p[0] < 90 } else { p[0] > 180 }) {
                        let (x, y) = (i as i32 % w, i as i32 / w);
                        left = left.min(x);
                        top = top.min(y);
                        right = right.max(x);
                        bottom = bottom.max(y);
                    }
                }
                trace!(
                    "[pixels] dpi={dpi} light={light} partial={partial} ink={left},{top}..{right},{bottom}"
                );
                assert!(partial > 8);
                assert!(right - left > w / 4 && bottom - top > h / 4);
                assert!((left + right + 1 - w).abs() <= 4 && (top + bottom + 1 - h).abs() <= 4);
            }
        }
        Ok(())
    }
}
