// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures_util::StreamExt;
use slint::{ComponentHandle, Model, SharedString};
use tokio::time::sleep;

use crate::{
    AppWindow, ChatHistory, SessionStore, Solvera,
    api::{ApiClient, ApiError, ConversationPurpose, Run, RunEventKind, RunRequest},
    config::{ConfigStore, now_seconds},
    state::ChatTarget,
};

/// The kinds of turn the UI can eventually send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMode {
    Text,
    Image,
    Voice,
    Coding,
}

impl ChatMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "文本",
            Self::Image => "图片",
            Self::Voice => "语音",
            Self::Coding => "Coding",
        }
    }

    pub fn is_implemented(self) -> bool {
        matches!(self, Self::Text)
    }
}

static NEXT_MESSAGE_SEQ: AtomicI32 = AtomicI32::new(-1);
static NEXT_REQUEST_SEQ: AtomicU64 = AtomicU64::new(0);

impl Solvera {
    /// Entry point used by the send button.
    pub fn send_message(&self, text: &str) {
        self.send_with_mode(text, ChatMode::Text);
    }

    /// Dispatch a turn according to its mode.
    ///
    /// Text is fully implemented. The other arms keep the call site stable
    /// while their input handling (image prompt, WAV recorder, device picker)
    /// is added; their API clients are already available.
    pub fn send_with_mode(&self, text: &str, mode: ChatMode) {
        let text = text.trim();

        if text.is_empty() {
            return;
        }

        if mode.is_implemented() {
            self.start_text_run(text.to_string());
            return;
        }

        self.ui.invoke_show_message(
            SharedString::from("information"),
            SharedString::from(format!(
                "{} 模式的接口已在 src/api 中预留，界面尚未接入。",
                mode.label()
            )),
        );
    }

