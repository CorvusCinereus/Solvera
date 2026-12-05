// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Local configuration stored in SQLite.
//!
//! The database lives in the operating system's application-data directory
//! (`%APPDATA%/Solvera` on Windows, `~/.local/share/Solvera` on Linux) so the
//! same settings survive restarts and application upgrades.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};

const APP_DIR_NAME: &str = "Solvera";
const DATABASE_FILE_NAME: &str = "config.sqlite3";
const SCHEMA_VERSION: i64 = 2;

const KEY_SERVER_URL: &str = "server.url";
const KEY_SERVER_TOKEN: &str = "server.token";
const KEY_FONT_SIZE: &str = "ui.font_size";
const KEY_ACTIVE_PERSONA: &str = "state.active_persona";
const KEY_ACTIVE_CONVERSATION: &str = "state.active_conversation";

pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8000";
pub const DEFAULT_FONT_SIZE: f32 = 16.0;

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "无法访问配置目录: {error}"),
            Self::Sqlite(error) => write!(formatter, "无法读写本地配置: {error}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sqlite(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for ConfigError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for ConfigError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// The settings needed to connect to the server and render the UI.
#[derive(Debug, Clone)]
pub struct StoredSettings {
    pub server_url: String,
    pub server_token: String,
    pub font_size: f32,
    pub active_persona_id: Option<String>,
    pub active_conversation_id: Option<String>,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            server_url: DEFAULT_SERVER_URL.to_string(),
            server_token: String::new(),
            font_size: DEFAULT_FONT_SIZE,
            active_persona_id: None,
            active_conversation_id: None,
        }
    }
}

/// A persona cached locally so the UI can start before the server answers.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredPersona {
    pub id: String,
    pub name: String,
    pub core: String,
    pub revision: i64,
    pub created: f64,
}

impl StoredPersona {
    /// The server seeds these demo personas for every new account. They are
    /// presets rather than the user's characters, so the desktop UI hides
    /// them until the user edits them.
    pub(crate) fn is_builtin_preset(&self) -> bool {
        is_builtin_preset(&self.name, &self.core, self.revision)
    }
}

pub(crate) fn is_builtin_preset(name: &str, core: &str, revision: i64) -> bool {
    revision == 0
        && matches!(
            (name, core),
            ("温和", "你是温和、耐心、尊重边界的陪伴和工作助手。")
                | ("直接", "你是直接、清晰、注重行动的陪伴和工作助手。")
        )
}

/// Open SQLite storage in the per-user application data directory.
pub struct ConfigStore {
    connection: Connection,
    path: PathBuf,
    existed: bool,
}

