use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use slint::SharedString;

use crate::env_file::EnvFile;
use crate::json_util;
use crate::process::{LineFn, ProcessResult, ProcessRunner, ProcessSpec};
use crate::util;
use crate::{ImageStatus, PersonaRow, UserRow, VoiceStatus};

const NOT_DEPLOYED: &str = "尚未部署：请先在部署页创建 .venv，或确认 solvera.py 存在于服务器目录。";

pub struct CliResult<T> {
    pub ok: bool,
    pub value: T,
    pub error: String,
}

impl<T: Default> CliResult<T> {
    fn success(value: T) -> Self {
        Self {
            ok: true,
            value,
            error: String::new(),
        }
    }

    fn failure(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            value: T::default(),
            error: util::sanitize_secrets(error.into()),
        }
    }
}

#[derive(Default)]
pub struct CreatedUser {
    pub user: UserRow,
    pub token: String,
}

#[allow(dead_code)]
#[derive(Default)]
pub struct CheckSummary {
    pub ok: bool,
    pub model_key_configured: bool,
    pub model_provider: String,
    pub image_provider: String,
    pub image_device: String,
    pub image_dtype: String,
    pub voice_provider: String,
    pub voice_asr_device: String,
    pub voice_tts_device: String,
    pub voice_reference_enabled: bool,
    pub server_host: String,
    pub server_port: String,
    pub env_file: String,
    pub database: String,
    pub data_dir: String,
    pub raw_json: String,
    pub error: String,
}

struct TemporaryTextFile(PathBuf);

impl Drop for TemporaryTextFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct SolveraCli {
    root: Mutex<PathBuf>,
    process: Arc<ProcessRunner>,
}

pub(crate) fn command_error(result: &ProcessResult) -> String {
    if !result.started {
        return util::sanitize_secrets(if result.err.is_empty() {
            "无法启动 solvera.py".to_string()
        } else {
            result.err.clone()
        });
    }
    if result.timed_out {
        return "solvera.py 命令超时".to_string();
    }
    let mut detail = util::last_non_empty_line(&result.err);
    if detail.is_empty() {
        detail = util::last_non_empty_line(&result.out);
    }
    if detail.is_empty() {
        detail = format!("命令退出码 {}", result.exit_code);
    }
    util::sanitize_secrets(detail)
}

fn parse_output(result: &ProcessResult) -> Result<Value, String> {
    if !result.started {
        return Err(command_error(result));
    }
    if result.exit_code != 0 {
        return Err(command_error(result));
    }
    json_util::parse_first(&result.out)
        .ok_or_else(|| "无法解析 solvera.py 的 JSON 输出：输出中没有 JSON 对象或数组".to_string())
}

fn env_value(env: &BTreeMap<String, String>, key: &str, fallback: &str) -> String {
    match env.get(key) {
        Some(value) if !value.is_empty() => value.clone(),
        _ => fallback.to_string(),
    }
}

fn status_string(
    root: &Value,
    env: &BTreeMap<String, String>,
    keys: &[&str],
    env_key: &str,
    fallback: &str,
) -> String {
    let value = json_util::field_any_string(root, keys);
    if value.is_empty() {
        env_value(env, env_key, fallback)
    } else {
        value
    }
}

fn status_bool(
    root: &Value,
    env: &BTreeMap<String, String>,
    keys: &[&str],
    env_key: &str,
    fallback: bool,
) -> bool {
    if json_util::find_any(root, keys).is_some() {
        return json_util::field_any_bool(root, keys, fallback);
    }
    let text = env_value(env, env_key, "").trim().to_ascii_lowercase();
    if text.is_empty() {
        return fallback;
    }
    matches!(text.as_str(), "1" | "true" | "yes" | "on")
}

fn command_ok(result: &ProcessResult) -> CliResult<bool> {
    if !result.started {
        return CliResult::failure(command_error(result));
    }
    if result.cancelled {
        return CliResult::failure("已取消");
    }
    if result.exit_code != 0 {
        return CliResult::failure(command_error(result));
    }
    CliResult::success(true)
}

