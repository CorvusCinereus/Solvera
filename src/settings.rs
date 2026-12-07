use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub struct AppSettings {
    pub server_dir: String,
    pub host: String,
    pub port: String,
    pub install_memory: bool,
    pub install_image: bool,
    pub install_voice: bool,
    pub start_after: bool,
    pub page: i32,
    pub dark: bool,
    pub reduced_motion: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            server_dir: String::new(),
            host: "127.0.0.1".to_string(),
            port: "8000".to_string(),
            install_memory: true,
            install_image: false,
            install_voice: false,
            start_after: true,
            page: 0,
            dark: false,
            reduced_motion: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
}

fn config_root() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("SolveraConsole");
            }
        }
        PathBuf::from("SolveraConsole")
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("SolveraConsole");
            }
        }
        PathBuf::from("SolveraConsole")
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("solvera-console");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".config").join("solvera-console");
            }
        }
        PathBuf::from("solvera-console")
    }
}

fn string_field(root: &Map<String, Value>, key: &str, fallback: &str) -> String {
    match root.get(key) {
        Some(Value::String(value)) => value.clone(),
        _ => fallback.to_string(),
    }
}

fn bool_field(root: &Map<String, Value>, key: &str, fallback: bool) -> bool {
    match root.get(key) {
        Some(Value::Bool(value)) => *value,
        _ => fallback,
    }
}

fn int_field(root: &Map<String, Value>, key: &str, fallback: i32) -> i32 {
    match root.get(key) {
        Some(Value::Number(value)) => value.as_i64().map(|v| v as i32).unwrap_or(fallback),
        _ => fallback,
    }
}

impl SettingsStore {
    pub fn new() -> Self {
        Self {
            path: config_root().join("settings.json"),
        }
    }

    pub fn load(&self) -> AppSettings {
        let mut settings = AppSettings::default();
        if !self.path.is_file() {
            return settings;
        }
        let bytes = match fs::read(&self.path) {
            Ok(value) => value,
            Err(_) => return settings,
        };
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if text.starts_with('\u{feff}') {
            text.drain(..'\u{feff}'.len_utf8());
        }
        let parsed: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => return settings,
        };
        let Value::Object(root) = parsed else {
            return settings;
        };
        settings.server_dir = string_field(&root, "server_dir", &settings.server_dir);
        settings.host = string_field(&root, "host", &settings.host);
        settings.port = string_field(&root, "port", &settings.port);
        settings.install_memory = bool_field(&root, "install_memory", settings.install_memory);
        settings.install_image = bool_field(&root, "install_image", settings.install_image);
        settings.install_voice = bool_field(&root, "install_voice", settings.install_voice);
        settings.start_after = bool_field(&root, "start_after", settings.start_after);
        settings.page = int_field(&root, "page", settings.page);
        settings.dark = bool_field(&root, "dark", settings.dark);
        settings.reduced_motion = bool_field(&root, "reduced_motion", settings.reduced_motion);
        settings
    }

    pub fn save(&self, settings: &AppSettings) -> Result<(), String> {
        let mut root = Map::new();
        root.insert(
            "server_dir".to_string(),
            Value::String(settings.server_dir.clone()),
        );
        root.insert("host".to_string(), Value::String(settings.host.clone()));
        root.insert("port".to_string(), Value::String(settings.port.clone()));
        root.insert(
            "install_memory".to_string(),
            Value::Bool(settings.install_memory),
        );
        root.insert(
            "install_image".to_string(),
            Value::Bool(settings.install_image),
        );
        root.insert(
            "install_voice".to_string(),
            Value::Bool(settings.install_voice),
        );
        root.insert("start_after".to_string(), Value::Bool(settings.start_after));
        root.insert("page".to_string(), Value::from(settings.page));
        root.insert("dark".to_string(), Value::Bool(settings.dark));
        root.insert(
            "reduced_motion".to_string(),
            Value::Bool(settings.reduced_motion),
        );
        let text = format!("{}\n", Value::Object(root));

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|error| format!("无法创建设置目录：{error}"))?;
            }
        }

        let mut temporary = self.path.as_os_str().to_owned();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        fs::write(&temporary, text)
            .map_err(|_| format!("无法写入设置文件：{}", temporary.display()))?;
        set_private_permissions(&temporary);

        #[cfg(windows)]
        let rename_result = {
            let _ = fs::remove_file(&self.path);
            fs::rename(&temporary, &self.path)
        };
        #[cfg(not(windows))]
        let rename_result = fs::rename(&temporary, &self.path);

        if let Err(error) = rename_result {
            let _ = fs::remove_file(&temporary);
            return Err(format!("替换设置文件失败：{error}"));
        }
        set_private_permissions(&self.path);
        Ok(())
    }
}

fn set_private_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_settings() {
        let dir = std::env::temp_dir().join(format!("solvera-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = SettingsStore {
            path: dir.join("settings.json"),
        };
        let mut settings = AppSettings::default();
        settings.server_dir = "/tmp/agent-server".to_string();
        settings.page = 4;
        settings.dark = true;
        store.save(&settings).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.server_dir, settings.server_dir);
        assert_eq!(loaded.page, 4);
        assert!(loaded.dark);
        let _ = fs::remove_dir_all(&dir);
    }
}
