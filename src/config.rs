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
        }
    }
}

impl Config {
    // Shared by the file reader, the writer and future GUI controls.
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
        self.opacity_percent = self.opacity_percent.clamp(25, 100);
        self
    }

    fn parse(text: &str) -> Self {
        let Ok(table) = text.trim_start_matches('\u{feff}').parse::<Table>() else {
            trace!("[config] invalid TOML, using defaults without modifying file");
            return Self::default();
        };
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
        c.theme = match table.get("theme").and_then(Value::as_str) {
            Some(s) if s.eq_ignore_ascii_case("dark") => Theme::Dark,
            Some(s) if s.eq_ignore_ascii_case("light") => Theme::Light,
            _ => Theme::System,
        };
        c.validated()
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
            duration_ms = {}\nscale_percent = {}\nopacity_percent = {}\ntheme = \"{theme}\"\nfont_family = \"{font}\"\n",
            c.pos_x_percent,
            c.pos_y_percent,
            c.corner_radius_percent,
            c.duration_ms,
            c.scale_percent,
            c.opacity_percent
        )
    }
}

fn path() -> io::Result<PathBuf> {
    let root = env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("APPDATA unavailable"))?;
    Ok(PathBuf::from(root).join("LangOSD").join("config.toml"))
}

pub fn load() -> Config {
    match path().and_then(fs::read_to_string) {
        Ok(text) => Config::parse(&text),
        Err(e) => {
            let defaults = Config::default();
            if e.kind() == io::ErrorKind::NotFound {
                if let Err(e) = save(&defaults) {
                    trace!("[config] cannot create defaults: {e}");
                }
            } else {
                trace!("[config] read failed: {e}, using defaults");
            }
            defaults
        }
    }
}

pub fn save(config: &Config) -> io::Result<()> {
    save_to(&path()?, config)
}

fn save_to(path: &Path, config: &Config) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing config directory"))?;
    fs::create_dir_all(parent)?;
    // Keep the previous file intact if writing the replacement fails.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = file
        .write_all(config.encode().as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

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
