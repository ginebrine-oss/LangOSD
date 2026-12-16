//! Native color buttons and common dialog. Only integer RGB values cross
//! the window-procedure and dialog-thread boundaries.
use super::*;
use windows::Win32::{Foundation::COLORREF, UI::Controls::Dialogs::*};

// COLORREF is 0x00BBGGRR, whereas the config and renderer use 0x00RRGGBB.
fn swap_rb(value: u32) -> u32 {
    value.swap_bytes() >> 8
}

pub(super) fn update(button: HWND, rgb: u32) {
    // SAFETY: The button belongs to our UI thread. Its user data is an
    // integer, so painting never borrows Settings during reentrant calls.
    unsafe {
        SetWindowLongPtrW(button, GWLP_USERDATA, swap_rb(rgb) as isize);
        let _ = InvalidateRect(Some(button), None, true);
    }
}

pub(super) fn draw(item: &DRAWITEMSTRUCT) {
    // SAFETY: WM_DRAWITEM lends the button and DC for this synchronous paint.
    // Restore the DC brush color and never delete system or stock brushes.
    unsafe {
        let color = COLORREF(GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as u32);
        let saved = SaveDC(item.hDC);
        let p = ui::current(GetParent(item.hwndItem).unwrap_or_default());
        let edge = if item.itemState.0 & ODS_SELECTED.0 != 0 {
            p.accent
        } else {
            p.muted
        };
        FillRect(item.hDC, &item.rcItem, ui::brush(item.hDC, p.card));
        ui::round(
            item.hDC,
            ui::inset(item.rcItem, 1),
            px(11, GetDpiForWindow(item.hwndItem)),
            color,
            edge,
        );
        let _ = RestoreDC(item.hDC, saved);
        if item.itemState.0 & ODS_FOCUS.0 != 0 {
            let mut r = item.rcItem;
            let inset = px(3, GetDpiForWindow(item.hwndItem));
            r.left += inset;
            r.right -= inset;
            r.top += inset;
            r.bottom -= inset;
            let _ = DrawFocusRect(item.hDC, &r);
        }
    }
}

pub(super) fn choose(owner: HWND, id: i32, initial: u32) -> Result<()> {
    // ChooseColorW runs a nested modal loop. Keep it off the detector's
    // thread so its timer and pinned preview continue to run in other apps.
    let owner = owner.0 as usize;
    std::thread::Builder::new()
        .name("color-picker".into())
        .spawn(move || {
            let mut custom = [COLORREF(0xffffff); 16];
            let hwnd = HWND(owner as _);
            let mut dialog = CHOOSECOLORW {
                lStructSize: size_of::<CHOOSECOLORW>() as u32,
                hwndOwner: hwnd,
                rgbResult: COLORREF(swap_rb(initial)),
                lpCustColors: custom.as_mut_ptr(),
                Flags: CC_RGBINIT | CC_FULLOPEN,
                ..Default::default()
            };
            // SAFETY: All buffers live until the dialog returns. The owner is
            // the persistent settings HWND. Post only the control ID and RGB.
            unsafe {
                let result = if ChooseColorW(&mut dialog).as_bool() {
                    swap_rb(dialog.rgbResult.0) as isize
                } else {
                    -1
                };
                let _ = PostMessageW(
                    Some(hwnd),
                    COLOR_PICKED,
                    WPARAM(id as usize),
                    LPARAM(result),
                );
            }
        })
        .map_err(|_| Error::new(E_FAIL, "Cannot start the color dialog"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colorref_round_trip() {
        assert_eq!(swap_rb(0x0123fe), 0xfe2301);
        assert_eq!(swap_rb(swap_rb(0x0123fe)), 0x0123fe);
    }
}
