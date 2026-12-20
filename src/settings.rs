use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const SETTINGS_VERSION: u32 = 1;
pub const DEFAULT_CONTEXT_GAP_DIP: f64 = 10.0;
pub const MIN_CONTEXT_GAP_DIP: f64 = 0.0;
pub const MAX_CONTEXT_GAP_DIP: f64 = 48.0;
const SETTINGS_DIRECTORY: &str = "CodexStatusbarRs";
const SETTINGS_FILE: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    pub context_gap_dip: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            context_gap_dip: DEFAULT_CONTEXT_GAP_DIP,
        }
    }
}

impl Settings {
    pub fn normalized(&self) -> Self {
        let gap = if self.context_gap_dip.is_finite() {
            self.context_gap_dip
                .clamp(MIN_CONTEXT_GAP_DIP, MAX_CONTEXT_GAP_DIP)
        } else {
            DEFAULT_CONTEXT_GAP_DIP
        };
        Self {
            version: SETTINGS_VERSION,
            context_gap_dip: gap,
        }
    }

    pub fn parse(json: &str) -> Result<Self, SettingsError> {
        let settings: Settings = serde_json::from_str(json).map_err(|_| SettingsError::Decode)?;
        if settings.version > SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion);
        }
        Ok(settings.normalized())
    }

    pub fn to_json(&self) -> Result<String, SettingsError> {
        let mut json = serde_json::to_string_pretty(self).map_err(|_| SettingsError::Encode)?;
        json.push('\n');
        Ok(json)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsError {
    Decode,
    UnsupportedVersion,
    Encode,
    Write,
    Replace,
}

impl SettingsError {
    pub fn category(self) -> &'static str {
        match self {
            Self::Decode => "settings-decode",
            Self::UnsupportedVersion => "settings-version",
            Self::Encode => "settings-encode",
            Self::Write => "settings-write",
            Self::Replace => "settings-replace",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub settings: Settings,
    pub writable: bool,
}

pub fn settings_path(local_app_data: &Path) -> PathBuf {
    local_app_data.join(SETTINGS_DIRECTORY).join(SETTINGS_FILE)
}

pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
    Some(settings_path(Path::new(&base)))
}

pub fn load(path: &Path) -> Loaded {
    let Ok(json) = fs::read_to_string(path) else {
        return Loaded {
            settings: Settings::default(),
            writable: true,
        };
    };
    match Settings::parse(&json) {
        Ok(settings) => Loaded {
            settings,
            writable: true,
        },
        Err(_) => Loaded {
            settings: Settings::default(),
            writable: false,
        },
    }
}

pub fn save_atomic(path: &Path, settings: &Settings) -> Result<(), SettingsError> {
    let json = settings.normalized().to_json()?;
    let directory = path.parent().ok_or(SettingsError::Write)?;
    fs::create_dir_all(directory).map_err(|_| SettingsError::Write)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(SettingsError::Write)?;
    let temporary = directory.join(format!("{name}.tmp-{}", std::process::id()));
    let write = (|| -> Result<(), SettingsError> {
        let mut file = fs::File::create(&temporary).map_err(|_| SettingsError::Write)?;
        file.write_all(json.as_bytes())
            .map_err(|_| SettingsError::Write)?;
        file.sync_all().map_err(|_| SettingsError::Write)?;
        Ok(())
    })();
    if let Err(error) = write {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if fs::rename(&temporary, path).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(SettingsError::Replace);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "codex-statusbar-rs-settings-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn defaults_round_trip_through_json() {
        let settings = Settings::default();
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.context_gap_dip, 10.0);
        let json = settings.to_json().unwrap();
        assert_eq!(Settings::parse(&json).unwrap(), settings);
        assert_eq!(Settings::parse("{}").unwrap(), Settings::default());
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let low = Settings::parse(r#"{"context_gap_dip":-5}"#).unwrap();
        assert_eq!(low.context_gap_dip, MIN_CONTEXT_GAP_DIP);
        let high = Settings::parse(r#"{"context_gap_dip":200}"#).unwrap();
        assert_eq!(high.context_gap_dip, MAX_CONTEXT_GAP_DIP);
        let valid = Settings::parse(r#"{"context_gap_dip":24}"#).unwrap();
        assert_eq!(valid.context_gap_dip, 24.0);
        let nan = Settings {
            version: SETTINGS_VERSION,
            context_gap_dip: f64::NAN,
        }
        .normalized();
        assert_eq!(nan.context_gap_dip, DEFAULT_CONTEXT_GAP_DIP);
    }

    #[test]
    fn invalid_or_future_documents_are_not_persisted() {
        assert_eq!(Settings::parse("{"), Err(SettingsError::Decode));
        assert_eq!(
            Settings::parse(r#"{"context_gap_dip":"wide"}"#),
            Err(SettingsError::Decode)
        );
        assert_eq!(
            Settings::parse(r#"{"unknown_field":1}"#),
            Err(SettingsError::Decode)
        );
        assert_eq!(
            Settings::parse(r#"{"version":99}"#),
            Err(SettingsError::UnsupportedVersion)
        );

        let dir = TempDir::new("invalid");
        let path = settings_path(&dir.0);
        let loaded = load(&path);
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.writable);

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"version":99}"#).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.settings, Settings::default());
        assert!(!loaded.writable);

        fs::write(&path, r#"{"context_gap_dip":20}"#).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.settings.context_gap_dip, 20.0);
        assert!(loaded.writable);
    }

    #[test]
    fn atomic_save_creates_directory_and_replaces() {
        let dir = TempDir::new("save");
        let path = settings_path(&dir.0);
        let settings = Settings {
            version: SETTINGS_VERSION,
            context_gap_dip: 18.0,
        };
        save_atomic(&path, &settings).unwrap();
        assert_eq!(load(&path).settings, settings);
        let saved = Settings {
            version: SETTINGS_VERSION,
            context_gap_dip: 6.0,
        };
        save_atomic(&path, &saved).unwrap();
        assert_eq!(load(&path).settings, saved);
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != SETTINGS_FILE)
            .collect();
        assert!(leftovers.is_empty(), "unexpected leftovers: {leftovers:?}");
    }

    #[test]
    fn error_categories_are_stable_names() {
        assert_eq!(SettingsError::Decode.category(), "settings-decode");
        assert_eq!(SettingsError::Write.category(), "settings-write");
        assert_eq!(SettingsError::Replace.category(), "settings-replace");
    }
}
