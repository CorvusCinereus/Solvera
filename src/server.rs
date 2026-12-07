use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, SharedString};

use crate::cli::SolveraCli;
use crate::desktop;
use crate::env_file::EnvFile;
use crate::http;
use crate::json_util;
use crate::net;
use crate::process::{ProcessRunner, ProcessSpec};
use crate::settings::SettingsStore;
use crate::ui_sink::UiSink;
use crate::util;
use crate::{AppState, ImageStatus, VoiceStatus};

#[derive(Clone, Debug, Default)]
pub struct Health {
    #[allow(dead_code)]
    pub ok: bool,
    pub version: String,
    pub image_provider: String,
    pub image_device: String,
    pub voice_provider: String,
    pub voice_reference_enabled: bool,
}

pub struct ServerService {
    cli: Arc<SolveraCli>,
    process: Arc<ProcessRunner>,
    ui: Arc<UiSink>,
    settings: SettingsStore,
    worker: Mutex<Option<JoinHandle<()>>>,
    server_thread: Mutex<Option<JoinHandle<()>>>,
    busy: AtomicBool,
    server_stop: Arc<AtomicBool>,
    owned: AtomicBool,
    process_running: AtomicBool,
    server_pid: Arc<AtomicI32>,
    process_error: Mutex<String>,
    started_at: Mutex<Option<Instant>>,
    endpoint: Mutex<String>,
    bind_host: Mutex<String>,
    bind_port: Mutex<String>,
}

fn connect_host_for(bind_host: &str) -> String {
    if bind_host.is_empty() || bind_host == "0.0.0.0" || bind_host == "::" || bind_host == "[::]" {
        return "127.0.0.1".to_string();
    }
    if bind_host.contains(':') && !bind_host.starts_with('[') {
        return format!("[{bind_host}]");
    }
    bind_host.to_string()
}

fn endpoint_for(host: &str, port: &str) -> String {
    format!("http://{}:{}", connect_host_for(host), port)
}

impl ServerService {
    pub fn new(
        cli: Arc<SolveraCli>,
        process: Arc<ProcessRunner>,
        ui: Arc<UiSink>,
        settings: SettingsStore,
    ) -> Self {
        Self {
            cli,
            process,
            ui,
            settings,
            worker: Mutex::new(None),
            server_thread: Mutex::new(None),
            busy: AtomicBool::new(false),
            server_stop: Arc::new(AtomicBool::new(false)),
            owned: AtomicBool::new(false),
            process_running: AtomicBool::new(false),
            server_pid: Arc::new(AtomicI32::new(-1)),
            process_error: Mutex::new(String::new()),
            started_at: Mutex::new(None),
            endpoint: Mutex::new(String::new()),
            bind_host: Mutex::new(String::new()),
            bind_port: Mutex::new(String::new()),
        }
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

    fn join_server_thread(&self) {
        if let Some(handle) = self
            .server_thread
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }

    pub fn owns_process(&self) -> bool {
        self.owned.load(Ordering::SeqCst) || self.process_running.load(Ordering::SeqCst)
    }

    pub fn start(self: &Arc<Self>, host: String, port: String, create_user: String) {
        if self.busy.swap(true, Ordering::SeqCst) {
            self.ui
                .show_notice("warn", "服务正在处理", "请等待当前启动或停止操作结束。");
            return;
        }
        self.join_worker();
        let this = self.clone();
        let handle = std::thread::spawn(move || {
            let mut error = String::new();
            if !this.start_blocking(host, port, &create_user, None, &mut error) {
                this.ui.show_notice("error", "服务启动失败", &error);
                this.ui.append_log("SERVER", "ERR", &error);
                this.ui.post(|ui| {
                    let state = ui.global::<AppState>();
                    state.set_server_running(false);
                    state.set_server_busy(false);
                    if state.get_server_health().to_string() == "starting" {
                        state.set_server_health(SharedString::from("unreachable"));
                    }
                });
            }
            this.busy.store(false, Ordering::SeqCst);
        });
        *self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handle);
    }

