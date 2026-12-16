//! Only diagnostic metadata belongs here. Never pass window captions,
//! edit contents, config text, command lines or full paths.
use std::{
    collections::VecDeque,
    env, fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};
use windows::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

pub const CAPACITY: usize = 500;
pub const LINE_LIMIT: usize = 1024;
const MAX_FILE: u64 = 256 * 1024;
static VERBOSE: AtomicBool = AtomicBool::new(false);
static RING: Mutex<Ring> = Mutex::new(Ring {
    lines: VecDeque::new(),
    revision: 0,
});
static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
static WRITER: OnceLock<Option<SyncSender<Job>>> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Verbose,
    Info,
    Warn,
    Error,
    Panic,
}
impl Level {
    fn enabled(self, verbose: bool) -> bool {
        self != Self::Verbose || verbose
    }
    fn persist(self) -> bool {
        matches!(self, Self::Warn | Self::Error | Self::Panic)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Verbose => "VERBOSE",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::Panic => "PANIC",
        }
    }
}

#[derive(Default)]
struct Ring {
    lines: VecDeque<Arc<str>>,
    revision: u64,
}
pub struct Snapshot {
    pub revision: u64,
    pub lines: Vec<Arc<str>>,
}
impl Ring {
    fn push(&mut self, line: Arc<str>) {
        if self.lines.len() == CAPACITY {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.revision += 1;
    }
    fn clear(&mut self) {
        self.lines.clear();
        self.revision += 1;
    }
    fn snapshot(&self, seen: u64) -> Option<Snapshot> {
        (self.revision != seen).then(|| Snapshot {
            revision: self.revision,
            lines: self.lines.iter().cloned().collect(),
        })
    }
}

pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}
pub fn set_verbose(value: bool) {
    VERBOSE.store(value, Ordering::Relaxed);
}
pub fn snapshot(seen: u64) -> Option<Snapshot> {
    RING.lock()
        .unwrap_or_else(|p| p.into_inner())
        .snapshot(seen)
}
pub fn clear() {
    RING.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

fn timestamp(t: SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}
pub fn export_name() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "langosd-{:04}{:02}{:02}-{:02}{:02}{:02}.log",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

fn line(level: Level, args: fmt::Arguments<'_>) -> Arc<str> {
    let mut text = format!(
        "{} {:<7} {}",
        timestamp(unsafe { GetLocalTime() }),
        level.label(),
        args
    );
    // Bound both UTF-8 bytes on disk and UTF-16 units in the viewer.
    text.truncate(text.floor_char_boundary(LINE_LIMIT - 2));
    if text.contains(char::is_control) {
        text = text.replace(char::is_control, " ");
    }
    text.push_str("\r\n");
    text.into()
}

pub fn record(level: Level, args: fmt::Arguments<'_>) {
    if !level.enabled(verbose()) {
        return;
    }
    let entry = line(level, args);
    // Formatting, console I/O, the disk queue and Win32 are all outside
    // the lock. A panic on a thread holding the ring must not re-lock it.
    if level == Level::Panic {
        if let Ok(mut ring) = RING.try_lock() {
            ring.push(entry.clone());
        }
    } else {
        RING.lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(entry.clone());
    }
    if level.persist()
        && let Some(Some(path)) = FILE.get()
    {
        persist(path, level, entry.clone());
    }
    #[cfg(all(debug_assertions, not(test)))]
    {
        let _ = io::stderr().write_all(entry.as_bytes());
    }
}

enum Job {
    Line(Arc<str>),
    Flush(SyncSender<()>),
}
fn writer(path: PathBuf) -> Option<SyncSender<Job>> {
    let (tx, rx) = mpsc::sync_channel(128);
    thread::Builder::new()
        .name("log-writer".into())
        .spawn(move || {
            while let Ok(job) = rx.recv() {
                match job {
                    Job::Line(entry) => {
                        write_problem(&path, &entry);
                    }
                    Job::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        })
        .ok()?;
    Some(tx)
}

fn persist(path: &Path, level: Level, entry: Arc<str>) {
    // The release profile aborts on panic. Write it immediately, even
    // before the first warning or if the writer thread itself failed.
    if level != Level::Panic
        && let Some(tx) = WRITER.get_or_init(|| writer(path.to_owned()))
        && tx.try_send(Job::Line(entry.clone())).is_ok()
    {
        return;
    }
    if level == Level::Panic {
        let _ = append(path, &entry);
    } else {
        write_problem(path, &entry);
    }
}

fn write_problem(path: &Path, entry: &str) {
    // Surface one failure per outage in memory, without recursively trying
    // to write a warning about a broken log directory to that directory.
    static FAILED: AtomicBool = AtomicBool::new(false);
    match append(path, entry) {
        Ok(()) => FAILED.store(false, Ordering::Relaxed),
        Err(e) if !FAILED.swap(true, Ordering::Relaxed) => {
            let notice = line(
                Level::Warn,
                format_args!(
                    "Automatic log unavailable ({:?}); see in-memory entries",
                    e.kind()
                ),
            );
            RING.lock().unwrap_or_else(|p| p.into_inner()).push(notice);
        }
        Err(_) => (),
    }
}

fn append(path: &Path, text: &str) -> io::Result<()> {
    if text.len() as u64 > MAX_FILE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    // Exclusive access also protects against a concurrent CLI preview.
    for _ in 0..12 {
        let mut file = match OpenOptions::new()
            .append(true)
            .create(true)
            .share_mode(0)
            .open(path)
        {
            Err(e) if e.raw_os_error() == Some(32) => {
                thread::sleep(Duration::from_millis(4));
                continue;
            }
            other => other?,
        };
        let len = file.metadata()?.len();
        if len + text.len() as u64 > MAX_FILE {
            if len > MAX_FILE {
                drop(file);
                fs::File::create(path)?;
                continue;
            }
            drop(file);
            fs::rename(path, path.with_extension("log.old"))?;
            continue;
        }
        return file.write_all(text.as_bytes());
    }
    Err(io::ErrorKind::WouldBlock.into())
}

pub struct Session;
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(Some(tx)) = WRITER.get() {
            let (done, rx) = mpsc::sync_channel(1);
            if tx.try_send(Job::Flush(done)).is_ok() {
                let _ = rx.recv_timeout(Duration::from_secs(2));
            }
        }
    }
}

pub fn init() -> Session {
    FILE.get_or_init(|| {
        env::var_os("APPDATA")
            .filter(|p| !p.is_empty())
            .map(|p| PathBuf::from(p).join("LangOSD").join("langosd.log"))
    });
    std::panic::set_hook(Box::new(|info| {
        let msg = info.payload_as_str().unwrap_or("non-string panic");
        if let Some(loc) = info.location() {
            let file = loc.file().rsplit(['/', '\\']).next().unwrap_or("unknown");
            record(
                Level::Panic,
                format_args!("{file}:{}:{} {msg}", loc.line(), loc.column()),
            );
        } else {
            record(Level::Panic, format_args!("{msg}"));
        }
    }));
    Session
}

pub fn startup(dpi: u32, startup: Option<bool>) -> String {
    let status = match startup {
        Some(true) => "on",
        Some(false) => "off",
        None => "unknown",
    };
    format!(
        "LangOSD {} | DPI {dpi} | Start with Windows: {status}",
        env!("CARGO_PKG_VERSION")
    )
}

pub fn summary(config: &crate::config::Config) -> String {
    format!(
        "{:?} | scale {}% | opacity {}% | {} ms | border {}",
        config.theme,
        config.scale_percent,
        config.opacity_percent,
        config.duration_ms,
        config.show_border
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_evicts_in_order_and_clear_invalidates_view() {
        let mut ring = Ring::default();
        for i in 0..CAPACITY + 17 {
            ring.push(i.to_string().into());
        }
        let s = ring.snapshot(0).unwrap();
        assert_eq!(s.lines.len(), CAPACITY);
        for (i, l) in s.lines.iter().enumerate() {
            assert_eq!(&**l, (i + 17).to_string());
        }
        assert!(ring.snapshot(s.revision).is_none());
        ring.clear();
        assert!(ring.snapshot(s.revision).unwrap().lines.is_empty());
    }

    #[test]
    fn levels_distinguish_display_from_persistence() {
        assert!(!Level::Verbose.enabled(false));
        assert!(Level::Verbose.enabled(true));
        assert!(!Level::Verbose.persist() && !Level::Info.persist());
        assert!(Level::Info.enabled(false));
        for level in [Level::Warn, Level::Error, Level::Panic] {
            assert!(level.enabled(false) && level.persist());
        }
    }

    #[test]
    fn local_time_summary_and_single_line_privacy() {
        let t = SYSTEMTIME {
            wYear: 2026,
            wMonth: 1,
            wDay: 9,
            wHour: 2,
            wMinute: 3,
            wSecond: 4,
            wMilliseconds: 5,
            ..Default::default()
        };
        assert_eq!(timestamp(t), "2026-01-09 02:03:04.005");
        let config = crate::config::Config {
            font_family: "PRIVATE DOCUMENT".into(),
            ..Default::default()
        };
        let summary = format!("{} {}", startup(144, Some(true)), summary(&config));
        assert!(summary.contains("DPI 144") && !summary.contains("PRIVATE"));
        let entry = line(Level::Warn, format_args!("abc\r\n{}\0", "ї".repeat(2000)));
        assert_eq!(entry.lines().count(), 1);
        assert!(entry.len() <= LINE_LIMIT && entry.ends_with("\r\n"));
    }

    // Panic hooks and process environment are global. Run the real startup
    // and shutdown paths in a child with its own temporary APPDATA only.
    #[test]
    fn disk_pipeline_and_panic_hook() -> io::Result<()> {
        const CHILD: &str = "LANGOSD_LOG_TEST_CHILD";
        if let Some(root) = env::var_os(CHILD) {
            assert_eq!(env::var_os("APPDATA"), Some(root.clone()));
            assert!(Path::new(&root).starts_with(env::temp_dir()));
            let session = init();
            info!("ordinary event");
            trace!("disabled event");
            assert_eq!(snapshot(0).unwrap().lines.len(), 1);
            set_verbose(true);
            trace!("diagnostic event");
            assert_eq!(snapshot(0).unwrap().lines.len(), 2);
            let path = PathBuf::from(root).join("LangOSD").join("langosd.log");
            assert!(!path.exists());
            warn!("test warning");
            error!("test error");
            drop(session);
            // A panic while the ring is locked must not deadlock the hook.
            let guard = RING.lock().unwrap();
            let caught = std::panic::catch_unwind(|| panic!("synthetic failure"));
            drop(guard);
            assert!(caught.is_err());
            let text = fs::read_to_string(path)?;
            assert_eq!(text.lines().count(), 3);
            for field in ["WARN", "ERROR", "PANIC", "logger.rs:", "synthetic failure"] {
                assert!(text.contains(field), "{field}");
            }
            return Ok(());
        }
        let root =
            env::temp_dir().join(format!("langosd-child-{}-{}", std::process::id(), unsafe {
                windows::Win32::System::SystemInformation::GetTickCount64()
            }));
        fs::create_dir(&root)?;
        let result = std::process::Command::new(env::current_exe()?)
            .env(CHILD, &root)
            .env("APPDATA", &root)
            .args(["--exact", "logger::tests::disk_pipeline_and_panic_hook"])
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(root.join("LangOSD").join("langosd.log").is_file());
        fs::remove_dir_all(root)
    }

    #[test]
    fn problems_rotate_at_byte_boundary_and_bad_paths_are_recoverable() -> io::Result<()> {
        let dir = env::temp_dir().join(format!(
            "langosd-log-test-{}-{}",
            std::process::id(),
            unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
        ));
        fs::create_dir(&dir)?;
        let path = dir.join("langosd.log");
        let old = path.with_extension("log.old");
        for level in [
            Level::Info,
            Level::Verbose,
            Level::Warn,
            Level::Error,
            Level::Panic,
        ] {
            if level.persist() {
                append(&path, &line(level, format_args!("test")))?;
            }
        }
        let saved = fs::read_to_string(&path)?;
        assert!(saved.contains("WARN") && saved.contains("ERROR") && saved.contains("PANIC"));
        assert!(!saved.contains("INFO") && !saved.contains("VERBOSE"));
        assert!(append(&path.join("bad"), "ignored").is_err());
        fs::write(&path, vec![b'x'; MAX_FILE as usize - 2])?;
        append(&path, "ї")?;
        assert_eq!(fs::metadata(&path)?.len(), MAX_FILE);
        append(&path, "second")?;
        assert_eq!(fs::metadata(&old)?.len(), MAX_FILE);
        assert_eq!(fs::read_to_string(&path)?, "second");
        fs::write(&path, vec![b'y'; MAX_FILE as usize])?;
        append(&path, "third")?;
        assert_eq!(fs::read(&old)?[0], b'y');
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        fs::remove_dir_all(dir)
    }
}
