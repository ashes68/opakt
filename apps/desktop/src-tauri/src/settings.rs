//! Desktop-local user settings (persisted atomically as JSON in app data dir).
//!
//! Currently stores the GitHub network routing mode shared by changelog sync
//! and the About page "check for updates" action. Never stores secrets or paths.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const SETTINGS_FILE_NAME: &str = "settings.json";
const MAX_SETTINGS_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NetworkMode {
    /// Official GitHub endpoints first with shorter timeouts; automatically fall
    /// back to measured HTTPS mirrors, then Atom endpoints.
    #[default]
    Auto,
    /// Try measured mirror endpoints first, then fall back to official GitHub.
    Mirror,
    /// Only contact official GitHub hosts (for users with a system proxy/VPN).
    Official,
}

impl NetworkMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(Self::Auto),
            "mirror" => Some(Self::Mirror),
            "official" => Some(Self::Official),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub network_mode: NetworkMode,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            network_mode: NetworkMode::Auto,
        }
    }
}

#[derive(Debug)]
pub struct SettingsStore {
    path: PathBuf,
    current: Mutex<AppSettings>,
}

impl SettingsStore {
    pub fn load(app_data_dir: &Path) -> Self {
        let path = app_data_dir.join(SETTINGS_FILE_NAME);
        let current = Self::read_from_disk(&path).unwrap_or_default();
        Self {
            path,
            current: Mutex::new(current),
        }
    }

    fn read_from_disk(path: &Path) -> Option<AppSettings> {
        let metadata = fs::metadata(path).ok()?;
        if !metadata.is_file() || metadata.len() > MAX_SETTINGS_BYTES {
            return None;
        }
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str::<AppSettings>(&raw).ok()
    }

    pub fn snapshot(&self) -> AppSettings {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn network_mode(&self) -> NetworkMode {
        self.snapshot().network_mode
    }

    pub fn set_network_mode(&self, mode: NetworkMode) -> Result<AppSettings, String> {
        let next = AppSettings { network_mode: mode };
        self.persist(&next)?;
        let mut guard = self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = next.clone();
        Ok(next)
    }

    fn persist(&self, settings: &AppSettings) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建设置目录失败：{e}"))?;
        }
        let bytes =
            serde_json::to_vec_pretty(settings).map_err(|e| format!("序列化设置失败：{e}"))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, bytes).map_err(|e| format!("写入设置临时文件失败：{e}"))?;
        if let Err(e) = fs::rename(&tmp, &self.path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("原子替换设置文件失败：{e}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("opakt-settings-test-{tag}-{nanos}"))
    }

    #[test]
    fn default_mode_is_auto_when_missing() {
        let dir = temp_dir("default");
        let store = SettingsStore::load(&dir);
        assert_eq!(store.network_mode(), NetworkMode::Auto);
        assert!(!dir.join(SETTINGS_FILE_NAME).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_persist_and_reload_atomically() {
        let dir = temp_dir("persist");
        let store = SettingsStore::load(&dir);
        store.set_network_mode(NetworkMode::Mirror).unwrap();
        assert_eq!(
            SettingsStore::load(&dir).network_mode(),
            NetworkMode::Mirror
        );
        store.set_network_mode(NetworkMode::Official).unwrap();
        assert_eq!(
            SettingsStore::load(&dir).network_mode(),
            NetworkMode::Official
        );
        assert!(!dir.join("settings.json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_or_unknown_mode_falls_back_to_auto() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SETTINGS_FILE_NAME), "{not valid json").unwrap();
        assert_eq!(SettingsStore::load(&dir).network_mode(), NetworkMode::Auto);
        fs::write(
            dir.join(SETTINGS_FILE_NAME),
            r#"{"networkMode":"bogus-proxy"}"#,
        )
        .unwrap();
        assert_eq!(SettingsStore::load(&dir).network_mode(), NetworkMode::Auto);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_mode_parse_is_strict() {
        assert_eq!(NetworkMode::parse("auto"), Some(NetworkMode::Auto));
        assert_eq!(NetworkMode::parse("mirror"), Some(NetworkMode::Mirror));
        assert_eq!(NetworkMode::parse("official"), Some(NetworkMode::Official));
        assert_eq!(NetworkMode::parse("AUTO"), None);
        assert_eq!(NetworkMode::parse(""), None);
    }
}