fn format_time_field(object: &Value, keys: &[&str]) -> String {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        match value {
            Value::Number(number) => {
                if let Some(epoch) = number.as_i64() {
                    return util::format_epoch_local(epoch);
                }
            }
            Value::String(text) => {
                if text.len() >= 10 && text.bytes().all(|ch| ch.is_ascii_digit()) {
                    return match text.parse::<i64>() {
                        Ok(epoch) => util::format_epoch_local(epoch),
                        Err(_) => text.clone(),
                    };
                }
                return text.clone();
            }
            _ => {}
        }
    }
    String::new()
}

impl SolveraCli {
    pub fn new(root: PathBuf, process: Arc<ProcessRunner>) -> Self {
        Self {
            root: Mutex::new(root),
            process,
        }
    }

    pub fn configure(&self, root: PathBuf) {
        *self.root.lock().unwrap_or_else(|error| error.into_inner()) = root;
    }

    pub fn root(&self) -> PathBuf {
        self.root
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn core_python(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.root().join(".venv").join("Scripts").join("python.exe")
        }
        #[cfg(not(windows))]
        {
            self.root().join(".venv").join("bin").join("python")
        }
    }

    pub fn ready(&self) -> bool {
        let root = self.root();
        !root.as_os_str().is_empty()
            && root.join("solvera.py").is_file()
            && self.core_python().is_file()
    }

    pub fn run(&self, args: &[&str], cancel: Option<Arc<AtomicBool>>) -> ProcessResult {
        self.run_with(args, cancel, None, Some(Duration::from_secs(120)))
    }

    /// 下载等长任务使用：逐行回调、显式超时（None 表示不超时，靠取消）。
    pub fn run_streaming(
        &self,
        args: &[&str],
        cancel: Option<Arc<AtomicBool>>,
        on_line: Option<LineFn>,
        timeout: Option<Duration>,
    ) -> ProcessResult {
        self.run_with(args, cancel, on_line, timeout)
    }

    fn run_with(
        &self,
        args: &[&str],
        cancel: Option<Arc<AtomicBool>>,
        on_line: Option<LineFn>,
        timeout: Option<Duration>,
    ) -> ProcessResult {
        let mut result = ProcessResult::default();
        if !self.ready() {
            result.started = false;
            result.err = NOT_DEPLOYED.to_string();
            return result;
        }
        let root = self.root();
        let split_carriage_returns = on_line.is_some();
        let mut env = vec![(
            "VIRTUAL_ENV".to_string(),
            util::to_utf8(&root.join(".venv")),
        )];
        if on_line.is_some() {
            // 下载命令的 stderr 是管道，非 TTY 时 tqdm 会默认关闭进度条。
            env.push(("TQDM_POSITION".to_string(), "-1".to_string()));
            env.push(("HF_HUB_DISABLE_PROGRESS_BARS".to_string(), "0".to_string()));
        }
        let mut spec = ProcessSpec {
            program: self.core_python(),
            args: Vec::with_capacity(args.len() + 1),
            cwd: Some(root.clone()),
            env,
            merge_stderr: false,
            timeout,
            split_carriage_returns,
        };
        spec.args.push(util::to_utf8(&root.join("solvera.py")));
        spec.args
            .extend(args.iter().map(|value| (*value).to_string()));
        self.process.run(&spec, on_line, cancel, None)
    }

    #[allow(dead_code)]
    pub fn json(&self, args: &[&str], cancel: Option<Arc<AtomicBool>>) -> CliResult<String> {
        let result = self.run(args, cancel);
        match parse_output(&result) {
            Ok(value) => CliResult::success(value.to_string()),
            Err(error) => CliResult::failure(error),
        }
    }

