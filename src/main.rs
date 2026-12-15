#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{env, process::ExitCode};

use windows::{
    Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetForegroundWindow, GetMessageW, KillTimer, MSG, SetTimer,
        TranslateMessage, WM_TIMER,
    },
    core::{Error, Result},
};

fn elapsed_ms() -> u128 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis()
}

macro_rules! trace {
    ($($arg:tt)*) => {
        if cfg!(debug_assertions) {
            eprintln!("{:>8}ms {}", crate::elapsed_ms(), format_args!($($arg)*));
        }
    }
}

mod detector;
mod overlay;

const POLL_MS: u32 = 60;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let preview = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some(flag), None) if flag == "--preview" => true,
        _ => {
            trace!("Usage: rust_dev.exe [--preview]");
            return ExitCode::from(2);
        }
    };

    match run(preview) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            trace!("[error] {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(preview: bool) -> Result<()> {
    let mut osd = overlay::Overlay::new()?;
    let mut detector = detector::Detector::default();
    let timer = if preview {
        trace!("[start] preview");
        // SAFETY: We only use the borrowed handle to choose a monitor.
        osd.show(unsafe { GetForegroundWindow() }, "UK", true)?;
        None
    } else {
        trace!("[start] poll={POLL_MS}ms");
        detector.poll();
        // SAFETY: A thread timer queues WM_TIMER without invoking a callback.
        let id = unsafe { SetTimer(None, 0, POLL_MS, None) };
        if id == 0 {
            return Err(Error::from_thread());
        }
        Some(id)
    };

    let mut msg = MSG::default();
    loop {
        // SAFETY: This thread owns the queue and msg stays live through dispatch.
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => return Err(Error::from_thread()),
            0 => break,
            _ => {}
        }
        if msg.message == WM_TIMER && msg.hwnd.is_invalid() && Some(msg.wParam.0) == timer {
            if let Some(change) = detector.poll()
                && let Err(error) = osd.show(change.window, &change.code, false)
            {
                trace!("[error] show: {error}");
            }
            osd.hide_if_due();
        } else {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    if let Some(id) = timer {
        // SAFETY: The ID came from SetTimer on this thread.
        unsafe { KillTimer(None, id)? };
    }
    Ok(())
}
