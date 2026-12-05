// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! First-run account setup.
//!
//! The dialog offers two paths:
//!
//! 1. Create a character by running the server's local `create-user` command.
//!    Its stdout carries the one-time token, which is read and stored directly.
//! 2. Add an existing character with its name and user token.
//!
//! Both paths end by storing the endpoint and token in SQLite, selecting (or
//! creating) the persona, and opening a first conversation.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use slint::{ComponentHandle, SharedString};

use crate::{
    AppWindow, FirstRunStore, ServerStore, SessionStore, Solvera,
    api::{ApiClient, ApiError, ConversationPurpose, Persona},
    config::{ConfigStore, StoredPersona, is_builtin_preset, now_seconds},
    server_cli,
    state::ChatTarget,
};

const DEFAULT_CORE: &str = "你是一个温柔、善于倾听的陪伴型角色。";

impl Solvera {
    pub(crate) fn bind_first_run_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<FirstRunStore>()
                .on_create(move |url, name| {
                    if let Some(this) = weak.upgrade() {
                        this.create_first_run(url.to_string(), name.to_string());
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<FirstRunStore>()
                .on_add(move |url, name, token| {
                    if let Some(this) = weak.upgrade() {
                        this.add_first_run(url.to_string(), name.to_string(), token.to_string());
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<FirstRunStore>().on_skip(move || {
                if let Some(this) = weak.upgrade() {
                    this.ui.global::<FirstRunStore>().set_visible(false);
                }
            });
        }
    }

    /// Create a new account with the server CLI, then create the persona that
    /// carries the name the user typed.
    fn create_first_run(self: &Rc<Self>, url: String, name: String) {
        let url = url.trim().to_string();
        let name = name.trim().to_string();

        if url.is_empty() || name.is_empty() {
            self.ui
                .global::<FirstRunStore>()
                .set_error(SharedString::from("服务器地址和角色名称都不能为空。"));
            return;
        }

        let normalized = ApiClient::new(&url, "").base_url().to_string();

        {
            let first_run = self.ui.global::<FirstRunStore>();
            first_run.set_busy(true);
            first_run.set_error(SharedString::from(""));
        }

        let store = Arc::clone(&self.store);
        let target = Arc::clone(&self.target);
        let personas = Arc::clone(&self.personas);
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = async {
                let cli_name = name.clone();
                let created =
                    tokio::task::spawn_blocking(move || server_cli::create_user(&cli_name))
                        .await
                        .map_err(|error| {
                            ApiError::Protocol(format!("创建角色任务执行失败: {error}"))
                        })?
                        .map_err(ApiError::Protocol)?;

                let token = created.token;
                let client = ApiClient::new(&normalized, &token);

                // The token is printed only once. Store it before the network
                // round-trip so a connection problem cannot lose the account.
                if let Ok(store) = store.lock() {
                    store
                        .save_server(&normalized, &token)
                        .map_err(|error| ApiError::Protocol(error.to_string()))?;
                }

                client.me().await?;
                let persona = find_or_create_persona(&client, &name).await?;
                let cached =
                    remember_persona(&client, &store, &target, &normalized, &token, persona)
                        .await?;

                Ok::<_, ApiError>((normalized, token, cached))
            }
            .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_first_run_result(&ui, result, &personas);
            });
        });
    }

    /// Connect an account that already exists on the server.
    fn add_first_run(self: &Rc<Self>, url: String, name: String, token: String) {
        let url = url.trim().to_string();
        let name = name.trim().to_string();
        let token = token.trim().to_string();

        if url.is_empty() || name.is_empty() || token.is_empty() {
            self.ui
                .global::<FirstRunStore>()
                .set_error(SharedString::from(
                    "服务器地址、角色名称和用户令牌都不能为空。",
                ));
            return;
        }

        let client = ApiClient::new(&url, &token);
        let normalized = client.base_url().to_string();

        {
            let first_run = self.ui.global::<FirstRunStore>();
            first_run.set_busy(true);
            first_run.set_error(SharedString::from(""));
        }

        let store = Arc::clone(&self.store);
        let target = Arc::clone(&self.target);
        let personas = Arc::clone(&self.personas);
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = async {
                client.me().await?;
                let persona = find_or_create_persona(&client, &name).await?;

                remember_persona(&client, &store, &target, &normalized, &token, persona).await
            }
            .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_first_run_result(
                    &ui,
                    result.map(|persona| (normalized, token, persona)),
                    &personas,
                );
            });
        });
    }
}

