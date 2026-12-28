use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Listen while the shortcut is held.
    Hold,
    /// One press starts listening, the next one sends.
    Toggle,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    /// No tools at all: conversation only.
    Chat,
    /// Read files, search the web and drive the hidden desktop.
    Golem,
    /// Everything Claude Code can do, without asking.
    Full,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    TopLeft,
    Top,
    #[default]
    TopRight,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub struct Config {
    pub mode: Mode,
    /// Trigger proposed to GNOME the first time, in the XDG shortcuts syntax.
    pub shortcut: String,
    pub speak: bool,
    pub overlay: bool,
    pub ui_language: String,
    /// Language of the voice; recognition detects the spoken one.
    pub language: String,
    pub voice: i32,
    pub speed: f64,
    pub corner: Corner,
    /// How long an answer stays on screen, in seconds.
    pub linger: f64,
    pub model: String,
    pub access: Access,
    pub directory: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            mode: Mode::Hold,
            shortcut: "LOGO+ALT+space".into(),
            speak: true,
            overlay: true,
            ui_language: "auto".into(),
            language: crate::voice::i18n::system(),
            voice: 0,
            speed: 1.05,
            corner: Corner::TopRight,
            linger: 12.0,
            model: "haiku".into(),
            access: Access::Golem,
            directory: String::new(),
        }
    }
}

fn base(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn data_home() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share")
}

pub fn config_home() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config")
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("golem-voice")
}

fn path() -> PathBuf {
    config_home().join("golem/voice.toml")
}

impl Config {
    pub fn load() -> Result<Self> {
        match std::fs::read_to_string(path()) {
            Ok(s) => Ok(toml::from_str(&s)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn directory(&self) -> PathBuf {
        match self.directory.trim() {
            "" => home(),
            d => match d.strip_prefix("~/") {
                Some(rest) => home().join(rest),
                None => PathBuf::from(d),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_fills_missing_fields() {
        let c = Config {
            mode: Mode::Toggle,
            access: Access::Full,
            ..Default::default()
        };
        let s = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&s).unwrap(), c);
        let c: Config = toml::from_str("speak = false\ncorner = \"top\"").unwrap();
        assert!(!c.speak);
        assert_eq!(c.corner, Corner::Top);
        assert_eq!(c.mode, Mode::Hold);
    }
}
