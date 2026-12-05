// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Conversation and persona selection.
//!
//! The server owns conversations; SQLite only remembers which persona and
//! conversation the desktop last used. Every network result is turned into
//! plain data before it crosses into the UI thread, so no `Rc` or `RefCell`
//! ever needs to be sent to a worker.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    AppWindow, ChatHistory, FirstRunStore, PersonaItem, PersonaStore, ServerStore, SessionItem,
    SessionStore, Solvera,
    api::ApiClient,
    avatar::{AvatarState, apply_avatar},
    config::{ConfigStore, now_seconds},
    state::ChatTarget,
};

/// How many messages the chat page keeps after loading a long conversation.
const MAX_DISPLAY_MESSAGES: usize = 800;
const MESSAGE_PAGE_SIZE: u32 = 500;

/// The server pages messages forward (`after` + `limit`), so walk the pages
/// and keep the newest window instead of only the first 500 messages.
async fn load_recent_messages(
    client: &ApiClient,
    conversation_id: &str,
) -> Result<Vec<crate::api::Message>, crate::api::ApiError> {
    let mut after = 0i64;
    let mut messages = Vec::new();

    for _ in 0..40 {
        let page = client
            .conversation_messages(conversation_id, after, MESSAGE_PAGE_SIZE)
            .await?;

        if page.is_empty() {
            break;
        }

        let done = page.len() < MESSAGE_PAGE_SIZE as usize;
        let next = page.last().map(|message| message.seq).unwrap_or(after);
        messages.extend(page);

        if done || next <= after {
            break;
        }

        after = next;

        // Keep memory bounded while still reaching the newest page.
        if messages.len() > 8_000 {
            let excess = messages.len() - 4_000;
            messages.drain(..excess);
        }
    }

    if messages.len() > MAX_DISPLAY_MESSAGES {
        messages.drain(..messages.len() - MAX_DISPLAY_MESSAGES);
    }

    Ok(messages)
}

/// Data fetched in one bootstrap round-trip.
struct BootstrapData {
    personas: Vec<crate::config::StoredPersona>,
    sessions: Vec<SessionItem>,
    active_persona: Option<String>,
    messages: Vec<crate::api::Message>,
    version: Option<String>,
}

impl Solvera {
    pub(crate) fn bind_session_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<SessionStore>().on_new_session(move || {
                if let Some(this) = weak.upgrade() {
                    Solvera::new_session(&this);
                }
            });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<SessionStore>()
                .on_select_session(move |conversation_id| {
                    if let Some(this) = weak.upgrade() {
                        Solvera::select_session(&this, conversation_id.to_string());
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<SessionStore>()
                .on_delete_session(move |conversation_id| {
                    if let Some(this) = weak.upgrade() {
                        Solvera::delete_session(&this, conversation_id.to_string());
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<SessionStore>()
                .on_refresh_sessions(move || {
                    if let Some(this) = weak.upgrade() {
                        Solvera::bootstrap(&this);
                    }
                });
        }
    }

    /// Load personas and the active persona's conversations.
    pub fn bootstrap(this: &Rc<Self>) {
        let client = this.api();
        let store = Arc::clone(&this.store);
        let target = Arc::clone(&this.target);
        let personas = Arc::clone(&this.personas);
        let sessions = Arc::clone(&this.sessions);
        let avatar = Arc::clone(&this.avatar);
        let ui = this.ui.as_weak();

        this.ui.global::<SessionStore>().set_loading(true);

        this.runtime.spawn(async move {
            let result = fetch_bootstrap(&client, &store, &target).await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_bootstrap(&ui, &store, &personas, &sessions, &target, &avatar, result);
            });
        });
    }

    /// Switch the chat page to an existing conversation.
    pub fn select_session(this: &Rc<Self>, conversation_id: String) {
        if this.is_busy() {
            this.show_message("information", "回复还在生成中，请等待完成后再切换会话。");
            return;
        }

        let Some(persona_id) = this.target_snapshot().persona_id else {
            this.show_message("information", "请先创建或选择一个角色。");
            return;
        };

        this.set_target(Some(persona_id.clone()), Some(conversation_id.clone()));

        if let Ok(store) = this.store.lock() {
            let _ = store.set_active_persona(Some(&persona_id));
            let _ = store.set_active_conversation(Some(&conversation_id));
        }

        let sessions = this.sessions.lock().unwrap().clone();
        let active_title = sessions
            .iter()
            .find(|session| session.id == conversation_id)
            .map(|session| session.title.clone())
            .unwrap_or_default();

        let items: Vec<SessionItem> = sessions
            .iter()
            .map(|session| SessionItem {
                id: session.id.clone(),
                title: session.title.clone(),
                subtitle: session.subtitle.clone(),
                active: session.id == conversation_id,
            })
            .collect();

        {
            let store = this.ui.global::<SessionStore>();
            store.set_sessions(ModelRc::new(VecModel::from(items)));
            store.set_current_title(active_title);
        }

        let client = this.api();
        let ui = this.ui.as_weak();

        this.runtime.spawn(async move {
            let result = load_recent_messages(&client, &conversation_id).await;

            let _ = ui.upgrade_in_event_loop(move |ui| match result {
                Ok(messages) => install_histories(&ui, history_rows(&messages)),
                Err(error) => ui.invoke_show_message(
                    SharedString::from("error"),
                    SharedString::from(format!("读取会话失败: {error}")),
                ),
            });
        });
    }

    /// Create a conversation for the active persona and switch to it.
    pub fn new_session(this: &Rc<Self>) {
        if this.is_busy() {
            this.show_message("information", "回复还在生成中，请等待完成后再新建会话。");
            return;
        }

        let Some(persona_id) = this.target_snapshot().persona_id else {
            this.show_message("information", "请先创建或选择一个角色。");
            this.ui.global::<FirstRunStore>().set_visible(true);
            return;
        };

        let client = this.api();
        let store = Arc::clone(&this.store);
        let target = Arc::clone(&this.target);
        let personas = Arc::clone(&this.personas);
        let sessions = Arc::clone(&this.sessions);
        let avatar = Arc::clone(&this.avatar);
        let ui = this.ui.as_weak();

        this.ui.global::<SessionStore>().set_loading(true);

        this.runtime.spawn(async move {
            let result = async {
                let conversation = client
                    .create_conversation(
                        &persona_id,
                        crate::api::ConversationPurpose::Companion,
                        None,
                        "新的会话",
                    )
                    .await
                    .map_err(|error| error.to_string())?;

                if let Ok(store) = store.lock() {
                    let _ = store.set_active_persona(Some(&persona_id));
                    let _ = store.set_active_conversation(Some(&conversation.id));
                }

                fetch_bootstrap(&client, &store, &target).await
            }
            .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_bootstrap(&ui, &store, &personas, &sessions, &target, &avatar, result);
                if let Ok(sessions) = sessions.lock()
                    && let Some(session) = sessions.iter().find(|session| session.active)
                {
                    let title = session.title.clone();
                    ui.global::<SessionStore>().set_current_title(title);
                }
            });
        });
    }

