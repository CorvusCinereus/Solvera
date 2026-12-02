// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

#[derive(Default)]
pub struct ServerConfig {
    pub url: String,
    #[allow(dead_code)]
    pub user_id: String,
    #[allow(dead_code)]
    pub token_id: String,
    pub token: String,
}

#[allow(dead_code)]
#[derive(Default)]
pub struct AppConfig {
    font_size: f32,
}

#[allow(dead_code)]
#[derive(Default)]
pub struct Session {
    session_id: String,
    title: String,
}

pub struct AppState {
    pub server: ServerConfig,
    #[allow(dead_code)]
    pub app: AppConfig,
    #[allow(dead_code)]
    pub sessions: Vec<Session>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            server: ServerConfig::default(),
            app: AppConfig::default(),
            sessions: vec![Session::default()],
        }
    }
}
