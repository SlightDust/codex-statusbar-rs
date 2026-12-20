use std::fs;
use std::path::Path;

use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeKind {
    Dark,
    Light,
}

pub fn parse_codex_config(text: &str) -> Option<ThemeKind> {
    let mut table = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            table = trimmed
                .trim_matches(|c| c == '[' || c == ']' || c == ' ' || c == '\t')
                .to_lowercase();
            continue;
        }
        if !table.is_empty() && table != "desktop" {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != "appearanceTheme" {
            continue;
        }
        let value = value.split('#').next().unwrap_or("").trim();
        let value = value.trim_matches(|c| c == '"' || c == '\'').to_lowercase();
        return match value.as_str() {
            "light" => Some(ThemeKind::Light),
            "dark" => Some(ThemeKind::Dark),
            _ => None,
        };
    }
    None
}

pub fn read_codex_theme(config_path: &Path) -> Option<ThemeKind> {
    let bytes = fs::read(config_path).ok()?;
    if bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    parse_codex_config(&text)
}

pub fn system_theme() -> Option<ThemeKind> {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let value: Vec<u16> = "AppsUseLightTheme".encode_utf16().chain(Some(0)).collect();
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status != WIN32_ERROR(0) {
        return None;
    }
    Some(if data == 0 {
        ThemeKind::Dark
    } else {
        ThemeKind::Light
    })
}

pub fn current(codex_root: &Path) -> ThemeKind {
    read_codex_theme(&codex_root.join("config.toml"))
        .or_else(system_theme)
        .unwrap_or(ThemeKind::Dark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_desktop_appearance_theme_only() {
        let text = "\
[desktop]
appearanceTheme = \"light\"
[other]
appearanceTheme = \"dark\"
";
        assert_eq!(parse_codex_config(text), Some(ThemeKind::Light));
        let text = "appearanceTheme = 'dark' # comment\n";
        assert_eq!(parse_codex_config(text), Some(ThemeKind::Dark));
        let text = "[sub]\nappearanceTheme = \"light\"\n";
        assert_eq!(parse_codex_config(text), None);
        let text = "[desktop]\nmodel = \"x\"\n";
        assert_eq!(parse_codex_config(text), None);
        let text = "[desktop]\nappearanceTheme = \"system\"\n";
        assert_eq!(parse_codex_config(text), None);
    }
}
