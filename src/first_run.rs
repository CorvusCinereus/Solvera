// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! First-run character creation.
//!
//! The dialog collects the server endpoint, the user token and the initial
//! persona. A successful create connects the account, stores everything in
//! SQLite, and starts a conversation so the chat page is ready right away.

use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use crate::{
    FirstRunStore, ServerStore, SessionStore, Solvera,
    api::{ApiClient, ConversationPurpose},
    config::{StoredPersona, now_seconds},
};

impl Solvera {
    pub(crate) fn bind_first_run_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<FirstRunStore>()
                .on_submit(move |url, token, name, core| {
                    if let Some(this) = weak.upgrade() {
                        this.submit_first_run(
                            url.to_string(),
                            token.to_string(),
                            name.to_string(),
                            core.to_string(),
                        );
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

    fn submit_first_run(self: &Rc<Self>, url: String, token: String, name: String, core: String) {
        let url = url.trim().to_string();
        let token = token.trim().to_string();
        let name = name.trim().to_string();
        let core = core.trim().to_string();

        if url.is_empty() || token.is_empty() || name.is_empty() {
            self.ui
                .global::<FirstRunStore>()
                .set_error(SharedString::from(
                    "服务器地址、用户令牌和角色名称都不能为空。",
                ));
            return;
        }

        let core = if core.is_empty() {
            "你是一个温柔、善于倾听的陪伴型角色。".to_string()
        } else {
            core
        };

        {
            let first_run = self.ui.global::<FirstRunStore>();
            first_run.set_busy(true);
            first_run.set_error(SharedString::from(""));
        }

        let client = ApiClient::new(&url, &token);
        let normalized = client.base_url().to_string();
        let store = std::sync::Arc::clone(&self.store);
        let target = std::sync::Arc::clone(&self.target);
        let personas = std::sync::Arc::clone(&self.personas);
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = async {
                let persona = client.create_persona(&name, &core).await?;

                let cached = StoredPersona {
                    id: persona.id.clone(),
                    name: persona.name.clone(),
                    core: persona.core.clone(),
                    revision: persona.revision,
                    created: now_seconds(),
                };

                if let Ok(store) = store.lock() {
                    store
                        .save_server(&normalized, &token)
                        .map_err(|error| crate::api::ApiError::Protocol(error.to_string()))?;
                    store
                        .upsert_persona(&cached)
                        .map_err(|error| crate::api::ApiError::Protocol(error.to_string()))?;
                    store
                        .set_active_persona(Some(&persona.id))
                        .map_err(|error| crate::api::ApiError::Protocol(error.to_string()))?;
                }

                // A conversation is convenient but not required: if this call
                // fails the first message creates one instead of leaving a
                // half-saved account behind.
                let conversation = client
                    .create_conversation(
                        &persona.id,
                        ConversationPurpose::Companion,
                        None,
                        "新的会话",
                    )
                    .await
                    .ok();

                if let Some(conversation) = &conversation
                    && let Ok(store) = store.lock()
                {
                    let _ = store.set_active_conversation(Some(&conversation.id));
                }

                *target
                    .lock()
                    .map_err(|_| crate::api::ApiError::Protocol("会话状态锁不可用".into()))? =
                    crate::state::ChatTarget::new(
                        Some(persona.id.clone()),
                        conversation.map(|conversation| conversation.id),
                    );

                Ok::<_, crate::api::ApiError>((normalized, token, cached))
            }
            .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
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
                            SharedString::from(format!("角色「{}」已创建。", persona.name)),
                        );

                        ui.global::<SessionStore>().invoke_refresh_sessions();
                    }
                    Err(error) => {
                        first_run.set_error(SharedString::from(error.to_string()));
                        ui.global::<ServerStore>().set_busy(false);
                    }
                }
            });
        });
    }
}