    pub fn create_user(
        &self,
        name: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CliResult<CreatedUser> {
        if name.is_empty() {
            return CliResult::failure("账号名不能为空");
        }
        let result = self.run(&["create-user", name], cancel);
        let parsed = match parse_output(&result) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return CliResult::failure("create-user 输出不是 JSON 对象"),
            Err(error) => {
                return CliResult::failure(if error.is_empty() {
                    "create-user 输出不是 JSON 对象"
                } else {
                    &error
                });
            }
        };

        let token = json_util::field_any_string(&parsed, &["token"]);
        if token.is_empty() {
            return CliResult::failure("create-user 没有返回 token");
        }

        let mut id = json_util::field_any_string(&parsed, &["id", "user_id"]);
        if id.is_empty() {
            id = json_util::field_any_string(&parsed, &["user_id"]);
        }
        let mut user_name = json_util::field_any_string(&parsed, &["name"]);
        if user_name.is_empty() {
            user_name = name.to_string();
        }
        let created = format_time_field(&parsed, &["created_at", "created", "created_at_epoch"]);

        CliResult::success(CreatedUser {
            user: UserRow {
                id: SharedString::from(id),
                name: SharedString::from(user_name),
                created: SharedString::from(created),
            },
            token,
        })
    }

    pub fn list_users(&self, cancel: Option<Arc<AtomicBool>>) -> CliResult<Vec<UserRow>> {
        let result = self.run(&["list-users"], cancel);
        let parsed = match parse_output(&result) {
            Ok(value) => value,
            Err(error) => return CliResult::failure(error),
        };
        let array = if parsed.is_array() {
            parsed.as_array()
        } else {
            parsed.get("users").and_then(Value::as_array)
        };
        let Some(array) = array else {
            return CliResult::failure("list-users 输出不是数组");
        };

        let mut users = Vec::with_capacity(array.len());
        for item in array {
            if !item.is_object() {
                continue;
            }
            let id = json_util::field_string(item, "id");
            if id.is_empty() {
                continue;
            }
            users.push(UserRow {
                id: SharedString::from(id),
                name: SharedString::from(json_util::field_string(item, "name")),
                created: SharedString::from(format_time_field(
                    item,
                    &["created_at", "created", "created_at_epoch"],
                )),
            });
        }
        CliResult::success(users)
    }

    pub fn list_personas(
        &self,
        user: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CliResult<Vec<PersonaRow>> {
        if user.is_empty() {
            return CliResult::failure("未选择账号");
        }
        let result = self.run(&["list-personas", user], cancel);
        let parsed = match parse_output(&result) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return CliResult::failure("list-personas 输出不是 JSON 对象"),
            Err(error) => {
                return CliResult::failure(if error.is_empty() {
                    "list-personas 输出不是 JSON 对象"
                } else {
                    &error
                });
            }
        };
        let Some(personas) = parsed.get("personas").and_then(Value::as_array) else {
            return CliResult::failure("list-personas 缺少 personas 数组");
        };

        let mut rows = Vec::with_capacity(personas.len());
        for item in personas {
            if !item.is_object() {
                continue;
            }
            let mut user_id = json_util::field_string(item, "user_id");
            if user_id.is_empty() {
                user_id = user.to_string();
            }
            let revision = item.get("revision").and_then(Value::as_i64).unwrap_or(1) as i32;
            rows.push(PersonaRow {
                id: SharedString::from(json_util::field_string(item, "id")),
                user_id: SharedString::from(user_id),
                name: SharedString::from(json_util::field_string(item, "name")),
                revision,
                updated: SharedString::from(format_time_field(
                    item,
                    &["updated_at", "updated", "updated_at_epoch"],
                )),
            });
        }
        CliResult::success(rows)
    }

