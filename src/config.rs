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
const KEY_DARK_THEME: &str = "ui.dark_theme";
const KEY_REDUCED_MOTION: &str = "ui.reduced_motion";
const KEY_ACTIVE_PERSONA: &str = "state.active_persona";
const KEY_ACTIVE_CONVERSATION: &str = "state.active_conversation";
const KEY_IMAGE_WIDTH: &str = "media.image_width";
const KEY_IMAGE_HEIGHT: &str = "media.image_height";
const KEY_IMAGE_ALLOW_TOOL: &str = "media.image_allow_tool";
const KEY_VOICE_AUTO_PLAY: &str = "media.voice_auto_play";
const KEY_VOICE_PRESET: &str = "media.voice_preset";
const KEY_VOICE_SPEED: &str = "media.voice_speed";

pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8000";
pub const DEFAULT_FONT_SIZE: f32 = 16.0;
pub const DEFAULT_IMAGE_SIZE: u32 = 256;
pub const DEFAULT_VOICE_PRESET: &str = "female";
pub const DEFAULT_VOICE_SPEED: f32 = 1.0;

pub const VOICE_PRESETS: [&str; 6] = [
    "female",
    "male",
    "female_low",
    "male_low",
    "female_high",
    "male_high",
];

pub fn voice_preset_index(preset: &str) -> i32 {
    VOICE_PRESETS
        .iter()
        .position(|candidate| *candidate == preset)
        .unwrap_or(0) as i32
}

pub fn voice_preset_from_index(index: i32) -> &'static str {
    VOICE_PRESETS
        .get(index.clamp(0, VOICE_PRESETS.len() as i32 - 1) as usize)
        .copied()
        .unwrap_or(DEFAULT_VOICE_PRESET)
}

/// The server accepts dimensions from 256 to 1024 in multiples of 64.
pub fn normalize_image_dimension(value: u32) -> u32 {
    value.clamp(256, 1024) / 64 * 64
}

pub fn normalize_voice_speed(value: f32) -> f32 {
    value.clamp(0.75, 1.5)
}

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
    pub dark_theme: bool,
    pub reduced_motion: bool,
    pub active_persona_id: Option<String>,
    pub active_conversation_id: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
    pub image_allow_tool: bool,
    pub voice_auto_play: bool,
    pub voice_preset: String,
    pub voice_speed: f32,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            server_url: DEFAULT_SERVER_URL.to_string(),
            server_token: String::new(),
            font_size: DEFAULT_FONT_SIZE,
            dark_theme: false,
            reduced_motion: false,
            active_persona_id: None,
            active_conversation_id: None,
            image_width: DEFAULT_IMAGE_SIZE,
            image_height: DEFAULT_IMAGE_SIZE,
            image_allow_tool: false,
            voice_auto_play: false,
            voice_preset: DEFAULT_VOICE_PRESET.to_string(),
            voice_speed: DEFAULT_VOICE_SPEED,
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

        if let Some(value) = self.setting(KEY_DARK_THEME)? {
            settings.dark_theme = parse_bool(&value);
        }

        if let Some(value) = self.setting(KEY_REDUCED_MOTION)? {
            settings.reduced_motion = parse_bool(&value);
        }

        settings.active_persona_id = self.setting(KEY_ACTIVE_PERSONA)?;
        settings.active_conversation_id = self.setting(KEY_ACTIVE_CONVERSATION)?;

        if let Some(value) = self.setting(KEY_IMAGE_WIDTH)?
            && let Ok(width) = value.parse::<u32>()
        {
            settings.image_width = normalize_image_dimension(width);
        }

        if let Some(value) = self.setting(KEY_IMAGE_HEIGHT)?
            && let Ok(height) = value.parse::<u32>()
        {
            settings.image_height = normalize_image_dimension(height);
        }

        if let Some(value) = self.setting(KEY_IMAGE_ALLOW_TOOL)? {
            settings.image_allow_tool = parse_bool(&value);
        }

        if let Some(value) = self.setting(KEY_VOICE_AUTO_PLAY)? {
            settings.voice_auto_play = parse_bool(&value);
        }

        if let Some(value) = self.setting(KEY_VOICE_PRESET)?
            && matches!(
                value.as_str(),
                "female" | "male" | "female_low" | "male_low" | "female_high" | "male_high"
            )
        {
            settings.voice_preset = value;
        }

        if let Some(value) = self.setting(KEY_VOICE_SPEED)?
            && let Ok(speed) = value.parse::<f32>()
        {
            settings.voice_speed = normalize_voice_speed(speed);
        }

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

    pub fn save_appearance(&self, dark_theme: bool, reduced_motion: bool) -> Result<(), ConfigError> {
        self.set_setting(KEY_DARK_THEME, if dark_theme { "true" } else { "false" })?;
        self.set_setting(
            KEY_REDUCED_MOTION,
            if reduced_motion { "true" } else { "false" },
        )
    }

    pub fn save_image_settings(
        &self,
        width: u32,
        height: u32,
        allow_chat_tool: bool,
    ) -> Result<(), ConfigError> {
        self.set_setting(
            KEY_IMAGE_WIDTH,
            &normalize_image_dimension(width).to_string(),
        )?;
        self.set_setting(
            KEY_IMAGE_HEIGHT,
            &normalize_image_dimension(height).to_string(),
        )?;
        self.set_setting(
            KEY_IMAGE_ALLOW_TOOL,
            if allow_chat_tool { "1" } else { "0" },
        )
    }

    pub fn save_voice_settings(
        &self,
        auto_play: bool,
        preset: &str,
        speed: f32,
    ) -> Result<(), ConfigError> {
        let preset = if matches!(
            preset,
            "female" | "male" | "female_low" | "male_low" | "female_high" | "male_high"
        ) {
            preset
        } else {
            DEFAULT_VOICE_PRESET
        };

        self.set_setting(KEY_VOICE_AUTO_PLAY, if auto_play { "1" } else { "0" })?;
        self.set_setting(KEY_VOICE_PRESET, preset)?;
        self.set_setting(KEY_VOICE_SPEED, &normalize_voice_speed(speed).to_string())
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

fn parse_bool(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}
