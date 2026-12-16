use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use toml::{Table, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    System,
    Dark,
    Light,
}

// Store RGB in display order, 0xRRGGBB. None follows the active theme.
pub fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

pub fn hex(color: Option<u32>) -> String {
    color.map_or_else(String::new, |rgb| format!("#{rgb:06X}"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub pos_x_percent: f32,
    pub pos_y_percent: f32,
    pub corner_radius_percent: u8,
    pub duration_ms: u32,
    pub scale_percent: u16,
    pub opacity_percent: u8,
    pub theme: Theme,
    pub font_family: String,
    pub font_color: Option<u32>,
    pub background_color: Option<u32>,
    pub show_border: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pos_x_percent: 50.0,
            pos_y_percent: 85.0,
            corner_radius_percent: 35,
            duration_ms: 900,
            scale_percent: 100,
            opacity_percent: 92,
            theme: Theme::System,
            font_family: String::new(),
            font_color: None,
            background_color: None,
            show_border: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    PositionX,
    PositionY,
    Size,
    CornerRadius,
    BackgroundOpacity,
    Duration,
    Theme,
    Font,
    FontColor,
    BackgroundColor,
    ShowBorder,
}

impl Field {
    // Slider positions 0..=100 are exactly representable as f32. Keep
    // fractional positions from TOML distinct even if the thumb rounds them.
    pub fn changed(self, c: &Config, d: &Config) -> bool {
        match self {
            Self::PositionX => c.pos_x_percent != d.pos_x_percent,
            Self::PositionY => c.pos_y_percent != d.pos_y_percent,
            Self::Size => c.scale_percent != d.scale_percent,
            Self::CornerRadius => c.corner_radius_percent != d.corner_radius_percent,
            Self::BackgroundOpacity => c.opacity_percent != d.opacity_percent,
            Self::Duration => c.duration_ms != d.duration_ms,
            Self::Theme => c.theme != d.theme,
            Self::Font => c.font_family != d.font_family,
            Self::FontColor => c.font_color != d.font_color,
            Self::BackgroundColor => c.background_color != d.background_color,
            Self::ShowBorder => c.show_border != d.show_border,
        }
    }

    pub fn reset(self, c: &mut Config) {
        let d = Config::default();
        match self {
            Self::PositionX => c.pos_x_percent = d.pos_x_percent,
            Self::PositionY => c.pos_y_percent = d.pos_y_percent,
            Self::Size => c.scale_percent = d.scale_percent,
            Self::CornerRadius => c.corner_radius_percent = d.corner_radius_percent,
            Self::BackgroundOpacity => c.opacity_percent = d.opacity_percent,
            Self::Duration => c.duration_ms = d.duration_ms,
            Self::Theme => c.theme = d.theme,
            Self::Font => c.font_family = d.font_family,
            Self::FontColor => c.font_color = d.font_color,
            Self::BackgroundColor => c.background_color = d.background_color,
            Self::ShowBorder => c.show_border = d.show_border,
        }
    }
}

impl Config {
    pub fn colors(&self, light: bool) -> (u32, u32) {
        let (fg, bg) = if light {
            (0x18191b, 0xf7f7f8)
        } else {
            (0xf3f4f6, 0x1e1f22)
        };
        (
            self.font_color.unwrap_or(fg),
            self.background_color.unwrap_or(bg),
        )
    }

    // Shared by the file reader, writer and live preview.
    pub fn validated(mut self) -> Self {
        fn position(v: f32, fallback: f32) -> f32 {
            if v.is_finite() {
                v.clamp(0.0, 100.0)
            } else {
                fallback
            }
        }
        let defaults = Self::default();
        self.pos_x_percent = position(self.pos_x_percent, defaults.pos_x_percent);
        self.pos_y_percent = position(self.pos_y_percent, defaults.pos_y_percent);
        self.corner_radius_percent = self.corner_radius_percent.min(100);
        self.duration_ms = self.duration_ms.clamp(300, 3000);
        self.scale_percent = self.scale_percent.clamp(75, 150);
        if self.font_family.len() > 1024 || self.font_family.chars().any(char::is_control) {
            self.font_family.clear();
        }
        self.font_color = self.font_color.filter(|rgb| *rgb <= 0xffffff);
        self.background_color = self.background_color.filter(|rgb| *rgb <= 0xffffff);
        self.opacity_percent = self.opacity_percent.clamp(25, 100);
        self
    }

    #[cfg(test)]
    fn parse(text: &str) -> Self {
        Self::try_parse(text).unwrap_or_default()
    }

    fn try_parse(text: &str) -> Option<Self> {
        let table = text.trim_start_matches('\u{feff}').parse::<Table>().ok()?;
        let mut c = Self::default();
        let percent = |key: &str, fallback| match table.get(key) {
            Some(Value::Float(n)) if n.is_finite() => n.clamp(0.0, 100.0) as f32,
            Some(Value::Integer(n)) => *n as f32,
            _ => fallback,
        };
        // Saturate before narrowing so negative/oversized TOML integers cannot wrap.
        let unsigned = |key: &str, fallback: i64, max| {
            table
                .get(key)
                .and_then(Value::as_integer)
                .unwrap_or(fallback)
                .clamp(0, max)
        };
        c.pos_x_percent = percent("pos_x_percent", c.pos_x_percent);
        c.pos_y_percent = percent("pos_y_percent", c.pos_y_percent);
        c.corner_radius_percent = unsigned(
            "corner_radius_percent",
            c.corner_radius_percent.into(),
            u8::MAX.into(),
        ) as u8;
        c.duration_ms = unsigned("duration_ms", c.duration_ms.into(), u32::MAX.into()) as u32;
        c.scale_percent = unsigned("scale_percent", c.scale_percent.into(), u16::MAX.into()) as u16;
        c.opacity_percent =
            unsigned("opacity_percent", c.opacity_percent.into(), u8::MAX.into()) as u8;
        c.font_family = table
            .get("font_family")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let color = |name: &str| table.get(name).and_then(Value::as_str).and_then(parse_hex);
        c.font_color = color("font_color");
        c.background_color = color("background_color");
        c.show_border = table
            .get("show_border")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        c.theme = match table.get("theme").and_then(Value::as_str) {
            Some(s) if s.eq_ignore_ascii_case("dark") => Theme::Dark,
            Some(s) if s.eq_ignore_ascii_case("light") => Theme::Light,
            _ => Theme::System,
        };
        let valid = c.clone().validated();
        // Report known keys only. Never include the TOML text, unknown
        // keys, or values supplied by the user in diagnostics.
        let invalid = table.iter().any(|(key, v)| match key.as_str() {
            "pos_x_percent" | "pos_y_percent" => v
                .as_float()
                .or_else(|| v.as_integer().map(|n| n as f64))
                .is_none_or(|n| !(0.0..=100.0).contains(&n)),
            "corner_radius_percent" | "duration_ms" | "scale_percent" | "opacity_percent" => {
                v.as_integer().is_none_or(|n| n < 0)
            }
            "show_border" => !v.is_bool(),
            "theme" => v.as_str().is_none_or(|s| {
                !["dark", "light", "system"]
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(s))
            }),
            "font_family" => !v.is_str(),
            "font_color" | "background_color" => v
                .as_str()
                .is_none_or(|s| !s.trim().is_empty() && parse_hex(s).is_none()),
            _ => false,
        });
        if valid != c || invalid {
            warn!("Invalid config values corrected in memory");
        }
        Some(valid)
    }

    fn encode(&self) -> String {
        let c = self.clone().validated();
        let font = c.font_family.replace('\\', "\\\\").replace('"', "\\\"");
        let theme = match c.theme {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        };
        format!(
            "pos_x_percent = {:?}\npos_y_percent = {:?}\ncorner_radius_percent = {}\n\
            duration_ms = {}\nscale_percent = {}\nopacity_percent = {}\ntheme = \"{theme}\"\nfont_family = \"{font}\"\n\
            font_color = \"{}\"\nbackground_color = \"{}\"\nshow_border = {}\n",
            c.pos_x_percent,
            c.pos_y_percent,
            c.corner_radius_percent,
            c.duration_ms,
            c.scale_percent,
            c.opacity_percent,
            hex(c.font_color),
            hex(c.background_color),
            c.show_border,
        )
    }
}

fn path() -> io::Result<PathBuf> {
    let root = env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("APPDATA unavailable"))?;
    Ok(PathBuf::from(root).join("LangOSD").join("config.toml"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoadState {
    Loaded,
    Missing,
    Broken,
}

pub fn load() -> (Config, LoadState) {
    match path() {
        Ok(path) => load_from(&path),
        Err(e) => {
            warn!("Cannot locate config.toml: {e}");
            (Config::default(), LoadState::Missing)
        }
    }
}

fn load_from(path: &Path) -> (Config, LoadState) {
    match fs::read_to_string(path) {
        Ok(text) => {
            if let Some(config) = Config::try_parse(&text) {
                return (config, LoadState::Loaded);
            }
            warn!("Invalid config.toml; using defaults without modifying the file");
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let defaults = Config::default();
            if let Err(e) = LoadState::Missing.save_to(path, &defaults) {
                error!("Cannot create config.toml: {e}");
            }
            return (defaults, LoadState::Missing);
        }
        Err(e) => warn!("Cannot read config.toml: {e}; using defaults"),
    }
    (Config::default(), LoadState::Broken)
}

impl LoadState {
    pub fn save(&mut self, config: &Config) -> io::Result<()> {
        self.save_to(&path()?, config)
    }

    fn save_to(&mut self, path: &Path, config: &Config) -> io::Result<()> {
        fs::create_dir_all(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        if *self == Self::Broken {
            // Preserve invalid UTF-8 verbatim. Failure leaves the original intact.
            atomic_write(&path.with_extension("toml.broken"), &fs::read(path)?)?;
            warn!("Original config.toml backed up to config.toml.broken");
            *self = Self::Loaded;
        }
        atomic_write(path, config.encode().as_bytes())?;
        *self = Self::Loaded;
        Ok(())
    }
}

// Shared by synchronous settings saves and the detached log export worker.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    for attempt in 0..64 {
        let tmp = path.with_file_name(format!(".langosd-{}-{attempt}.tmp", std::process::id()));
        if tmp == path {
            continue;
        }
        let mut file = match fs::File::create_new(&tmp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => other?,
        };
        let result = file.write_all(data).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        return result;
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_once_and_retry_temp_collision() -> io::Result<()> {
        let dir = env::temp_dir().join(format!(
            "langosd-backup-{}-{}",
            std::process::id(),
            unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
        ));
        fs::create_dir(&dir)?;
        let file = dir.join("config.toml");
        let backup = dir.join("config.toml.broken");
        let stale = dir.join(format!(".langosd-{}-0.tmp", std::process::id()));
        fs::write(&stale, b"old")?;
        assert_eq!(load_from(&file).1, LoadState::Missing);
        assert_eq!(load_from(&file).1, LoadState::Loaded);
        fs::write(&file, b"bad = [")?;
        fs::create_dir(&backup)?;
        let (defaults, mut state) = load_from(&file);
        assert!(state.save_to(&file, &defaults).is_err());
        assert_eq!(state, LoadState::Broken);
        assert_eq!(fs::read(&file)?, b"bad = [");
        fs::remove_dir(&backup)?;
        for broken in [b"bad = [".as_slice(), &[0xff, 0xfe]] {
            fs::write(&file, broken)?;
            let (mut config, mut state) = load_from(&file);
            assert_eq!(state, LoadState::Broken);
            assert_eq!(fs::read(&file)?, broken);
            state.save_to(&file, &config)?;
            config.duration_ms = 620;
            state.save_to(&file, &config)?;
            assert_eq!(fs::read(&backup)?, broken);
            assert_eq!(load_from(&file).0, config);
        }
        // A locked export destination denies rename. Keep both the old data
        // and any unrelated stale temp; clean only the temp we created.
        use std::os::windows::fs::OpenOptionsExt;
        let log = dir.join("export.log");
        fs::write(&log, b"original")?;
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&log)?;
        assert!(atomic_write(&log, b"replacement").is_err());
        drop(lock);
        assert_eq!(fs::read(&log)?, b"original");
        atomic_write(&log, b"replacement")?;
        assert_eq!(fs::read(&log)?, b"replacement");
        assert_eq!(fs::read_dir(&dir)?.count(), 4);
        assert_eq!(fs::read(stale)?, b"old");
        fs::remove_dir_all(dir)
    }

    #[test]
    fn individual_resets_preserve_every_other_value() {
        let d = Config::default();
        let custom = Config {
            pos_x_percent: 50.25,
            pos_y_percent: 84.75,
            scale_percent: 130,
            corner_radius_percent: 100,
            opacity_percent: 25,
            duration_ms: 1250,
            theme: Theme::Light,
            font_family: "Consolas".into(),
            font_color: Some(0x092ffa),
            background_color: Some(0),
            show_border: false,
        };

        let check = |field: Field, restore: fn(&mut Config, &Config)| {
            assert!(!field.changed(&d, &d));
            assert!(field.changed(&custom, &d));
            let mut expected = custom.clone();
            restore(&mut expected, &d);
            let mut c = custom.clone();
            field.reset(&mut c);
            assert_eq!(c, expected);
            assert!(!field.changed(&c, &d));
        };
        check(Field::PositionX, |c, d| c.pos_x_percent = d.pos_x_percent);
        check(Field::PositionY, |c, d| c.pos_y_percent = d.pos_y_percent);
        check(Field::Size, |c, d| c.scale_percent = d.scale_percent);
        check(Field::CornerRadius, |c, d| {
            c.corner_radius_percent = d.corner_radius_percent
        });
        check(Field::BackgroundOpacity, |c, d| {
            c.opacity_percent = d.opacity_percent
        });
        check(Field::Duration, |c, d| c.duration_ms = d.duration_ms);
        check(Field::Theme, |c, d| c.theme = d.theme);
        check(Field::Font, |c, d| c.font_family = d.font_family.clone());
        check(Field::FontColor, |c, d| c.font_color = d.font_color);
        check(Field::BackgroundColor, |c, d| {
            c.background_color = d.background_color
        });
        check(Field::ShowBorder, |c, d| c.show_border = d.show_border);
    }

    #[test]
    fn colors_normalize_and_fall_back_independently() {
        let c = Config::parse("font_color='0aBcDF'\nbackground_color='#ffeE01'\nshow_border=false");
        assert_eq!(c.colors(false), (0x0abcdf, 0xffee01));
        assert!(!c.show_border);
        let text = c.encode();
        assert!(text.contains("\"#0ABCDF\"") && text.contains("\"#FFEE01\""));
        assert_eq!(Config::parse(&text), c);
        for s in [
            "", "##ffaacc", "+abcde", "123", "12345g", "00000000", "é1234",
        ] {
            let c = Config::parse(&format!(
                "font_color='{s}'\nbackground_color='{s}'\nshow_border='no'"
            ));
            assert_eq!(c, Config::default());
        }
        let c = Config::parse("font_color=12\nbackground_color='000000'");
        assert_eq!(c.colors(true), (0x18191b, 0));
        assert_eq!(c.colors(false), (0xf3f4f6, 0));
    }

    #[test]
    fn optional_font_is_validated_and_round_trips() {
        assert!(Config::parse("font_family = false").font_family.is_empty());
        assert!(
            Config::parse("font_family = \"bad\\nfont\"")
                .font_family
                .is_empty()
        );
        assert_eq!(
            Config::parse("font_family = ' Consolas '").font_family,
            "Consolas"
        );
        let c = Config {
            font_family: "München \\ \"Text\"".into(),
            ..Config::default()
        };
        assert_eq!(Config::parse(&c.encode()), c);
    }

    #[test]
    fn defaults_and_theme_round_trip() {
        for theme in [Theme::System, Theme::Dark, Theme::Light] {
            let c = Config {
                theme,
                ..Config::default()
            };
            assert_eq!(Config::parse(&c.encode()), c);
        }
    }

    #[test]
    fn malformed_and_partial_files_are_safe() {
        assert_eq!(Config::parse("bad = ["), Config::default());
        let c = Config::parse(
            "pos_x_percent = nan\npos_y_percent = 12\nunknown = true\ntheme = 'Dark'\nduration_ms = 'fast'",
        );
        assert_eq!(
            c,
            Config {
                pos_y_percent: 12.0,
                theme: Theme::Dark,
                ..Config::default()
            }
        );
    }

    #[test]
    fn background_opacity_range_keeps_existing_configs() {
        assert_eq!(Config::parse("").opacity_percent, 92);
        for (input, expected) in [
            (0, 25),
            (24, 25),
            (25, 25),
            (30, 30),
            (40, 40),
            (92, 92),
            (100, 100),
            (101, 100),
        ] {
            let config = Config::parse(&format!("opacity_percent = {input}"));
            assert_eq!(config.opacity_percent, expected);
            assert_eq!(Config::parse(&config.encode()), config);
        }
    }

    #[test]
    fn clamp_before_narrowing() {
        let c = Config::parse(
            "pos_x_percent = -11.0\npos_y_percent = 125\ncorner_radius_percent = 256\nduration_ms = -1\nscale_percent = 65536\nopacity_percent = -200",
        );
        assert_eq!((c.pos_x_percent, c.pos_y_percent), (0.0, 100.0));
        assert_eq!(
            (
                c.corner_radius_percent,
                c.duration_ms,
                c.scale_percent,
                c.opacity_percent
            ),
            (100, 300, 150, 25)
        );
        let c = Config {
            scale_percent: 0,
            duration_ms: u32::MAX,
            opacity_percent: 255,
            ..c
        }
        .validated();
        assert_eq!(
            (c.scale_percent, c.duration_ms, c.opacity_percent),
            (75, 3000, 100)
        );
    }
}
