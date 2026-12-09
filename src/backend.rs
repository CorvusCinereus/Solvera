use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::cli::{SolveraCli, command_error};
use crate::deploy::DeployService;
use crate::desktop;
use crate::env_file::EnvFile;
use crate::model_scanner::ModelScanner;
use crate::net;
use crate::process::ProcessRunner;
use crate::server::ServerService;
use crate::settings::{AppSettings, SettingsStore};
use crate::ui_sink::UiSink;
use crate::util;
use crate::{
    Activity, AppState, AppWindow, ConfigForm, ConfigRow, DeployRequest, ImageStatus, Metric,
    ModelRow, PersonaRow, PipeNode, Theme, UserRow, VoiceStatus,
};

pub struct Backend {
    ui: slint::Weak<AppWindow>,
    default_server_dir: PathBuf,
    settings_store: SettingsStore,
    settings: Mutex<AppSettings>,
    ui_sink: Arc<UiSink>,
    cli: Arc<SolveraCli>,
    server: Arc<ServerService>,
    deploy: Arc<DeployService>,
    persona_request_seq: AtomicU64,
    users_request_seq: AtomicU64,
    model_terminal_cancel: Mutex<Option<Arc<AtomicBool>>>,
    model_terminal_running: AtomicBool,
    shutting_down: AtomicBool,
    background_tasks: Mutex<Vec<JoinHandle<()>>>,
}

fn publish_uv_state(state: &AppState, directory: &Path) {
    let uv = util::uv_executable(directory);
    state.set_deploy_uv_present(uv.is_some());
    #[cfg(windows)]
    let expected = directory.join("uv.exe");
    #[cfg(not(windows))]
    let expected = directory.join("uv");
    state.set_deploy_uv_detail(SharedString::from(match uv {
        Some(value) => util::to_utf8(&value),
        None => format!("未找到 {}", util::to_utf8(&expected)),
    }));
}

fn model_state(row: &ModelRow) -> String {
    let state = row.state.to_string();
    if state.is_empty() {
        "unknown".to_string()
    } else {
        state
    }
}

fn env_value(env: &BTreeMap<String, String>, key: &str, fallback: &str) -> String {
    match env.get(key) {
        Some(value) if !value.is_empty() => value.clone(),
        _ => fallback.to_string(),
    }
}

fn model_detail_or(row: &ModelRow) -> String {
    let detail = row.detail.to_string();
    if detail.is_empty() {
        row.destination.to_string()
    } else {
        detail
    }
}

fn snapshot_users(state: &AppState) -> Vec<UserRow> {
    let model = state.get_users();
    let mut rows = Vec::with_capacity(model.row_count());
    for index in 0..model.row_count() {
        if let Some(row) = model.row_data(index) {
            rows.push(row);
        }
    }
    rows
}

fn clear_personas(state: &AppState) {
    let model: ModelRc<PersonaRow> = ModelRc::new(VecModel::from(Vec::<PersonaRow>::new()));
    state.set_personas(model);
}

fn id_for_name(rows: &[UserRow], name: &str) -> String {
    rows.iter()
        .find(|row| row.name == name)
        .map(|row| row.id.to_string())
        .unwrap_or_default()
}

fn upsert_user(mut rows: Vec<UserRow>, user: &UserRow) -> Vec<UserRow> {
    let id = user.id.to_string();
    let name = user.name.to_string();
    for row in &mut rows {
        if (!id.is_empty() && row.id == id)
            || (id.is_empty() && !name.is_empty() && row.name == name)
        {
            *row = user.clone();
            return rows;
        }
    }
    rows.insert(0, user.clone());
    rows
}

fn contains_user(rows: &[UserRow], user: &UserRow) -> bool {
    let id = user.id.to_string();
    let name = user.name.to_string();
    rows.iter().any(|row| {
        (!id.is_empty() && row.id == id) || (id.is_empty() && !name.is_empty() && row.name == name)
    })
}

fn resolve_user(state: &AppState, key: &str) -> (String, String) {
    let model = state.get_users();
    for index in 0..model.row_count() {
        if let Some(row) = model.row_data(index) {
            let id = row.id.to_string();
            let name = row.name.to_string();
            if id == key || name == key {
                return (id, name);
            }
        }
    }
    (key.to_string(), key.to_string())
}

fn strip_ansi(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(next) = chars.next() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        result.push(ch);
    }
    result
}

fn download_outcome(result: &crate::process::ProcessResult) -> Result<(), String> {
    if !result.started {
        return Err(command_error(result));
    }
    if result.cancelled {
        return Err("已取消".to_string());
    }
    if result.timed_out {
        return Err("下载超时".to_string());
    }
    if result.exit_code != 0 {
        return Err(command_error(result));
    }
    Ok(())
}

const MODEL_TERMINAL_LINES: usize = 60;

struct TerminalBuffer {
    sink: Arc<UiSink>,
    lines: Mutex<VecDeque<String>>,
    last_emit: Mutex<Instant>,
    last_log: Mutex<Instant>,
}

impl TerminalBuffer {
    fn new(sink: Arc<UiSink>) -> Self {
        Self {
            sink,
            lines: Mutex::new(VecDeque::new()),
            last_emit: Mutex::new(Instant::now()),
            last_log: Mutex::new(Instant::now()),
        }
    }

