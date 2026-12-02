// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use slint::{ModelRc, VecModel};

use crate::{
    api::{ApiClient, ConversationSession},
    state::AppState,
};

slint::include_modules!();

pub struct Solvera {
    ui: AppWindow,
    client: ApiClient,

    runtime: tokio::runtime::Runtime,

    #[allow(dead_code)]
    state: RefCell<AppState>,
    histories: RefCell<Option<ModelRc<ChatHistory>>>,

    /// The conversation/persona shared by every chat mode.
    session: ConversationSession,
    /// True while a run is streaming, so a second send cannot queue up.
    busy: Arc<AtomicBool>,
}

impl Solvera {
    pub fn new() -> Result<Rc<Self>, Box<dyn std::error::Error>> {
        let state = AppState::new();
        let client = ApiClient::new(state.server.url.clone(), state.server.token.clone());

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("solvera-net")
            .enable_all()
            .build()?;

        Ok(Rc::new(Solvera {
            ui: AppWindow::new()?,
            client,

            runtime,

            state: RefCell::new(state),
            histories: RefCell::new(None),

            session: ConversationSession::default(),
            busy: Arc::new(AtomicBool::new(false)),
        }))
    }

    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.ui.run()?;
        Ok(())
    }

    #[inline]
    pub fn bind_events(this: Rc<Self>) {
        let histories = ModelRc::new(VecModel::from(vec![]));
        this.ui.set_histories(histories.clone());
        *this.histories.borrow_mut() = Some(histories);

        Self::bind_send_message(this);
    }

    #[inline]
    fn bind_send_message(this: Rc<Self>) {
        let weak = Rc::downgrade(&this);

        this.ui.on_send_message(move |message| {
            if let Some(this) = weak.upgrade() {
                this.send_message(&message);
            }
        });
    }
}

pub mod api;
pub mod chat;
mod state;
