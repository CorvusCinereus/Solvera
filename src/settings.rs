// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Settings callbacks: font size, server credentials and persona editing.

use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use crate::{
    AppConfigManager, PersonaStore, ServerStore, SessionStore, Solvera, api::ApiClient, session,
};

const DEFAULT_CORE: &str = "你是一个乐于助人的角色。";

impl Solvera {
    pub(crate) fn bind_settings_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<AppConfigManager>()
                .on_save_font_size(move |font_size| {
                    if let Some(this) = weak.upgrade() {
                        this.save_font_size(font_size);
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<ServerStore>().on_save(move |url, token| {
                if let Some(this) = weak.upgrade() {
                    Solvera::save_server(&this, url.to_string(), token.to_string());
                }
            });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<ServerStore>().on_test(move |url, token| {
                if let Some(this) = weak.upgrade() {
                    this.test_server(url.to_string(), token.to_string());
                }
            });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<ServerStore>().on_copy_token(move || {
                if let Some(this) = weak.upgrade() {
                    this.copy_token();
                }
            });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_select_persona(move |persona_id| {
                    if let Some(this) = weak.upgrade() {
                        session::select_persona(&this, persona_id.to_string());
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_refresh_personas(move || {
                    if let Some(this) = weak.upgrade() {
                        Self::bootstrap(&this);
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_save_persona(move |id, name, core, revision| {
                    if let Some(this) = weak.upgrade() {
                        this.save_persona(
                            id.to_string(),
                            name.to_string(),
                            core.to_string(),
                            revision,
                        );
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_create_persona(move |name, core| {
                    if let Some(this) = weak.upgrade() {
                        this.create_persona(name.to_string(), core.to_string());
                    }
                });
        }
    }

    fn save_font_size(&self, font_size: f32) {
        let font_size = font_size.clamp(12.0, 32.0);

        match self.store.lock() {
            Ok(store) => match store.save_font_size(font_size) {
                Ok(()) => self.show_message("information", "字体大小已保存。"),
                Err(error) => self.show_message("error", format!("保存字体大小失败: {error}")),
            },
            Err(_) => self.show_message("error", "本地配置当前不可用。"),
        }
    }

    fn save_server(this: &Rc<Self>, url: String, token: String) {
        let url = url.trim().to_string();
        let token = token.trim().to_string();

        if url.is_empty() || token.is_empty() {
            this.show_message("warning", "服务器地址和用户令牌都不能为空。");
            return;
        }

        let client = ApiClient::new(&url, &token);
        let normalized = client.base_url().to_string();

        {
            let Ok(store) = this.store.lock() else {
                this.show_message("error", "本地配置当前不可用。");
                return;
            };

            if let Err(error) = store.save_server(&normalized, &token) {
                this.show_message("error", format!("保存服务器配置失败: {error}"));
                return;
            }
        }

        this.replace_client(client);
        this.set_target(None, None);
        this.clear_histories();

        {
            let server = this.ui.global::<ServerStore>();
            server.set_url(SharedString::from(normalized));
            server.set_token(SharedString::from(token));
            server.set_status(SharedString::from("正在连接…"));
            server.set_busy(true);
            server.set_version(SharedString::from(""));
        }

        Self::bootstrap(this);
    }

    fn copy_token(&self) {
        let token = self.ui.global::<ServerStore>().get_token().to_string();

        if token.trim().is_empty() {
            self.show_message("warning", "用户令牌为空，无法复制。");
            return;
        }

        let mut clipboard = self.clipboard.borrow_mut();

        if clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(new_clipboard) => *clipboard = Some(new_clipboard),
                Err(error) => {
                    self.show_message("error", format!("无法访问剪贴板: {error}"));
                    return;
                }
            }
        }

        if let Some(clipboard) = clipboard.as_mut() {
            match clipboard.set_text(token) {
                Ok(()) => self.show_message("information", "用户令牌已复制到剪贴板。"),
                Err(error) => self.show_message("error", format!("复制失败: {error}")),
            }
        }
    }

    fn test_server(&self, url: String, token: String) {
        let url = url.trim().to_string();
        let token = token.trim().to_string();

        if url.is_empty() {
            self.show_message("warning", "请填写服务器地址。");
            return;
        }

        self.ui
            .global::<ServerStore>()
            .set_status(SharedString::from("正在测试连接…"));
        self.ui.global::<ServerStore>().set_busy(true);

        let ui = self.ui.as_weak();
        let runtime = self.runtime.handle().clone();

        runtime.spawn(async move {
            let client = ApiClient::new(&url, &token);
            let result = match client.health().await {
                Ok(health) => match client.me().await {
                    Ok(_) => Ok(health.version),
                    Err(error) => Err(error.to_string()),
                },
                Err(error) => Err(error.to_string()),
            };

            let _ = ui.upgrade_in_event_loop(move |ui| {
                let server = ui.global::<ServerStore>();
                server.set_busy(false);

                match result {
                    Ok(version) => {
                        server.set_status(SharedString::from("已连接"));
                        server.set_version(SharedString::from(version));
                    }
                    Err(error) => {
                        server.set_status(SharedString::from(format!("连接失败：{error}")));
                        ui.invoke_show_message(
                            SharedString::from("error"),
                            SharedString::from(format!("连接测试失败: {error}")),
                        );
                    }
                }
            });
        });
    }

    fn save_persona(&self, id: String, name: String, core: String, revision: i32) {
        if id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        let name = name.trim().to_string();
        let core = core.trim().to_string();

        if name.is_empty() || core.is_empty() {
            self.show_message("warning", "角色名称和设定都不能为空。");
            return;
        }

        self.ui.global::<PersonaStore>().set_busy(true);

        let client = self.api();
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = client
                .update_persona(&id, &name, &core, revision as i64)
                .await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.global::<PersonaStore>().set_busy(false);

                match result {
                    Ok(persona) => {
                        ui.invoke_show_message(
                            SharedString::from("information"),
                            SharedString::from("角色已保存。"),
                        );
                        ui.global::<PersonaStore>()
                            .set_edit_revision(persona.revision as i32);
                        // Re-read the persona list and keep the same selection.
                        ui.global::<SessionStore>().invoke_refresh_sessions();
                    }
                    Err(error) => ui.invoke_show_message(
                        SharedString::from("error"),
                        SharedString::from(format!("保存角色失败: {error}")),
                    ),
                }
            });
        });
    }

    fn create_persona(&self, name: String, core: String) {
        let name = name.trim().to_string();
        let core = if core.trim().is_empty() {
            DEFAULT_CORE.to_string()
        } else {
            core.trim().to_string()
        };

        if name.is_empty() {
            self.show_message("warning", "角色名称不能为空。");
            return;
        }

        self.ui.global::<PersonaStore>().set_busy(true);

        let client = self.api();
        let store = std::sync::Arc::clone(&self.store);
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = client.create_persona(&name, &core).await;

            let result = match result {
                Ok(persona) => {
                    let cached = persona.to_cached(crate::config::now_seconds());

                    if let Ok(store) = store.lock() {
                        let _ = store.upsert_persona(&cached);
                        let _ = store.set_active_persona(Some(&persona.id));
                        let _ = store.set_active_conversation(None);
                    }

                    Ok(persona)
                }
                Err(error) => Err(error),
            };

            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.global::<PersonaStore>().set_busy(false);

                match result {
                    Ok(persona) => {
                        ui.global::<PersonaStore>()
                            .set_new_name(SharedString::from(""));
                        ui.invoke_show_message(
                            SharedString::from("information"),
                            SharedString::from(format!("已创建角色「{}」。", persona.name)),
                        );
                        ui.global::<SessionStore>().invoke_refresh_sessions();
                    }
                    Err(error) => ui.invoke_show_message(
                        SharedString::from("error"),
                        SharedString::from(format!("创建角色失败: {error}")),
                    ),
                }
            });
        });
    }
}
