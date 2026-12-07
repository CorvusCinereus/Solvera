use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

static UPDATE_LOCK: Mutex<()> = Mutex::new(());

fn trim_copy(text: &str) -> String {
    text.trim().to_string()
}

/// 解析一行，返回键和等号位置；非活动键返回 None。
fn parse_line_key(line: &str) -> Option<(String, usize)> {
    let bytes = line.as_bytes();
    let mut position = 0usize;
    while position < bytes.len() && bytes[position].is_ascii_whitespace() {
        position += 1;
    }
    if position >= bytes.len() || bytes[position] == b'#' {
        return None;
    }

    if line[position..].starts_with("export")
        && position + 6 < bytes.len()
        && bytes[position + 6].is_ascii_whitespace()
    {
        position += 6;
        while position < bytes.len() && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
    }

    let equals = line[position..].find('=')? + position;
    let key = trim_copy(&line[position..equals]);
    if key.is_empty() {
        return None;
    }
    Some((key, equals))
}

fn unquote(value: &str) -> String {
    let value = trim_copy(value);
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value
}

fn strip_inline_comment(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut quote = 0u8;
    for (index, &ch) in bytes.iter().enumerate() {
        if quote != 0 {
            if ch == quote && (index == 0 || bytes[index - 1] != b'\\') {
                quote = 0;
            }
            continue;
        }
        if ch == b'\'' || ch == b'"' {
            quote = ch;
            continue;
        }
        if ch == b'#' && (index == 0 || bytes[index - 1].is_ascii_whitespace()) {
            return value[..index].to_string();
        }
    }
    value.to_string()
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

pub struct EnvFile;

impl EnvFile {
    pub fn read(file: &Path) -> BTreeMap<String, String> {
        let mut values = BTreeMap::new();
        let Ok(text) = fs::read(file) else {
            return values;
        };
        let text = String::from_utf8_lossy(&text);
        for raw_line in text.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            let Some((key, equals)) = parse_line_key(line) else {
                continue;
            };
            let value = unquote(&strip_inline_comment(&line[equals + 1..]));
            values.insert(key, value);
        }
        values
    }

    pub fn update(file: &Path, values: &BTreeMap<String, String>) -> Result<(), String> {
        let _guard = UPDATE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        for (key, value) in values {
            if key.is_empty() || key.contains('=') || key.contains('\n') || key.contains('\r') {
                return Err("环境变量键无效".to_string());
            }
            if value.contains('\n') || value.contains('\r') {
                return Err("环境变量值不能包含换行".to_string());
            }
        }

        let exists = file.exists();
        let original = match fs::read(file) {
            Ok(value) => String::from_utf8_lossy(&value).into_owned(),
            Err(error) => {
                if exists {
                    return Err(format!("无法读取 {}：{error}", file.display()));
                }
                String::new()
            }
        };

        let crlf = original.contains("\r\n");
        let newline = if crlf { "\r\n" } else { "\n" };
        let had_final_newline = original.ends_with('\n') || original.ends_with('\r');

        let mut lines: Vec<String> = Vec::new();
        {
            let mut current = String::new();
            for ch in original.chars() {
                if ch == '\n' {
                    if current.ends_with('\r') {
                        current.pop();
                    }
                    lines.push(std::mem::take(&mut current));
                } else {
                    current.push(ch);
                }
            }
            if !current.is_empty() {
                lines.push(current);
            }
        }

        let mut seen = BTreeMap::<String, bool>::new();
        for line in &mut lines {
            let Some((key, equals)) = parse_line_key(line) else {
                continue;
            };
            let Some(new_value) = values.get(&key) else {
                continue;
            };

            let bytes = line.as_bytes();
            let mut value_begin = equals + 1;
            while value_begin < bytes.len()
                && (bytes[value_begin] == b' ' || bytes[value_begin] == b'\t')
            {
                value_begin += 1;
            }

            let mut comment_begin = bytes.len();
            let mut quote = 0u8;
            let mut index = value_begin;
            while index < bytes.len() {
                let ch = bytes[index];
                if quote != 0 {
                    if ch == quote && (index == value_begin || bytes[index - 1] != b'\\') {
                        quote = 0;
                    }
                    index += 1;
                    continue;
                }
                if ch == b'\'' || ch == b'"' {
                    quote = ch;
                    index += 1;
                    continue;
                }
                if ch == b'#' && (index == value_begin || bytes[index - 1].is_ascii_whitespace()) {
                    comment_begin = index;
                    break;
                }
                index += 1;
            }

            let mut suffix_begin = comment_begin;
            while suffix_begin > value_begin && bytes[suffix_begin - 1].is_ascii_whitespace() {
                suffix_begin -= 1;
            }
            *line = format!(
                "{}{}{}",
                &line[..value_begin],
                new_value,
                &line[suffix_begin..]
            );
            seen.insert(key, true);
        }

        let mut appended = false;
        for (key, value) in values {
            if seen.contains_key(key) {
                continue;
            }
            lines.push(format!("{key}={value}"));
            appended = true;
        }

        let mut output = String::new();
        for (index, line) in lines.iter().enumerate() {
            if index != 0 {
                output.push_str(newline);
            }
            output.push_str(line);
        }
        if !lines.is_empty() && (had_final_newline || appended || !exists) {
            output.push_str(newline);
        }

        if let Some(parent) = file.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("无法创建目录 {}：{error}", parent.display()))?;
            }
        }

        let mut temporary = file.as_os_str().to_owned();
        temporary.push(".tmp");
        let temporary = std::path::PathBuf::from(temporary);
        {
            let mut output_file = fs::File::create(&temporary)
                .map_err(|_| format!("无法写入 {}", temporary.display()))?;
            output_file
                .write_all(output.as_bytes())
                .map_err(|_| format!("写入 {} 失败", temporary.display()))?;
            output_file
                .flush()
                .map_err(|_| format!("写入 {} 失败", temporary.display()))?;
        }

        set_private_permissions(&temporary);

        #[cfg(windows)]
        let rename_result = {
            let _ = fs::remove_file(file);
            fs::rename(&temporary, file)
        };
        #[cfg(not(windows))]
        let rename_result = fs::rename(&temporary, file);

        if let Err(error) = rename_result {
            let _ = fs::remove_file(&temporary);
            return Err(format!("替换 {} 失败：{error}", file.display()));
        }

        set_private_permissions(file);
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get(file: &Path, key: &str, fallback: &str) -> String {
        Self::read(file)
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn preserves_comments_and_updates_keys() {
        let dir = std::env::temp_dir().join(format!("solvera-env-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".env");
        let mut input = fs::File::create(&file).unwrap();
        write!(
            input,
            "# comment\r\nMODEL_PROVIDER=openai # keep\r\nexport SERVER_PORT = 8000\r\n"
        )
        .unwrap();
        input.flush().unwrap();
        drop(input);

        let mut values = BTreeMap::new();
        values.insert("MODEL_PROVIDER".to_string(), "mock".to_string());
        values.insert("SERVER_PORT".to_string(), "9000".to_string());
        values.insert("AGENT_DATA_DIR".to_string(), "/tmp/data".to_string());
        EnvFile::update(&file, &values).unwrap();

        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("# comment"));
        assert!(text.contains("MODEL_PROVIDER=mock # keep"));
        assert!(text.contains("export SERVER_PORT = 9000"));
        assert!(text.contains("AGENT_DATA_DIR=/tmp/data"));

        let read = EnvFile::read(&file);
        assert_eq!(read.get("MODEL_PROVIDER").unwrap(), "mock");
        assert_eq!(read.get("SERVER_PORT").unwrap(), "9000");
        let _ = fs::remove_dir_all(&dir);
    }
}
