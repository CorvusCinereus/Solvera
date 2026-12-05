// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Run the server's local `create-user` management command.
//!
//! The server has no public registration endpoint, so creating an account is
//! only possible through its CLI. The command prints a JSON object containing
//! the token that is shown exactly once; the desktop client runs it and keeps
//! that token without asking the user to copy it by hand.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

/// Points at a Solvera_server checkout when the client cannot find it next to
/// the working directory or executable.
pub const SERVER_DIR_ENV: &str = "SOLVERA_SERVER_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedUser {
    pub token: String,
    pub user_id: Option<String>,
    pub token_id: Option<String>,
}

/// Create a server user named `name` and return the token printed by the CLI.
pub fn create_user(name: &str) -> Result<CreatedUser, String> {
    let name = name.trim();

    if name.is_empty() {
        return Err("角色名称不能为空。".to_string());
    }

    if name.chars().count() > 100 {
        return Err("角色名称不能超过 100 个字符。".to_string());
    }

    let (server_dir, explicit_dir) = locate_server_directory();

    if explicit_dir && server_dir.is_none() {
        return Err(format!("环境变量 {SERVER_DIR_ENV} 指向的目录不存在。"));
    }

    let mut programs = Vec::new();

    if let Some(directory) = &server_dir
        && let Some(python) = venv_python(directory)
    {
        programs.push(python);
    }

    programs.extend(system_pythons());

    for program in programs {
        match run_create_user(&program, server_dir.as_deref(), name) {
            Ok(output) => return output,
            Err(LaunchError::NotFound) => continue,
            Err(LaunchError::Other(message)) => return Err(message),
        }
    }

    // Reaching this point means every candidate failed to spawn. Prefer a
    // message about the missing server checkout when we never found one.
    if server_dir.is_none() && !explicit_dir {
        return Err(format!(
            "未找到 Solvera 服务端目录。请设置环境变量 {SERVER_DIR_ENV} 指向 Solvera_server 目录，或从该目录启动客户端。"
        ));
    }

    Err(format!(
        "无法运行 Python，未能执行 create-user。请确认已安装 Python，或设置 {SERVER_DIR_ENV} 指向包含 .venv 的 Solvera_server 目录。"
    ))
}

enum LaunchError {
    NotFound,
    Other(String),
}

fn run_create_user(
    program: &Path,
    working_directory: Option<&Path>,
    name: &str,
) -> Result<Result<CreatedUser, String>, LaunchError> {
    let mut command = Command::new(program);
    command.args(["-m", "solvera_server", "create-user", name]);

    if let Some(directory) = working_directory {
        command.current_dir(directory);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let output = match command.output() {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(LaunchError::NotFound);
        }
        Err(error) => {
            return Err(LaunchError::Other(format!(
                "启动 create-user 失败: {error}"
            )));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        let detail = stderr.trim();
        let detail = if detail.is_empty() {
            stdout.trim()
        } else {
            detail
        };

        return Ok(Err(if detail.is_empty() {
            format!(
                "create-user 执行失败（退出码 {:?}）。",
                output.status.code()
            )
        } else {
            format!("create-user 执行失败: {detail}")
        }));
    }

    Ok(parse_output(&stdout))
}

fn parse_output(stdout: &str) -> Result<CreatedUser, String> {
    let start = stdout
        .find('{')
        .ok_or_else(|| "create-user 没有输出 JSON，无法读取 token。".to_string())?;

    let value = serde_json::Deserializer::from_str(&stdout[start..])
        .into_iter::<Value>()
        .next()
        .ok_or_else(|| "create-user 没有输出 JSON，无法读取 token。".to_string())?
        .map_err(|error| format!("无法解析 create-user 的输出: {error}"))?;

    let token = value
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "create-user 的输出中没有 token 字段。".to_string())?
        .to_string();

    Ok(CreatedUser {
        token,
        user_id: string_field(&value, "user_id"),
        token_id: string_field(&value, "token_id"),
    })
}

fn string_field(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.is_empty())
}

/// Find a server checkout. The client is expected to sit next to a
/// Solvera_server directory, as it does in the development repository.
fn locate_server_directory() -> (Option<PathBuf>, bool) {
    if let Some(directory) = std::env::var_os(SERVER_DIR_ENV) {
        let directory = PathBuf::from(directory);
        return (directory.is_dir().then_some(directory), true);
    }

    for candidate in server_dir_candidates() {
        if candidate.join("solvera_server").is_dir() {
            return (Some(candidate), false);
        }
    }

    (None, false)
}

fn server_dir_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    let mut push = |path: PathBuf| {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    };

    if let Ok(current) = std::env::current_dir() {
        // Cover launching from the repository root as well as from
        // `target/debug` or a packaged application directory.
        for ancestor in current.ancestors().take(5) {
            push(ancestor.join("Solvera_server"));
        }
        push(current);
    }

    if let Ok(executable) = std::env::current_exe()
        && let Some(directory) = executable.parent()
    {
        for ancestor in directory.ancestors().take(5) {
            push(ancestor.join("Solvera_server"));
        }
    }

    candidates
}

fn venv_python(directory: &Path) -> Option<PathBuf> {
    let candidates = if cfg!(windows) {
        vec![
            directory.join(".venv").join("Scripts").join("python.exe"),
            directory.join("venv").join("Scripts").join("python.exe"),
        ]
    } else {
        vec![
            directory.join(".venv").join("bin").join("python"),
            directory.join(".venv").join("bin").join("python3"),
            directory.join("venv").join("bin").join("python"),
            directory.join("venv").join("bin").join("python3"),
        ]
    };

    candidates.into_iter().find(|path| path.is_file())
}

fn system_pythons() -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![PathBuf::from("python"), PathBuf::from("py")]
    } else {
        vec![PathBuf::from("python3"), PathBuf::from("python")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_token_json_before_trailing_message() {
        let stdout = "{\n  \"user_id\": \"u1\",\n  \"token_id\": \"t1\",\n  \"token\": \"secret-token\"\n}\nSave this token privately. The database stores only its hash.\n";

        assert_eq!(
            parse_output(stdout).unwrap(),
            CreatedUser {
                token: "secret-token".into(),
                user_id: Some("u1".into()),
                token_id: Some("t1".into()),
            }
        );
    }

    #[test]
    fn parses_json_after_leading_log_lines() {
        let stdout = "warming up\n{\"user_id\":\"u2\",\"token\":\"  token-2  \"}\n";
        assert_eq!(parse_output(stdout).unwrap().token, "token-2");
    }

    #[test]
    fn rejects_output_without_token() {
        assert!(parse_output("{\"user_id\":\"u1\"}").is_err());
        assert!(parse_output("no json here").is_err());
    }

    #[test]
    fn validates_user_name() {
        assert!(create_user("").is_err());
        assert!(create_user("   ").is_err());
        assert!(create_user(&"a".repeat(101)).is_err());
    }
}
