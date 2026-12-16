//! A nested Win32 loop may consume WM_NULL. Only the outer UI loop takes
//! payloads, so it can safely borrow Settings and Overlay after dispatch.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::*,
};

type Event = (usize, u32, usize, isize);
#[derive(Clone, Default)]
pub struct Inbox(Arc<Mutex<VecDeque<Event>>>);
thread_local! { static UI: Inbox = Inbox::default(); }

pub fn inbox() -> Inbox {
    UI.with(Clone::clone)
}

pub fn defer(hwnd: HWND, message: u32, w: usize, l: isize) {
    UI.with(|ui| ui.push(hwnd, message, w, l));
}

impl Inbox {
    fn push(&self, hwnd: HWND, message: u32, w: usize, l: isize) {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let wake = queue.is_empty();
        queue.push_back((hwnd.0 as usize, message, w, l));
        drop(queue);
        // No lock across Win32 calls. The normal poll also drains the queue
        // if the system message quota prevents posting this wake-up.
        if wake {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn complete(&self, hwnd: HWND, message: u32, w: usize, l: isize) {
        // Detached dialog workers can finish while the owner is exiting.
        // The wake-up contains no data, even if the handle is recycled.
        unsafe {
            let mut pid = 0;
            if IsWindow(Some(hwnd)).as_bool()
                && GetWindowThreadProcessId(hwnd, Some(&mut pid)) != 0
                && pid == std::process::id()
            {
                self.push(hwnd, message, w, l);
            }
        }
    }

    pub fn next(&self) -> Option<MSG> {
        let (hwnd, message, w, l) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()?;
        Some(MSG {
            hwnd: HWND(hwnd as _),
            message,
            wParam: WPARAM(w),
            lParam: LPARAM(l),
            ..Default::default()
        })
    }
}