    /// Delete a conversation and reload the list.
    pub fn delete_session(this: &Rc<Self>, conversation_id: String) {
        if this.is_busy() {
            this.show_message("information", "回复还在生成中，请等待完成后再删除会话。");
            return;
        }

        let client = this.api();
        let store = Arc::clone(&this.store);
        let target = Arc::clone(&this.target);
        let personas = Arc::clone(&this.personas);
        let sessions = Arc::clone(&this.sessions);
        let avatar = Arc::clone(&this.avatar);
        let ui = this.ui.as_weak();
        let current = this.target_snapshot().conversation_id;

        this.ui.global::<SessionStore>().set_loading(true);

        this.runtime.spawn(async move {
            if current.as_deref() == Some(conversation_id.as_str())
                && let Ok(store) = store.lock()
            {
                let _ = store.set_active_conversation(None);
            }

            let result = async {
                client
                    .delete_conversation(&conversation_id)
                    .await
                    .map_err(|error| error.to_string())?;
                fetch_bootstrap(&client, &store, &target).await
            }
            .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_bootstrap(&ui, &store, &personas, &sessions, &target, &avatar, result);
            });
        });
    }
}

/// Load the account's conversations in pages; the server caps each page at 200.
async fn load_conversations(
    client: &ApiClient,
) -> Result<Vec<crate::api::Conversation>, crate::api::ApiError> {
    let mut conversations = Vec::new();

    for page in 0..20u32 {
        let offset = page * 200;
        let batch = client.conversations(200, offset).await?;

        let done = batch.len() < 200;
        conversations.extend(batch);

        if done {
            break;
        }
    }

    Ok(conversations)
}

