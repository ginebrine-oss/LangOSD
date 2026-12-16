//! Text edits stay local until Enter or EN_KILLFOCUS. No EN_CHANGE feedback
//! loop and no intermediate disk writes while typing or dragging.
use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};

fn parse_number(index: usize, input: &str) -> Option<i32> {
    let s = input.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (_, lo, hi) = SLIDERS[index];
    // An arbitrarily long decimal still exceeds the maximum, never wraps.
    Some(s.parse::<i32>().unwrap_or(i32::MAX).clamp(lo, hi))
}

fn number(c: &Config, index: usize) -> i32 {
    match index {
        0 => c.pos_x_percent.round() as i32,
        1 => c.pos_y_percent.round() as i32,
        2 => c.scale_percent as i32,
        3 => c.corner_radius_percent as i32,
        4 => c.opacity_percent as i32,
        5 => c.duration_ms as i32,
        _ => unreachable!(),
    }
}

pub(super) fn set_number(c: &mut Config, index: usize, value: i32) {
    match index {
        0 => c.pos_x_percent = value as f32,
        1 => c.pos_y_percent = value as f32,
        2 => c.scale_percent = value as u16,
        3 => c.corner_radius_percent = value as u8,
        4 => c.opacity_percent = value as u8,
        5 => c.duration_ms = value as u32,
        _ => unreachable!(),
    }
}

impl Settings {
    pub(super) fn add_edit(&mut self, id: i32, bounds: [i32; 4]) -> Result<()> {
        let numeric = NUMBERS.contains(&id);
        let flags = ES_AUTOHSCROLL | ES_CENTER | if numeric { ES_NUMBER } else { 0 };
        let edit = self.add(
            id,
            w!("EDIT"),
            "",
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(flags as u32),
            bounds,
        )?;
        send(edit, EM_SETLIMITTEXT, 32, 0);
        if !numeric {
            send(edit, EM_SETCUEBANNER, 1, w!("Auto").0 as isize);
        }
        Ok(())
    }

    fn edit_value(&self, id: i32) -> String {
        match id {
            FONT_HEX => config::hex(self.config.font_color),
            BG_HEX => config::hex(self.config.background_color),
            _ => number(&self.config, (id - NUMBER) as usize).to_string(),
        }
    }

    pub(super) fn sync_edit(&self, id: i32) -> Result<()> {
        let text = self.edit_value(id);
        // SAFETY: SetWindowTextW copies the text synchronously.
        unsafe { SetWindowTextW(self.control(id), &HSTRING::from(text)) }
    }

    pub(super) fn sync_numbers(&self) -> Result<()> {
        for id in NUMBERS {
            let index = id - NUMBER;
            let pos = number(&self.config, index as usize);
            send(self.control(SLIDER + index), TBM_SETPOS, 1, pos as isize);
            self.sync_edit(id)?;
        }
        Ok(())
    }

    fn read_edit(&self, id: i32) -> String {
        let mut buf = [0; 34];
        // SAFETY: The edit is limited to 32 UTF-16 units and Win32 receives
        // the capacity including space for the terminating NUL.
        let len = unsafe { GetWindowTextW(self.control(id), &mut buf) };
        String::from_utf16_lossy(&buf[..len as usize])
    }

    pub(super) fn commit_edit(&mut self, id: i32, osd: &mut Overlay) -> Result<()> {
        let input = self.read_edit(id);
        if input == self.edit_value(id) {
            return Ok(());
        }
        if NUMBERS.contains(&id) {
            let i = (id - NUMBER) as usize;
            let Some(value) = parse_number(i, &input) else {
                return self.sync_edit(id);
            };
            if value == number(&self.config, i) {
                return self.sync_edit(id);
            }
            set_number(&mut self.config, i, value);
            send(
                self.control(SLIDER + i as i32),
                TBM_SETPOS,
                1,
                value as isize,
            );
        } else {
            let rgb = config::parse_hex(&input);
            if rgb.is_none() && !input.trim().is_empty() {
                return self.sync_edit(id);
            }
            let current = if id == FONT_HEX {
                &mut self.config.font_color
            } else {
                &mut self.config.background_color
            };
            if *current == rgb {
                return self.sync_edit(id);
            }
            *current = rgb;
            self.sync_swatches();
        }
        self.sync_edit(id)?;
        self.finish_change(osd)
    }

    pub(super) fn edit_key(&mut self, id: i32, key: usize, osd: &mut Overlay) -> Result<bool> {
        match key {
            65 if unsafe { GetKeyState(VK_CONTROL.0.into()) } < 0 => {
                send(self.control(id), EM_SETSEL, 0, -1);
            }
            13 => self.commit_edit(id, osd)?,
            27 if self.read_edit(id) != self.edit_value(id) => self.sync_edit(id)?,
            27 => self.close(osd)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_commit_clamps_without_rounding_duration() {
        for (i, (_, lo, hi)) in SLIDERS.iter().copied().enumerate() {
            for invalid in ["", "  ", "-1", "2.5", "50%", "1a"] {
                assert_eq!(parse_number(i, invalid), None);
            }
            assert_eq!(parse_number(i, "0"), Some(lo));
            assert_eq!(parse_number(i, "999999999999999"), Some(hi));
            let mut c = Config::default();
            set_number(&mut c, i, hi);
            assert_eq!(number(&c, i), hi);
        }
        assert_eq!(parse_number(2, "120"), Some(120));
        assert_eq!(parse_number(5, "620"), Some(620));
        assert_eq!(parse_number(5, "1500"), Some(1500));
    }
}