    fn clear(&self) {
        self.lines
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    fn push(&self, text: &str, force: bool) {
        let cleaned = strip_ansi(text);
        let line = cleaned.trim();
        if line.is_empty() {
            return;
        }
        let text = {
            let mut lines = self.lines.lock().unwrap_or_else(|error| error.into_inner());
            if !force && lines.back().map(|last| last == line).unwrap_or(false) {
                return;
            }
            lines.push_back(line.to_string());
            while lines.len() > MODEL_TERMINAL_LINES {
                lines.pop_front();
            }
            lines.iter().cloned().collect::<Vec<_>>().join("\n")
        };

        let emit = {
            let mut last = self
                .last_emit
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if force || last.elapsed() >= Duration::from_millis(100) {
                *last = Instant::now();
                true
            } else {
                false
            }
        };
        if emit {
            let sink = self.sink.clone();
            sink.post(move |ui| {
                ui.global::<AppState>()
                    .set_model_terminal_output(SharedString::from(text));
            });
        }

        let log = {
            let mut last = self
                .last_log
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if force || last.elapsed() >= Duration::from_secs(1) {
                *last = Instant::now();
                true
            } else {
                false
            }
        };
        if log {
            let lower = line.to_ascii_lowercase();
            let level = if lower.contains("error") || lower.contains("traceback") {
                "ERR"
            } else if lower.contains("warning") {
                "WARN"
            } else {
                "INFO"
            };
            self.sink.append_log("MODEL", level, line);
        }
    }

    fn tail(&self) -> String {
        self.lines
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn publish_users(ui: &AppWindow, rows: Vec<UserRow>, preferred_id: Option<&str>) {
    let state = ui.global::<AppState>();
    let mut selected_id = preferred_id
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| state.get_selected_user_id().to_string());

    let mut selected_name = String::new();
    if !selected_id.is_empty() {
        if let Some(row) = rows.iter().find(|row| row.id == selected_id) {
            selected_name = row.name.to_string();
        } else {
            selected_id.clear();
        }
    }
    if selected_id.is_empty() {
        if let Some(row) = rows.first() {
            selected_id = row.id.to_string();
            selected_name = row.name.to_string();
        }
    }

    let selection_changed = selected_id != state.get_selected_user_id().to_string();
    state.set_selected_user_id(SharedString::from(selected_id));
    state.set_selected_user_name(SharedString::from(selected_name));
    if selection_changed || rows.is_empty() {
        clear_personas(&state);
    }
    let model: ModelRc<UserRow> = ModelRc::new(VecModel::from(rows));
    state.set_users(model);
}

impl Backend {
    pub fn new(ui: &AppWindow) -> Arc<Self> {
        let default_server_dir = util::default_server_directory();
        let settings_store = SettingsStore::new();
        let mut settings = settings_store.load();
        let stored_server_dir = settings.server_dir.clone();
        let ui_sink = Arc::new(UiSink::new(ui.as_weak()));
        ui_sink.bind(ui);
        let process = Arc::new(ProcessRunner::new());
        let directory =
            util::migrate_default_server_directory(&settings.server_dir, &default_server_dir);
        if directory == default_server_dir {
            settings.server_dir.clear();
        }
        if settings.server_dir != stored_server_dir {
            let _ = settings_store.save(&settings);
        }
        let cli = Arc::new(SolveraCli::new(directory.clone(), process.clone()));
        let server = Arc::new(ServerService::new(
            cli.clone(),
            process.clone(),
            ui_sink.clone(),
            settings_store.clone(),
        ));
        let deploy = Arc::new(DeployService::new(
            cli.clone(),
            process.clone(),
            ui_sink.clone(),
            server.clone(),
        ));
        let backend = Arc::new(Self {
            ui: ui.as_weak(),
            default_server_dir,
            settings_store,
            settings: Mutex::new(settings),
            ui_sink,
            cli,
            server,
            deploy,
            persona_request_seq: AtomicU64::new(0),
            users_request_seq: AtomicU64::new(0),
            model_terminal_cancel: Mutex::new(None),
            model_terminal_running: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            background_tasks: Mutex::new(Vec::new()),
        });

        let state = ui.global::<AppState>();
        state.set_server_dir_default(SharedString::from(util::to_utf8(
            &backend.default_server_dir,
        )));
        state.set_server_dir(SharedString::from(util::to_utf8(&directory)));
        state.set_server_dir_present(util::has_solvera_py(&directory));
        publish_uv_state(&state, &directory);
        backend
    }

    pub fn ui_sink(&self) -> Arc<UiSink> {
        self.ui_sink.clone()
    }

    pub fn initialize(self: &Arc<Self>, ui: &AppWindow) {
        // 用 Weak 打破 Backend -> DeployService -> callback -> Backend 的环。
        let callback_backend = Arc::downgrade(self);
        self.deploy.set_on_finished(Arc::new(move |ok| {
            if let Some(backend) = callback_backend.upgrade() {
                backend.on_deploy_finished(ok);
            }
        }));
        self.apply_settings_to_ui(ui);
        self.reload_cli_config(ui);
        self.refresh_all_async();
    }

    pub fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        let deploy_running = self.deploy.running();
        self.deploy.cancel();
        self.model_terminal_cancel();
        if !deploy_running && self.server.owns_process() {
            let mut error = String::new();
            if !self.server.stop_blocking(&mut error) {
                self.append_log("SYSTEM", "WARN", &format!("退出时停止服务失败：{error}"));
            }
        }
        self.deploy.shutdown();
        self.server.shutdown();
        self.join_background_tasks();
    }

    pub fn bind_events(self: &Arc<Self>, ui: &AppWindow) {
        let state = ui.global::<AppState>();

        {
            let backend = self.clone();
            state.on_page_changed(move |page| {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.page_changed(&ui, page);
                }
            });
        }
        {
            let backend = self.clone();
            state.on_ui_preference_changed(move |dark, reduced_motion| {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.ui_preference_changed(&ui, dark, reduced_motion);
                }
            });
        }
        {
            let backend = self.clone();
            state.on_refresh_all(move || backend.refresh_all_async());
        }
        {
            let backend = self.clone();
            state.on_copy_text(move |text| backend.copy_text(&text));
        }
        {
            let backend = self.clone();
            state.on_open_url(move |url| backend.open_url(&url));
        }
        {
            state.on_pick_directory(move |title| {
                SharedString::from(desktop::pick_directory(&title))
            });
        }
        {
            state.on_pick_file(move |title, filter| {
                SharedString::from(desktop::pick_file(&title, &filter))
            });
        }
        {
            let backend = self.clone();
            state.on_read_text_file(move |path| backend.read_text_file(&path));
        }
        {
            let backend = self.clone();
            state.on_choose_persona_core_file(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.choose_persona_core_file(&ui);
                }
            });
        }
        {
            let backend = self.clone();
            state.on_dismiss_notice(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    let state = ui.global::<AppState>();
                    state.set_notice_open(false);
                    state.set_notice_kind(SharedString::from("info"));
                    state.set_notice_title(SharedString::from(""));
                    state.set_notice_text(SharedString::from(""));
                }
            });
        }
        {
            let backend = self.clone();
            state.on_copy_logs(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.copy_logs(&ui);
                }
            });
        }
        {
            let backend = self.clone();
            state.on_clear_logs(move || backend.ui_sink.clear_logs());
        }
        {
            let backend = self.clone();
            state.on_create_user(move |name| backend.create_user(&name));
        }
        {
            let backend = self.clone();
            state.on_issue_token(move |user_id| backend.issue_token(&user_id));
        }
        {
            let backend = self.clone();
            state.on_refresh_users(move || backend.refresh_users_async());
        }
        {
            let backend = self.clone();
            state.on_select_account(move |user_id| backend.select_account(&user_id));
        }
        {
            let backend = self.clone();
            state.on_refresh_personas(move |user_id| backend.refresh_personas_async(&user_id));
        }
        {
            let backend = self.clone();
            state.on_create_persona(move |user_id, name, core| {
                backend.create_persona(&user_id, &name, &core)
            });
        }
        {
            let backend = self.clone();
            state.on_image_refresh(move || backend.image_refresh_async());
        }
        {
            let backend = self.clone();
            state.on_image_apply(move |provider, device, dtype| {
                backend.image_apply(&provider, &device, &dtype)
            });
        }
        {
            let backend = self.clone();
            state.on_image_disable(move || backend.image_disable_async());
        }
        {
            let backend = self.clone();
            state.on_voice_refresh(move || backend.voice_refresh_async());
        }
        {
            let backend = self.clone();
            state.on_voice_apply(move |provider, asr, tts| {
                backend.voice_apply(&provider, &asr, &tts)
            });
        }
        {
            let backend = self.clone();
            state.on_voice_disable(move || backend.voice_disable_async());
        }
        {
            let backend = self.clone();
            state.on_voice_reference_set(move |enabled| backend.voice_reference_async(enabled));
        }
        {
            let backend = self.clone();
            state.on_model_terminal_run(move |command| backend.model_terminal_run(&command));
        }
        {
            let backend = self.clone();
            state.on_model_terminal_cancel(move || backend.model_terminal_cancel());
        }
        {
            let backend = self.clone();
            state.on_server_start(move |host, port, account| {
                backend.server_start(&host, &port, &account)
            });
        }
        {
            let backend = self.clone();
            state.on_server_stop(move || backend.server_stop());
        }
        {
            let backend = self.clone();
            state.on_server_open(move || backend.server.open_ui());
        }
        {
            let backend = self.clone();
            state.on_server_refresh(move || backend.server.refresh());
        }
        {
            let backend = self.clone();
            state.on_open_data_dir(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.open_data_dir(&ui);
                }
            });
        }
        {
            let backend = self.clone();
            state.on_deploy_start(move |request| backend.deploy_start(&request));
        }
        {
            let backend = self.clone();
            state.on_deploy_cancel(move || backend.deploy_cancel());
        }
        {
            let backend = self.clone();
            state.on_deploy_verify(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.reload_cli_config(&ui);
                }
                backend.deploy.verify();
            });
        }
        {
            let backend = self.clone();
            state.on_deploy_refresh(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.reload_cli_config(&ui);
                    backend.detect_server_directory(&ui);
                }
                backend.deploy.refresh();
            });
        }
        {
            let backend = self.clone();
            state.on_deploy_check_server(move || {
                if let Some(ui) = backend.ui.upgrade() {
                    backend.deploy_check_server(&ui);
                }
            });
        }
        {
            let backend = self.clone();
            state.on_config_refresh(move || backend.config_refresh_async());
        }
        {
            let backend = self.clone();
            state.on_config_save(move |form| backend.config_save(&form));
        }
    }

    pub fn tick_overview(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        self.refresh_overview(&ui);
        let state = ui.global::<AppState>();
        let probe =
            state.get_server_running() || state.get_server_health().to_string() == "starting";
        if probe {
            self.server.refresh();
        }
    }

    fn post<F>(&self, task: F)
    where
        F: FnOnce(&AppWindow) + Send + 'static,
    {
        self.ui_sink.post(task);
    }

    fn append_log(&self, scope: &str, level: &str, text: &str) {
        self.ui_sink.append_log(scope, level, text);
    }

    fn show_notice(&self, kind: &str, title: &str, text: &str) {
        self.ui_sink.show_notice(kind, title, text);
    }

    fn current_server_dir(&self, ui: &AppWindow) -> PathBuf {
        let state = ui.global::<AppState>();
        util::migrate_default_server_directory(
            &state.get_server_dir().to_string(),
            &self.default_server_dir,
        )
    }

    fn detect_server_directory(&self, ui: &AppWindow) {
        let directory = self.current_server_dir(ui);
        let state = ui.global::<AppState>();
        state.set_server_dir_present(util::has_solvera_py(&directory));
        publish_uv_state(&state, &directory);
    }

    fn reload_cli_config(&self, ui: &AppWindow) {
        self.cli.configure(self.current_server_dir(ui));
    }

    fn sync_settings_from_ui(&self, ui: &AppWindow) {
        let state = ui.global::<AppState>();
        let theme = ui.global::<Theme>();
        let mut settings = self
            .settings
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let resolved = util::migrate_default_server_directory(
            &state.get_server_dir().to_string(),
            &self.default_server_dir,
        );
        // 默认目录不入库，换机器或移动可执行文件后仍按新位置查找。
        settings.server_dir = if resolved == self.default_server_dir {
            String::new()
        } else {
            util::to_utf8(&resolved)
        };
        settings.host = state.get_deploy_host().to_string();
        settings.port = state.get_deploy_port().to_string();
        settings.install_memory = state.get_deploy_install_memory();
        settings.install_image = state.get_deploy_install_image();
        settings.install_voice = state.get_deploy_install_voice();
        settings.start_after = state.get_deploy_start_after();
        settings.page = state.get_page();
        settings.dark = theme.get_dark();
        settings.reduced_motion = theme.get_reduced_motion();
    }

    fn save_settings(&self) -> Result<(), String> {
        let settings = self
            .settings
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        self.settings_store.save(&settings)
    }

    fn apply_settings_to_ui(&self, ui: &AppWindow) {
        let settings = self
            .settings
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let directory =
            util::migrate_default_server_directory(&settings.server_dir, &self.default_server_dir);
        let state = ui.global::<AppState>();
        state.set_server_dir(SharedString::from(util::to_utf8(&directory)));
        state.set_server_dir_present(util::has_solvera_py(&directory));
        publish_uv_state(&state, &directory);
        state.set_deploy_start_after(settings.start_after);
        state.set_deploy_install_memory(settings.install_memory);
        state.set_deploy_install_image(settings.install_image);
        state.set_deploy_install_voice(settings.install_voice);
        state.set_deploy_host(SharedString::from(settings.host.clone()));
        state.set_deploy_port(SharedString::from(settings.port.clone()));
        state.set_page(if (0..=6).contains(&settings.page) {
            settings.page
        } else {
            0
        });
        let theme = ui.global::<Theme>();
        theme.set_dark(settings.dark);
        theme.set_reduced_motion(settings.reduced_motion);
    }

    fn on_deploy_finished(self: &Arc<Self>, ok: bool) {
        let backend = self.clone();
        self.post(move |ui| {
            backend.detect_server_directory(ui);
            backend.deploy.refresh();
            backend.server.refresh();
            backend.image_refresh_async();
            backend.voice_refresh_async();
            backend.memory_refresh_async();
            backend.config_refresh_async();
            if ok {
                backend.refresh_users_async();
            }
            backend.refresh_overview(ui);
        });
    }

    fn refresh_all_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        self.detect_server_directory(&ui);
        self.deploy.refresh();
        self.server.refresh();
        self.refresh_users_async();
        self.image_refresh_async();
        self.voice_refresh_async();
        self.memory_refresh_async();
        self.config_refresh_async();
        self.refresh_overview(&ui);
    }

    fn refresh_overview(&self, ui: &AppWindow) {
        let state = ui.global::<AppState>();
        let server_dir = self.current_server_dir(ui);
        let solvera = state.get_server_dir_present();
        let deployed = state.get_deployed();
        let running = state.get_server_running();
        let venv = self.cli.core_python().is_file();
        let uv = util::uv_executable(&server_dir).is_some();

        let image_status: ImageStatus = state.get_image();
        let voice_status: VoiceStatus = state.get_voice();
        let image_provider = image_status.provider.to_string();
        let image_device = image_status.device.to_string();
        let image_dtype = image_status.dtype.to_string();
        let voice_provider = voice_status.provider.to_string();
        let memory_state = model_state(&state.get_memory_model());
        let image_model_state = model_state(&state.get_image_model());
        let asr_state = model_state(&state.get_asr_model());
        let tts_state = model_state(&state.get_tts_model());

        let mut pipeline: Vec<PipeNode> = Vec::with_capacity(6);
        {
            let mut node_state = "missing";
            if solvera && deployed {
                node_state = "ready";
            } else if solvera {
                node_state = "warn";
            }
            let detail = format!(
                "{} │ {} │ {}",
                util::to_utf8(&server_dir),
                if deployed { "manifest" } else { "无 manifest" },
                if uv { "uv 就绪" } else { "缺 uv" }
            );
            pipeline.push(PipeNode {
                key: SharedString::from("source"),
                number: SharedString::from("01"),
                en: SharedString::from("SOURCE"),
                zh: SharedString::from("服务器"),
                state: SharedString::from(node_state),
                detail: SharedString::from(detail),
            });
        }
        {
            let detail = if venv {
                "Python 3.12 │ .venv"
            } else {
                "缺少 .venv"
            };
            pipeline.push(PipeNode {
                key: SharedString::from("runtime"),
                number: SharedString::from("02"),
                en: SharedString::from("RUNTIME"),
                zh: SharedString::from("运行环境"),
                state: SharedString::from(if venv { "ready" } else { "missing" }),
                detail: SharedString::from(detail),
            });
        }
        {
            let node_state = if running {
                "active"
            } else if deployed {
                "ready"
            } else {
                "missing"
            };
            let detail = if running {
                let mut detail = state.get_server_endpoint().to_string();
                let health = state.get_server_health().to_string();
                if !detail.is_empty() {
                    detail.push_str(" │ ");
                }
                detail.push_str(if health.is_empty() {
                    "unknown"
                } else {
                    &health
                });
                detail
            } else if deployed {
                "已部署 │ 未运行".to_string()
            } else {
                "未部署".to_string()
            };
            pipeline.push(PipeNode {
                key: SharedString::from("core"),
                number: SharedString::from("03"),
                en: SharedString::from("CORE"),
                zh: SharedString::from("核心服务"),
                state: SharedString::from(node_state),
                detail: SharedString::from(detail),
            });
        }
        {
            let node_state = match memory_state.as_str() {
                "ready" => "ready",
                "error" => "warn",
                "missing" => "missing",
                _ => "unknown",
            };
            pipeline.push(PipeNode {
                key: SharedString::from("memory"),
                number: SharedString::from("04"),
                en: SharedString::from("MEMORY"),
                zh: SharedString::from("记忆门控"),
                state: SharedString::from(node_state),
                detail: SharedString::from(model_detail_or(&state.get_memory_model())),
            });
        }
        {
            let node_state = if image_provider == "disabled" {
                "missing"
            } else if image_model_state == "ready" {
                "ready"
            } else if image_model_state == "unknown" {
                "unknown"
            } else {
                "warn"
            };
            let detail = format!(
                "{} │ {} │ {} │ {}",
                image_provider, image_device, image_dtype, image_model_state
            );
            pipeline.push(PipeNode {
                key: SharedString::from("image"),
                number: SharedString::from("05"),
                en: SharedString::from("IMAGE"),
                zh: SharedString::from("图像"),
                state: SharedString::from(node_state),
                detail: SharedString::from(detail),
            });
        }
        {
            let node_state = if voice_provider == "disabled" {
                "missing"
            } else if asr_state == "ready" && tts_state == "ready" {
                "ready"
            } else if asr_state == "ready"
                || tts_state == "ready"
                || asr_state == "error"
                || tts_state == "error"
            {
                "warn"
            } else if asr_state == "unknown" && tts_state == "unknown" {
                "unknown"
            } else {
                "missing"
            };
            let detail = format!("{} │ ASR {} │ TTS {}", voice_provider, asr_state, tts_state);
            pipeline.push(PipeNode {
                key: SharedString::from("voice"),
                number: SharedString::from("06"),
                en: SharedString::from("VOICE"),
                zh: SharedString::from("语音"),
                state: SharedString::from(node_state),
                detail: SharedString::from(detail),
            });
        }

        let user_count = state.get_users().row_count();
        let persona_count = state.get_personas().row_count();
        let ready_models = [&memory_state, &image_model_state, &asr_state, &tts_state]
            .iter()
            .filter(|state| state.as_str() == "ready")
            .count();
        let mut active_tasks = if self.deploy.running() { 1 } else { 0 };
        if state.get_server_busy() {
            active_tasks += 1;
        }

        let metrics = vec![
            Metric {
                label: SharedString::from("账号"),
                en: SharedString::from("ACCOUNTS"),
                value: SharedString::from(user_count.to_string()),
                unit: SharedString::from("个"),
                alert: false,
            },
            Metric {
                label: SharedString::from("当前角色"),
                en: SharedString::from("PERSONAS"),
                value: SharedString::from(persona_count.to_string()),
                unit: SharedString::from("个"),
                alert: false,
            },
            Metric {
                label: SharedString::from("本地就绪模型"),
                en: SharedString::from("LOCAL MODELS"),
                value: SharedString::from(ready_models.to_string()),
                unit: SharedString::from("/ 4"),
                alert: false,
            },
            Metric {
                label: SharedString::from("运行中任务"),
                en: SharedString::from("ACTIVE TASKS"),
                value: SharedString::from(active_tasks.to_string()),
                unit: SharedString::from("个"),
                alert: active_tasks > 0,
            },
        ];

        let activities: Vec<Activity> = self
            .ui_sink
            .snapshot()
            .into_iter()
            .take(6)
            .map(|line| {
                let scope = line.scope.to_string();
                let text = line.text.to_string();
                Activity {
                    time: line.time,
                    tag: line.level,
                    text: SharedString::from(if scope.is_empty() {
                        text
                    } else {
                        format!("{scope} │ {text}")
                    }),
                }
            })
            .collect();

        let pipeline_model: ModelRc<PipeNode> = ModelRc::new(VecModel::from(pipeline));
        state.set_pipeline(pipeline_model);
        let metric_model: ModelRc<Metric> = ModelRc::new(VecModel::from(metrics));
        state.set_metrics(metric_model);
        let activity_model: ModelRc<Activity> = ModelRc::new(VecModel::from(activities));
        state.set_activities(activity_model);
    }

    fn run_background<F>(self: &Arc<Self>, task: F)
    where
        F: FnOnce() + Send + 'static,
    {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        self.reap_background_tasks();
        let sink = self.ui_sink.clone();
        let handle = std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
            if outcome.is_err() {
                sink.append_log("SYSTEM", "ERR", "后台任务异常终止");
            }
        });
        self.background_tasks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(handle);
    }

    fn reap_background_tasks(&self) {
        let mut tasks = self
            .background_tasks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut index = 0;
        while index < tasks.len() {
            if tasks[index].is_finished() {
                let handle = tasks.remove(index);
                let _ = handle.join();
            } else {
                index += 1;
            }
        }
    }

    fn join_background_tasks(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .background_tasks
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *tasks)
        };
        for handle in handles {
            let _ = handle.join();
        }
    }

    fn page_changed(&self, ui: &AppWindow, page: i32) {
        if !(0..=6).contains(&page) {
            return;
        }
        self.sync_settings_from_ui(ui);
        {
            let mut settings = self
                .settings
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            settings.page = page;
        }
        if let Err(error) = self.save_settings() {
            self.append_log("SYSTEM", "WARN", &format!("保存页面设置失败：{error}"));
        }
    }

    fn ui_preference_changed(&self, ui: &AppWindow, dark: bool, reduced_motion: bool) {
        self.sync_settings_from_ui(ui);
        {
            let mut settings = self
                .settings
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            settings.dark = dark;
            settings.reduced_motion = reduced_motion;
        }
        let theme = ui.global::<Theme>();
        theme.set_dark(dark);
        theme.set_reduced_motion(reduced_motion);
        if let Err(error) = self.save_settings() {
            self.append_log("SYSTEM", "WARN", &format!("保存界面偏好失败：{error}"));
        }
    }

    fn copy_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        if !desktop::copy_text(text) {
            self.show_notice("warn", "复制失败", "当前桌面环境无法写入剪贴板。");
        }
    }

    fn open_url(&self, url: &str) {
        if url.is_empty() || !desktop::open_url(url) {
            self.show_notice(
                "warn",
                "无法打开链接",
                "只支持 http/https，且当前桌面需要可用的浏览器。",
            );
        }
    }

    fn read_text_file(&self, path: &str) -> SharedString {
        if path.is_empty() {
            return SharedString::default();
        }
        let file = PathBuf::from(path);
        let text = desktop::read_text_file(&file);
        if text.is_empty() && file.exists() {
            self.show_notice(
                "warn",
                "读取失败",
                "无法读取该文件，请确认它是 UTF-8 文本且不超过大小限制。",
            );
        }
        SharedString::from(text)
    }

    fn choose_persona_core_file(&self, ui: &AppWindow) {
        let path = desktop::pick_file("选择角色设定文件", "*.txt");
        if path.is_empty() {
            return;
        }
        let text = desktop::read_text_file(Path::new(&path));
        let state = ui.global::<AppState>();
        if text.is_empty() {
            state.set_persona_form_error(SharedString::from(
                "无法读取该文件；请确认它是 UTF-8 文本。",
            ));
            return;
        }
        state.set_persona_form_core(SharedString::from(text));
        state.set_persona_form_error(SharedString::from(""));
    }

    fn copy_logs(&self, _ui: &AppWindow) {
        let text = self.ui_sink.logs_text();
        if text.is_empty() {
            self.show_notice("info", "没有日志", "当前没有可复制的运行日志。");
            return;
        }
        if !desktop::copy_text(&text) {
            self.show_notice("warn", "复制失败", "当前桌面环境无法写入剪贴板。");
        }
    }

    fn create_user(self: &Arc<Self>, name: &str) {
        let name = util::trim(name);
        if name.is_empty() {
            self.show_notice("warn", "账号名为空", "请输入账号名后再创建。");
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_account_create_busy() {
            return;
        }
        if !self.cli.ready() {
            self.show_notice(
                "warn",
                "无法创建账号",
                "尚未部署 agent_server；请先在部署页完成部署。",
            );
            return;
        }
        state.set_account_create_busy(true);

        let this = self.clone();
        let worker_name = name.clone();
        self.run_background(move || {
            let created = this.cli.create_user(&worker_name, None);
            if !created.ok {
                let error = created.error;
                let log_error = error.clone();
                this.post(move |ui| {
                    let state = ui.global::<AppState>();
                    state.set_account_create_busy(false);
                    state.set_notice_kind(SharedString::from("error"));
                    state.set_notice_title(SharedString::from("创建账号失败"));
                    state.set_notice_text(SharedString::from(error));
                    state.set_notice_open(true);
                });
                this.append_log("ACCOUNT", "ERR", &format!("创建账号失败：{log_error}"));
                return;
            }
            let listed = this.cli.list_users(None);
            let created_user = created.value.user;
            let token = created.value.token;
            let post_name = worker_name.clone();
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_account_create_busy(false);
                let mut user = created_user;
                if user.name.is_empty() {
                    user.name = SharedString::from(post_name.clone());
                }

                let rows = if listed.ok {
                    let mut rows = listed.value;
                    if !contains_user(&rows, &user) {
                        rows.insert(0, user.clone());
                    }
                    rows
                } else {
                    upsert_user(snapshot_users(&state), &user)
                };
                let mut user_id = user.id.to_string();
                if user_id.is_empty() {
                    user_id = id_for_name(&rows, &user.name.to_string());
                }

                // 创建成功后的列表比任何在途刷新都新；让旧刷新结果作废。
                inner.users_request_seq.fetch_add(1, Ordering::SeqCst);
                publish_users(
                    ui,
                    rows,
                    if user_id.is_empty() {
                        None
                    } else {
                        Some(&user_id)
                    },
                );
                let state = ui.global::<AppState>();
                if !user_id.is_empty() {
                    state.set_selected_user_id(SharedString::from(user_id.clone()));
                    state.set_selected_user_name(user.name.clone());
                }
                state.set_account_dialog_open(false);
                state.set_account_form_name(SharedString::from(""));
                state.set_token_dialog_user(user.name.clone());
                state.set_token_dialog_value(SharedString::from(token.clone()));
                state.set_token_dialog_kind(SharedString::from("created"));
                state.set_token_dialog_open(true);
                state.set_account_token_user_id(SharedString::from(user_id));
                state.set_account_token_value(SharedString::from(token));
            });
            this.append_log("ACCOUNT", "OK", &format!("创建账号 {worker_name}"));
        });
    }

    fn issue_token(self: &Arc<Self>, user_id: &str) {
        let user_id = user_id.to_string();
        if user_id.is_empty() {
            self.show_notice("warn", "未选择账号", "请先选择账号后再签发令牌。");
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_account_token_busy() {
            return;
        }
        if !self.cli.ready() {
            self.show_notice(
                "warn",
                "无法签发令牌",
                "尚未部署 agent_server；请先在部署页完成部署。",
            );
            return;
        }

        let (id, name) = resolve_user(&state, &user_id);
        let lookup = if name.is_empty() {
            user_id.clone()
        } else {
            name.clone()
        };
        state.set_account_token_busy(true);

        let this = self.clone();
        self.run_background(move || {
            let created = this.cli.create_user(&lookup, None);
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_account_token_busy(false);
                if !created.ok {
                    let error = created.error.clone();
                    state.set_notice_kind(SharedString::from("error"));
                    state.set_notice_title(SharedString::from("签发令牌失败"));
                    state.set_notice_text(SharedString::from(error.clone()));
                    state.set_notice_open(true);
                    inner.append_log("ACCOUNT", "ERR", &format!("签发令牌失败：{error}"));
                    return;
                }
                let mut token_user = created.value.user.name.to_string();
                if token_user.is_empty() {
                    token_user = if name.is_empty() {
                        lookup.clone()
                    } else {
                        name.clone()
                    };
                }
                let mut token_id = created.value.user.id.to_string();
                if token_id.is_empty() {
                    token_id = if id.is_empty() {
                        user_id.clone()
                    } else {
                        id.clone()
                    };
                }
                let token = created.value.token.clone();
                state.set_token_dialog_user(SharedString::from(token_user.clone()));
                state.set_token_dialog_value(SharedString::from(token.clone()));
                state.set_token_dialog_kind(SharedString::from("issued"));
                state.set_token_dialog_open(true);
                state.set_account_token_user_id(SharedString::from(token_id));
                state.set_account_token_value(SharedString::from(token));
                inner.append_log("ACCOUNT", "OK", &format!("签发账号令牌 {token_user}"));
            });
        });
    }

    fn refresh_users_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if ui.global::<AppState>().get_users_busy() {
            return;
        }
        let request = self.users_request_seq.fetch_add(1, Ordering::SeqCst) + 1;
        ui.global::<AppState>().set_users_busy(true);

        let this = self.clone();
        self.run_background(move || {
            let ready = this.cli.ready();
            let listed = if ready {
                Some(this.cli.list_users(None))
            } else {
                None
            };
            let inner = this.clone();
            this.post(move |ui| {
                if request != inner.users_request_seq.load(Ordering::SeqCst) {
                    return;
                }
                let state = ui.global::<AppState>();
                state.set_users_busy(false);
                if !ready {
                    let empty: ModelRc<UserRow> =
                        ModelRc::new(VecModel::from(Vec::<UserRow>::new()));
                    state.set_users(empty);
                    state.set_selected_user_id(SharedString::from(""));
                    state.set_selected_user_name(SharedString::from(""));
                    clear_personas(&state);
                    return;
                }
                let Some(listed) = listed else {
                    return;
                };
                if !listed.ok {
                    inner.show_notice("warn", "账号列表刷新失败", &listed.error);
                    inner.append_log(
                        "ACCOUNT",
                        "ERR",
                        &format!("账号列表刷新失败：{}", listed.error),
                    );
                    return;
                }
                publish_users(ui, listed.value, None);
            });
        });
    }

    fn select_account(self: &Arc<Self>, user_id: &str) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if user_id.is_empty() {
            self.persona_request_seq.fetch_add(1, Ordering::SeqCst);
            state.set_selected_user_id(SharedString::from(""));
            state.set_selected_user_name(SharedString::from(""));
            state.set_personas_busy(false);
            clear_personas(&state);
            return;
        }
        let name = snapshot_users(&state)
            .into_iter()
            .find(|row| row.id == user_id)
            .map(|row| row.name.to_string())
            .unwrap_or_default();
        state.set_selected_user_id(SharedString::from(user_id));
        state.set_selected_user_name(SharedString::from(name));
        clear_personas(&state);
        self.refresh_personas_async(user_id);
    }

    fn refresh_personas_async(self: &Arc<Self>, user_id: &str) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if user_id.is_empty() {
            self.persona_request_seq.fetch_add(1, Ordering::SeqCst);
            state.set_personas_busy(false);
            clear_personas(&state);
            return;
        }

        let request = self.persona_request_seq.fetch_add(1, Ordering::SeqCst) + 1;
        state.set_personas_busy(true);
        let user_id = user_id.to_string();
        let this = self.clone();
        self.run_background(move || {
            let ready = this.cli.ready();
            let listed = if ready {
                Some(this.cli.list_personas(&user_id, None))
            } else {
                None
            };
            let inner = this.clone();
            this.post(move |ui| {
                if request != inner.persona_request_seq.load(Ordering::SeqCst) {
                    return;
                }
                let state = ui.global::<AppState>();
                state.set_personas_busy(false);
                if !ready {
                    clear_personas(&state);
                    return;
                }
                let Some(listed) = listed else {
                    return;
                };
                if !listed.ok {
                    clear_personas(&state);
                    inner.show_notice("warn", "角色列表刷新失败", &listed.error);
                    inner.append_log(
                        "PERSONA",
                        "ERR",
                        &format!("角色列表刷新失败：{}", listed.error),
                    );
                    return;
                }
                let model: ModelRc<PersonaRow> = ModelRc::new(VecModel::from(listed.value));
                state.set_personas(model);
            });
        });
    }

    fn create_persona(self: &Arc<Self>, user_id: &str, name: &str, core: &str) {
        let user_id = util::trim(user_id);
        let name = util::trim(name);
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if user_id.is_empty() {
            state.set_persona_form_error(SharedString::from("请先选择账号。"));
            return;
        }
        if name.is_empty() {
            state.set_persona_form_error(SharedString::from("角色名不能为空。"));
            return;
        }
        if state.get_persona_create_busy() {
            return;
        }
        if !self.cli.ready() {
            state.set_persona_form_error(SharedString::from(
                "尚未部署 agent_server；请先在部署页完成部署。",
            ));
            return;
        }
        state.set_persona_form_error(SharedString::from(""));
        state.set_persona_create_busy(true);

        let core_text = core.to_string();
        let this = self.clone();
        self.run_background(move || {
            let result = this.cli.create_persona(&user_id, &name, &core_text, None);
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_persona_create_busy(false);
                if !result.ok {
                    state.set_persona_form_error(SharedString::from(result.error.clone()));
                    inner.append_log("PERSONA", "ERR", &format!("创建角色失败：{}", result.error));
                    return;
                }
                state.set_persona_dialog_open(false);
                state.set_persona_form_name(SharedString::from(""));
                state.set_persona_form_core(SharedString::from(""));
                state.set_persona_form_error(SharedString::from(""));
                inner.append_log("PERSONA", "OK", &format!("创建角色 {name}"));
                let selected = state.get_selected_user_id().to_string();
                inner.refresh_personas_async(if selected.is_empty() {
                    &user_id
                } else {
                    &selected
                });
            });
        });
    }

    fn image_refresh_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_image_busy() {
            return;
        }
        state.set_image_busy(true);
        let root = self.cli.root();
        let this = self.clone();
        self.run_background(move || {
            let ready = this.cli.ready();
            let status = if ready {
                Some(this.cli.image_status(None))
            } else {
                None
            };
            let model = if ready {
                let env = EnvFile::read(&root.join(".env"));
                ModelScanner::new(root, env).flux()
            } else {
                Default::default()
            };
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_image_busy(false);
                if !ready {
                    return;
                }
                let Some(status) = status else {
                    return;
                };
                if !status.ok {
                    inner.show_notice("warn", "图像状态读取失败", &status.error);
                    inner.append_log(
                        "IMAGE",
                        "ERR",
                        &format!("图像状态读取失败：{}", status.error),
                    );
                    return;
                }
                let value = status.value;
                state.set_image(value.clone());
                state.set_image_form_provider(value.provider.clone());
                state.set_image_form_device(value.device.clone());
                state.set_image_form_dtype(value.dtype.clone());
                let mut row = state.get_image_model();
                row.state = SharedString::from(model.state);
                row.destination = SharedString::from(model.destination);
                row.detail = SharedString::from(model.detail);
                state.set_image_model(row);
                inner.refresh_overview(ui);
            });
        });
    }

    fn image_apply(self: &Arc<Self>, provider: &str, device: &str, dtype: &str) {
        if !matches!(provider, "flux" | "mock" | "disabled") {
            self.show_notice(
                "warn",
                "图像配置无效",
                "provider 必须是 flux、mock 或 disabled。",
            );
            return;
        }
        if !matches!(device, "cpu" | "cuda") || !matches!(dtype, "bf16" | "fp16" | "fp32") {
            self.show_notice("warn", "图像配置无效", "设备或精度不是允许的值。");
            return;
        }
        if provider == "flux" && device == "cpu" && dtype == "fp16" {
            self.show_notice(
                "warn",
                "图像配置无效",
                "纯 CPU FLUX 不支持 FP16，请选择 BF16 或 FP32。",
            );
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_image_busy() || self.model_terminal_running.load(Ordering::SeqCst) {
            return;
        }
        if !self.cli.ready() {
            self.show_notice("warn", "无法保存图像配置", "尚未部署 agent_server。");
            return;
        }
        state.set_image_busy(true);

        let provider = provider.to_string();
        let device = device.to_string();
        let dtype = dtype.to_string();
        let this = self.clone();
        self.run_background(move || {
            let result = this.cli.image_apply(&provider, &device, &dtype, None);
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_image_busy(false);
                if !result.ok {
                    inner.show_notice("error", "图像配置保存失败", &result.error);
                    inner.append_log(
                        "IMAGE",
                        "ERR",
                        &format!("图像配置保存失败：{}", result.error),
                    );
                    return;
                }
                state.set_image_form_provider(SharedString::from(provider.clone()));
                state.set_image_form_device(SharedString::from(device.clone()));
                state.set_image_form_dtype(SharedString::from(dtype.clone()));
                inner.append_log(
                    "IMAGE",
                    "OK",
                    &format!("图像配置已写入 .env：{provider} │ {device} │ {dtype}"),
                );
                inner.show_notice("ok", "图像配置已保存", "已写入 .env；重启服务器后生效。");
                inner.image_refresh_async();
            });
        });
    }

    fn image_disable_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_image_busy() || self.model_terminal_running.load(Ordering::SeqCst) {
            return;
        }
        if !self.cli.ready() {
            self.show_notice("warn", "无法关闭图像", "尚未部署 agent_server。");
            return;
        }
        state.set_image_busy(true);
        let this = self.clone();
        self.run_background(move || {
            let result = this.cli.image_disable(None);
            let inner = this.clone();
            this.post(move |ui| {
                ui.global::<AppState>().set_image_busy(false);
                if !result.ok {
                    inner.show_notice("error", "关闭图像失败", &result.error);
                    inner.append_log("IMAGE", "ERR", &format!("关闭图像失败：{}", result.error));
                    return;
                }
                inner.append_log("IMAGE", "OK", "图像已关闭");
                inner.show_notice("ok", "图像已关闭", "已写入 .env；重启服务器后生效。");
                inner.image_refresh_async();
            });
        });
    }

    fn model_terminal_run(self: &Arc<Self>, command: &str) {
        if self.model_terminal_running.load(Ordering::SeqCst) {
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let (title, args): (&'static str, Vec<&'static str>) = match command {
            "image" => ("FLUX 权重下载", vec!["download-image-model"]),
            "asr" => (
                "语音 ASR 权重下载",
                vec!["download-voice-models", "--model", "asr"],
            ),
            "tts" => (
                "语音 TTS 权重下载",
                vec!["download-voice-models", "--model", "tts"],
            ),
            "both" => (
                "语音 ASR + TTS 权重下载",
                vec!["download-voice-models", "--model", "both"],
            ),
            "memory" => ("BGE 记忆门控下载/预热", vec!["warm-memory-gate"]),
            _ => return,
        };
        let command_line = format!("$ python solvera.py {}", args.join(" "));
        let state = ui.global::<AppState>();
        state.set_model_terminal_open(true);
        state.set_model_terminal_title(SharedString::from(title));
        state.set_model_terminal_running(false);
        state.set_model_terminal_output(SharedString::from(format!("{command_line}\n\n")));
        state.set_model_terminal_state(SharedString::from("idle"));

        if !self.cli.ready() {
            state.set_model_terminal_state(SharedString::from("error"));
            state.set_model_terminal_output(SharedString::from(format!(
                "{command_line}\n\n[错误] 尚未部署 agent_server；请先在部署页创建 .venv。"
            )));
            return;
        }
        if self.deploy.running() {
            state.set_model_terminal_state(SharedString::from("error"));
            state.set_model_terminal_output(SharedString::from(format!(
                "{command_line}\n\n[错误] 部署正在进行，请等待结束后再下载权重。"
            )));
            return;
        }
        if state.get_image_busy() || state.get_voice_busy() {
            state.set_model_terminal_state(SharedString::from("error"));
            state.set_model_terminal_output(SharedString::from(format!(
                "{command_line}\n\n[错误] 图像/语音配置正在处理，请稍后再试。"
            )));
            return;
        }

        self.model_terminal_running.store(true, Ordering::SeqCst);
        state.set_model_terminal_running(true);
        state.set_model_terminal_state(SharedString::from("running"));
        let cancel = Arc::new(AtomicBool::new(false));
        *self
            .model_terminal_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(cancel.clone());
        let this = self.clone();
        let command = command.to_string();
        self.run_background(move || {
            let buffer = Arc::new(TerminalBuffer::new(this.ui_sink.clone()));
            buffer.clear();
            buffer.push(&command_line, true);

            let line_buffer = buffer.clone();
            let on_line: crate::process::LineFn = Arc::new(move |line: &str, _is_stderr: bool| {
                line_buffer.push(line, false);
            });

            let heartbeat_done = Arc::new(AtomicBool::new(false));
            let heartbeat = {
                let done = heartbeat_done.clone();
                let buffer = buffer.clone();
                std::thread::spawn(move || {
                    loop {
                        for _ in 0..20 {
                            if done.load(Ordering::SeqCst) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(250));
                        }
                        buffer.push("下载仍在进行中……", true);
                    }
                })
            };

            let result = this
                .cli
                .run_streaming(&args, Some(cancel), Some(on_line), None);
            heartbeat_done.store(true, Ordering::SeqCst);
            let _ = heartbeat.join();

            let outcome = download_outcome(&result);
            let (status_line, terminal_state) = match &outcome {
                Ok(()) => ("\n[exit 0] 完成".to_string(), "ok"),
                Err(error) if error == "已取消" => (
                    "\n[已取消] 下载已中止，已保留已下载的文件。".to_string(),
                    "cancelled",
                ),
                Err(error) => (format!("\n[失败] {error}"), "error"),
            };
            buffer.push(&status_line, true);
            let tail = buffer.tail();
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_model_terminal_output(SharedString::from(tail));
                state.set_model_terminal_running(false);
                state.set_model_terminal_state(SharedString::from(terminal_state));
                inner.model_terminal_running.store(false, Ordering::SeqCst);
                inner.clear_model_terminal_cancel();
                match command.as_str() {
                    "image" => inner.image_refresh_async(),
                    "asr" | "tts" | "both" => inner.voice_refresh_async(),
                    "memory" => inner.memory_refresh_async(),
                    _ => {}
                }
            });
        });
    }

    fn model_terminal_cancel(&self) {
        if let Some(flag) = self
            .model_terminal_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
        {
            flag.store(true, Ordering::SeqCst);
            self.append_log("MODEL", "WARN", "正在取消模型下载……");
            if let Some(ui) = self.ui.upgrade() {
                let state = ui.global::<AppState>();
                let mut output = state.get_model_terminal_output().to_string();
                output.push_str("\n[取消中] 正在终止下载进程……");
                state.set_model_terminal_output(SharedString::from(output));
            }
        }
    }

    fn clear_model_terminal_cancel(&self) {
        *self
            .model_terminal_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    fn memory_refresh_async(self: &Arc<Self>) {
        let root = self.cli.root();
        let this = self.clone();
        self.run_background(move || {
            if !this.cli.ready() {
                return;
            }
            let env = EnvFile::read(&root.join(".env"));
            let probe = ModelScanner::new(root, env).memory();
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                let mut row = state.get_memory_model();
                row.state = SharedString::from(probe.state);
                row.destination = SharedString::from(probe.destination);
                row.detail = SharedString::from(probe.detail);
                state.set_memory_model(row);
                inner.refresh_overview(ui);
            });
        });
    }

    fn voice_refresh_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_voice_busy() {
            return;
        }
        state.set_voice_busy(true);
        let root = self.cli.root();
        let this = self.clone();
        self.run_background(move || {
            let ready = this.cli.ready();
            let status = if ready {
                Some(this.cli.voice_status(None))
            } else {
                None
            };
            let (asr, tts) = if ready {
                let env = EnvFile::read(&root.join(".env"));
                let scanner = ModelScanner::new(root, env);
                (scanner.asr(), scanner.tts())
            } else {
                (Default::default(), Default::default())
            };
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_voice_busy(false);
                if !ready {
                    return;
                }
                let Some(status) = status else {
                    return;
                };
                if !status.ok {
                    inner.show_notice("warn", "语音状态读取失败", &status.error);
                    inner.append_log(
                        "VOICE",
                        "ERR",
                        &format!("语音状态读取失败：{}", status.error),
                    );
                    return;
                }
                let value = status.value;
                state.set_voice(value.clone());
                state.set_voice_form_provider(value.provider.clone());
                state.set_voice_form_asr_device(value.asr_device.clone());
                state.set_voice_form_tts_device(value.tts_device.clone());
                state.set_voice_form_reference(value.reference_enabled);

                let mut asr_row = state.get_asr_model();
                asr_row.state = SharedString::from(asr.state);
                asr_row.destination = SharedString::from(asr.destination);
                asr_row.detail = SharedString::from(asr.detail);
                state.set_asr_model(asr_row);

                let mut tts_row = state.get_tts_model();
                tts_row.state = SharedString::from(tts.state);
                tts_row.destination = SharedString::from(tts.destination);
                tts_row.detail = SharedString::from(tts.detail);
                state.set_tts_model(tts_row);
                inner.refresh_overview(ui);
            });
        });
    }

    fn voice_apply(self: &Arc<Self>, provider: &str, asr_device: &str, tts_device: &str) {
        if !matches!(provider, "local" | "mock" | "disabled") {
            self.show_notice(
                "warn",
                "语音配置无效",
                "provider 必须是 local、mock 或 disabled。",
            );
            return;
        }
        if !matches!(asr_device, "cpu" | "cuda") || !matches!(tts_device, "cpu" | "cuda") {
            self.show_notice("warn", "语音配置无效", "ASR/TTS 设备必须是 cpu 或 cuda。");
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_voice_busy() || self.model_terminal_running.load(Ordering::SeqCst) {
            return;
        }
        if !self.cli.ready() {
            self.show_notice("warn", "无法保存语音配置", "尚未部署 agent_server。");
            return;
        }
        state.set_voice_busy(true);

        let provider = provider.to_string();
        let asr_device = asr_device.to_string();
        let tts_device = tts_device.to_string();
        let this = self.clone();
        self.run_background(move || {
            let result = this
                .cli
                .voice_apply(&provider, &asr_device, &tts_device, None);
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_voice_busy(false);
                if !result.ok {
                    inner.show_notice("error", "语音配置保存失败", &result.error);
                    inner.append_log(
                        "VOICE",
                        "ERR",
                        &format!("语音配置保存失败：{}", result.error),
                    );
                    return;
                }
                state.set_voice_form_provider(SharedString::from(provider.clone()));
                state.set_voice_form_asr_device(SharedString::from(asr_device.clone()));
                state.set_voice_form_tts_device(SharedString::from(tts_device.clone()));
                inner.append_log(
                    "VOICE",
                    "OK",
                    &format!(
                        "语音配置已写入 .env：{provider} │ ASR {asr_device} │ TTS {tts_device}"
                    ),
                );
                inner.show_notice("ok", "语音配置已保存", "已写入 .env；重启服务器后生效。");
                inner.voice_refresh_async();
            });
        });
    }

    fn voice_disable_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if ui.global::<AppState>().get_voice_busy() {
            return;
        }
        if !self.cli.ready() {
            self.show_notice("warn", "无法关闭语音", "尚未部署 agent_server。");
            return;
        }
        ui.global::<AppState>().set_voice_busy(true);
        let this = self.clone();
        self.run_background(move || {
            let result = this.cli.voice_disable(None);
            let inner = this.clone();
            this.post(move |ui| {
                ui.global::<AppState>().set_voice_busy(false);
                if !result.ok {
                    inner.show_notice("error", "关闭语音失败", &result.error);
                    inner.append_log("VOICE", "ERR", &format!("关闭语音失败：{}", result.error));
                    return;
                }
                inner.append_log("VOICE", "OK", "语音已关闭");
                inner.show_notice("ok", "语音已关闭", "已写入 .env；重启服务器后生效。");
                inner.voice_refresh_async();
            });
        });
    }

    fn voice_reference_async(self: &Arc<Self>, enabled: bool) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_voice_busy() || self.model_terminal_running.load(Ordering::SeqCst) {
            state.set_voice_form_reference(state.get_voice().reference_enabled);
            return;
        }
        if !self.cli.ready() {
            state.set_voice_form_reference(state.get_voice().reference_enabled);
            self.show_notice("warn", "无法修改参考声音", "尚未部署 agent_server。");
            return;
        }
        state.set_voice_busy(true);

        let this = self.clone();
        self.run_background(move || {
            let result = this.cli.voice_reference(enabled, None);
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_voice_busy(false);
                if !result.ok {
                    state.set_voice_form_reference(state.get_voice().reference_enabled);
                    inner.show_notice("error", "参考声音设置失败", &result.error);
                    inner.append_log(
                        "VOICE",
                        "ERR",
                        &format!("参考声音设置失败：{}", result.error),
                    );
                    return;
                }
                state.set_voice_form_reference(enabled);
                inner.append_log(
                    "VOICE",
                    "OK",
                    if enabled {
                        "参考声音已启用"
                    } else {
                        "参考声音已关闭"
                    },
                );
                inner.show_notice(
                    "ok",
                    "参考声音设置已保存",
                    "已写入 .env；重启服务器后生效。参考声音仅用于音色参考。",
                );
                inner.voice_refresh_async();
            });
        });
    }

    fn server_start(&self, host: &str, port: &str, account: &str) {
        if self.deploy.running() {
            self.show_notice("warn", "部署正在进行", "请等待部署结束后再启动服务。");
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if !ui.global::<AppState>().get_server_dir_present() {
            self.show_notice("warn", "无法启动服务", "当前服务器目录缺少 solvera.py。");
            return;
        }
        self.server
            .start(host.to_string(), port.to_string(), account.to_string());
    }

    fn server_stop(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<AppState>().set_stop_confirm_open(false);
        }
        if !self.server.owns_process() {
            self.show_notice(
                "warn",
                "无法停止服务",
                "该服务由其他进程启动，GUI 不能停止它。",
            );
            return;
        }
        self.server.stop();
    }

    fn open_data_dir(&self, ui: &AppWindow) {
        let state = ui.global::<AppState>();
        let root = self.current_server_dir(ui);
        let mut directory = PathBuf::from(state.get_data_dir().to_string());
        if directory.as_os_str().is_empty() {
            let env = EnvFile::read(&root.join(".env"));
            match env.get("AGENT_DATA_DIR") {
                Some(value) if !value.is_empty() => {
                    directory = PathBuf::from(value);
                    if directory.is_relative() {
                        directory = root.join(directory);
                    }
                }
                _ => directory = root.join("data"),
            }
        } else if directory.is_relative() {
            directory = root.join(directory);
        }
        if !directory.is_dir() {
            self.show_notice(
                "warn",
                "数据目录不存在",
                "该目录尚未创建；启动服务或完成部署后会自动出现。",
            );
            return;
        }
        if !desktop::reveal_directory(&directory) {
            self.show_notice(
                "warn",
                "无法打开数据目录",
                "当前桌面环境没有可用的文件管理器。",
            );
        }
    }

    fn deploy_start(&self, request: &DeployRequest) {
        if self.deploy.running() {
            self.show_notice("warn", "部署已在进行", "请等待当前部署结束，或先取消。");
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if self.model_terminal_running.load(Ordering::SeqCst) {
            self.show_notice(
                "warn",
                "模型终端正在下载",
                "请等待下载结束或先取消，再开始部署。",
            );
            return;
        }
        self.sync_settings_from_ui(&ui);
        self.reload_cli_config(&ui);
        self.detect_server_directory(&ui);
        let state = ui.global::<AppState>();
        if !state.get_server_dir_present() {
            let text = "服务器目录缺少 solvera.py，请改选正确的 agent_server 目录。";
            state.set_deploy_error(SharedString::from(text));
            self.show_notice("error", "无法开始部署", text);
            return;
        }
        if !state.get_deploy_uv_present() {
            let text = "服务器目录缺少可执行的 uv，发布包不完整。";
            state.set_deploy_error(SharedString::from(text));
            self.show_notice("error", "无法开始部署", text);
            return;
        }
        if let Err(error) = self.save_settings() {
            self.show_notice("warn", "保存部署设置失败", &error);
        }
        state.set_deploy_error(SharedString::from(""));
        self.deploy.start(request.clone());
    }

    fn deploy_cancel(&self) {
        if !self.deploy.running() {
            return;
        }
        self.deploy.cancel();
    }

    fn deploy_check_server(&self, ui: &AppWindow) {
        self.sync_settings_from_ui(ui);
        self.reload_cli_config(ui);
        self.detect_server_directory(ui);
        let directory = self.current_server_dir(ui);
        let text = util::to_utf8(&directory);
        {
            let mut settings = self
                .settings
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            settings.server_dir = text.clone();
        }
        let state = ui.global::<AppState>();
        state.set_server_dir(SharedString::from(text));
        if let Err(error) = self.save_settings() {
            self.append_log("SYSTEM", "WARN", &format!("保存服务器目录失败：{error}"));
        }
        if !state.get_server_dir_present() {
            self.show_notice(
                "warn",
                "缺少服务器",
                "未在所选目录找到 solvera.py，请改选正确的 agent_server 目录。",
            );
        } else if !state.get_deploy_uv_present() {
            self.show_notice(
                "warn",
                "缺少 uv",
                "服务器目录缺少 uv（Windows 为 uv.exe），发布包不完整。",
            );
        }
    }

    fn config_refresh_async(self: &Arc<Self>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_config_busy() {
            return;
        }
        state.set_config_busy(true);
        let root = self.cli.root();
        let this = self.clone();
        self.run_background(move || {
            if !this.cli.ready() {
                this.post(|ui| {
                    let state = ui.global::<AppState>();
                    state.set_config_busy(false);
                    state.set_config_checked(false);
                    let model: ModelRc<ConfigRow> =
                        ModelRc::new(VecModel::from(Vec::<ConfigRow>::new()));
                    state.set_config_rows(model);
                });
                return;
            }

            let check = this.cli.check(None);
            let env = EnvFile::read(&root.join(".env"));
            let checked = check.ok;
            let check_error = check.error.clone();
            let summary = check.value;
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_config_busy(false);
                state.set_config_checked(checked);
                if checked {
                    state.set_last_check(SharedString::from(format!(
                        "{} · check",
                        util::now_local_datetime()
                    )));
                }

                let provider = if summary.model_provider.is_empty() {
                    env_value(&env, "MODEL_PROVIDER", "openai")
                } else {
                    summary.model_provider.clone()
                };
                let base_url = env_value(&env, "LLM_BASE_URL", "");
                let model = env_value(&env, "LLM_MODEL", "");
                let key_configured =
                    summary.model_key_configured || !env_value(&env, "LLM_API_KEY", "").is_empty();
                let host = if summary.server_host.is_empty() {
                    env_value(&env, "SERVER_HOST", "127.0.0.1")
                } else {
                    summary.server_host.clone()
                };
                let port = if summary.server_port.is_empty() {
                    env_value(&env, "SERVER_PORT", "8000")
                } else {
                    summary.server_port.clone()
                };
                let data_dir = if summary.data_dir.is_empty() {
                    env_value(&env, "AGENT_DATA_DIR", "")
                } else {
                    summary.data_dir.clone()
                };

                let image_provider = if summary.image_provider.is_empty() {
                    env_value(&env, "IMAGE_PROVIDER", "disabled")
                } else {
                    summary.image_provider.clone()
                };
                let image_device = if summary.image_device.is_empty() {
                    env_value(&env, "IMAGE_DEVICE", "cpu")
                } else {
                    summary.image_device.clone()
                };
                let image_dtype = if summary.image_dtype.is_empty() {
                    env_value(&env, "IMAGE_DTYPE", "bf16")
                } else {
                    summary.image_dtype.clone()
                };
                let voice_provider = if summary.voice_provider.is_empty() {
                    env_value(&env, "VOICE_PROVIDER", "disabled")
                } else {
                    summary.voice_provider.clone()
                };
                let voice_asr = if summary.voice_asr_device.is_empty() {
                    env_value(&env, "VOICE_ASR_DEVICE", "cpu")
                } else {
                    summary.voice_asr_device.clone()
                };
                let voice_tts = if summary.voice_tts_device.is_empty() {
                    env_value(&env, "VOICE_TTS_DEVICE", "cpu")
                } else {
                    summary.voice_tts_device.clone()
                };
                let reference_text =
                    util::to_lower(&env_value(&env, "VOICE_REFERENCE_ENABLED", ""));
                let voice_reference = summary.voice_reference_enabled
                    || matches!(reference_text.as_str(), "1" | "true" | "on" | "yes");

                state.set_config_form_provider(SharedString::from(provider.clone()));
                state.set_config_form_base_url(SharedString::from(base_url.clone()));
                state.set_config_form_model(SharedString::from(model.clone()));
                state.set_config_form_host(SharedString::from(host.clone()));
                state.set_config_form_port(SharedString::from(port.clone()));
                state.set_config_form_data_dir(SharedString::from(data_dir.clone()));
                state.set_data_dir(SharedString::from(data_dir.clone()));
                state.set_model_provider(SharedString::from(provider.clone()));

                let key_alert = provider == "openai" && !key_configured;
                let mut rows = Vec::with_capacity(16);
                rows.push(ConfigRow {
                    label: SharedString::from("MODEL_PROVIDER"),
                    value: SharedString::from(provider.clone()),
                    alert: key_alert,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("LLM_BASE_URL"),
                    value: SharedString::from(base_url),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("LLM_MODEL"),
                    value: SharedString::from(model),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("LLM_API_KEY"),
                    value: SharedString::from(if key_configured {
                        "已配置"
                    } else {
                        "未配置"
                    }),
                    alert: key_alert,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("SERVER_HOST"),
                    value: SharedString::from(host),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("SERVER_PORT"),
                    value: SharedString::from(port.clone()),
                    alert: net::valid_port(&port).is_none(),
                });
                let mut data_path = PathBuf::from(&data_dir);
                if data_path.is_relative() && !data_dir.is_empty() {
                    data_path = root.join(data_path);
                }
                rows.push(ConfigRow {
                    label: SharedString::from("AGENT_DATA_DIR"),
                    value: SharedString::from(data_dir.clone()),
                    alert: !data_dir.is_empty() && !util::writable_directory(&data_path),
                });
                rows.push(ConfigRow {
                    label: SharedString::from("IMAGE_PROVIDER"),
                    value: SharedString::from(image_provider),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("IMAGE_DEVICE"),
                    value: SharedString::from(image_device),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("IMAGE_DTYPE"),
                    value: SharedString::from(image_dtype),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("VOICE_PROVIDER"),
                    value: SharedString::from(voice_provider),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("VOICE_ASR_DEVICE"),
                    value: SharedString::from(voice_asr),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("VOICE_TTS_DEVICE"),
                    value: SharedString::from(voice_tts),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("VOICE_REFERENCE_ENABLED"),
                    value: SharedString::from(if voice_reference { "启用" } else { "关闭" }),
                    alert: false,
                });
                rows.push(ConfigRow {
                    label: SharedString::from("配置有效性"),
                    value: SharedString::from(if checked {
                        "通过".to_string()
                    } else if check_error.is_empty() {
                        "未通过".to_string()
                    } else {
                        check_error.clone()
                    }),
                    alert: !checked,
                });

                let config_model: ModelRc<ConfigRow> = ModelRc::new(VecModel::from(rows));
                state.set_config_rows(config_model);
                inner.refresh_overview(ui);
                if !checked {
                    let message = if check_error.is_empty() {
                        "solvera.py check 未通过".to_string()
                    } else {
                        check_error
                    };
                    inner.show_notice("warn", "配置读取失败", &message);
                    inner.append_log("CONFIG", "ERR", &format!("配置读取失败：{message}"));
                }
            });
        });
    }

    fn config_save(self: &Arc<Self>, form: &ConfigForm) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let state = ui.global::<AppState>();
        if state.get_config_busy() {
            return;
        }
        if self.model_terminal_running.load(Ordering::SeqCst) {
            self.show_notice(
                "warn",
                "模型终端正在下载",
                "请等待下载结束或先取消，再保存配置。",
            );
            return;
        }
        let provider = form.model_provider.to_string();
        let host = form.server_host.to_string();
        let port = form.server_port.to_string();
        let data_dir = form.data_dir.to_string();
        if provider != "openai" && provider != "mock" {
            self.show_notice("warn", "配置无效", "MODEL_PROVIDER 必须是 openai 或 mock。");
            return;
        }
        if host.is_empty() {
            self.show_notice("warn", "配置无效", "监听地址不能为空。");
            return;
        }
        if net::valid_port(&port).is_none() {
            self.show_notice("warn", "配置无效", "端口必须是 1–65535 的整数。");
            return;
        }
        if !self.cli.ready() {
            self.show_notice("warn", "无法保存配置", "尚未部署 agent_server。");
            return;
        }

        let env_path = self.current_server_dir(&ui).join(".env");
        let old_env = EnvFile::read(&env_path);
        let old_data_dir = env_value(&old_env, "AGENT_DATA_DIR", "");
        let mut values = BTreeMap::<String, String>::new();
        values.insert("MODEL_PROVIDER".to_string(), provider);
        values.insert("LLM_BASE_URL".to_string(), form.llm_base_url.to_string());
        values.insert("LLM_MODEL".to_string(), form.llm_model.to_string());
        if !form.llm_api_key.is_empty() {
            values.insert("LLM_API_KEY".to_string(), form.llm_api_key.to_string());
        }
        values.insert("SERVER_HOST".to_string(), host.clone());
        values.insert("SERVER_PORT".to_string(), port.clone());
        if !data_dir.is_empty() {
            values.insert("AGENT_DATA_DIR".to_string(), data_dir.clone());
        }
        let keys_written = values.len();
        let data_dir_changed = !data_dir.is_empty() && data_dir != old_data_dir;

        state.set_config_busy(true);
        let this = self.clone();
        self.run_background(move || {
            let result = EnvFile::update(&env_path, &values);
            let inner = this.clone();
            this.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_config_busy(false);
                if let Err(error) = result {
                    inner.show_notice("error", "配置保存失败", &error);
                    inner.append_log("CONFIG", "ERR", &format!("配置保存失败：{error}"));
                    return;
                }
                state.set_config_form_api_key(SharedString::from(""));
                state.set_deploy_host(SharedString::from(host.clone()));
                state.set_deploy_port(SharedString::from(port.clone()));
                inner.append_log(
                    "CONFIG",
                    "OK",
                    &format!("配置已写入 .env（{keys_written} 个键）"),
                );
                inner.show_notice(
                    "ok",
                    "配置已保存",
                    if data_dir_changed {
                        "已写入 .env；旧数据仍在原目录，不会自动迁移。重启服务器后生效。"
                    } else {
                        "已写入 .env；重启服务器后生效。"
                    },
                );
                inner.config_refresh_async();
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn strips_ansi_control_sequences() {
        assert_eq!(strip_ansi("abc\u{1b}[A"), "abc");
        assert_eq!(strip_ansi("\u{1b}[2Kline"), "line");
    }

    #[test]
    #[ignore = "requires a display and python3; run with --ignored --test-threads=1"]
    fn runs_model_terminal_download_and_refreshes_state() {
        let root =
            std::env::temp_dir().join(format!("solvera-download-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".venv").join("bin")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        let write_executable = |path: &std::path::Path, text: &str| {
            let mut file = std::fs::File::create(path).unwrap();
            file.write_all(text.as_bytes()).unwrap();
            drop(file);
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(path, permissions).unwrap();
        };
        write_executable(
            &root.join(".venv").join("bin").join("python"),
            "#!/bin/sh\nexec python3 \"$@\"\n",
        );
        write_executable(
            &root.join("solvera.py"),
            r#"import json, os, sys, time
args = sys.argv[1:]
base = os.path.dirname(os.path.abspath(__file__))
if args[:1] == ["download-image-model"]:
    for pct in (5, 50, 100):
        sys.stderr.write(f"Fetching files: {pct}%|##   |\r")
        sys.stderr.flush()
        time.sleep(0.03)
    target = os.path.join(base, "data", ".cache", "flux")
    os.makedirs(target, exist_ok=True)
    open(os.path.join(target, "model_index.json"), "w").write("{}")
    open(os.path.join(target, "model.safetensors"), "w").write("x")
    print(json.dumps({"status": "downloaded"}))
elif args[:2] == ["image", "status"]:
    print(json.dumps({"status": {"provider": "flux", "device": "cpu", "dtype": "bf16"}}))
elif args[:1] == ["check"]:
    print(json.dumps({"ok": True, "model_provider": "openai", "model_key_configured": True}))
elif args[:1] == ["list-users"]:
    print("[]")
else:
    print(json.dumps({"ok": True}))
"#,
        );

        let config = root.join("config");
        std::fs::create_dir_all(config.join("solvera-console")).unwrap();
        std::fs::write(
            config.join("solvera-console").join("settings.json"),
            format!(
                "{{\"server_dir\":\"{}\",\"page\":4}}\n",
                root.to_string_lossy()
            ),
        )
        .unwrap();
        // 测试专用：让 SettingsStore 指向临时配置目录。
        unsafe { std::env::set_var("XDG_CONFIG_HOME", &config) };

        let ui = crate::AppWindow::new().unwrap();
        let backend = Backend::new(&ui);
        backend.bind_events(&ui);
        backend.initialize(&ui);

        let weak = ui.as_weak();
        let ticks = Arc::new(AtomicU64::new(0));
        let started = Arc::new(AtomicBool::new(false));
        let saw_percent = Arc::new(AtomicBool::new(false));
        let timer = slint::Timer::default();
        {
            let weak = weak.clone();
            let ticks = ticks.clone();
            let started = started.clone();
            let saw_percent = saw_percent.clone();
            let backend = backend.clone();
            timer.start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_millis(50),
                move || {
                    let Some(ui) = weak.upgrade() else {
                        let _ = slint::quit_event_loop();
                        return;
                    };
                    let state = ui.global::<AppState>();
                    if !started.load(Ordering::SeqCst) && !state.get_image_busy() {
                        started.store(true, Ordering::SeqCst);
                        backend.model_terminal_run("image");
                    }
                    if state.get_model_terminal_output().contains('%') {
                        saw_percent.store(true, Ordering::SeqCst);
                    }
                    let finished = started.load(Ordering::SeqCst)
                        && !state.get_model_terminal_running()
                        && state.get_model_terminal_state() == "ok"
                        && state.get_image_model().state == "ready";
                    if finished || ticks.fetch_add(1, Ordering::SeqCst) > 200 {
                        let _ = slint::quit_event_loop();
                    }
                },
            );
        }
        slint::run_event_loop().unwrap();
        timer.stop();

        {
            let state = ui.global::<AppState>();
            assert!(
                !state.get_model_terminal_running(),
                "download did not finish"
            );
            assert_eq!(state.get_model_terminal_state(), "ok");
            assert_eq!(state.get_image_model().state, "ready");
            let output = state.get_model_terminal_output();
            assert!(output.contains("$ python solvera.py download-image-model"));
            assert!(output.contains("[exit 0]"));
        }
        assert!(
            saw_percent.load(Ordering::SeqCst),
            "terminal never showed progress output"
        );
        assert!(
            root.join("data")
                .join(".cache")
                .join("flux")
                .join("model_index.json")
                .is_file()
        );

        backend.shutdown();
        drop(ui);
        let _ = std::fs::remove_dir_all(&root);
    }
}
