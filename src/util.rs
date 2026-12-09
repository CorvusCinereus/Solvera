use std::path::{Path, PathBuf};

use chrono::{Local, TimeZone, Utc};

pub fn trim(text: &str) -> String {
    text.trim().to_string()
}

pub fn to_lower(text: &str) -> String {
    text.to_ascii_lowercase()
}

pub fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(&prefix.as_bytes()[..prefix.len()])
}

pub fn to_utf8(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn now_local_hms() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

pub fn now_local_datetime() -> String {
    Local::now().format("%Y.%m.%d %H:%M:%S").to_string()
}

pub fn now_utc_iso8601() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn format_epoch_local(epoch: i64) -> String {
    if epoch <= 0 {
        return String::new();
    }
    // CLI 可能给秒或毫秒。
    let seconds = if epoch > 100_000_000_000 {
        epoch / 1000
    } else {
        epoch
    };
    match Local.timestamp_opt(seconds, 0).single() {
        Some(value) => value.format("%Y.%m.%d %H:%M").to_string(),
        None => String::new(),
    }
}

pub fn format_duration(seconds: i64) -> String {
    let total = seconds.max(0);
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

pub fn last_non_empty_line(text: &str) -> String {
    let mut result = String::new();
    for part in text.split('\n') {
        let line = trim(part);
        if !line.is_empty() {
            result = line;
        }
    }
    result
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn is_executable_file(path: &Path) -> bool {
    let metadata = match std::fs::metadata(path) {
        Ok(value) => value,
        Err(_) => return false,
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 目录是否存在且当前用户可写（部署步骤使用 access(W_OK) 语义）。
pub fn directory_writable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        unsafe { libc::access(c_path.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(windows)]
    {
        let probe = path.join(".solvera-write-test");
        match std::fs::write(&probe, b"") {
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }
}

/// 依据目录权限位判断可写（配置页展示使用）。
pub fn writable_directory(path: &Path) -> bool {
    let metadata = match std::fs::metadata(path) {
        Ok(value) => value,
        Err(_) => return false,
    };
    if !metadata.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o222 != 0
    }
    #[cfg(windows)]
    {
        true
    }
}

/// 可执行文件所在目录。服务器目录始终从这里查找，不依赖编译期路径。
pub fn executable_directory() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|value| value.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

/// 可执行文件旁的 `agent_server/`（兼容旧的 `agent-server/` 命名）。
pub fn default_server_directory() -> PathBuf {
    let directory = executable_directory();
    for name in ["agent_server", "agent-server"] {
        let candidate = lexical_normalize(&directory.join(name));
        if candidate.is_dir() {
            return candidate;
        }
    }
    lexical_normalize(&directory.join("agent_server"))
}

/// 已保存的目录若只是之前运行时的默认目录，就不再沿用，改为当前的默认目录。
pub fn migrate_default_server_directory(selected: &str, fallback: &Path) -> PathBuf {
    let selected = selected.trim();
    if selected.is_empty() {
        return fallback.to_path_buf();
    }
    let resolved = chosen_server_directory(selected, fallback);
    if resolved == fallback {
        return fallback.to_path_buf();
    }
    let named_like_default = resolved
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name == "agent_server" || name == "agent-server")
        .unwrap_or(false);
    if named_like_default && !resolved.is_dir() {
        return fallback.to_path_buf();
    }
    resolved
}

pub fn chosen_server_directory(selected: &str, fallback: &Path) -> PathBuf {
    let mut directory = if selected.is_empty() {
        fallback.to_path_buf()
    } else {
        PathBuf::from(selected)
    };
    if directory.is_relative() && !directory.as_os_str().is_empty() {
        if let Ok(absolute) = std::env::current_dir() {
            directory = absolute.join(directory);
        }
    }
    lexical_normalize(&directory)
}

pub fn lexical_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    result.push("..");
                }
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

pub fn has_solvera_py(directory: &Path) -> bool {
    directory.join("solvera.py").is_file()
}

pub fn uv_executable(directory: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let candidate = directory.join("uv.exe");
        candidate.is_file().then_some(candidate)
    }
    #[cfg(not(windows))]
    {
        let candidate = directory.join("uv");
        (candidate.is_file() && is_executable_file(&candidate)).then_some(candidate)
    }
}

fn is_secret_key_char(ch: u8) -> bool {
    ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'-'
}

fn redact_value_after(text: &mut String, value_begin: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = value_begin;
    while end < bytes.len() {
        let ch = bytes[end];
        if ch.is_ascii_whitespace() || ch == b',' || ch == b';' || ch == b'"' || ch == b'\'' {
            break;
        }
        end += 1;
    }
    if end > value_begin {
        text.replace_range(value_begin..end, "***");
    }
    value_begin + 3
}

fn redact_prefixed(text: &mut String, prefix: &str, replacement: &str) {
    let mut position = 0usize;
    while let Some(found) = text[position..].find(prefix) {
        let start = position + found;
        let mut end = start + prefix.len();
        while end < text.len() && is_secret_key_char(text.as_bytes()[end]) {
            end += 1;
        }
        text.replace_range(start..end, replacement);
        position = start + replacement.len();
    }
}

/// 过滤 token、API Key 与 Authorization，保证它们不进入日志/提示。
pub fn sanitize_secrets(text: String) -> String {
    let mut text: String = text
        .chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect();

    const KEYS: [&str; 7] = [
        "llm_api_key",
        "api_key",
        "apikey",
        "authorization",
        "token",
        "secret",
        "password",
    ];

    for key in KEYS {
        let mut search_from = 0usize;
        loop {
            let lower = text.to_ascii_lowercase();
            let Some(found) = lower[search_from.min(lower.len())..].find(key) else {
                break;
            };
            let position = search_from + found;
            let mut cursor = position + key.len();
            while cursor < text.len()
                && (text.as_bytes()[cursor] == b' ' || text.as_bytes()[cursor] == b'\t')
            {
                cursor += 1;
            }
            if cursor >= text.len()
                || (text.as_bytes()[cursor] != b'=' && text.as_bytes()[cursor] != b':')
            {
                search_from = position + key.len();
                continue;
            }
            cursor += 1;
            while cursor < text.len()
                && (text.as_bytes()[cursor] == b' ' || text.as_bytes()[cursor] == b'\t')
            {
                cursor += 1;
            }

            if key == "authorization" {
                for scheme in ["bearer", "basic"] {
                    if starts_with_ci(&text[cursor..], scheme) {
                        cursor += scheme.len();
                        while cursor < text.len()
                            && (text.as_bytes()[cursor] == b' ' || text.as_bytes()[cursor] == b'\t')
                        {
                            cursor += 1;
                        }
                        break;
                    }
                }
            }
            search_from = redact_value_after(&mut text, cursor);
        }
    }

    redact_prefixed(&mut text, "svr_", "svr_***");
    redact_prefixed(&mut text, "sk-", "sk-***");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_common_secrets() {
        let text = "LLM_API_KEY=sk-secret123 done token: abc";
        let value = sanitize_secrets(text.to_string());
        assert!(!value.contains("secret123"));
        assert!(!value.contains("abc"));
    }

    #[test]
    fn formats_duration_like_cpp() {
        assert_eq!(format_duration(5), "00:05");
        assert_eq!(format_duration(65), "01:05");
        assert_eq!(format_duration(3665), "01:01:05");
    }
}
