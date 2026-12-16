#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{env, process::ExitCode};

use windows::{
    Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, KillTimer, MSG, SetTimer, TranslateMessage, WM_TIMER,
    },
    core::{Error, Result},
};

macro_rules! trace {
    ($($arg:tt)*) => {
        if crate::logger::verbose() {
            crate::logger::record(crate::logger::Level::Verbose,format_args!($($arg)*))
        }
    }
}
macro_rules! info {
    ($($arg:tt)*) => { crate::logger::record(crate::logger::Level::Info,format_args!($($arg)*)) }
}
macro_rules! warn {
    ($($arg:tt)*) => { crate::logger::record(crate::logger::Level::Warn,format_args!($($arg)*)) }
}
macro_rules! error {
    ($($arg:tt)*) => { crate::logger::record(crate::logger::Level::Error,format_args!($($arg)*)) }
}

mod autostart;
mod config;
mod detector;
mod events;
mod instance;
mod logger;
mod logs_ui;
mod overlay;
mod render;
mod settings_ui;
mod tray;
mod ui_theme;

const POLL_MS: u32 = 60;

fn main() -> ExitCode {
    let _session = logger::init();
    let mut args = env::args_os().skip(1);
    let preview = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some(flag), None) if flag == "--preview" => true,
        _ => {
            info!("Usage: langosd.exe [--preview]");
            return ExitCode::from(2);
        }
    };

    match start(preview) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!("Startup or message loop failed: {error}");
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
    let (config, state) = config::load();
    let startup = autostart::enabled()
        .map_err(|e| warn!("Autostart status unavailable: {e}"))
        .ok();
    info!(
        "{}",
        logger::startup(
            unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() },
            startup
        )
    );
    info!("{}", logger::summary(&config));
    let mut osd = overlay::Overlay::new()?;
    osd.update_config(config.clone())?;
    let mut settings = if preview {
        None
    } else {
        Some(settings_ui::Settings::new(config, state)?)
    };
    let mut detector = detector::Detector::default();
    let timer = if preview {
        info!("Standalone preview");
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

    let inbox = events::inbox();
    loop {
        osd.expire();
        let msg = if let Some(event) = inbox.next() {
            event
        } else {
            let mut msg = MSG::default();
            // SAFETY: This thread owns the queue and msg stays live through dispatch.
            match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
                -1 => return Err(Error::from_thread()),
                0 => break,
                _ => {}
            }
            msg
        };
        if osd.resets_input(&msg) {
            detector = detector::Detector::default();
            osd.dismiss();
        }
        if msg.message == WM_TIMER && msg.hwnd.is_invalid() && Some(msg.wParam.0) == timer {
            let change = detector.poll(osd.pinned());
            if let Some(window) = detector.application() {
                osd.foreground(window);
            }
            if let Some(change) = change
                && let Err(error) = osd.show(change.window, &change.code)
            {
                error!("Overlay display: {error}");
            }
        } else {
            if let Some(ui) = settings.as_mut() {
                match ui.handle(&msg, &mut osd) {
                    Ok(true) => continue,
                    Ok(false) => (),
                    Err(error) => {
                        error!("Window or tray: {error}");
                        continue;
                    }
                }
            }
            match osd.handle(&msg) {
                Ok(true) => (),
                // Keep monitoring after a transient display/driver change.
                Err(error) => error!("Overlay update: {error}"),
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