    pub fn stop(self: &Arc<Self>) {
        if !self.owns_process() {
            self.ui.show_notice(
                "warn",
                "无法停止服务",
                "该服务由其他进程启动，GUI 不能停止它。",
            );
            return;
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.join_worker();
        let this = self.clone();
        let handle = std::thread::spawn(move || {
            let mut error = String::new();
            if !this.stop_blocking(&mut error) {
                this.ui.show_notice("warn", "停止服务失败", &error);
            }
            this.busy.store(false, Ordering::SeqCst);
        });
        *self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handle);
    }

    pub fn refresh(self: &Arc<Self>) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.join_worker();
        let this = self.clone();
        let handle = std::thread::spawn(move || {
            this.run_refresh();
            this.busy.store(false, Ordering::SeqCst);
        });
        *self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handle);
    }

    pub fn open_ui(&self) {
        let mut current = self
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if current.is_empty() {
            let mut host = String::new();
            let mut port = String::new();
            self.resolve_bind_address(&mut host, &mut port);
            if net::valid_port(&port).is_some() {
                current = endpoint_for(&host, &port);
            }
        }
        if current.is_empty() {
            self.ui.show_notice(
                "warn",
                "无法打开测试台",
                "服务地址尚未确定，请先启动或刷新服务。",
            );
            return;
        }
        if !desktop::open_url(&format!("{current}/")) {
            self.ui
                .show_notice("warn", "无法打开测试台", "当前桌面环境没有可用的浏览器。");
        }
    }

    pub fn probe(&self, timeout: Duration) -> Option<Health> {
        let mut url = self
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if url.is_empty() {
            let mut host = String::new();
            let mut port = String::new();
            self.resolve_bind_address(&mut host, &mut port);
            if !host.is_empty() && !port.is_empty() {
                url = endpoint_for(&host, &port);
            }
        }
        if url.is_empty() {
            return None;
        }
        let body = http::get(&format!("{url}/health"), timeout)?;
        let parsed = json_util::parse_first(&body)?;
        if !parsed.is_object() {
            return None;
        }
        Some(Health {
            ok: true,
            version: json_util::field_string(&parsed, "version"),
            image_provider: util::to_lower(&json_util::field_string(&parsed, "image_provider")),
            image_device: util::to_lower(&json_util::field_string(&parsed, "image_device")),
            voice_provider: util::to_lower(&json_util::field_string(&parsed, "voice_provider")),
            voice_reference_enabled: parsed
                .get("voice_reference_enabled")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
        })
    }

    pub fn start_blocking(
        self: &Arc<Self>,
        mut host: String,
        mut port: String,
        create_user: &str,
        cancel: Option<Arc<AtomicBool>>,
        error: &mut String,
    ) -> bool {
        if self.owned.load(Ordering::SeqCst) {
            *error = "服务已由本控制台启动。".to_string();
            return false;
        }
        if !self.cli.ready() {
            *error = "尚未部署：缺少 .venv 或 solvera.py。".to_string();
            return false;
        }

        self.resolve_bind_address(&mut host, &mut port);
        let Some(port_number) = net::valid_port(&port) else {
            *error = "端口无效，必须是 1–65535 的整数。".to_string();
            return false;
        };
        if !net::port_available(&host, port_number) {
            *error = format!("端口 {port} 已被占用：请停止占用进程或修改端口。");
            return false;
        }

        if !create_user.is_empty() {
            let created = self.cli.create_user(create_user, cancel.clone());
            if !created.ok {
                *error = format!("创建初始账号失败：{}", created.error);
                return false;
            }
            let name = created.value.user.name.to_string();
            let token = created.value.token.clone();
            self.ui.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_token_dialog_user(SharedString::from(name));
                state.set_token_dialog_value(SharedString::from(token));
                state.set_token_dialog_kind(SharedString::from("created"));
                state.set_token_dialog_open(true);
            });
            self.ui.append_log(
                "SERVER",
                "OK",
                &format!("已创建初始账号 {}", created.value.user.name),
            );
        }

        self.join_server_thread();
        self.server_stop.store(false, Ordering::SeqCst);
        self.process_running.store(true, Ordering::SeqCst);
        self.server_pid.store(-1, Ordering::SeqCst);
        *self
            .process_error
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = String::new();
        *self
            .bind_host
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = host.clone();
        *self
            .bind_port
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = port.clone();
        let current_endpoint = endpoint_for(&host, &port);
        *self
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = current_endpoint.clone();
        *self
            .started_at
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Instant::now());

        {
            let host_ui = host.clone();
            let port_ui = port.clone();
            let endpoint_ui = current_endpoint.clone();
            self.ui.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_server_busy(true);
                state.set_server_running(false);
                state.set_server_health(SharedString::from("starting"));
                state.set_server_endpoint(SharedString::from(endpoint_ui));
                state.set_server_host(SharedString::from(host_ui));
                state.set_server_port(SharedString::from(port_ui));
                state.set_server_pid(SharedString::from(""));
                state.set_server_uptime(SharedString::from(""));
            });
        }
        self.ui
            .append_log("SERVER", "INFO", "正在启动 solvera.py serve");

        let root = self.cli.root();
        let spec = ProcessSpec {
            program: self.cli.core_python(),
            args: vec![
                util::to_utf8(&root.join("solvera.py")),
                "serve".to_string(),
                "--host".to_string(),
                host.clone(),
                "--port".to_string(),
                port.clone(),
            ],
            cwd: Some(root.clone()),
            env: vec![(
                "VIRTUAL_ENV".to_string(),
                util::to_utf8(&root.join(".venv")),
            )],
            merge_stderr: false,
            timeout: None,
            split_carriage_returns: false,
        };

        let this = self.clone();
        let stop = self.server_stop.clone();
        let ui = self.ui.clone();
        let pid = self.server_pid.clone();
        let on_line: crate::process::LineFn = Arc::new(move |line: &str, _is_stderr: bool| {
            if line.is_empty() {
                return;
            }
            let lower = util::to_lower(line);
            let level = if lower.contains("error") || lower.contains("traceback") {
                "ERR"
            } else if lower.contains("warning") {
                "WARN"
            } else {
                "INFO"
            };
            ui.append_log("SERVER", level, line);
        });
        let handle = std::thread::spawn(move || {
            let result = this
                .process
                .run(&spec, Some(on_line), Some(stop), Some(pid));
            this.process_running.store(false, Ordering::SeqCst);
            {
                let mut message = this
                    .process_error
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                *message = util::last_non_empty_line(&result.err);
                if message.is_empty() {
                    *message = util::last_non_empty_line(&result.out);
                }
                if message.is_empty() {
                    *message = format!("serve 退出码 {}", result.exit_code);
                }
            }
            this.owned.store(false, Ordering::SeqCst);
            this.server_pid.store(-1, Ordering::SeqCst);
            let stopped = result.cancelled;
            this.ui.post(move |ui| {
                let state = ui.global::<AppState>();
                state.set_server_running(false);
                state.set_server_pid(SharedString::from(""));
                state.set_server_uptime(SharedString::from(""));
                state.set_server_health(SharedString::from(if stopped {
                    "unknown"
                } else {
                    "unreachable"
                }));
            });
        });
        *self
            .server_thread
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handle);

        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if self.server_stop.load(Ordering::SeqCst) {
                self.join_server_thread();
                self.ui.post(|ui| {
                    ui.global::<AppState>().set_server_busy(false);
                });
                *error = "已取消".to_string();
                return false;
            }
            if let Some(flag) = &cancel {
                if flag.load(Ordering::SeqCst) {
                    self.server_stop.store(true, Ordering::SeqCst);
                    self.join_server_thread();
                    self.ui.post(|ui| {
                        ui.global::<AppState>().set_server_busy(false);
                    });
                    *error = "已取消".to_string();
                    return false;
                }
            }
            if !self.process_running.load(Ordering::SeqCst) {
                self.join_server_thread();
                let message = self
                    .process_error
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone();
                self.ui.post(|ui| {
                    ui.global::<AppState>().set_server_busy(false);
                });
                *error = if message.is_empty() {
                    "服务进程提前退出".to_string()
                } else {
                    message
                };
                return false;
            }

            if let Some(health) = self.probe(Duration::from_millis(1500)) {
                self.owned.store(true, Ordering::SeqCst);
                self.apply_health(&health);
                self.update_uptime();
                self.ui
                    .append_log("SERVER", "OK", "服务已启动并响应 /health");
                return true;
            }
            std::thread::sleep(Duration::from_secs(1));
        }

        self.server_stop.store(true, Ordering::SeqCst);
        self.join_server_thread();
        self.ui.post(|ui| {
            ui.global::<AppState>().set_server_busy(false);
        });
        *error = "服务在 60 秒内没有通过 /health，请查看日志与配置。".to_string();
        false
    }

    pub fn stop_blocking(&self, error: &mut String) -> bool {
        if !self.owned.load(Ordering::SeqCst) && !self.process_running.load(Ordering::SeqCst) {
            *error = "该服务由其他进程启动，GUI 不能停止它。".to_string();
            return false;
        }
        self.server_stop.store(true, Ordering::SeqCst);
        self.join_server_thread();
        self.owned.store(false, Ordering::SeqCst);
        self.server_pid.store(-1, Ordering::SeqCst);
        self.ui.post(|ui| {
            let state = ui.global::<AppState>();
            state.set_server_running(false);
            state.set_server_pid(SharedString::from(""));
            state.set_server_uptime(SharedString::from(""));
            state.set_server_health(SharedString::from("unknown"));
            state.set_server_busy(false);
        });
        self.ui.append_log("SERVER", "OK", "服务已停止");
        true
    }

    fn run_refresh(&self) {
        let mut endpoint = self
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if endpoint.is_empty() {
            let mut host = String::new();
            let mut port = String::new();
            self.resolve_bind_address(&mut host, &mut port);
            if net::valid_port(&port).is_some() {
                endpoint = endpoint_for(&host, &port);
                *self
                    .endpoint
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = endpoint.clone();
            }
        }

        if let Some(health) = self.probe(Duration::from_millis(1500)) {
            self.apply_health(&health);
            if self.owned.load(Ordering::SeqCst) {
                self.update_uptime();
            }
            return;
        }

        let starting =
            self.process_running.load(Ordering::SeqCst) && self.owned.load(Ordering::SeqCst);
        self.ui.post(move |ui| {
            let state = ui.global::<AppState>();
            state.set_server_running(false);
            state.set_server_health(SharedString::from(if starting {
                "starting"
            } else {
                "unreachable"
            }));
        });
        if !self.process_running.load(Ordering::SeqCst) {
            self.owned.store(false, Ordering::SeqCst);
            self.ui.post(|ui| {
                let state = ui.global::<AppState>();
                state.set_server_pid(SharedString::from(""));
                state.set_server_uptime(SharedString::from(""));
            });
        }
    }

    fn apply_health(&self, health: &Health) {
        let endpoint = self
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let host = self
            .bind_host
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let port = self
            .bind_port
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let pid = self.server_pid.load(Ordering::SeqCst);
        let pid = if self.owned.load(Ordering::SeqCst) && pid > 0 {
            pid.to_string()
        } else {
            String::new()
        };
        let health = health.clone();
        self.ui.post(move |ui| {
            let state = ui.global::<AppState>();
            state.set_server_running(true);
            state.set_server_health(SharedString::from("ok"));
            state.set_server_version(SharedString::from(health.version.clone()));
            state.set_server_endpoint(SharedString::from(endpoint));
            state.set_server_host(SharedString::from(host));
            state.set_server_port(SharedString::from(port));
            state.set_server_pid(SharedString::from(pid.clone()));
            state.set_server_busy(false);
            if pid.is_empty() {
                state.set_server_uptime(SharedString::from("—"));
            }
            let mut image: ImageStatus = state.get_image();
            image.provider = SharedString::from(health.image_provider.clone());
            image.device = SharedString::from(health.image_device.clone());
            state.set_image(image);
            let mut voice: VoiceStatus = state.get_voice();
            voice.provider = SharedString::from(health.voice_provider.clone());
            voice.reference_enabled = health.voice_reference_enabled;
            state.set_voice(voice);
        });
    }

    fn resolve_bind_address(&self, host: &mut String, port: &mut String) {
        if host.is_empty() || port.is_empty() {
            let values = EnvFile::read(&self.cli.root().join(".env"));
            if host.is_empty() {
                if let Some(value) = values.get("SERVER_HOST") {
                    *host = value.clone();
                }
            }
            if port.is_empty() {
                if let Some(value) = values.get("SERVER_PORT") {
                    *port = value.clone();
                }
            }
        }
        if host.is_empty() {
            let current = self.settings.load();
            *host = if current.host.is_empty() {
                "127.0.0.1".to_string()
            } else {
                current.host
            };
        }
        if port.is_empty() {
            let current = self.settings.load();
            *port = if current.port.is_empty() {
                "8000".to_string()
            } else {
                current.port
            };
        }
    }

    fn update_uptime(&self) {
        let started = *self
            .started_at
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(started) = started else {
            return;
        };
        let elapsed = started.elapsed().as_secs() as i64;
        let text = util::format_duration(elapsed);
        self.ui.post(move |ui| {
            ui.global::<AppState>()
                .set_server_uptime(SharedString::from(text));
        });
    }

    pub fn shutdown(&self) {
        self.server_stop.store(true, Ordering::SeqCst);
        self.join_worker();
        self.join_server_thread();
    }
}