    fn start_text_run(&self, text: String) {
        if self.busy.swap(true, Ordering::AcqRel) {
            self.ui.invoke_show_message(
                SharedString::from("information"),
                SharedString::from("上一条回复还在生成中，请稍候。"),
            );
            return;
        }

        // Use the model currently attached to the UI: session loading replaces
        // it, so keeping a cached ModelRc would append to a detached list.
        let histories = self.ui.get_histories();

        let user_seq = next_message_seq();
        let assistant_seq = next_message_seq();

        let _ = histories.push_row(ChatHistory {
            seq: user_seq,
            role: SharedString::from("user"),
            content: SharedString::from(text.clone()),
            streaming: false,
        });

        let _ = histories.push_row(ChatHistory {
            seq: assistant_seq,
            role: SharedString::from("assistant"),
            content: SharedString::new(),
            streaming: true,
        });

        self.ui.set_busy(true);

        let client = self.api();
        let target = self.target_snapshot();
        let target_store = Arc::clone(&self.target);
        let store = Arc::clone(&self.store);
        let ui = self.ui.as_weak();
        let busy = Arc::clone(&self.busy);
        let title = conversation_title(&text);

        self.runtime.spawn(async move {
            let result = run_text_turn(
                &client,
                target,
                &text,
                &title,
                assistant_seq,
                &ui,
                &target_store,
                &store,
            )
            .await;

            let final_ui = ui.clone();
            let _ = final_ui.upgrade_in_event_loop(move |ui| {
                apply_turn_result(&ui, assistant_seq, result);
                ui.set_busy(false);
            });

            busy.store(false, Ordering::Release);
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_text_turn(
    client: &ApiClient,
    mut target: ChatTarget,
    text: &str,
    title: &str,
    message_seq: i32,
    ui: &slint::Weak<AppWindow>,
    target_store: &Arc<Mutex<ChatTarget>>,
    store: &Arc<Mutex<ConfigStore>>,
) -> Result<Run, ApiError> {
    if target.persona_id.is_none() {
        let personas: Vec<_> = client
            .personas()
            .await?
            .into_iter()
            .filter(|persona| {
                !crate::config::is_builtin_preset(&persona.name, &persona.core, persona.revision)
            })
            .collect();
        let persona = personas.first().ok_or_else(|| {
            ApiError::Protocol("当前账号没有可用角色，请先在设置中创建角色。".into())
        })?;

        let cached = persona.to_cached(now_seconds());
        target.persona_id = Some(persona.id.clone());

        if let Ok(store) = store.lock() {
            let _ = store.upsert_persona(&cached);
            let _ = store.set_active_persona(Some(&persona.id));
        }

        *target_store.lock().unwrap() = target.clone();
    }

    if target.conversation_id.is_none() {
        let persona_id = target
            .persona_id
            .clone()
            .ok_or_else(|| ApiError::Protocol("缺少角色，无法创建会话".into()))?;

        let conversation = client
            .create_conversation(&persona_id, ConversationPurpose::Companion, None, title)
            .await?;

        target.conversation_id = Some(conversation.id.clone());

        if let Ok(store) = store.lock() {
            let _ = store.set_active_conversation(target.conversation_id.as_deref());
        }

        *target_store.lock().unwrap() = target.clone();
    }

    let conversation_id = target
        .conversation_id
        .clone()
        .ok_or_else(|| ApiError::Protocol("缺少会话，无法发送消息".into()))?;

    let request = RunRequest::text(next_request_id(), text);
    let run = client.create_run(&conversation_id, &request).await?;
    let run_id = run.id.clone();

    match stream_run(client, &run_id, message_seq, ui).await {
        Ok(run) => Ok(run),
        Err(stream_error) => {
            // The run keeps executing on the server even when the SSE
            // connection fails, so fall back to polling before giving up.
            match poll_run(client, &run_id).await {
                Ok(run) => Ok(run),
                Err(_) => Err(stream_error),
            }
        }
    }
}

async fn stream_run(
    client: &ApiClient,
    run_id: &str,
    message_seq: i32,
    ui: &slint::Weak<AppWindow>,
) -> Result<Run, ApiError> {
    let mut last_event_id = None;
    let mut terminal = false;

    for attempt in 0..3 {
        let mut stream = client.stream_run_events(run_id, last_event_id).await?;

        while let Some(event) = stream.next().await {
            let event = event?;

            if let Some(id) = event.id {
                last_event_id = Some(id);
            }

            match &event.kind {
                RunEventKind::Delta => {
                    if let Some(text) = event.delta_text() {
                        append_delta(ui, message_seq, text);
                    }
                }
                RunEventKind::Done | RunEventKind::Failed => {
                    terminal = true;
                    break;
                }
                RunEventKind::ToolStarted
                | RunEventKind::ToolResult
                | RunEventKind::ImageTask
                | RunEventKind::DeviceTask => {
                    // Reserved hook: image/coding modes will surface these
                    // events in the conversation instead of only logging them.
                    eprintln!(
                        "[solvera] run event `{}`: {}",
                        event.kind.as_str(),
                        event.data
                    );
                }
                _ => {}
            }
        }

        if terminal {
            break;
        }

        if attempt < 2 {
            sleep(Duration::from_millis(500)).await;
        }
    }

    let run = client.get_run(run_id).await?;

    if run.is_terminal() {
        Ok(run)
    } else {
        poll_run(client, run_id).await
    }
}

async fn poll_run(client: &ApiClient, run_id: &str) -> Result<Run, ApiError> {
    for _ in 0..600 {
        let run = client.get_run(run_id).await?;

        if run.is_terminal() {
            return Ok(run);
        }

        sleep(Duration::from_millis(700)).await;
    }

    Err(ApiError::Protocol("等待 Run 完成超时".to_string()))
}

fn append_delta(ui: &slint::Weak<AppWindow>, message_seq: i32, text: &str) {
    let ui = ui.clone();
    let text = text.to_string();

    let _ = ui.upgrade_in_event_loop(move |ui| {
        patch_message(&ui, message_seq, |row| {
            row.content.push_str(&text);
        });
        ui.set_stream_tick(ui.get_stream_tick().wrapping_add(1));
    });
}

fn apply_turn_result(ui: &AppWindow, message_seq: i32, result: Result<Run, ApiError>) {
    match result {
        Ok(run) => {
            let answer = run.answer.clone().filter(|answer| !answer.is_empty());
            let status = run.status.clone();
            let error = run.error_text();

            patch_message(ui, message_seq, |row| {
                if let Some(answer) = answer {
                    row.content = SharedString::from(answer);
                }
                row.streaming = false;

                if row.content.is_empty() {
                    row.content = match &error {
                        Some(error) => SharedString::from(format!("[生成失败] {error}")),
                        None if status.is_empty() => SharedString::from("[服务端没有返回回答]"),
                        None => SharedString::from(format!("[{status}]")),
                    };
                }
            });

            // 最终回答替换了流式增量，同步触发一次滚动跟随
            ui.set_stream_tick(ui.get_stream_tick().wrapping_add(1));

            if let Some(error) = error {
                ui.invoke_show_message(
                    SharedString::from("error"),
                    SharedString::from(format!("Run 失败: {error}")),
                );
            } else if matches!(status.as_str(), "failed" | "interrupted" | "cancelled") {
                ui.invoke_show_message(
                    SharedString::from("error"),
                    SharedString::from(format!("Run 已结束: {status}")),
                );
            }
        }
        Err(error) => {
            let message = error.to_string();

            patch_message(ui, message_seq, |row| {
                row.streaming = false;

                if row.content.is_empty() {
                    row.content = SharedString::from(format!("[连接失败] {message}"));
                }
            });

            ui.set_stream_tick(ui.get_stream_tick().wrapping_add(1));
            ui.invoke_show_message(SharedString::from("error"), SharedString::from(message));
        }
    }

    // Reload the canonical history and session list after every finished turn.
    ui.global::<SessionStore>().invoke_refresh_sessions();
}

fn patch_message(ui: &AppWindow, message_seq: i32, patch: impl FnOnce(&mut ChatHistory)) {
    let histories = ui.get_histories();

    for index in 0..histories.row_count() {
        if let Some(mut row) = histories.row_data(index)
            && row.seq == message_seq
        {
            patch(&mut row);
            histories.set_row_data(index, row);
            return;
        }
    }
}

fn next_message_seq() -> i32 {
    NEXT_MESSAGE_SEQ.fetch_sub(1, Ordering::Relaxed)
}

fn next_request_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let sequence = NEXT_REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);

    format!("ui-{}-{now}-{sequence}", std::process::id())
}

fn conversation_title(text: &str) -> String {
    let title: String = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(48)
        .collect();

    let title = title.trim();

    if title.is_empty() {
        "Solvera 对话".to_string()
    } else {
        title.to_string()
    }
}