    pub fn create_persona(
        &self,
        user: &str,
        name: &str,
        core: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CliResult<PersonaRow> {
        let trimmed_user = util::trim(user);
        let trimmed_name = util::trim(name);
        if trimmed_user.is_empty() {
            return CliResult::failure("未选择账号");
        }
        if trimmed_name.is_empty() {
            return CliResult::failure("角色名不能为空");
        }

        let mut args: Vec<String> = vec![
            "create-persona".to_string(),
            trimmed_user.clone(),
            trimmed_name.clone(),
        ];
        let mut temporary: Option<TemporaryTextFile> = None;
        if !core.is_empty() {
            if core.len() > 4000 {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|value| value.as_nanos())
                    .unwrap_or(0);
                let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let path =
                    std::env::temp_dir().join(format!("solvera-persona-{stamp}-{counter}.txt"));
                if let Err(error) = std::fs::write(&path, core) {
                    return CliResult::failure(format!("无法写入临时角色设定文件：{error}"));
                }
                args.push("--core-file".to_string());
                args.push(util::to_utf8(&path));
                temporary = Some(TemporaryTextFile(path));
            } else {
                args.push("--core".to_string());
                args.push(core.to_string());
            }
        }

        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = self.run(&refs, cancel);
        drop(temporary);
        let parsed = match parse_output(&result) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return CliResult::failure("create-persona 输出不是 JSON 对象"),
            Err(error) => {
                return CliResult::failure(if error.is_empty() {
                    "create-persona 输出不是 JSON 对象"
                } else {
                    &error
                });
            }
        };

