#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{env, process::ExitCode};

use windows::{
    Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, KillTimer, MSG, SetTimer, TranslateMessage, WM_TIMER,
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

mod autostart;
mod config;
mod detector;
mod instance;
mod overlay;
mod render;
mod settings_ui;
mod tray;

const POLL_MS: u32 = 60;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let preview = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some(flag), None) if flag == "--preview" => true,
        _ => {
            trace!("Usage: langosd.exe [--preview]");
            return ExitCode::from(2);
        }
    };

    match start(preview) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            trace!("[error] {error}");
            ExitCode::FAILURE
        }
    }
}

fn start(preview: bool) -> Result<()> {
    use windows::Win32::{System::Com::*, UI::HiDpi::*};
    // SAFETY: Establish PMv2 before any window or COM initialization. Balance
    // both S_OK and S_FALSE only after the render objects have been dropped.
    unsafe {
        if let Err(error) =
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            && !AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
            .as_bool()
        {
            return Err(error);
        }
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let result = run(preview);
    unsafe { CoUninitialize() };
    result
}

fn run(preview: bool) -> Result<()> {
    let _instance = if preview {
        None
    } else {
        let Some(guard) = instance::enter()? else {
            return Ok(());
        };
        Some(guard)
    };
    let config = config::load();
    trace!("[config] {config:?}");
    let mut osd = overlay::Overlay::new()?;
    osd.update_config(config.clone())?;
    let mut settings = if preview {
        None
    } else {
        Some(settings_ui::Settings::new(config)?)
    };
    let mut detector = detector::Detector::default();
    let timer = if preview {
        trace!("[start] preview");
        osd.set_preview(true)?;
        None
    } else {
        trace!("[start] poll={POLL_MS}ms");
        detector.poll(false);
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
            if let Some(change) = detector.poll(osd.pinned())
                && let Err(error) = osd.show(change.window, &change.code)
            {
                trace!("[error] show: {error}");
            }
        } else {
            if let Some(ui) = settings.as_mut() {
                match ui.handle(&msg, &mut osd) {
                    Ok(true) => continue,
                    Ok(false) => (),
                    Err(error) => {
                        trace!("[error] settings: {error}");
                        continue;
                    }
                }
            }
            match osd.handle(&msg) {
                Ok(true) => (),
                // Keep monitoring after a transient display/driver change.
                Err(error) => trace!("[error] overlay: {error}"),
                Ok(false) => unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                },
            }
        }
    }

    if let Some(id) = timer {
        // SAFETY: The ID came from SetTimer on this thread.
        unsafe { KillTimer(None, id)? };
    }
    Ok(())
}
