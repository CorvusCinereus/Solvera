use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::util;
use crate::{AppWindow, LogLine};

const MAX_LOGS: usize = 500;
const MAX_LOG_TEXT: usize = 2000;

thread_local! {
    // AppState.logs 与这个 VecModel 是同一个对象；只在 UI 线程访问。
    static LOG_MODEL: RefCell<Option<Rc<VecModel<LogLine>>>> = const { RefCell::new(None) };
}

fn single_line(mut text: String, limit: usize) -> String {
    text = text
        .chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect();
    if text.chars().count() > limit {
        text = text.chars().take(limit).collect();
    }
    text
}

/// 后台线程写 UI 的唯一入口：日志模型、提示、任意投递任务。
pub struct UiSink {
    ui: slint::Weak<AppWindow>,
    logs: Mutex<Vec<LogLine>>,
    dirty: AtomicBool,
    alive: Arc<AtomicBool>,
}

impl UiSink {
    pub fn new(ui: slint::Weak<AppWindow>) -> Self {
        Self {
            ui,
            logs: Mutex::new(Vec::new()),
            dirty: AtomicBool::new(true),
            alive: Arc::new(AtomicBool::new(true)),
        }
    }

    /// 在 UI 线程把 AppState.logs 绑定到固定的 VectorModel。
    pub fn bind(&self, ui: &AppWindow) {
        let model = Rc::new(VecModel::from(self.snapshot()));
        LOG_MODEL.with(|cell| {
            *cell.borrow_mut() = Some(model.clone());
        });
        ui.global::<crate::AppState>()
            .set_logs(ModelRc::from(model));
    }

    /// 把任务投递到 UI 线程；组件销毁后丢弃。
    pub fn post<F>(&self, task: F)
    where
        F: FnOnce(&AppWindow) + Send + 'static,
    {
        let weak = self.ui.clone();
        let alive = self.alive.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if !alive.load(Ordering::Relaxed) {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                task(&ui);
            }
        });
    }

    pub fn append_log(&self, scope: &str, level: &str, text: &str) {
        let scope = single_line(util::sanitize_secrets(scope.to_string()), 32);
        let level = single_line(util::sanitize_secrets(level.to_string()), 16);
        let text = single_line(util::sanitize_secrets(text.to_string()), MAX_LOG_TEXT);
        let line = LogLine {
            time: SharedString::from(util::now_local_hms()),
            scope: SharedString::from(scope),
            level: SharedString::from(level),
            text: SharedString::from(text),
        };
        let mut logs = self.logs.lock().unwrap_or_else(|error| error.into_inner());
        logs.insert(0, line);
        logs.truncate(MAX_LOGS);
        drop(logs);
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn show_notice(&self, kind: &str, title: &str, text: &str) {
        let kind = single_line(util::sanitize_secrets(kind.to_string()), 32);
        let title = single_line(util::sanitize_secrets(title.to_string()), 200);
        let text = single_line(util::sanitize_secrets(text.to_string()), 2000);
        self.post(move |ui| {
            let state = ui.global::<crate::AppState>();
            state.set_notice_kind(SharedString::from(kind));
            state.set_notice_title(SharedString::from(title));
            state.set_notice_text(SharedString::from(text));
            state.set_notice_open(true);
        });
    }

    /// UI 线程：把待处理的日志快照同步到 AppState.logs。
    pub fn flush(&self) {
        if !self.alive.load(Ordering::Relaxed) {
            return;
        }
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let logs = self.snapshot();
        self.post(move |_ui| {
            LOG_MODEL.with(|cell| {
                if let Some(model) = cell.borrow().as_ref() {
                    model.set_vec(logs);
                }
            });
        });
    }

    pub fn clear_logs(&self) {
        let mut logs = self.logs.lock().unwrap_or_else(|error| error.into_inner());
        logs.clear();
        drop(logs);
        self.dirty.store(false, Ordering::Relaxed);
        self.post(|_ui| {
            LOG_MODEL.with(|cell| {
                if let Some(model) = cell.borrow().as_ref() {
                    model.clear();
                }
            });
        });
    }

    pub fn snapshot(&self) -> Vec<LogLine> {
        self.logs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn logs_text(&self) -> String {
        let logs = self.snapshot();
        let mut result = String::new();
        for line in logs {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&format!(
                "{} {} {} {}",
                line.time, line.scope, line.level, line.text
            ));
        }
        result
    }
}

impl Drop for UiSink {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Ok(mut logs) = self.logs.lock() {
            logs.clear();
        }
    }
}
