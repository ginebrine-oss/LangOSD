<div align="center">

<img src="docs/media/app-icon.png" width="72" height="72" alt="LangOSD tray icon">

# LangOSD

**See your keyboard language the moment you switch.**

LangOSD runs in the Windows tray. When you switch keyboard layouts, a small language code appears over your work and fades away.

![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D4)
![Rust 2024](https://img.shields.io/badge/Rust-2024-B45332)
![Win32 + Direct2D](https://img.shields.io/badge/Win32-%2B%20Direct2D-336C82)
![Portable, 525 KiB](https://img.shields.io/badge/Portable-525%20KiB-23775F)
[![MIT License](https://img.shields.io/badge/License-MIT-6755A6)](LICENSE)

<img src="docs/media/default.png" width="30%" alt="Default dark LangOSD indicator showing EN"> <img src="docs/media/demo-crop.gif" width="66%" alt="Close-up of a customized translucent indicator changing language and fading out">

<sub>Default appearance on the left · Custom colors and opacity in motion on the right</sub>

**[Download for Windows x64](https://github.com/ginebrine-oss/LangOSD/releases/latest)** · [Settings](#settings) · [Benchmarks](#benchmarks) · [Build from source](#build-from-source)

</div>

## Get started

1. Download **`langosd.exe`** from [GitHub Releases](https://github.com/ginebrine-oss/LangOSD/releases). Keep it in a folder of your choice and run it. No installer or administrator privileges required.
2. Focus a text editor and switch layouts with **Win + Space** or your usual shortcut. The new language appears near the bottom of the active monitor.
3. Double-click the tray icon to open **Settings**. Right-click for **Settings**, **Logs** or **Exit**. Launching the executable again opens Settings in the running instance.

> [!TIP]
> If you use **Start with Windows**, put the executable in its permanent location first. If you move it later, enable startup again from the new location.

## How it behaves

- **Keep typing.** The topmost overlay lets clicks pass through and never takes keyboard focus. It adjusts its width to the text, holds for 900 ms by default, then fades over 160 ms.
- **Switch apps quietly.** Use **Alt + Tab** to switch windows and the old indicator disappears. A different layout in the new window won’t trigger a notification. Choosing a language from the taskbar flyout shows the change once you return to the same editor. Cancelling is silent.
- **Follow the active window.** LangOSD uses the monitor's work area and per-monitor DPI (PerMonitorV2), including on desktops with mixed scaling.
- **Pick up where you left off.** After sleep or an unlock following **Win + L**, power and WTS session notifications reset layout tracking. The tray icon returns when `explorer.exe` restarts.

<details>
<summary>Watch a layout switch on the full desktop</summary>

<div align="center">
  <img src="docs/media/demo-full.gif" width="800" alt="Full Windows desktop showing the language indicator above the taskbar during layout changes">
</div>

</details>

## Settings

Open **LangOSD Settings** to pin a live preview. Switch layouts to check the lettering, or drag Settings to a different monitor to move the preview with it. Close Settings to return to timed notifications.

| Layout & Timing | Appearance |
| --- | --- |
| Position X and Y, size, corner radius and duration | Background opacity, theme, font, text and background colors, and border |

Both Windows 11–style cards update live when you change the system theme (light or dark) or accent color. The overlay has its own **System**, **Dark** and **Light** options.

- Drag a slider or type an exact value. Press **Enter** or leave the field to apply it. **Esc** cancels a pending edit.
- Click a color swatch for the native Windows picker, enter a hex value like `#E7F8F8`, or clear the field for automatic colors. Lowering background opacity keeps the letters opaque.
- Use any of the **11 individual reset buttons** or **Reset to Defaults**. Startup is a separate preference.
- **Start with Windows** checks the current executable path in the per-user `Run` entry and the Task Manager state in `Explorer\StartupApproved\Run` whenever Settings opens. If Task Manager disabled startup, the checkbox reflects that.

<details>
<summary>View Settings and the pinned preview on a Windows desktop</summary>

[![LangOSD Settings in dark mode with a customized UK preview near the bottom of the screen](docs/media/settings.png)](docs/media/settings.png)

</details>

<details>
<summary>Configuration file, defaults and allowed values</summary>

On first launch, LangOSD creates `%APPDATA%\LangOSD\config.toml`. Preferences live in your Windows profile and changes in Settings are saved automatically. For manual edits, exit via the tray, edit the file and relaunch.

```toml
pos_x_percent = 50.0          # 0–100, left to right
pos_y_percent = 85.0          # 0–100, top to bottom
corner_radius_percent = 35    # 0–100
duration_ms = 900             # 300–3000, before the fade
scale_percent = 100           # 75–150
opacity_percent = 92          # 25–100, background only
theme = "system"              # system, dark or light
font_family = ""              # Segoe UI Variable Display, falling back to Segoe UI
font_color = ""               # automatic, RRGGBB or #RRGGBB
background_color = ""         # automatic, RRGGBB or #RRGGBB
show_border = true
```

Missing keys use defaults. If the file cannot be parsed, LangOSD uses defaults in memory and leaves the original intact. On the next save it backs up the original as `config.toml.broken` before replacing the configuration atomically.

</details>

## Logs and privacy

Open **Logs** from the tray to see the latest **500 events** in a memory-only ring buffer. Toggle **Verbose** live, **Copy** the buffer, use **Save...** for an atomic snapshot export, or **Clear** the in-memory history.

Routine `INFO` and `VERBOSE` events cause **zero log writes to disk**. LangOSD automatically records `WARN`, `ERROR` and `PANIC` in `%APPDATA%\LangOSD\langosd.log`. If the next entry would push the file past **256 KiB**, LangOSD moves the current log to `langosd.log.old`, keeping one previous file.

Layout events include language codes, the window class and a handle. LangOSD does not log window titles or typed text. If the selected colors have a WCAG contrast ratio below **2:1**, it logs a warning and keeps your colors. The check uses the color pair before background transparency is applied.

## Benchmarks

Private working set stayed **below 5 MiB** in all six scenarios. These measurements describe one Windows 11 system. They can vary with fonts, display scaling and workload.

**Test setup** · Release build, 150% scaling (144 DPI), 16 logical processors. An isolated profile used 850 ms duration, 82% size and 57% background opacity. Win32 API samples were taken every 15–31 ms.

Memory is in **MiB**. CPU is a percentage of **one logical processor**. The 35.47% reading during slider movement corresponds to about **2.22% of total CPU** on this system. Paired readings are shown in their recorded order.

| Scenario | Private WS | Total WS | CPU (%) | Handles | GDI | USER |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold start | 1.56 / 1.64 | 13.38 / 14.08 | 2.84 / 3.05 | 189 | 13 | 9 |
| Idle, 12 s | 1.64 | 14.08 | 0.00–0.26 | 189 | 13 | 9 |
| OSD burst, 36 switches | 3.85 / 3.93 | 21.95 / 22.06 | 0.70 / 3.12 | 234 | 19 | 10 |
| Settings + live preview, 244 slider moves | 4.43 / 4.69 | 26.92 / 27.35 | 8.02 / 35.47 | 268 | 52 | 73 |
| Logs + Verbose + OSD, 36 switches | 4.75 / 4.79 | 27.54 / 27.58 | 1.75 / 10.82 | 268 | 60 | 82 |
| Background, 5–10 s after closing windows | 4.78 | 27.59 | 0.00 | 268 | 53 | 78 |

**Private WS** counts resident memory unique to LangOSD. **Total WS** also includes shared pages such as Windows graphics and text DLLs. The background figure includes UI resources retained for reopening Settings and Logs.

**Resource stress test** · 0 GDI or USER object leaks observed over 36 open/close cycles. Counts after warm-up and at the end were unchanged — **GDI 49 → 49** and **USER 81 → 81**.

## Architecture and performance

LangOSD uses Rust, Win32, Direct2D and DirectWrite without a GUI framework, Electron, WebView2 or .NET. The v1.0.0 x64 release ships as a single portable executable weighing **525 KiB (537,600 bytes)**. [Cargo's MSVC configuration](.cargo/config.toml) links the CRT statically. The release import table has no `VCRUNTIME140.dll` dependency.

- **Detection.** Every 60 ms, the [detector](src/detector.rs) identifies the focused input thread and reads its layout with `GetKeyboardLayout`. Windows supplies the two- or three-letter ISO 639 code via `LCIDToLocaleName` and `GetLocaleInfoEx`. No hardcoded language list is needed. An unresolved code displays as `??`.
- **Drawing.** [DirectWrite](src/render.rs) measures the glyphs and Direct2D draws the frame. The [overlay](src/overlay.rs) reuses that frame throughout the quadratic fade, changing only `SourceConstantAlpha` in `UpdateLayeredWindow`.
- **Native controls.** [Custom painting](src/ui_theme.rs) uses stock GDI brushes and pens (`DC_BRUSH` and `DC_PEN`), so painting the controls allocates no new GDI objects. Rapid slider changes share a 15 ms preview timer.

<details>
<summary>Window lifetime, event delivery, logging and build-time optimizations</summary>

- **Window lifetime.** [Settings](src/settings_ui.rs) creates controls on demand (`Empty → Ready → Open`). If construction fails, it rolls back the tooltip, child controls and font list before a retry. Closing Settings or Logs hides the window with `SW_HIDE` for reuse.
- **Nested message loops.** [The event queue](src/events.rs) stores payloads separately from `WM_NULL` wake-ups. The outer UI loop can still process a dialog result even if a nested Windows message loop consumed the notification.
- **Diagnostics.** [Logs](src/logs_ui.rs) batches updates every 125 ms while visible and skips unchanged snapshots. The [logger](src/logger.rs) starts its background writer on the first `WARN` or `ERROR`. The panic hook writes synchronously because release builds use `panic = "abort"`.
- **Build-time work.** [build.rs](build.rs) generates a 256-entry sRGB linearization table for WCAG luminance calculations. This saved **11.5 KiB** in the measured comparison with runtime `powf`. It also takes the package version from [Cargo.toml](Cargo.toml) and generates the Windows `VERSIONINFO` and four-part manifest version from the same source.

</details>

## Scope & limitations

- With 60 ms polling, a switch and immediate reversal can fall between samples.
- Exclusive fullscreen games may cover the overlay. Windowed or borderless mode is a better fit.
- IME submodes can change without a new keyboard layout handle, so they may produce no notification.
- Two layouts for the same language can trigger a change yet display the same code, such as `EN` for both US and UK English.

## Build from source

Use a recent stable Rust MSVC toolchain (2024 edition), Visual Studio Build Tools with C++ support and a Windows SDK containing `rc.exe`. Run these commands in PowerShell from the repository root.

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --locked
```

The output is `target\release\langosd.exe`. Exit any copy running from that path before rebuilding. If the SDK is in a custom location, set `$env:RC` to the full path of `rc.exe`. The default test run skips two interactive desktop tests.

## License

[MIT License](LICENSE) · Copyright (c) 2026 ginebrine-oss

The [Translate icon](assets/FluentTranslate32Filled.svg) comes from [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons/blob/main/LICENSE) under the MIT License. Copyright (c) 2020 Microsoft Corporation.

---

<table>
  <tr>
    <td align="center" width="104">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/media/openai-white.svg">
        <source media="(prefers-color-scheme: light)" srcset="docs/media/openai-black.svg">
        <img src="docs/media/openai-black.svg" width="80" alt="OpenAI">
      </picture>
    </td>
    <td>
      <p><strong>GPT-6.3 Astra</strong><br>OpenAI · High reasoning effort</p>
      <p>Developed through human–AI collaboration, with AI assistance in software architecture, implementation, animation design, performance optimization, debugging and documentation.</p>
      <p>Human-directed development, real-device testing and release validation by ginebrine-oss.</p>
      <p><sub>Independent open-source project. Not affiliated with or endorsed by OpenAI. The OpenAI logo is a trademark of OpenAI.</sub></p>
    </td>
  </tr>
</table>
