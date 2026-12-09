use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::cli::SolveraCli;
use crate::env_file::EnvFile;
use crate::net;
use crate::process::{ProcessRunner, ProcessSpec};
use crate::server::ServerService;
use crate::ui_sink::UiSink;
use crate::util;
use crate::{AppState, DeployRequest, DeployStep};

const STEP_KEYS: [&str; 7] = [
    "env", "venv", "deps", "optional", "envfile", "verify", "serve",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepOutcome {
    Done,
    Skipped,
    Failed,
}

type DoneFn = Arc<dyn Fn(bool) + Send + Sync>;

pub struct DeployService {
    cli: Arc<SolveraCli>,
    process: Arc<ProcessRunner>,
    ui: Arc<UiSink>,
    server: Arc<ServerService>,
    worker: Mutex<Option<JoinHandle<()>>>,
    auxiliary_worker: Mutex<Option<JoinHandle<()>>>,
    steps: Mutex<Vec<DeployStep>>,
    selected_components: Mutex<Vec<String>>,
    completed_steps: AtomicI32,
    started_at: Mutex<Option<Instant>>,
    current_step: Mutex<String>,
    cancel_requested: Arc<AtomicBool>,
    running: AtomicBool,
    verifying: AtomicBool,
    on_finished: Mutex<Option<DoneFn>>,
}

fn read_text(file: &Path) -> Option<String> {
    fs::read(file)
        .ok()
        .map(|value| String::from_utf8_lossy(&value).into_owned())
}

fn quoted_value_after(text: &str, key: &str) -> String {
    let Some(key_position) = text.find(key) else {
        return String::new();
    };
    let rest = &text[key_position + key.len()..];
    let Some(equals_offset) = rest.find('=') else {
        return String::new();
    };
    let after_equals = &rest[equals_offset + 1..];
    let Some(quote_offset) = after_equals.find(['"', '\'']) else {
        return String::new();
    };
    let delimiter = after_equals.as_bytes()[quote_offset];
    let value_start = quote_offset + 1;
    let Some(end_offset) = after_equals[value_start..].find(delimiter as char) else {
        return String::new();
    };
    after_equals[value_start..value_start + end_offset].to_string()
}

fn normalize_version(mut version: String) -> String {
    version = util::trim(&version);
    if version
        .chars()
        .next()
        .map(|ch| ch.is_ascii_digit())
        .unwrap_or(false)
    {
        version.insert(0, 'v');
    }
    version
}

fn first_existing(root: &Path, names: &[Option<&str>]) -> String {
    for name in names.iter().flatten() {
        if root.join(name).is_file() {
            return (*name).to_string();
        }
    }
    String::new()
}

fn has_key(values: &BTreeMap<String, String>, key: &str) -> bool {
    values
        .get(key)
        .map(|value| !value.is_empty())
        .unwrap_or(false)
}

fn put_default(
    values: &mut BTreeMap<String, String>,
    existing: &BTreeMap<String, String>,
    key: &str,
    value: &str,
) {
    if !has_key(existing, key) {
        values.insert(key.to_string(), value.to_string());
    }
}

impl DeployService {
    pub fn new(
        cli: Arc<SolveraCli>,
        process: Arc<ProcessRunner>,
        ui: Arc<UiSink>,
        server: Arc<ServerService>,
    ) -> Self {
        Self {
            cli,
            process,
            ui,
            server,
            worker: Mutex::new(None),
            auxiliary_worker: Mutex::new(None),
            steps: Mutex::new(Vec::new()),
            selected_components: Mutex::new(Vec::new()),
            completed_steps: AtomicI32::new(0),
            started_at: Mutex::new(None),
            current_step: Mutex::new(String::new()),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            running: AtomicBool::new(false),
            verifying: AtomicBool::new(false),
            on_finished: Mutex::new(None),
        }
    }

    pub fn set_on_finished(&self, callback: DoneFn) {
        *self
            .on_finished
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(callback);
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn start(self: &Arc<Self>, request: DeployRequest) {
        if self.running.swap(true, Ordering::SeqCst) {
            self.ui
                .show_notice("warn", "部署已在进行", "请等待当前部署结束，或先取消。");
            return;
        }

        if let Err(error) = self.validate(&request) {
            self.running.store(false, Ordering::SeqCst);
            let message = error;
            self.ui.post({
                let message = message.clone();
                move |ui| {
                    ui.global::<AppState>()
                        .set_deploy_error(SharedString::from(message));
                }
            });
            self.ui.show_notice("error", "无法开始部署", &message);
            self.ui.append_log("DEPLOY", "ERR", &message);
            return;
        }

        self.cancel_requested.store(false, Ordering::SeqCst);
        self.completed_steps.store(0, Ordering::SeqCst);
        *self
            .current_step
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = String::new();
        *self
            .started_at
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Instant::now());
        {
            let mut components = self
                .selected_components
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            components.clear();
            if request.install_memory {
                components.push("memory".to_string());
            }
            if request.install_image {
                components.push("image".to_string());
            }
            if request.install_voice {
                components.push("voice".to_string());
            }
        }
        *self.steps.lock().unwrap_or_else(|error| error.into_inner()) = self.make_steps();

        self.ui.post(|ui| {
            let state = ui.global::<AppState>();
            state.set_deploy_running(true);
            state.set_deploy_progress(0.0);
            state.set_deploy_progress_known(true);
            state.set_deploy_current_step(SharedString::from(""));
            state.set_deploy_elapsed(SharedString::from(""));
            state.set_deploy_error(SharedString::from(""));
        });
        self.publish_steps();

        self.join_worker();
        let this = self.clone();
        let handle = std::thread::spawn(move || this.run(request));
        *self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handle);
    }

    pub fn cancel(&self) {
        if !self.running.load(Ordering::SeqCst) && !self.verifying.load(Ordering::SeqCst) {
            return;
        }
        self.cancel_requested.store(true, Ordering::SeqCst);
        self.ui.append_log("DEPLOY", "WARN", "正在取消部署……");
    }

    pub fn verify(self: &Arc<Self>) {
        if self.running.load(Ordering::SeqCst) {
            self.ui
                .show_notice("warn", "部署正在进行", "请等待部署结束后再验证。");
            return;
        }
        if self.verifying.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let mut worker = self
                .auxiliary_worker
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(handle) = worker.take() {
                drop(worker);
                let _ = handle.join();
            }
        }

        let this = self.clone();
        let handle = std::thread::spawn(move || this.run_verify());
        *self
            .auxiliary_worker
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handle);
    }

    fn run_verify(&self) {
        let root = self.cli.root();
        self.ui.append_log("DEPLOY", "INFO", "开始验证部署");

        let solvera = root.join("solvera.py").is_file();
        let venv = self.venv_python().is_file();
        let env_file = root.join(".env").is_file();
        let manifest = self.read_manifest();
        let (manifest_ok, manifest_version) = match &manifest {
            Ok(Some(value)) => (true, value.clone()),
            Err(_) => (false, String::new()),
            Ok(None) => (false, String::new()),
        };
        if !solvera || !venv || !env_file || !manifest_ok {
            let message = if !solvera {
                "缺少 solvera.py，请检查服务器目录。"
            } else if !venv {
                "缺少 .venv 解释器，请先完成部署。"
            } else if !env_file {
                "缺少 .env，请先完成部署或在配置页保存。"
            } else {
                "缺少有效的 .solvera-console.json，请重新执行部署。"
            }
            .to_string();
            self.ui.post({
                let message = message.clone();
                move |ui| {
                    let state = ui.global::<AppState>();
                    state.set_deployed(false);
                    state.set_deploy_version(SharedString::from(""));
                    state.set_deploy_error(SharedString::from(message));
                }
            });
            self.ui.append_log("DEPLOY", "ERR", &message);
            self.verifying.store(false, Ordering::SeqCst);
            return;
        }

        let result = self.cli.check(Some(self.cancel_requested.clone()));
        let mut version = self.read_server_version();
        if version.is_empty() {
            version = manifest_version;
        }
        if !result.ok {
            let message = if result.error.is_empty() {
                "solvera.py check 未通过".to_string()
            } else {
                result.error.clone()
            };
            let last_check = format!("{} · check", util::now_local_datetime());
            self.ui.post({
                let message = message.clone();
                move |ui| {
                    let state = ui.global::<AppState>();
                    state.set_deploy_error(SharedString::from(message));
                    state.set_last_check(SharedString::from(last_check));
                }
            });
            self.ui.append_log("DEPLOY", "ERR", &message);
        } else {
            let last_check = format!("{} · check", util::now_local_datetime());
            let provider = result.value.model_provider.clone();
            let data_dir = result.value.data_dir.clone();
            let version_ui = version.clone();
            let last_check_ui = last_check.clone();
            self.ui.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_deployed(true);
                state.set_deploy_version(SharedString::from(version_ui));
                state.set_deploy_error(SharedString::from(""));
                state.set_last_check(SharedString::from(last_check_ui));
                if !provider.is_empty() {
                    state.set_model_provider(SharedString::from(provider));
                }
                if !data_dir.is_empty() {
                    state.set_data_dir(SharedString::from(data_dir));
                }
            });
            self.ui.append_log("DEPLOY", "OK", "部署验证通过");
            if result.value.model_provider == "openai" && !result.value.model_key_configured {
                self.ui
                    .append_log("DEPLOY", "WARN", "MODEL_PROVIDER=openai 但尚未配置 API Key");
            }
        }
        self.verifying.store(false, Ordering::SeqCst);
    }

    pub fn refresh(&self) {
        let root = self.cli.root();
        let solvera = root.join("solvera.py").is_file();
        let uv = self.uv_path();
        let uv_present = util::is_executable_file(&uv);
        let manifest = self.read_manifest();
        let (manifest_ok, manifest_version) = match &manifest {
            Ok(Some(value)) => (true, value.clone()),
            Err(_) => (false, String::new()),
            Ok(None) => (false, String::new()),
        };
        let mut version = self.read_server_version();
        if version.is_empty() {
            version = manifest_version;
        }

        let env = EnvFile::read(&root.join(".env"));
        let host = env.get("SERVER_HOST").cloned().unwrap_or_default();
        let port = env.get("SERVER_PORT").cloned().unwrap_or_default();
        let provider = env.get("MODEL_PROVIDER").cloned().unwrap_or_default();
        let base_url = env.get("LLM_BASE_URL").cloned().unwrap_or_default();
        let model = env.get("LLM_MODEL").cloned().unwrap_or_default();
        let data_dir = env
            .get("AGENT_DATA_DIR")
            .cloned()
            .unwrap_or_else(|| util::to_utf8(&root.join("data")));
        let uv_detail = if uv_present {
            util::to_utf8(&uv)
        } else {
            format!("未找到 {}", util::to_utf8(&root.join("uv")))
        };

        self.ui.post(move |ui| {
            let state = ui.global::<AppState>();
            state.set_server_dir_present(solvera);
            state.set_deploy_uv_present(uv_present);
            state.set_deploy_uv_detail(SharedString::from(uv_detail));
            state.set_deployed(manifest_ok);
            state.set_deploy_version(SharedString::from(if manifest_ok {
                version
            } else {
                String::new()
            }));
            if !host.is_empty() {
                state.set_deploy_host(SharedString::from(host));
            }
            if !port.is_empty() {
                state.set_deploy_port(SharedString::from(port));
            }
            if !provider.is_empty() {
                state.set_deploy_model_provider(SharedString::from(provider.clone()));
            }
            if !base_url.is_empty() {
                state.set_deploy_llm_base_url(SharedString::from(base_url));
            }
            if !model.is_empty() {
                state.set_deploy_llm_model(SharedString::from(model));
            }
            state.set_data_dir(SharedString::from(data_dir));
            if !provider.is_empty() {
                state.set_model_provider(SharedString::from(provider));
            }
        });
    }

    fn join_worker(&self) {
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }

    fn run(self: Arc<Self>, request: DeployRequest) {
        let ticker_done = Arc::new(AtomicBool::new(false));
        let ticker = {
            let this = self.clone();
            let done = ticker_done.clone();
            std::thread::spawn(move || {
                while !done.load(Ordering::SeqCst) {
                    let elapsed = this.elapsed();
                    let text = format!("已运行 {}", util::format_duration(elapsed));
                    this.ui.post(move |ui| {
                        ui.global::<AppState>()
                            .set_deploy_elapsed(SharedString::from(text));
                    });
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
        };

        let mut ok = false;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if !self.run_step("env", |detail, error| {
                self.step_env(&request, detail, error)
            }) {
                return false;
            }
            if !self.run_step("venv", |detail, error| self.step_venv(detail, error)) {
                return false;
            }
            if !self.run_step("deps", |detail, error| self.step_deps(detail, error)) {
                return false;
            }
            if !self.run_step("optional", |detail, error| {
                self.step_optional(&request, detail, error)
            }) {
                return false;
            }
            if !self.run_step("envfile", |detail, error| {
                self.step_envfile(&request, detail, error)
            }) {
                return false;
            }
            if !self.run_step("verify", |detail, error| self.step_verify(detail, error)) {
                return false;
            }
            if !self.run_step("serve", |detail, error| {
                self.step_serve(&request, detail, error)
            }) {
                return false;
            }
            true
        }));
        match outcome {
            Ok(value) => ok = value,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| {
                        payload
                            .downcast_ref::<&str>()
                            .map(|value| (*value).to_string())
                    })
                    .unwrap_or_else(|| "部署过程中发生未知错误".to_string());
                let current = self
                    .current_step
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone();
                self.fail(&current, &message);
            }
        }

        ticker_done.store(true, Ordering::SeqCst);
        let _ = ticker.join();
        self.finish(ok);
    }

    fn run_step<F>(&self, key: &str, function: F) -> bool
    where
        F: FnOnce(&mut String, &mut String) -> StepOutcome,
    {
        if self.cancel_requested.load(Ordering::SeqCst) {
            self.fail(key, "已取消");
            return false;
        }

        let title = self
            .steps
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .find(|step| step.key == key)
            .map(|step| step.title.to_string())
            .unwrap_or_else(|| key.to_string());

        self.set_step(key, "running", "");
        self.set_current_step(&title);
        self.log("INFO", &format!("开始：{title}"));

        let mut detail = String::new();
        let mut error = String::new();
        let mut outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            function(&mut detail, &mut error)
        })) {
            Ok(value) => value,
            Err(payload) => {
                error = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| {
                        payload
                            .downcast_ref::<&str>()
                            .map(|value| (*value).to_string())
                    })
                    .unwrap_or_else(|| "步骤执行失败".to_string());
                StepOutcome::Failed
            }
        };

        if self.cancel_requested.load(Ordering::SeqCst) {
            outcome = StepOutcome::Failed;
            detail = "已取消".to_string();
            error = "已取消".to_string();
        }

        if outcome == StepOutcome::Failed {
            self.fail(
                key,
                if error.is_empty() {
                    "步骤失败"
                } else {
                    &error
                },
            );
            return false;
        }

        self.completed_steps.fetch_add(1, Ordering::SeqCst);
        self.set_step(
            key,
            if outcome == StepOutcome::Skipped {
                "skipped"
            } else {
                "done"
            },
            &detail,
        );
        self.update_progress();
        self.log(
            "OK",
            &format!(
                "{}{}",
                title,
                if detail.is_empty() {
                    String::new()
                } else {
                    format!("：{detail}")
                }
            ),
        );
        true
    }

    fn set_step(&self, key: &str, state: &str, detail: &str) {
        let snapshot = {
            let mut steps = self.steps.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(step) = steps.iter_mut().find(|step| step.key == key) {
                step.state = SharedString::from(state);
                step.detail = SharedString::from(detail);
            }
            steps.clone()
        };
        self.publish_snapshot(snapshot);
    }

    fn set_current_step(&self, title: &str) {
        *self
            .current_step
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = title.to_string();
        let title = title.to_string();
        self.ui.post(move |ui| {
            ui.global::<AppState>()
                .set_deploy_current_step(SharedString::from(title));
        });
    }

    fn publish_steps(&self) {
        let snapshot = self
            .steps
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        self.publish_snapshot(snapshot);
    }

    fn publish_snapshot(&self, snapshot: Vec<DeployStep>) {
        self.ui.post(move |ui| {
            let model: ModelRc<DeployStep> = ModelRc::new(VecModel::from(snapshot));
            ui.global::<AppState>().set_deploy_steps(model);
        });
    }

    fn update_progress(&self) {
        let completed = self.completed_steps.load(Ordering::SeqCst);
        let progress = (completed as f32 / 7.0).min(1.0);
        self.ui.post(move |ui| {
            let state = ui.global::<AppState>();
            state.set_deploy_progress(progress);
            state.set_deploy_progress_known(true);
        });
    }

    fn log(&self, level: &str, text: &str) {
        self.ui.append_log("DEPLOY", level, text);
    }

    fn fail(&self, step: &str, message: &str) {
        self.set_step(
            step,
            "failed",
            if message == "已取消" {
                "已取消"
            } else {
                message
            },
        );
        let text = if message.is_empty() {
            "部署失败".to_string()
        } else {
            message.to_string()
        };
        self.ui.post({
            let text = text.clone();
            move |ui| {
                let state = ui.global::<AppState>();
                state.set_deploy_error(SharedString::from(text));
                state.set_deploy_progress_known(true);
            }
        });
        let cancelled = message == "已取消";
        self.ui
            .append_log("DEPLOY", if cancelled { "WARN" } else { "ERR" }, &text);
        self.ui.show_notice(
            if cancelled { "info" } else { "error" },
            if cancelled {
                "部署已取消"
            } else {
                "部署失败"
            },
            &text,
        );
    }

    fn finish(&self, ok: bool) {
        self.running.store(false, Ordering::SeqCst);
        let elapsed = self.elapsed();
        let elapsed_text = format!("已运行 {}", util::format_duration(elapsed));
        let completed = self.completed_steps.load(Ordering::SeqCst);
        let progress = if ok {
            1.0
        } else {
            (completed as f32 / 7.0).min(1.0)
        };

        self.ui.post(move |ui| {
            let state = ui.global::<AppState>();
            state.set_deploy_running(false);
            state.set_deploy_progress(progress);
            state.set_deploy_progress_known(true);
            state.set_deploy_elapsed(SharedString::from(elapsed_text));
            if ok {
                state.set_deploy_current_step(SharedString::from("部署完成"));
            }
        });

        if ok {
            self.ui.append_log("DEPLOY", "OK", "部署完成");
            self.ui.show_notice("ok", "部署完成", "服务器环境已就绪。");
        }
        let callback = self
            .on_finished
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(callback) = callback {
            callback(ok);
        }
    }

    fn elapsed(&self) -> i64 {
        self.started_at
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .map(|value| value.elapsed().as_secs() as i64)
            .unwrap_or(0)
    }

    fn step_env(
        &self,
        request: &DeployRequest,
        detail: &mut String,
        error: &mut String,
    ) -> StepOutcome {
        let root = self.cli.root();
        if !root.is_dir() {
            *error = format!("服务器目录不存在：{}", util::to_utf8(&root));
            return StepOutcome::Failed;
        }
        if !root.join("solvera.py").is_file() {
            *error = format!("服务器目录缺少 solvera.py：{}", util::to_utf8(&root));
            return StepOutcome::Failed;
        }
        let uv = self.uv_path();
        if !util::is_executable_file(&uv) {
            *error = format!("缺少可执行的 uv：{}（发布包不完整）", util::to_utf8(&uv));
            return StepOutcome::Failed;
        }
        if !root.join("requirements.txt").is_file() {
            *error = "服务器目录缺少 requirements.txt".to_string();
            return StepOutcome::Failed;
        }
        if !root.join(".env.example").is_file() {
            *error = "服务器目录缺少 .env.example".to_string();
            return StepOutcome::Failed;
        }
        if !util::directory_writable(&root) {
            *error = format!("服务器目录不可写：{}", util::to_utf8(&root));
            return StepOutcome::Failed;
        }

        let host = request.host.to_string();
        let Some(port) = net::valid_port(&request.port) else {
            *error = "端口无效，必须是 1–65535 的整数".to_string();
            return StepOutcome::Failed;
        };
        if host.is_empty() {
            *error = "监听地址不能为空".to_string();
            return StepOutcome::Failed;
        }
        let provider = request.model_provider.to_string();
        if provider != "openai" && provider != "mock" {
            *error = "模型接口必须是 openai 或 mock".to_string();
            return StepOutcome::Failed;
        }
        if request.start_after && !net::port_available(&host, port) {
            *error = format!("端口 {port} 已被占用：请停止占用进程或修改端口。");
            return StepOutcome::Failed;
        }
        *detail = "uv 已找到 │ 目录可写 │ 端口可用".to_string();
        StepOutcome::Done
    }

    fn step_venv(&self, detail: &mut String, error: &mut String) -> StepOutcome {
        if self.venv_python().is_file() {
            *detail = "已存在 .venv".to_string();
            return StepOutcome::Done;
        }
        let mut last = String::new();
        if !self.run_uv(&["venv", ".venv", "--python", "3.12"], &mut last, error) {
            return StepOutcome::Failed;
        }
        if !self.venv_python().is_file() {
            *error = format!(
                "uv 完成，但没有找到 .venv 解释器：{}",
                util::to_utf8(&self.venv_python())
            );
            return StepOutcome::Failed;
        }
        *detail = "uv venv .venv --python 3.12 完成".to_string();
        StepOutcome::Done
    }

    fn step_deps(&self, detail: &mut String, error: &mut String) -> StepOutcome {
        let mut last = String::new();
        if !self.run_uv(
            &["pip", "install", "-r", "requirements.txt"],
            &mut last,
            error,
        ) {
            return StepOutcome::Failed;
        }
        *detail = if last.is_empty() {
            "核心依赖安装完成".to_string()
        } else {
            last
        };
        StepOutcome::Done
    }

    fn step_optional(
        &self,
        request: &DeployRequest,
        detail: &mut String,
        error: &mut String,
    ) -> StepOutcome {
        struct Component {
            enabled: bool,
            primary: &'static str,
            fallback: Option<&'static str>,
            label: &'static str,
        }
        let components = [
            Component {
                enabled: request.install_memory,
                primary: "requirements-memory.txt",
                fallback: None,
                label: "BGE",
            },
            Component {
                enabled: request.install_image,
                primary: "requirements-images.txt",
                fallback: Some("requirements-image.txt"),
                label: "FLUX",
            },
            Component {
                enabled: request.install_voice,
                primary: "requirements-voice.txt",
                fallback: None,
                label: "语音",
            },
        ];

        let mut any = false;
        let mut labels = String::new();
        for component in &components {
            if !component.enabled {
                continue;
            }
            any = true;
            let file = first_existing(
                &self.cli.root(),
                &[Some(component.primary), component.fallback],
            );
            if file.is_empty() {
                *error = match component.fallback {
                    Some(fallback) => {
                        format!("缺少 {}（或 {}）", component.primary, fallback)
                    }
                    None => format!("缺少 {}", component.primary),
                };
                return StepOutcome::Failed;
            }
            let mut last = String::new();
            if !self.run_uv(&["pip", "install", "-r", file.as_str()], &mut last, error) {
                return StepOutcome::Failed;
            }
            if !labels.is_empty() {
                labels.push('、');
            }
            labels.push_str(component.label);
        }

        if !any {
            *detail = "未选择可选组件".to_string();
            return StepOutcome::Skipped;
        }
        *detail = format!("已安装 {labels}");
        StepOutcome::Done
    }

    fn step_envfile(
        &self,
        request: &DeployRequest,
        detail: &mut String,
        error: &mut String,
    ) -> StepOutcome {
        match self.write_env_file(request) {
            Ok(keys) => {
                self.ui.post(|ui| {
                    ui.global::<AppState>()
                        .set_deploy_llm_api_key(SharedString::from(""));
                });
                *detail = format!("已写入 {keys} 个键");
                StepOutcome::Done
            }
            Err(message) => {
                *error = message;
                StepOutcome::Failed
            }
        }
    }

    fn step_verify(&self, detail: &mut String, error: &mut String) -> StepOutcome {
        let result = self.cli.check(Some(self.cancel_requested.clone()));
        if !result.ok {
            *error = if result.error.is_empty() {
                "solvera.py check 未通过".to_string()
            } else {
                result.error.clone()
            };
            return StepOutcome::Failed;
        }
        if let Err(message) = self.write_manifest() {
            *error = message;
            return StepOutcome::Failed;
        }

        let version = self.read_server_version();
        let last_check = format!("{} · check", util::now_local_datetime());
        let provider = result.value.model_provider.clone();
        let data_dir = result.value.data_dir.clone();
        self.ui.post(move |ui| {
            let state = ui.global::<AppState>();
            state.set_deployed(true);
            state.set_deploy_version(SharedString::from(version));
            state.set_last_check(SharedString::from(last_check));
            if !provider.is_empty() {
                state.set_model_provider(SharedString::from(provider));
            }
            if !data_dir.is_empty() {
                state.set_data_dir(SharedString::from(data_dir));
            }
        });
        if result.value.model_provider == "openai" && !result.value.model_key_configured {
            self.log(
                "WARN",
                "MODEL_PROVIDER=openai 但尚未配置 API Key；部署仍视为成功。",
            );
        }
        *detail = "solvera.py check 通过".to_string();
        StepOutcome::Done
    }

    fn step_serve(
        &self,
        request: &DeployRequest,
        detail: &mut String,
        error: &mut String,
    ) -> StepOutcome {
        if !request.start_after {
            *detail = "未要求启动".to_string();
            return StepOutcome::Skipped;
        }
        if !self.server.start_blocking(
            request.host.to_string(),
            request.port.to_string(),
            &request.account,
            Some(self.cancel_requested.clone()),
            error,
        ) {
            return StepOutcome::Failed;
        }
        *detail = "服务已在线".to_string();
        StepOutcome::Done
    }

    fn validate(&self, request: &DeployRequest) -> Result<(), String> {
        let root = self.cli.root();
        if !root.is_dir() {
            return Err(format!("服务器目录不存在：{}", util::to_utf8(&root)));
        }
        if !root.join("solvera.py").is_file() {
            return Err("服务器目录缺少 solvera.py，请改选正确的 agent_server 目录。".to_string());
        }
        if !util::is_executable_file(&self.uv_path()) {
            return Err(format!(
                "缺少可执行的 uv（发布包不完整）：{}",
                util::to_utf8(&self.uv_path())
            ));
        }
        let Some(port) = net::valid_port(&request.port) else {
            return Err("端口无效，必须是 1–65535 的整数".to_string());
        };
        let host = request.host.to_string();
        if host.is_empty() {
            return Err("监听地址不能为空".to_string());
        }
        let provider = request.model_provider.to_string();
        if provider != "openai" && provider != "mock" {
            return Err("模型接口必须是 openai 或 mock".to_string());
        }
        if request.start_after && !net::port_available(&host, port) {
            return Err(format!("端口 {port} 已被占用：请停止占用进程或修改端口。"));
        }
        Ok(())
    }

    fn run_uv(&self, args: &[&str], detail: &mut String, error: &mut String) -> bool {
        let mut spec = ProcessSpec {
            program: self.uv_path(),
            args: args.iter().map(|value| (*value).to_string()).collect(),
            cwd: Some(self.cli.root()),
            env: Vec::new(),
            merge_stderr: false,
            timeout: None,
            split_carriage_returns: false,
        };
        if args.first() == Some(&"pip") {
            spec.env.push((
                "VIRTUAL_ENV".to_string(),
                util::to_utf8(&self.cli.root().join(".venv")),
            ));
        }

        let last = Arc::new(Mutex::new(String::new()));
        let ui = self.ui.clone();
        let last_line = last.clone();
        let on_line: crate::process::LineFn = Arc::new(move |line: &str, _is_stderr: bool| {
            if line.is_empty() {
                return;
            }
            *last_line.lock().unwrap_or_else(|error| error.into_inner()) = line.to_string();
            let lower = util::to_lower(line);
            let level = if lower.contains("error") || lower.contains("traceback") {
                "ERR"
            } else if lower.contains("warning") {
                "WARN"
            } else {
                "INFO"
            };
            ui.append_log("DEPLOY", level, line);
        });

        let result = self.process.run(
            &spec,
            Some(on_line),
            Some(self.cancel_requested.clone()),
            None,
        );
        *detail = last
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if !result.started {
            *error = util::sanitize_secrets(if result.err.is_empty() {
                "无法启动 uv".to_string()
            } else {
                result.err
            });
            return false;
        }
        if result.cancelled {
            *error = "已取消".to_string();
            return false;
        }
        if result.exit_code != 0 {
            let mut message = util::last_non_empty_line(&result.err);
            if message.is_empty() {
                message = util::last_non_empty_line(&result.out);
            }
            if message.is_empty() {
                message = format!("uv 退出码 {}", result.exit_code);
            }
            *error = util::sanitize_secrets(message);
            return false;
        }
        true
    }

    fn uv_path(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.cli.root().join("uv.exe")
        }
        #[cfg(not(windows))]
        {
            self.cli.root().join("uv")
        }
    }

    fn venv_python(&self) -> PathBuf {
        self.cli.core_python()
    }

    fn make_steps(&self) -> Vec<DeployStep> {
        let titles = [
            "检查系统环境",
            "创建虚拟环境",
            "安装核心依赖",
            "安装可选组件",
            "写入 .env",
            "验证部署",
            "启动服务",
        ];
        STEP_KEYS
            .iter()
            .zip(titles)
            .enumerate()
            .map(|(index, (key, title))| DeployStep {
                key: SharedString::from(*key),
                number: SharedString::from(format!("{:02}", index + 1)),
                title: SharedString::from(title),
                detail: SharedString::from(""),
                state: SharedString::from("pending"),
            })
            .collect()
    }

    fn read_server_version(&self) -> String {
        let root = self.cli.root();
        let mut version = quoted_value_after(
            &read_text(&root.join("solvera_server").join("__init__.py")).unwrap_or_default(),
            "__version__",
        );
        if version.is_empty() {
            let pyproject = read_text(&root.join("pyproject.toml")).unwrap_or_default();
            let mut in_project = false;
            for line in pyproject.lines() {
                let trimmed = util::trim(line);
                if trimmed == "[project]" {
                    in_project = true;
                    continue;
                }
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    in_project = false;
                }
                if in_project && trimmed.starts_with("version") {
                    if let Some(equals) = trimmed.find('=') {
                        version = util::trim(&trimmed[equals + 1..]);
                        if version.len() >= 2
                            && (version.starts_with('"') || version.starts_with('\''))
                        {
                            version = version[1..version.len() - 1].to_string();
                        }
                    }
                }
            }
        }
        normalize_version(version)
    }

    fn write_env_file(&self, request: &DeployRequest) -> Result<usize, String> {
        let root = self.cli.root();
        let env_path = root.join(".env");
        let example = root.join(".env.example");
        let env_existed = env_path.exists();
        if !env_existed {
            fs::copy(&example, &env_path)
                .map_err(|error| format!("无法从 .env.example 创建 .env：{error}"))?;
        }

        let existing = EnvFile::read(&env_path);
        let mut values = BTreeMap::<String, String>::new();
        let provider = request.model_provider.to_string();
        let base_url = request.llm_base_url.to_string();
        let model = request.llm_model.to_string();
        let api_key = request.llm_api_key.to_string();
        values.insert(
            "MODEL_PROVIDER".to_string(),
            if provider.is_empty() {
                "openai".to_string()
            } else {
                provider
            },
        );
        if !base_url.is_empty() {
            values.insert("LLM_BASE_URL".to_string(), base_url);
        }
        if !model.is_empty() {
            values.insert("LLM_MODEL".to_string(), model);
        }
        if !api_key.is_empty() {
            values.insert("LLM_API_KEY".to_string(), api_key);
        }
        let host = request.host.to_string();
        let port = request.port.to_string();
        values.insert(
            "SERVER_HOST".to_string(),
            if host.is_empty() {
                "127.0.0.1".to_string()
            } else {
                host
            },
        );
        values.insert(
            "SERVER_PORT".to_string(),
            if port.is_empty() {
                "8000".to_string()
            } else {
                port
            },
        );
        values.insert(
            "AGENT_DATA_DIR".to_string(),
            if has_key(&existing, "AGENT_DATA_DIR") {
                existing["AGENT_DATA_DIR"].clone()
            } else {
                util::to_utf8(&root.join("data"))
            },
        );

        let python = util::to_utf8(&self.venv_python());
        values.insert("IMAGE_PYTHON_EXECUTABLE".to_string(), python.clone());
        values.insert("VOICE_PYTHON_EXECUTABLE".to_string(), python);
        values.insert("IMAGE_ALLOW_DOWNLOAD".to_string(), "0".to_string());

        if request.install_image {
            put_default(&mut values, &existing, "IMAGE_PROVIDER", "flux");
            put_default(&mut values, &existing, "IMAGE_DEVICE", "cpu");
            put_default(&mut values, &existing, "IMAGE_DTYPE", "bf16");
        } else {
            put_default(&mut values, &existing, "IMAGE_PROVIDER", "disabled");
        }
        if request.install_voice {
            put_default(&mut values, &existing, "VOICE_PROVIDER", "local");
            put_default(&mut values, &existing, "VOICE_ASR_DEVICE", "cpu");
            put_default(&mut values, &existing, "VOICE_TTS_DEVICE", "cpu");
            put_default(&mut values, &existing, "VOICE_REFERENCE_ENABLED", "0");
        } else {
            put_default(&mut values, &existing, "VOICE_PROVIDER", "disabled");
        }

        if !env_existed {
            values.insert("IMAGE_DEVICE".to_string(), "cpu".to_string());
            values.insert("IMAGE_DTYPE".to_string(), "bf16".to_string());
            values.insert("VOICE_ASR_DEVICE".to_string(), "cpu".to_string());
            values.insert("VOICE_TTS_DEVICE".to_string(), "cpu".to_string());
            values.insert("VOICE_REFERENCE_ENABLED".to_string(), "0".to_string());
        }

        EnvFile::update(&env_path, &values)?;
        Ok(values.len())
    }

    fn write_manifest(&self) -> Result<(), String> {
        let root = self.cli.root();
        let mut manifest = Map::new();
        manifest.insert("schema".to_string(), Value::from(1));
        manifest.insert(
            "product".to_string(),
            Value::String("solvera-console".to_string()),
        );
        manifest.insert(
            "version".to_string(),
            Value::String(self.read_server_version()),
        );
        manifest.insert(
            "server_dir".to_string(),
            Value::String(util::to_utf8(&root)),
        );
        manifest.insert(
            "uv".to_string(),
            Value::String(util::to_utf8(&self.uv_path())),
        );
        manifest.insert("venv".to_string(), Value::String(".venv".to_string()));

        let mut components = vec![Value::String("core".to_string())];
        for component in self
            .selected_components
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
        {
            if component != "core" {
                components.push(Value::String(component.clone()));
            }
        }
        manifest.insert("components".to_string(), Value::Array(components));
        let now = util::now_utc_iso8601();
        manifest.insert("deployed_at".to_string(), Value::String(now.clone()));
        manifest.insert("last_verify".to_string(), Value::String(now));

        let file = root.join(".solvera-console.json");
        let text = format!("{}\n", Value::Object(manifest));
        fs::write(&file, text)
            .map_err(|_| format!("无法写入部署清单：{}", util::to_utf8(&file)))?;
        Ok(())
    }

    /// Ok(None) 表示文件不存在；Err 表示内容无效。
    fn read_manifest(&self) -> Result<Option<String>, String> {
        let file = self.cli.root().join(".solvera-console.json");
        if !file.is_file() {
            return Ok(None);
        }
        let text = read_text(&file).ok_or_else(|| "无法读取部署清单".to_string())?;
        let parsed: Value =
            serde_json::from_str(&text).map_err(|_| "部署清单不是有效 JSON".to_string())?;
        let schema_ok = parsed
            .get("schema")
            .and_then(|value| {
                value
                    .as_i64()
                    .map(|number| number == 1)
                    .or_else(|| value.as_f64().map(|number| number == 1.0))
            })
            .unwrap_or(false);
        let product_ok = parsed
            .get("product")
            .and_then(Value::as_str)
            .map(|value| value == "solvera-console")
            .unwrap_or(false);
        if !schema_ok || !product_ok {
            return Err("部署清单不是 Solvera 部署".to_string());
        }
        Ok(Some(
            parsed
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    pub fn shutdown(&self) {
        self.cancel_requested.store(true, Ordering::SeqCst);
        self.join_worker();
        if let Some(handle) = self
            .auxiliary_worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for DeployService {
    fn drop(&mut self) {
        self.cancel_requested.store(true, Ordering::SeqCst);
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        if let Some(handle) = self
            .auxiliary_worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::settings::SettingsStore;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn write_executable(path: &Path, text: &str) {
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        drop(file);
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[test]
    fn runs_seven_step_pipeline_against_packaged_server() {
        let root = std::env::temp_dir().join(format!("solvera-deploy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".venv").join("bin")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        let python = root.join(".venv").join("bin").join("python");
        write_executable(&python, "#!/bin/sh\nexec python3 \"$@\"\n");

        write_executable(
            &root.join("uv"),
            "#!/bin/sh\nif [ \"$1\" = venv ]; then mkdir -p .venv/bin; fi\nexit 0\n",
        );
        write_executable(
            &root.join("solvera.py"),
            "import json,sys\nprint(json.dumps({'ok': True, 'model_provider': 'openai', 'model_key_configured': False, 'server_host': '127.0.0.1', 'server_port': '8000', 'data_dir': sys.path[0] + '/data'}))\n",
        );
        std::fs::write(root.join("requirements.txt"), "fastapi\n").unwrap();
        std::fs::write(root.join("requirements-memory.txt"), "bge\n").unwrap();
        std::fs::write(
            root.join(".env.example"),
            "MODEL_PROVIDER=openai\nSERVER_HOST=127.0.0.1\nSERVER_PORT=8000\n",
        )
        .unwrap();

        let ui = Arc::new(UiSink::new(slint::Weak::<crate::AppWindow>::default()));
        let process = Arc::new(ProcessRunner::new());
        let cli = Arc::new(SolveraCli::new(root.clone(), process.clone()));
        let server = Arc::new(ServerService::new(
            cli.clone(),
            process.clone(),
            ui.clone(),
            SettingsStore::new(),
        ));
        let deploy = Arc::new(DeployService::new(cli.clone(), process, ui, server));

        let request = DeployRequest {
            install_memory: true,
            install_image: false,
            install_voice: false,
            model_provider: SharedString::from("openai"),
            llm_base_url: SharedString::from("https://api.deepseek.com"),
            llm_model: SharedString::from("deepseek-chat"),
            llm_api_key: SharedString::from("sk-test"),
            account: SharedString::from(""),
            host: SharedString::from("127.0.0.1"),
            port: SharedString::from("8000"),
            start_after: false,
        };
        deploy.start(request);

        let deadline = Instant::now() + Duration::from_secs(20);
        while deploy.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!deploy.running(), "deployment did not finish");

        let env = EnvFile::read(&root.join(".env"));
        assert_eq!(
            env.get("MODEL_PROVIDER").map(String::as_str),
            Some("openai")
        );
        assert_eq!(env.get("SERVER_PORT").map(String::as_str), Some("8000"));
        assert_eq!(
            env.get("IMAGE_PROVIDER").map(String::as_str),
            Some("disabled")
        );
        assert_eq!(
            env.get("IMAGE_ALLOW_DOWNLOAD").map(String::as_str),
            Some("0")
        );

        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(".solvera-console.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["schema"], Value::from(1));
        assert_eq!(manifest["product"], Value::from("solvera-console"));
        assert_eq!(
            manifest["components"],
            Value::Array(vec![Value::from("core"), Value::from("memory"),])
        );

        deploy.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }
}