async fn fetch_bootstrap(
    client: &ApiClient,
    store: &Mutex<crate::config::ConfigStore>,
    target: &Mutex<ChatTarget>,
) -> Result<BootstrapData, String> {
    let personas: Vec<_> = client
        .personas()
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|persona| {
            !crate::config::is_builtin_preset(&persona.name, &persona.core, persona.revision)
        })
        .collect();
    let version = client.health().await.ok().map(|health| health.version);

    if personas.is_empty() {
        return Ok(BootstrapData {
            personas: Vec::new(),
            sessions: Vec::new(),
            active_persona: None,
            messages: Vec::new(),
            version,
        });
    }

    let settings = {
        let store = store.lock().map_err(|_| "本地配置锁不可用".to_string())?;
        store.load_settings().map_err(|error| error.to_string())?
    };

    let created = now_seconds();
    let cached: Vec<crate::config::StoredPersona> = personas
        .iter()
        .map(|persona| persona.to_cached(created))
        .collect();

    let active_persona = settings
        .active_persona_id
        .clone()
        .filter(|id| personas.iter().any(|persona| &persona.id == id))
        .or_else(|| personas.first().map(|persona| persona.id.clone()))
        .expect("personas is not empty");

    let all_conversations = load_conversations(client)
        .await
        .map_err(|error| error.to_string())?;

    let mut conversations: Vec<crate::api::Conversation> = all_conversations
        .into_iter()
        .filter(|conversation| {
            conversation.deleted == 0
                && conversation.persona_id.as_deref() == Some(active_persona.as_str())
        })
        .collect();

    conversations.sort_by(|left, right| {
        right
            .created
            .partial_cmp(&left.created)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut active_conversation = settings
        .active_conversation_id
        .clone()
        .filter(|id| {
            conversations
                .iter()
                .any(|conversation| &conversation.id == id)
        })
        .or_else(|| {
            conversations
                .first()
                .map(|conversation| conversation.id.clone())
        });

    // A persona without any conversation gets one, so the chat page is usable
    // as soon as the persona is selected.
    if active_conversation.is_none() {
        let conversation = client
            .create_conversation(
                &active_persona,
                crate::api::ConversationPurpose::Companion,
                None,
                "新的会话",
            )
            .await
            .map_err(|error| error.to_string())?;

        let id = conversation.id.clone();
        conversations.insert(0, conversation);
        active_conversation = Some(id);
    }

    let messages = if let Some(conversation_id) = active_conversation.as_deref() {
        load_recent_messages(client, conversation_id)
            .await
            .map_err(|error| error.to_string())?
    } else {
        Vec::new()
    };

    let sessions = session_items(&conversations, active_conversation.as_deref());

    {
        let store = store.lock().map_err(|_| "本地配置锁不可用".to_string())?;
        store
            .replace_personas(&cached)
            .map_err(|error| error.to_string())?;
        store
            .set_active_persona(Some(&active_persona))
            .map_err(|error| error.to_string())?;
        store
            .set_active_conversation(active_conversation.as_deref())
            .map_err(|error| error.to_string())?;
    }

    *target.lock().map_err(|_| "会话状态锁不可用".to_string())? =
        ChatTarget::new(Some(active_persona.clone()), active_conversation.clone());

    Ok(BootstrapData {
        personas: cached,
        sessions,
        active_persona: Some(active_persona),
        messages,
        version,
    })
}

fn apply_bootstrap(
    ui: &AppWindow,
    store: &Mutex<ConfigStore>,
    personas_cache: &Arc<Mutex<Vec<crate::config::StoredPersona>>>,
    sessions_cache: &Arc<Mutex<Vec<SessionItem>>>,
    target: &Arc<Mutex<ChatTarget>>,
    avatar_state: &Arc<Mutex<AvatarState>>,
    result: Result<BootstrapData, String>,
) {
    let server = ui.global::<ServerStore>();
    server.set_busy(false);

    match result {
        Ok(data) => {
            server.set_status(SharedString::from("已连接"));
            if let Some(version) = &data.version {
                server.set_version(SharedString::from(version.clone()));
            }

            *personas_cache.lock().unwrap() = data.personas.clone();
            *sessions_cache.lock().unwrap() = data.sessions.clone();

            let target = target.lock().unwrap();
            let active_id = data.active_persona.clone().unwrap_or_default();
            let persona_name = data
                .personas
                .iter()
                .find(|persona| persona.id == active_id)
                .map(|persona| persona.name.clone())
                .unwrap_or_default();

            apply_personas(ui, &data.personas, &active_id, target.persona_id.as_deref());
            apply_avatar(ui, store, avatar_state, data.active_persona.as_deref());

            {
                let session_store = ui.global::<SessionStore>();
                session_store.set_sessions(ModelRc::new(VecModel::from(data.sessions.clone())));
                session_store.set_loading(false);
                session_store.set_persona_name(SharedString::from(persona_name));

                let title = data
                    .sessions
                    .iter()
                    .find(|session| session.active)
                    .map(|session| session.title.clone())
                    .unwrap_or_default();
                session_store.set_current_title(title);
            }

            install_histories(ui, history_rows(&data.messages));

            if data.personas.is_empty() {
                show_first_run(ui);
            }
        }
        Err(error) => {
            server.set_status(SharedString::from(format!("连接失败：{error}")));
            ui.global::<SessionStore>().set_loading(false);

            // Without a token there is nothing to retry; show the setup dialog.
            if server.get_token().is_empty() {
                show_first_run(ui);
            } else {
                ui.invoke_show_message(
                    SharedString::from("error"),
                    SharedString::from(format!("无法载入账号数据: {error}")),
                );
            }
        }
    }
}

fn show_first_run(ui: &AppWindow) {
    let first_run = ui.global::<FirstRunStore>();
    let server = ui.global::<ServerStore>();
    first_run.set_server_url(server.get_url());
    first_run.set_token(server.get_token());
    first_run.set_visible(true);
}

pub(crate) fn apply_personas(
    ui: &AppWindow,
    personas: &[crate::config::StoredPersona],
    active_id: &str,
    target_persona: Option<&str>,
) {
    let selected = personas
        .iter()
        .find(|persona| persona.id == active_id)
        .or_else(|| {
            personas
                .iter()
                .find(|persona| Some(persona.id.as_str()) == target_persona)
        })
        .or_else(|| personas.first());

    let items: Vec<PersonaItem> = personas
        .iter()
        .map(|persona| PersonaItem {
            id: SharedString::from(persona.id.clone()),
            name: SharedString::from(persona.name.clone()),
            active: Some(persona.id.as_str()) == Some(active_id),
        })
        .collect();

    let store = ui.global::<PersonaStore>();
    store.set_personas(ModelRc::new(VecModel::from(items)));

    if let Some(persona) = selected {
        store.set_active_id(SharedString::from(persona.id.clone()));
        store.set_edit_id(SharedString::from(persona.id.clone()));
        store.set_edit_name(SharedString::from(persona.name.clone()));
        store.set_edit_core(SharedString::from(persona.core.clone()));
        store.set_edit_revision(persona.revision as i32);
    } else {
        store.set_active_id(SharedString::from(""));
        store.set_edit_id(SharedString::from(""));
        store.set_edit_name(SharedString::from(""));
        store.set_edit_core(SharedString::from(""));
        store.set_edit_revision(0);
    }
}

fn session_items(
    conversations: &[crate::api::Conversation],
    active: Option<&str>,
) -> Vec<SessionItem> {
    conversations
        .iter()
        .map(|conversation| SessionItem {
            id: SharedString::from(conversation.id.clone()),
            title: SharedString::from(conversation_title(conversation)),
            subtitle: SharedString::from(relative_time(conversation.created)),
            active: active == Some(conversation.id.as_str()),
        })
        .collect()
}

fn conversation_title(conversation: &crate::api::Conversation) -> String {
    let title = conversation.title.trim();

    if title.is_empty() {
        "未命名会话".to_string()
    } else {
        title.to_string()
    }
}

fn relative_time(created: f64) -> String {
    let seconds = (now_seconds() - created).max(0.0);

    if seconds < 60.0 {
        "刚刚".to_string()
    } else if seconds < 3600.0 {
        format!("{} 分钟前", (seconds / 60.0) as u64)
    } else if seconds < 86_400.0 {
        format!("{} 小时前", (seconds / 3600.0) as u64)
    } else if seconds < 86_400.0 * 30.0 {
        format!("{} 天前", (seconds / 86_400.0) as u64)
    } else if seconds < 86_400.0 * 365.0 {
        format!("{} 个月前", (seconds / (86_400.0 * 30.0)) as u64)
    } else {
        format!("{} 年前", (seconds / (86_400.0 * 365.0)) as u64)
    }
}

pub(crate) fn history_rows(messages: &[crate::api::Message]) -> Vec<ChatHistory> {
    messages
        .iter()
        .filter(|message| {
            !message.content.trim().is_empty()
                && matches!(message.role.as_str(), "user" | "assistant")
        })
        .map(|message| ChatHistory {
            seq: message.seq.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            role: SharedString::from(message.role.clone()),
            content: SharedString::from(message.content.clone()),
            streaming: false,
        })
        .collect()
}

pub(crate) fn install_histories(ui: &AppWindow, rows: Vec<ChatHistory>) {
    ui.set_histories(ModelRc::new(VecModel::from(rows)));
    ui.set_stream_tick(ui.get_stream_tick().wrapping_add(1));
}

/// Called from the settings character tab.
pub fn select_persona(this: &Rc<Solvera>, persona_id: String) {
    if this.is_busy() {
        this.show_message("information", "回复还在生成中，请等待完成后再切换角色。");
        return;
    }

    if let Ok(store) = this.store.lock() {
        let _ = store.set_active_persona(Some(&persona_id));
        let _ = store.set_active_conversation(None);
    }

    this.set_target(Some(persona_id), None);
    Solvera::bootstrap(this);
}