impl ConfigStore {
    pub fn open() -> Result<Self, ConfigError> {
        let path = database_path();

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let existed = path.exists();
        let connection = Connection::open(&path)?;

        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS personas (
                 id       TEXT PRIMARY KEY,
                 name     TEXT NOT NULL,
                 core     TEXT NOT NULL DEFAULT '',
                 revision INTEGER NOT NULL DEFAULT 0,
                 created  REAL NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS persona_images (
                 persona_id TEXT NOT NULL,
                 path       TEXT NOT NULL,
                 position   INTEGER NOT NULL,
                 PRIMARY KEY (persona_id, path)
             );",
        )?;

        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;

        if version < SCHEMA_VERSION {
            connection.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }

        Ok(Self {
            connection,
            path,
            existed,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// True when the database did not exist before this run.
    pub fn is_new(&self) -> bool {
        !self.existed
    }

    pub fn load_settings(&self) -> Result<StoredSettings, ConfigError> {
        let mut settings = StoredSettings::default();

        if let Some(value) = self.setting(KEY_SERVER_URL)? {
            settings.server_url = value;
        }

        if let Some(value) = self.setting(KEY_SERVER_TOKEN)? {
            settings.server_token = value;
        }

        if let Some(value) = self.setting(KEY_FONT_SIZE)?
            && let Ok(font_size) = value.parse::<f32>()
        {
            settings.font_size = font_size.clamp(12.0, 32.0);
        }

        settings.active_persona_id = self.setting(KEY_ACTIVE_PERSONA)?;
        settings.active_conversation_id = self.setting(KEY_ACTIVE_CONVERSATION)?;

        Ok(settings)
    }

    pub fn save_server(&self, url: &str, token: &str) -> Result<(), ConfigError> {
        self.set_setting(KEY_SERVER_URL, url.trim())?;
        self.set_setting(KEY_SERVER_TOKEN, token.trim())?;
        Ok(())
    }

    pub fn save_font_size(&self, font_size: f32) -> Result<(), ConfigError> {
        self.set_setting(KEY_FONT_SIZE, &font_size.clamp(12.0, 32.0).to_string())
    }

    pub fn set_active_persona(&self, persona_id: Option<&str>) -> Result<(), ConfigError> {
        self.set_optional_setting(KEY_ACTIVE_PERSONA, persona_id)
    }

    pub fn set_active_conversation(
        &self,
        conversation_id: Option<&str>,
    ) -> Result<(), ConfigError> {
        self.set_optional_setting(KEY_ACTIVE_CONVERSATION, conversation_id)
    }

    pub fn list_personas(&self) -> Result<Vec<StoredPersona>, ConfigError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, core, revision, created
             FROM personas
             ORDER BY created ASC, rowid ASC",
        )?;

        let personas = statement
            .query_map([], |row| {
                Ok(StoredPersona {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    core: row.get(2)?,
                    revision: row.get(3)?,
                    created: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(personas)
    }

    pub fn upsert_persona(&self, persona: &StoredPersona) -> Result<(), ConfigError> {
        self.connection.execute(
            "INSERT INTO personas (id, name, core, revision, created)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 core = excluded.core,
                 revision = excluded.revision",
            params![
                persona.id,
                persona.name,
                persona.core,
                persona.revision,
                persona.created
            ],
        )?;

        Ok(())
    }

    /// Replace the cached persona list with the server's current list.
    ///
    /// Personas that disappeared on the server are dropped from the local
    /// cache so the next start does not offer a stale character.
    pub fn replace_personas(&self, personas: &[StoredPersona]) -> Result<(), ConfigError> {
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute("DELETE FROM personas", [])?;

        for persona in personas {
            transaction.execute(
                "INSERT INTO personas (id, name, core, revision, created)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                     name = excluded.name,
                     core = excluded.core,
                     revision = excluded.revision",
                params![
                    persona.id,
                    persona.name,
                    persona.core,
                    persona.revision,
                    persona.created
                ],
            )?;
        }

        // Drop avatars of personas the server no longer knows about.
        transaction.execute(
            "DELETE FROM persona_images
             WHERE persona_id NOT IN (SELECT id FROM personas)",
            [],
        )?;

        transaction.commit()?;
        Ok(())
    }

    /// Local avatar images configured for a persona, in selection order.
    pub fn persona_images(&self, persona_id: &str) -> Result<Vec<String>, ConfigError> {
        let mut statement = self.connection.prepare(
            "SELECT path
             FROM persona_images
             WHERE persona_id=?1
             ORDER BY position ASC, rowid ASC",
        )?;

        let paths = statement
            .query_map(params![persona_id], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(paths)
    }

    /// Replace the persona's avatar images. An empty list restores the
    /// built-in default picture.
    pub fn replace_persona_images(
        &self,
        persona_id: &str,
        paths: &[String],
    ) -> Result<(), ConfigError> {
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM persona_images WHERE persona_id=?1",
            params![persona_id],
        )?;

        for (position, path) in paths.iter().enumerate() {
            transaction.execute(
                "INSERT OR IGNORE INTO persona_images (persona_id, path, position)
                 VALUES (?1, ?2, ?3)",
                params![persona_id, path, position as i64],
            )?;
        }

        transaction.commit()?;
        Ok(())
    }

    /// A first run happens when the database does not exist yet, or when the
    /// user has not connected an account. A missing persona is handled after
    /// the first successful login so existing server-side personas are reused.
    pub fn needs_first_run(&self, settings: &StoredSettings) -> Result<bool, ConfigError> {
        Ok(self.is_new() || settings.server_token.trim().is_empty())
    }

    fn setting(&self, key: &str) -> Result<Option<String>, ConfigError> {
        Ok(self
            .connection
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<(), ConfigError> {
        self.connection.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    fn set_optional_setting(&self, key: &str, value: Option<&str>) -> Result<(), ConfigError> {
        match value {
            Some(value) if !value.trim().is_empty() => self.set_setting(key, value.trim()),
            _ => {
                self.connection
                    .execute("DELETE FROM settings WHERE key=?1", params![key])?;
                Ok(())
            }
        }
    }
}

fn config_directory() -> PathBuf {
    if let Some(directory) = std::env::var_os("SOLVERA_CONFIG_DIR") {
        return PathBuf::from(directory);
    }

    let base = dirs::data_dir()
        .or_else(dirs::config_dir)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    base.join(APP_DIR_NAME)
}

fn database_path() -> PathBuf {
    config_directory().join(DATABASE_FILE_NAME)
}

pub fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_store() -> ConfigStore {
        temporary_store_with(false)
    }

    fn temporary_store_with(existed: bool) -> ConfigStore {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);

        let path = std::env::temp_dir().join(format!(
            "solvera-config-test-{}-{}-{}.sqlite3",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));

        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE personas (
                     id TEXT PRIMARY KEY,
                     name TEXT NOT NULL,
                     core TEXT NOT NULL DEFAULT '',
                     revision INTEGER NOT NULL DEFAULT 0,
                     created REAL NOT NULL DEFAULT 0
                 );
                 CREATE TABLE persona_images (
                     persona_id TEXT NOT NULL,
                     path TEXT NOT NULL,
                     position INTEGER NOT NULL,
                     PRIMARY KEY (persona_id, path)
                 );",
            )
            .unwrap();

        ConfigStore {
            connection,
            path,
            existed,
        }
    }

    #[test]
    fn stores_and_reads_settings() {
        let store = temporary_store();

        store
            .save_server("http://127.0.0.1:8000", "secret")
            .unwrap();
        store.save_font_size(19.0).unwrap();
        store.set_active_persona(Some("p1")).unwrap();

        let settings = store.load_settings().unwrap();
        assert_eq!(settings.server_url, "http://127.0.0.1:8000");
        assert_eq!(settings.server_token, "secret");
        assert_eq!(settings.font_size, 19.0);
        assert_eq!(settings.active_persona_id.as_deref(), Some("p1"));

        store.set_active_persona(None).unwrap();
        assert_eq!(store.load_settings().unwrap().active_persona_id, None);
    }

    #[test]
    fn replaces_cached_personas() {
        let store = temporary_store();

        let personas = vec![
            StoredPersona {
                id: "p1".into(),
                name: "温和".into(),
                core: "core".into(),
                revision: 2,
                created: 1.0,
            },
            StoredPersona {
                id: "p2".into(),
                name: "直接".into(),
                core: "core".into(),
                revision: 0,
                created: 2.0,
            },
        ];

        store.replace_personas(&personas).unwrap();
        assert_eq!(store.list_personas().unwrap(), personas);

        store.replace_personas(&personas[..1]).unwrap();
        assert_eq!(store.list_personas().unwrap(), personas[..1]);
    }

    #[test]
    fn detects_first_run() {
        let fresh = temporary_store_with(false);
        assert!(
            fresh
                .needs_first_run(&fresh.load_settings().unwrap())
                .unwrap()
        );

        let existing = temporary_store_with(true);
        assert!(
            existing
                .needs_first_run(&existing.load_settings().unwrap())
                .unwrap()
        );

        existing
            .save_server("http://127.0.0.1:8000", "token")
            .unwrap();
        assert!(
            !existing
                .needs_first_run(&existing.load_settings().unwrap())
                .unwrap()
        );

        existing
            .upsert_persona(&StoredPersona {
                id: "p1".into(),
                name: "温和".into(),
                core: "core".into(),
                revision: 0,
                created: 1.0,
            })
            .unwrap();
        assert!(
            !existing
                .needs_first_run(&existing.load_settings().unwrap())
                .unwrap()
        );
    }

    #[test]
    fn detects_builtin_presets() {
        assert!(is_builtin_preset(
            "温和",
            "你是温和、耐心、尊重边界的陪伴和工作助手。",
            0
        ));
        assert!(is_builtin_preset(
            "直接",
            "你是直接、清晰、注重行动的陪伴和工作助手。",
            0
        ));

        // A user-created or edited persona with the same name is not hidden.
        assert!(!is_builtin_preset(
            "温和",
            "你是温和、耐心、尊重边界的陪伴和工作助手。",
            1
        ));
        assert!(!is_builtin_preset("温和", "我自己写的设定", 0));
        assert!(!is_builtin_preset("测试", "你是测试角色。", 0));
    }

    #[test]
    fn stores_persona_images() {
        let store = temporary_store();
        let images = vec!["/tmp/forest.png".to_string(), "/tmp/branch.jpg".to_string()];

        store.replace_persona_images("p1", &images).unwrap();
        assert_eq!(store.persona_images("p1").unwrap(), images);
        assert!(store.persona_images("p2").unwrap().is_empty());

        store.replace_persona_images("p1", &images[..1]).unwrap();
        assert_eq!(store.persona_images("p1").unwrap(), images[..1]);

        store.replace_persona_images("p1", &[]).unwrap();
        assert!(store.persona_images("p1").unwrap().is_empty());
    }

    #[test]
    fn drops_images_of_removed_personas() {
        let store = temporary_store();
        let personas = vec![
            StoredPersona {
                id: "p1".into(),
                name: "第一".into(),
                core: "core".into(),
                revision: 1,
                created: 1.0,
            },
            StoredPersona {
                id: "p2".into(),
                name: "第二".into(),
                core: "core".into(),
                revision: 1,
                created: 2.0,
            },
        ];

        store.replace_personas(&personas).unwrap();
        store
            .replace_persona_images("p2", &["/tmp/gone.png".to_string()])
            .unwrap();

        store.replace_personas(&personas[..1]).unwrap();

        assert_eq!(store.persona_images("p1").unwrap(), Vec::<String>::new());
        assert!(store.persona_images("p2").unwrap().is_empty());
    }

    #[test]
    fn clamps_font_size() {
        let store = temporary_store();

        store.save_font_size(4.0).unwrap();
        assert_eq!(store.load_settings().unwrap().font_size, 12.0);

        store.save_font_size(99.0).unwrap();
        assert_eq!(store.load_settings().unwrap().font_size, 32.0);
    }
}