/// Reuse the server persona with this name, or create one when the account does
/// not have it yet. Built-in presets are skipped so they stay hidden in the UI.
async fn find_or_create_persona(client: &ApiClient, name: &str) -> Result<Persona, ApiError> {
    let existing = client.personas().await?.into_iter().find(|persona| {
        persona.name.trim() == name
            && !is_builtin_preset(&persona.name, &persona.core, persona.revision)
    });

    match existing {
        Some(persona) => Ok(persona),
        None => client.create_persona(name, DEFAULT_CORE).await,
    }
}

/// Persist the credentials and the selected persona, then start a conversation.
async fn remember_persona(
    client: &ApiClient,
    store: &Arc<Mutex<ConfigStore>>,
    target: &Arc<Mutex<ChatTarget>>,
    url: &str,
    token: &str,
    persona: Persona,
) -> Result<StoredPersona, ApiError> {
    let cached = StoredPersona {
        id: persona.id.clone(),
        name: persona.name.clone(),
        core: persona.core.clone(),
        revision: persona.revision,
        created: now_seconds(),
    };

    // A conversation is convenient but not required: if this call fails the
    // first message creates one instead of leaving a half-saved account.
    let conversation = client
        .create_conversation(
            &persona.id,
            ConversationPurpose::Companion,
            None,
            "新的会话",
        )
        .await
        .ok();

    if let Ok(store) = store.lock() {
        store
            .save_server(url, token)
            .map_err(|error| ApiError::Protocol(error.to_string()))?;
        store
            .upsert_persona(&cached)
            .map_err(|error| ApiError::Protocol(error.to_string()))?;
        store
            .set_active_persona(Some(&persona.id))
            .map_err(|error| ApiError::Protocol(error.to_string()))?;
        store
            .set_active_conversation(
                conversation
                    .as_ref()
                    .map(|conversation| conversation.id.as_str()),
            )
            .map_err(|error| ApiError::Protocol(error.to_string()))?;
    }

    *target
        .lock()
        .map_err(|_| ApiError::Protocol("会话状态锁不可用".into()))? = ChatTarget::new(
        Some(persona.id),
        conversation.map(|conversation| conversation.id),
    );

    Ok(cached)
}

fn apply_first_run_result(
    ui: &AppWindow,
    result: Result<(String, String, StoredPersona), ApiError>,
    personas: &Arc<Mutex<Vec<StoredPersona>>>,
) {
    let first_run = ui.global::<FirstRunStore>();
    first_run.set_busy(false);

    match result {
        Ok((url, token, persona)) => {
            first_run.set_visible(false);
            first_run.set_error(SharedString::from(""));
            first_run.set_name(SharedString::from(""));
            first_run.set_token(SharedString::from(""));

            {
                let server = ui.global::<ServerStore>();
                server.set_url(SharedString::from(url));
                server.set_token(SharedString::from(token));
                server.set_status(SharedString::from("正在连接…"));
                server.set_busy(true);
            }

            {
                let mut cache = personas.lock().unwrap();
                cache.retain(|cached| cached.id != persona.id);
                cache.push(persona.clone());
            }

            ui.invoke_show_message(
                SharedString::from("information"),
                SharedString::from(format!("角色「{}」已连接。", persona.name)),
            );

            ui.global::<SessionStore>().invoke_refresh_sessions();
        }
        Err(error) => {
            first_run.set_error(SharedString::from(error.to_string()));
            ui.global::<ServerStore>().set_busy(false);
        }
    }
}
