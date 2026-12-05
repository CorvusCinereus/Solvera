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
    AppWindow, ChatHistory, FirstRunStore, MediaStore, PersonaItem, PersonaStore, ServerStore,
    SessionItem, SessionStore, SettingsStore, Solvera,
    api::{
        ApiClient,
        image::{ImageCapabilities, ImageTask},
        voice::{PersonaVoice, VoiceCapabilities, VoiceReferenceStatus},
    },
    avatar::{AvatarState, apply_avatar},
    chat::{next_message_seq, text_row},
    config::{ConfigStore, now_seconds, voice_preset_index},
    media,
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
    images: Vec<ImageTask>,
    image_capabilities: Option<ImageCapabilities>,
    voice_capabilities: Option<VoiceCapabilities>,
    active_voice: Option<PersonaVoice>,
    active_voice_reference: Option<VoiceReferenceStatus>,
    version: Option<String>,
    account: Option<String>,
    client: ApiClient,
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
        let runtime = this.runtime.handle().clone();

        this.ui.global::<SessionStore>().set_loading(true);

        this.runtime.spawn(async move {
            let result = fetch_bootstrap(&client, &store, &target).await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_bootstrap(
                    &ui, &store, &personas, &sessions, &target, &avatar, &runtime, result,
                );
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
        let runtime = this.runtime.handle().clone();

        this.runtime.spawn(async move {
            let messages = load_recent_messages(&client, &conversation_id).await;
            let images = client
                .conversation_images(&conversation_id, 200, 0)
                .await
                .unwrap_or_default();

            let _ = ui.upgrade_in_event_loop(move |ui| match messages {
                Ok(messages) => {
                    install_histories(&ui, history_rows(&messages, &images));

                    for image in images {
                        media::watch_image(&runtime, ui.as_weak(), client.clone(), image);
                    }
                }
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
            this.show_message("information", "请先添加或选择一个角色。");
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
        let runtime = this.runtime.handle().clone();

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
                apply_bootstrap(
                    &ui, &store, &personas, &sessions, &target, &avatar, &runtime, result,
                );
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
        let runtime = this.runtime.handle().clone();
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
                apply_bootstrap(
                    &ui, &store, &personas, &sessions, &target, &avatar, &runtime, result,
                );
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
    let account = client.account_name().await.ok();
    let image_capabilities = client.image_capabilities().await.ok();
    let voice_capabilities = client.voice_capabilities().await.ok();

    if personas.is_empty() {
        return Ok(BootstrapData {
            personas: Vec::new(),
            sessions: Vec::new(),
            active_persona: None,
            messages: Vec::new(),
            images: Vec::new(),
            image_capabilities,
            voice_capabilities,
            active_voice: None,
            active_voice_reference: None,
            version,
            account,
            client: client.clone(),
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

    let (messages, images) = if let Some(conversation_id) = active_conversation.as_deref() {
        let messages = load_recent_messages(client, conversation_id)
            .await
            .map_err(|error| error.to_string())?;
        let images = client
            .conversation_images(conversation_id, 200, 0)
            .await
            .unwrap_or_default();
        (messages, images)
    } else {
        (Vec::new(), Vec::new())
    };

    let active_voice = client.persona_voice(&active_persona).await.ok();
    let active_voice_reference = client.voice_reference(&active_persona).await.ok();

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
        images,
        image_capabilities,
        voice_capabilities,
        active_voice,
        active_voice_reference,
        version,
        account,
        client: client.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_bootstrap(
    ui: &AppWindow,
    store: &Mutex<ConfigStore>,
    personas_cache: &Arc<Mutex<Vec<crate::config::StoredPersona>>>,
    sessions_cache: &Arc<Mutex<Vec<SessionItem>>>,
    target: &Arc<Mutex<ChatTarget>>,
    avatar_state: &Arc<Mutex<AvatarState>>,
    runtime: &tokio::runtime::Handle,
    result: Result<BootstrapData, String>,
) {
    let server = ui.global::<ServerStore>();
    server.set_busy(false);

    match result {
        Ok(data) => {
            server.set_status(SharedString::from("已连接"));
            server.set_account(SharedString::from(data.account.clone().unwrap_or_default()));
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
            apply_media_capabilities(
                ui,
                data.image_capabilities.as_ref(),
                data.voice_capabilities.as_ref(),
            );
            apply_persona_voice(
                ui,
                data.active_voice.as_ref(),
                data.active_voice_reference.as_ref(),
                data.voice_capabilities.as_ref(),
            );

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

            install_histories(ui, history_rows(&data.messages, &data.images));

            for image in &data.images {
                media::watch_image(runtime, ui.as_weak(), data.client.clone(), image.clone());
            }

            if data.personas.is_empty() {
                if server.get_token().is_empty() {
                    show_first_run(ui);
                } else {
                    // The user account is connected but has no visible
                    // character yet; send the user to the character settings.
                    let settings = ui.global::<SettingsStore>();
                    settings.set_tab(1);
                    settings.set_visible(true);
                    ui.invoke_show_message(
                        SharedString::from("information"),
                        SharedString::from(
                            "该用户还没有角色，请先在“设置 → 角色”中创建或选择一个角色。",
                        ),
                    );
                }
            }
        }
        Err(error) => {
            server.set_status(SharedString::from(format!("连接失败：{error}")));
            server.set_account(SharedString::from(""));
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

pub(crate) fn apply_media_capabilities(
    ui: &AppWindow,
    image: Option<&ImageCapabilities>,
    voice: Option<&VoiceCapabilities>,
) {
    let media = ui.global::<MediaStore>();

    if let Some(caps) = image {
        media.set_image_enabled(caps.enabled);
        media.set_image_mock(caps.mock);
        media.set_image_provider(SharedString::from(
            caps.provider.clone().unwrap_or_default(),
        ));
        media.set_image_device(SharedString::from(caps.device.clone().unwrap_or_default()));
        media.set_image_model(SharedString::from(caps.model.clone().unwrap_or_default()));

        let status = if caps.enabled {
            let mut detail = vec![caps.provider.clone().unwrap_or_default()];
            if caps.mock {
                detail.push("模拟图".to_string());
            }
            if let Some(device) = caps.device.as_ref().filter(|device| !device.is_empty()) {
                detail.push(device.clone());
            }
            if let Some(model) = caps.model.as_ref().filter(|model| !model.is_empty()) {
                detail.push(model.clone());
            }
            format!("图片生成已启用：{}", detail.join(" · "))
        } else {
            "服务端未启用图片生成（IMAGE_PROVIDER=disabled）".to_string()
        };

        media.set_image_status(SharedString::from(status));
    } else {
        media.set_image_enabled(false);
        media.set_image_status(SharedString::from("无法读取服务器图片能力"));
    }

    if let Some(caps) = voice {
        media.set_voice_enabled(caps.enabled);
        media.set_voice_mock(caps.mock);
        media.set_voice_provider(SharedString::from(
            caps.provider.clone().unwrap_or_default(),
        ));
        media.set_voice_model(SharedString::from(
            caps.tts_model.clone().unwrap_or_default(),
        ));
        media.set_voice_reference_enabled(caps.reference_enabled);

        let status = if caps.enabled {
            let mut detail = vec![caps.provider.clone().unwrap_or_default()];
            if caps.mock {
                detail.push("模拟语音".to_string());
            }
            if let Some(model) = caps.tts_model.as_ref().filter(|model| !model.is_empty()) {
                detail.push(model.clone());
            }
            if let Some(device) = caps.tts_device.as_ref().filter(|device| !device.is_empty()) {
                detail.push(device.clone());
            }
            detail.push(if caps.reference_enabled {
                "支持参考声音".to_string()
            } else {
                "未启用参考声音".to_string()
            });
            format!("语音生成已启用：{}", detail.join(" · "))
        } else {
            "服务端未启用语音生成（VOICE_PROVIDER=disabled）".to_string()
        };

        media.set_voice_status(SharedString::from(status));
    } else {
        media.set_voice_enabled(false);
        media.set_voice_reference_enabled(false);
        media.set_voice_status(SharedString::from("无法读取服务器语音能力"));
    }
}

fn apply_persona_voice(
    ui: &AppWindow,
    voice: Option<&PersonaVoice>,
    reference: Option<&VoiceReferenceStatus>,
    capabilities: Option<&VoiceCapabilities>,
) {
    let store = ui.global::<PersonaStore>();

    if let Some(voice) = voice {
        store.set_voice_preset_index(voice_preset_index(&voice.voice));
        store.set_voice_speed_percent((voice.speed * 100.0).round().clamp(75.0, 150.0) as i32);
    } else {
        store.set_voice_preset_index(0);
        store.set_voice_speed_percent(100);
    }

    store.set_voice_reference_enabled(
        capabilities
            .map(|caps| caps.reference_enabled)
            .unwrap_or(false),
    );

    let summary = match reference {
        Some(reference) if reference.has_reference => {
            let seconds = reference
                .duration_seconds
                .map(|seconds| format!("，{seconds:.1} 秒"))
                .unwrap_or_default();
            let state = if reference.active {
                "参考声音已绑定"
            } else {
                "已保存参考声音，但服务端当前未启用"
            };
            format!("{state}{seconds}")
        }
        Some(_) => "当前角色未绑定参考声音，使用预设音色".to_string(),
        None => "无法读取角色语音配置".to_string(),
    };

    store.set_voice_summary(SharedString::from(summary));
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

/// A message or an image at its position in the conversation timeline.
struct TimelineRow {
    created: f64,
    row: ChatHistory,
}

/// Server timestamps are seconds since the epoch. A missing timestamp sorts to
/// the end instead of the top, which keeps the row visible without reordering
/// the rest of a conversation loaded from an older server.
fn timeline_timestamp(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        f64::MAX
    }
}

/// Merge messages and images into one timeline. Messages keep their sequence
/// order; each image is inserted where its creation time falls, so a later
/// message is never displayed above an image that came before it.
pub(crate) fn history_rows(
    messages: &[crate::api::Message],
    images: &[ImageTask],
) -> Vec<ChatHistory> {
    let mut timeline: Vec<TimelineRow> = Vec::with_capacity(messages.len() + images.len());

    for message in messages {
        if message.content.trim().is_empty()
            || !matches!(message.role.as_str(), "user" | "assistant")
        {
            continue;
        }

        let seq = message.seq.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let mut row = text_row(seq, message.role.clone(), message.content.clone(), false);

        if message.role == "assistant" {
            row.run_id = SharedString::from(message.run_id.clone());
            row.voice_available =
                message.status == "complete" && !message.content.trim().is_empty();
        }

        timeline.push(TimelineRow {
            created: timeline_timestamp(message.created),
            row,
        });
    }

    let mut ordered_images: Vec<&ImageTask> = images.iter().collect();
    ordered_images.sort_by(|left, right| {
        timeline_timestamp(left.created)
            .partial_cmp(&timeline_timestamp(right.created))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for image in ordered_images {
        let created = timeline_timestamp(image.created);
        let position = timeline
            .iter()
            .position(|entry| entry.created > created)
            .unwrap_or(timeline.len());

        timeline.insert(
            position,
            TimelineRow {
                created,
                row: media::image_row(next_message_seq(), image),
            },
        );
    }

    timeline.into_iter().map(|entry| entry.row).collect()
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

    this.pending_voice_file.replace(None);
    {
        let persona_store = this.ui.global::<PersonaStore>();
        persona_store.set_voice_file_ready(false);
        persona_store.set_voice_file_name(SharedString::from(""));
        persona_store.set_voice_consent(false);
    }

    this.set_target(Some(persona_id), None);
    Solvera::bootstrap(this);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(
        seq: i64,
        role: &str,
        content: &str,
        run_id: &str,
        created: f64,
    ) -> crate::api::Message {
        crate::api::Message {
            seq,
            role: role.into(),
            content: content.into(),
            run_id: run_id.into(),
            created,
            ..Default::default()
        }
    }

    fn image(id: &str, created: f64) -> ImageTask {
        ImageTask {
            id: id.into(),
            status: "completed".into(),
            created,
            ..Default::default()
        }
    }

    /// Standalone images used to be appended after every message. They now sit
    /// between the messages that were sent before and after them.
    #[test]
    fn images_keep_their_place_in_the_timeline() {
        let messages = vec![
            message(1, "user", "画一只猫", "", 10.0),
            message(2, "assistant", "画好了", "run-1", 10.0),
            message(3, "user", "谢谢", "", 30.0),
            message(4, "assistant", "不客气", "run-2", 30.0),
        ];
        let images = vec![image("img-1", 20.0), image("img-2", 40.0)];

        let rows = history_rows(&messages, &images);

        let roles: Vec<&str> = rows.iter().map(|row| row.role.as_str()).collect();
        assert_eq!(
            roles,
            vec!["user", "assistant", "image", "user", "assistant", "image"]
        );

        let image_ids: Vec<&str> = rows
            .iter()
            .filter(|row| row.role == "image")
            .map(|row| row.image_id.as_str())
            .collect();
        assert_eq!(image_ids, vec!["img-1", "img-2"]);
    }
}