        let object = parsed
            .get("persona")
            .filter(|value| value.is_object())
            .unwrap_or(&parsed);
        let result_user = json_util::field_any_string(object, &["user_id", "user"]);
        let result_name = json_util::field_any_string(object, &["name"]);
        let revision = json_util::find_any(object, &["revision", "version"])
            .and_then(Value::as_i64)
            .unwrap_or(1) as i32;
        CliResult::success(PersonaRow {
            id: SharedString::from(json_util::field_any_string(object, &["id", "persona_id"])),
            user_id: SharedString::from(if result_user.is_empty() {
                trimmed_user
            } else {
                result_user
            }),
            name: SharedString::from(if result_name.is_empty() {
                trimmed_name
            } else {
                result_name
            }),
            revision,
            updated: SharedString::from(format_time_field(
                object,
                &["updated_at", "updated", "updated_at_epoch"],
            )),
        })
    }

    pub fn image_status(&self, cancel: Option<Arc<AtomicBool>>) -> CliResult<ImageStatus> {
        let result = self.run(&["image", "status"], cancel);
        let parsed = match parse_output(&result) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return CliResult::failure("image status 输出不是 JSON 对象"),
            Err(error) => {
                return CliResult::failure(if error.is_empty() {
                    "image status 输出不是 JSON 对象"
                } else {
                    &error
                });
            }
        };
        let env = EnvFile::read(&self.root().join(".env"));
        CliResult::success(ImageStatus {
            provider: SharedString::from(util::to_lower(&status_string(
                &parsed,
                &env,
                &["provider", "image_provider"],
                "IMAGE_PROVIDER",
                "disabled",
            ))),
            device: SharedString::from(util::to_lower(&status_string(
                &parsed,
                &env,
                &["device", "image_device"],
                "IMAGE_DEVICE",
                "cpu",
            ))),
            dtype: SharedString::from(util::to_lower(&status_string(
                &parsed,
                &env,
                &["dtype", "image_dtype"],
                "IMAGE_DTYPE",
                "bf16",
            ))),
            timeout: SharedString::from(status_string(
                &parsed,
                &env,
                &[
                    "timeout",
                    "image_timeout",
                    "timeout_seconds",
                    "image_timeout_seconds",
                ],
                "IMAGE_TIMEOUT_SECONDS",
                "",
            )),
            model_path: SharedString::from(status_string(
                &parsed,
                &env,
                &["model_path", "image_model_path"],
                "IMAGE_MODEL_PATH",
                "",
            )),
            python: SharedString::from(status_string(
                &parsed,
                &env,
                &["python", "image_python_executable", "python_executable"],
                "IMAGE_PYTHON_EXECUTABLE",
                "",
            )),
        })
    }

    pub fn image_apply(
        &self,
        provider: &str,
        device: &str,
        dtype: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CliResult<bool> {
        if provider == "disabled" {
            return self.image_disable(cancel);
        }
        if !matches!(provider, "flux" | "mock") {
            return CliResult::failure("图像 provider 必须是 flux、mock 或 disabled");
        }
        if !matches!(device, "cpu" | "cuda") {
            return CliResult::failure("图像设备必须是 cpu 或 cuda");
        }
        if !matches!(dtype, "bf16" | "fp16" | "fp32") {
            return CliResult::failure("图像精度必须是 bf16、fp16 或 fp32");
        }
        if provider == "flux" && device == "cpu" && dtype == "fp16" {
            return CliResult::failure("纯 CPU FLUX 不支持 FP16，请选择 BF16 或 FP32");
        }
        let mut args = vec!["image", "on", "--provider", provider];
        if !device.is_empty() {
            args.push("--device");
            args.push(device);
        }
        if !dtype.is_empty() {
            args.push("--dtype");
            args.push(dtype);
        }
        command_ok(&self.run(&args, cancel))
    }

    pub fn image_disable(&self, cancel: Option<Arc<AtomicBool>>) -> CliResult<bool> {
        command_ok(&self.run(&["image", "off"], cancel))
    }

    pub fn voice_status(&self, cancel: Option<Arc<AtomicBool>>) -> CliResult<VoiceStatus> {
        let result = self.run(&["voice", "status"], cancel);
        let parsed = match parse_output(&result) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return CliResult::failure("voice status 输出不是 JSON 对象"),
            Err(error) => {
                return CliResult::failure(if error.is_empty() {
                    "voice status 输出不是 JSON 对象"
                } else {
                    &error
                });
            }
        };
        let env = EnvFile::read(&self.root().join(".env"));
        CliResult::success(VoiceStatus {
            provider: SharedString::from(util::to_lower(&status_string(
                &parsed,
                &env,
                &["provider", "voice_provider"],
                "VOICE_PROVIDER",
                "disabled",
            ))),
            asr_device: SharedString::from(util::to_lower(&status_string(
                &parsed,
                &env,
                &["asr_device", "voice_asr_device"],
                "VOICE_ASR_DEVICE",
                "cpu",
            ))),
            tts_device: SharedString::from(util::to_lower(&status_string(
                &parsed,
                &env,
                &["tts_device", "voice_tts_device"],
                "VOICE_TTS_DEVICE",
                "cpu",
            ))),
            reference_enabled: status_bool(
                &parsed,
                &env,
                &["reference_enabled", "voice_reference_enabled"],
                "VOICE_REFERENCE_ENABLED",
                false,
            ),
            timeout: SharedString::from(status_string(
                &parsed,
                &env,
                &[
                    "timeout",
                    "voice_timeout",
                    "timeout_seconds",
                    "voice_timeout_seconds",
                ],
                "VOICE_TIMEOUT_SECONDS",
                "",
            )),
            python: SharedString::from(status_string(
                &parsed,
                &env,
                &["python", "voice_python_executable", "python_executable"],
                "VOICE_PYTHON_EXECUTABLE",
                "",
            )),
        })
    }

    pub fn voice_apply(
        &self,
        provider: &str,
        asr_device: &str,
        tts_device: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CliResult<bool> {
        if provider == "disabled" {
            return self.voice_disable(cancel);
        }
        if !matches!(provider, "local" | "mock") {
            return CliResult::failure("语音 provider 必须是 local、mock 或 disabled");
        }
        if !matches!(asr_device, "cpu" | "cuda") {
            return CliResult::failure("ASR 设备必须是 cpu 或 cuda");
        }
        if !matches!(tts_device, "cpu" | "cuda") {
            return CliResult::failure("TTS 设备必须是 cpu 或 cuda");
        }
        command_ok(&self.run(
            &[
                "voice",
                "on",
                "--provider",
                provider,
                "--asr-device",
                asr_device,
                "--tts-device",
                tts_device,
            ],
            cancel,
        ))
    }

    pub fn voice_disable(&self, cancel: Option<Arc<AtomicBool>>) -> CliResult<bool> {
        command_ok(&self.run(&["voice", "off"], cancel))
    }

    pub fn voice_reference(
        &self,
        enabled: bool,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CliResult<bool> {
        command_ok(&self.run(
            &["voice", "reference", if enabled { "on" } else { "off" }],
            cancel,
        ))
    }

    pub fn check(&self, cancel: Option<Arc<AtomicBool>>) -> CliResult<CheckSummary> {
        let result = self.run(&["check"], cancel);
        let parsed = match parse_output(&result) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return CliResult::failure("check 输出不是 JSON 对象"),
            Err(error) => {
                return CliResult::failure(if error.is_empty() {
                    "check 输出不是 JSON 对象"
                } else {
                    &error
                });
            }
        };

        let mut summary = CheckSummary {
            ok: json_util::field_any_bool(&parsed, &["ok"], true),
            raw_json: result.out.clone(),
            model_key_configured: json_util::field_any_bool(
                &parsed,
                &["model_key_configured"],
                false,
            ),
            model_provider: util::to_lower(&json_util::field_any_string(
                &parsed,
                &["model_provider"],
            )),
            image_provider: util::to_lower(&json_util::field_any_string(
                &parsed,
                &["image_provider"],
            )),
            image_device: util::to_lower(&json_util::field_any_string(&parsed, &["image_device"])),
            image_dtype: util::to_lower(&json_util::field_any_string(&parsed, &["image_dtype"])),
            voice_provider: util::to_lower(&json_util::field_any_string(
                &parsed,
                &["voice_provider"],
            )),
            voice_asr_device: util::to_lower(&json_util::field_any_string(
                &parsed,
                &["voice_asr_device"],
            )),
            voice_tts_device: util::to_lower(&json_util::field_any_string(
                &parsed,
                &["voice_tts_device"],
            )),
            voice_reference_enabled: json_util::field_any_bool(
                &parsed,
                &["voice_reference_enabled"],
                false,
            ),
            server_host: json_util::field_any_string(&parsed, &["server_host"]),
            server_port: json_util::field_any_string(&parsed, &["server_port"]),
            env_file: json_util::field_any_string(&parsed, &["env_file"]),
            database: json_util::field_any_string(&parsed, &["database"]),
            data_dir: json_util::field_any_string(&parsed, &["data_dir"]),
            ..CheckSummary::default()
        };
        if summary.data_dir.is_empty() {
            summary.data_dir = json_util::field_any_string(&parsed, &["agent_data_dir"]);
        }
        if !summary.ok {
            summary.error = json_util::field_any_string(&parsed, &["error"]);
        }
        if summary.ok {
            CliResult::success(summary)
        } else {
            let error = if summary.error.is_empty() {
                "solvera.py check 未通过".to_string()
            } else {
                summary.error.clone()
            };
            CliResult {
                ok: false,
                value: summary,
                error: util::sanitize_secrets(error),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (PathBuf, Arc<ProcessRunner>) {
        let root = std::env::temp_dir().join(format!(
            "solvera-cli-test-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".venv").join("bin")).unwrap();

        let solvera = r#"import json, sys
args = sys.argv[1:]
if args[:1] == ["create-user"]:
    print(json.dumps({"id": "u1", "name": args[1], "token": "svr_secret", "created_at": 1700000000}))
elif args[:1] == ["list-users"]:
    print(json.dumps([{"id": "u1", "name": "alice", "created_at": 1700000000}]))
elif args[:1] == ["list-personas"]:
    print(json.dumps({"user": args[1], "personas": [{"id": "p1", "user_id": "u1", "name": "default", "revision": 2}]}))
elif args[:2] == ["image", "status"]:
    print(json.dumps({"status": {"provider": "FLUX", "device": "CPU", "dtype": "BF16"}}))
elif args[:2] == ["voice", "status"]:
    print(json.dumps({"provider": "LOCAL", "asr_device": "CPU", "tts_device": "CPU", "reference_enabled": True}))
elif args[:1] == ["check"]:
    print(json.dumps({"ok": True, "model_provider": "openai", "model_key_configured": False, "server_host": "127.0.0.1", "server_port": "8000", "data_dir": "/tmp/data"}))
elif args[:1] == ["download-image-model"]:
    for pct in (5, 42, 100):
        sys.stderr.write(f"Fetching files: {pct}%|##        |\\r")
        sys.stderr.flush()
    print(json.dumps({"status": "downloaded", "repo": "black-forest-labs/FLUX.2-klein-4B"}))
else:
    print(json.dumps({"ok": True}))
"#;
        let mut file = std::fs::File::create(root.join("solvera.py")).unwrap();
        file.write_all(solvera.as_bytes()).unwrap();
        drop(file);

        let python = root.join(".venv").join("bin").join("python");
        std::fs::write(&python, "#!/bin/sh\nexec python3 \"$@\"\n").unwrap();
        let mut permissions = std::fs::metadata(&python).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&python, permissions).unwrap();

        (root, Arc::new(ProcessRunner::new()))
    }

    #[test]
    fn parses_cli_json_and_secret_bearing_output() {
        let (root, process) = fixture();
        let cli = SolveraCli::new(root.clone(), process);
        assert!(cli.ready());

        let created = cli.create_user("alice", None);
        assert!(created.ok, "{}", created.error);
        assert_eq!(created.value.user.id, "u1");
        assert_eq!(created.value.user.name, "alice");
        assert_eq!(created.value.token, "svr_secret");
        assert!(!created.value.user.created.is_empty());

        let users = cli.list_users(None);
        assert!(users.ok);
        assert_eq!(users.value.len(), 1);
        assert_eq!(users.value[0].name, "alice");

        let personas = cli.list_personas("u1", None);
        assert!(personas.ok);
        assert_eq!(personas.value[0].revision, 2);

        let image = cli.image_status(None);
        assert!(image.ok, "{}", image.error);
        assert_eq!(image.value.provider, "flux");
        assert_eq!(image.value.device, "cpu");
        assert_eq!(image.value.dtype, "bf16");

        let voice = cli.voice_status(None);
        assert!(voice.ok);
        assert_eq!(voice.value.provider, "local");
        assert!(voice.value.reference_enabled);

        let check = cli.check(None);
        assert!(check.ok);
        assert_eq!(check.value.model_provider, "openai");
        assert_eq!(check.value.data_dir, "/tmp/data");

        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let collected = lines.clone();
        let on_line: LineFn = Arc::new(move |line: &str, _is_stderr: bool| {
            collected
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(line.to_string());
        });
        let download = cli.run_streaming(&["download-image-model"], None, Some(on_line), None);
        assert!(download.started);
        assert_eq!(download.exit_code, 0);
        let seen = lines.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("42%")));
        assert!(seen.iter().any(|line| line.contains("100%")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "requires network and python3; run with --ignored"]
    fn streams_real_huggingface_progress() {
        let root =
            std::env::temp_dir().join(format!("solvera-hf-stream-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".venv").join("bin")).unwrap();
        let python = root.join(".venv").join("bin").join("python");
        std::fs::write(&python, "#!/bin/sh\nexec python3 \"$@\"\n").unwrap();
        let mut permissions = std::fs::metadata(&python).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&python, permissions).unwrap();

        let solvera = r#"import json, os, sys
from huggingface_hub import snapshot_download
base = os.path.dirname(os.path.abspath(__file__))
snapshot_download(
    repo_id="hf-internal-testing/tiny-random-bert",
    local_dir=os.path.join(base, "download"),
)
print(json.dumps({"status": "downloaded"}))
"#;
        std::fs::write(root.join("solvera.py"), solvera).unwrap();

        let cli = SolveraCli::new(root.clone(), Arc::new(ProcessRunner::new()));
        assert!(cli.ready());
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let collected = lines.clone();
        let on_line: LineFn = Arc::new(move |line: &str, _is_stderr: bool| {
            collected
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(line.to_string());
        });
        let result = cli.run_streaming(&["download-image-model"], None, Some(on_line), None);
        assert!(result.started);
        assert_eq!(result.exit_code, 0, "stderr: {}", result.err);
        let seen = lines.lock().unwrap_or_else(|error| error.into_inner());
        assert!(
            seen.iter().any(|line| line.contains('%')),
            "no tqdm progress line captured: {:?}",
            *seen
        );
        drop(seen);
        let _ = std::fs::remove_dir_all(&root);
    }
}