impl Drop for ServerService {
    fn drop(&mut self) {
        self.server_stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        if let Some(handle) = self
            .server_thread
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
    use crate::ui_sink::UiSink;
    use std::io::Write;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    fn write_executable(path: &std::path::Path, text: &str) {
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        drop(file);
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[test]
    fn starts_and_stops_serve_process() {
        let root = std::env::temp_dir().join(format!("solvera-server-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".venv").join("bin")).unwrap();
        write_executable(
            &root.join(".venv").join("bin").join("python"),
            "#!/bin/sh\nexec python3 \"$@\"\n",
        );
        write_executable(
            &root.join("solvera.py"),
            r#"import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
args = sys.argv[1:]
if args[:1] == ["serve"]:
    port = int(args[args.index("--port") + 1])
    host = args[args.index("--host") + 1]
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            body = json.dumps({"version": "v0.2.0", "image_provider": "flux", "image_device": "cpu", "voice_provider": "local", "voice_reference_enabled": False}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        def log_message(self, *args):
            pass
    HTTPServer((host, port), Handler).serve_forever()
"#,
        );

        let ui = Arc::new(UiSink::new(slint::Weak::<crate::AppWindow>::default()));
        let process = Arc::new(ProcessRunner::new());
        let cli = Arc::new(SolveraCli::new(root.clone(), process.clone()));
        let server = Arc::new(ServerService::new(cli, process, ui, SettingsStore::new()));

        // 端口由系统临时分配；并行测试时偶发被其他进程抢占，重试几次。
        let mut started = false;
        let mut last_error = String::new();
        for _ in 0..5 {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            let mut error = String::new();
            if server.start_blocking(
                "127.0.0.1".to_string(),
                port.to_string(),
                "",
                None,
                &mut error,
            ) {
                started = true;
                break;
            }
            last_error = error;
            server.shutdown();
        }
        assert!(started, "start failed: {last_error}");
        assert!(server.owns_process());
        assert!(server.probe(Duration::from_millis(1000)).is_some());

        let mut error = String::new();
        assert!(server.stop_blocking(&mut error), "stop failed: {error}");
        assert!(!server.owns_process());

        let _ = std::fs::remove_dir_all(&root);
    }
}
