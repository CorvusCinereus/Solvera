// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! First-run account setup.
//!
//! The dialog connects an existing user account: the user enters the endpoint
//! and a user token, and the account name is read from the server. The first
//! visible persona of the account is selected automatically. When the account
//! has no visible persona, the settings character tab opens so the user can
//! create one.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use slint::{ComponentHandle, SharedString};

use crate::{
    AppWindow, FirstRunStore, ServerStore, SessionStore, SettingsStore, Solvera,
    api::{ApiClient, ApiError, ConversationPurpose, Persona},
    config::{ConfigStore, StoredPersona, is_builtin_preset, now_seconds},
    state::ChatTarget,
};

/// What the first-run connection produced.
enum FirstRunOutcome {
    /// The account has a visible persona, which is now active.
    Persona {
        account: String,
        persona: StoredPersona,
    },
    /// The account has no visible persona yet; settings must open.
    AccountOnly { account: String },
}

impl Solvera {
    pub(crate) fn bind_first_run_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<FirstRunStore>().on_add(move |url, token| {
                if let Some(this) = weak.upgrade() {
                    this.add_first_run(url.to_string(), token.to_string());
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

    /// Connect a user account that already exists on the server.
    fn add_first_run(self: &Rc<Self>, url: String, token: String) {
        let url = url.trim().to_string();
        let token = token.trim().to_string();

        if url.is_empty() || token.is_empty() {
            self.ui
                .global::<FirstRunStore>()
                .set_error(SharedString::from("服务器地址和用户令牌都不能为空。"));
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
        let client_slot = Arc::clone(&self.client);
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = async {
                let account = client.account_name().await?;

                // The rest of the app, including persona creation in the
                // settings, must use this user's token from now on.
                *client_slot
                    .lock()
                    .map_err(|_| ApiError::Protocol("API 客户端锁不可用".into()))? = client.clone();

                // The token is printed only once. Store it as soon as it is
                // verified so a later failure cannot lose the account.
                if let Ok(store) = store.lock() {
                    store
                        .save_server(&normalized, &token)
                        .map_err(|error| ApiError::Protocol(error.to_string()))?;
                }

                match find_first_persona(&client).await? {
                    Some(persona) => {
                        let persona = remember_persona(
                            &client,
                            &store,
                            &target,
                            &normalized,
                            &token,
                            persona,
                        )
                        .await?;

                        Ok(FirstRunOutcome::Persona { account, persona })
                    }
                    None => Ok(FirstRunOutcome::AccountOnly { account }),
                }
            }
            .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                apply_first_run_result(&ui, normalized, token, result, &personas);
            });
        });
    }
}

/// The first persona the account shows in the UI. Built-in presets are skipped
/// so they stay hidden.
async fn find_first_persona(client: &ApiClient) -> Result<Option<Persona>, ApiError> {
    Ok(client
        .personas()
        .await?
        .into_iter()
        .find(|persona| !is_builtin_preset(&persona.name, &persona.core, persona.revision)))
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
    url: String,
    token: String,
    result: Result<FirstRunOutcome, ApiError>,
    personas: &Arc<Mutex<Vec<StoredPersona>>>,
) {
    let first_run = ui.global::<FirstRunStore>();
    first_run.set_busy(false);

    match result {
        Ok(outcome) => {
            first_run.set_visible(false);
            first_run.set_error(SharedString::from(""));
            first_run.set_token(SharedString::from(""));

            let (account, persona) = match outcome {
                FirstRunOutcome::Persona { account, persona } => (account, Some(persona)),
                FirstRunOutcome::AccountOnly { account } => (account, None),
            };

            {
                let server = ui.global::<ServerStore>();
                server.set_url(SharedString::from(url));
                server.set_token(SharedString::from(token));
                server.set_account(SharedString::from(account.clone()));
            }

            match persona {
                Some(persona) => {
                    {
                        let server = ui.global::<ServerStore>();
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
                        SharedString::from(format!(
                            "已连接用户「{account}」，当前角色「{}」。",
                            persona.name
                        )),
                    );

                    ui.global::<SessionStore>().invoke_refresh_sessions();
                }
                None => {
                    {
                        let server = ui.global::<ServerStore>();
                        server.set_status(SharedString::from("已连接"));
                        server.set_busy(false);
                    }

                    let settings = ui.global::<SettingsStore>();
                    settings.set_tab(1);
                    settings.set_visible(true);

                    ui.invoke_show_message(
                        SharedString::from("information"),
                        SharedString::from(format!(
                            "已连接用户「{account}」。该账号还没有角色，请先在设置中创建或选择一个角色。"
                        )),
                    );
                }
            }
        }
        Err(error) => {
            first_run.set_error(SharedString::from(error.to_string()));
            ui.global::<ServerStore>().set_busy(false);
        }
    }
}
