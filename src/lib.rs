// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    api::ApiClient,
    avatar::AvatarState,
    config::{ConfigStore, StoredPersona, voice_preset_index},
    state::ChatTarget,
};

slint::include_modules!();

pub struct Solvera {
    ui: AppWindow,
    runtime: tokio::runtime::Runtime,

    /// Local SQLite configuration in the OS application-data directory.
    store: Arc<Mutex<ConfigStore>>,
    /// Swapped when the user saves a new endpoint/token.
    client: Arc<Mutex<ApiClient>>,
    /// Persona and conversation currently used by the chat page.
    target: Arc<Mutex<ChatTarget>>,
    /// Cache mirroring the server's persona list.
    personas: Arc<Mutex<Vec<StoredPersona>>>,
    /// Cache mirroring the current persona's conversations.
    sessions: Arc<Mutex<Vec<SessionItem>>>,
    /// Image chosen for each persona during this run.
    avatar: Arc<Mutex<AvatarState>>,

    /// True while a run is streaming, so a second send cannot queue up.
    busy: Arc<AtomicBool>,
    /// Set when this launch has no usable account/character yet.
    first_run: Cell<bool>,
    /// WAV chosen in the character settings but not submitted yet.
    pending_voice_file: std::cell::RefCell<Option<String>>,
    /// Kept alive so the copied token stays on the clipboard on X11.
    clipboard: std::cell::RefCell<Option<arboard::Clipboard>>,
}

impl Solvera {
    pub fn new() -> Result<Rc<Self>, Box<dyn std::error::Error>> {
        let store = ConfigStore::open()?;
        let settings = store.load_settings()?;
        let personas: Vec<StoredPersona> = store
            .list_personas()?
            .into_iter()
            .filter(|persona| !persona.is_builtin_preset())
            .collect();
        let first_run = store.needs_first_run(&settings)?;
        let config_path = store.path().display().to_string();

        let client = ApiClient::new(&settings.server_url, &settings.server_token);
        let target = ChatTarget::new(
            settings
                .active_persona_id
                .clone()
                .filter(|id| personas.iter().any(|persona| &persona.id == id))
                .or_else(|| personas.first().map(|persona| persona.id.clone())),
            settings.active_conversation_id.clone(),
        );

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("solvera-net")
            .enable_all()
            .build()?;

        let ui = AppWindow::new()?;

        {
            let mut config = ui.global::<AppConfigManager>().get_config();
            config.font_size = settings.font_size;
            ui.global::<AppConfigManager>().set_config(config);
        }

        {
            let ui_state = ui.global::<UiState>();
            ui_state.set_dark(settings.dark_theme);
            ui_state.set_reduced_motion(settings.reduced_motion);
        }

        {
            let media = ui.global::<MediaStore>();
            media.set_image_width(settings.image_width as i32);
            media.set_image_height(settings.image_height as i32);
            media.set_image_allow_tool(settings.image_allow_tool);
            media.set_voice_auto_play(settings.voice_auto_play);
            media.set_voice_preset_index(voice_preset_index(&settings.voice_preset));
            media.set_voice_speed_percent((settings.voice_speed * 100.0).round() as i32);
        }

        {
            let server = ui.global::<ServerStore>();
            server.set_url(SharedString::from(settings.server_url.clone()));
            server.set_token(SharedString::from(settings.server_token.clone()));
            server.set_config_path(SharedString::from(config_path));
            server.set_status(SharedString::from(if first_run {
                "尚未连接"
            } else {
                "等待连接"
            }));
        }

        {
            let first_run_store = ui.global::<FirstRunStore>();
            first_run_store.set_server_url(SharedString::from(settings.server_url.clone()));
            first_run_store.set_token(SharedString::from(settings.server_token.clone()));
        }

        let app = Rc::new(Solvera {
            ui,
            runtime,
            store: Arc::new(Mutex::new(store)),
            client: Arc::new(Mutex::new(client)),
            target: Arc::new(Mutex::new(target)),
            personas: Arc::new(Mutex::new(personas)),
            sessions: Arc::new(Mutex::new(Vec::new())),
            avatar: Arc::new(Mutex::new(AvatarState::default())),
            busy: Arc::new(AtomicBool::new(false)),
            first_run: Cell::new(first_run),
            pending_voice_file: std::cell::RefCell::new(None),
            clipboard: std::cell::RefCell::new(None),
        });

        Ok(app)
    }

    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.ui.show()?;

        if self.first_run.get() {
            self.ui.global::<FirstRunStore>().set_visible(true);
        }

        self.ui.run()?;
        Ok(())
    }

    #[inline]
    pub fn bind_events(this: Rc<Self>) {
        this.ui.set_histories(ModelRc::new(VecModel::from(vec![])));

        this.apply_cached_personas();
        Self::bind_send_message(this.clone());
        Self::bind_media_actions(this.clone());
        Self::bind_session_callbacks(this.clone());
        Self::bind_settings_callbacks(this.clone());
        Self::bind_media_callbacks(this.clone());
        Self::bind_voice_settings_callbacks(this.clone());
        Self::bind_avatar_callbacks(this.clone());
        Self::bind_first_run_callbacks(this.clone());

        if !this.first_run.get() {
            Self::bootstrap(&this);
        }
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

    #[inline]
    fn bind_media_actions(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui.on_generate_image(move |prompt| {
                if let Some(this) = weak.upgrade() {
                    this.generate_image(&prompt);
                }
            });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.on_download_image(move |image_id| {
                if let Some(this) = weak.upgrade() {
                    this.download_image(image_id.to_string());
                }
            });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.on_speak_run(move |run_id, automatic| {
                if let Some(this) = weak.upgrade() {
                    this.speak_run(run_id.to_string(), automatic);
                }
            });
        }
    }

    /// Render the locally cached persona list before the first network round-trip.
    fn apply_cached_personas(&self) {
        let personas = self.personas.lock().unwrap().clone();
        let active_id = self
            .target
            .lock()
            .unwrap()
            .persona_id
            .clone()
            .or_else(|| personas.first().map(|persona| persona.id.clone()));

        let active = personas
            .iter()
            .find(|persona| Some(&persona.id) == active_id.as_ref());

        let name = active
            .map(|persona| persona.name.clone())
            .unwrap_or_default();
        let persona_items: Vec<PersonaItem> = personas
            .iter()
            .map(|persona| PersonaItem {
                id: SharedString::from(persona.id.clone()),
                name: SharedString::from(persona.name.clone()),
                active: Some(&persona.id) == active_id.as_ref(),
            })
            .collect();

        let store = self.ui.global::<PersonaStore>();
        store.set_personas(ModelRc::new(VecModel::from(persona_items)));
        store.set_active_id(SharedString::from(active_id.clone().unwrap_or_default()));

        if let Some(persona) = active {
            store.set_edit_id(SharedString::from(persona.id.clone()));
            store.set_edit_name(SharedString::from(persona.name.clone()));
            store.set_edit_core(SharedString::from(persona.core.clone()));
            store.set_edit_revision(persona.revision as i32);
        }

        self.ui
            .global::<SessionStore>()
            .set_persona_name(SharedString::from(name));

        self.refresh_avatar_for(active_id.as_deref());
    }

    pub(crate) fn api(&self) -> ApiClient {
        self.client.lock().unwrap().clone()
    }

    pub(crate) fn replace_client(&self, client: ApiClient) {
        *self.client.lock().unwrap() = client;
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn target_snapshot(&self) -> ChatTarget {
        self.target.lock().unwrap().clone()
    }

    pub(crate) fn set_target(&self, persona_id: Option<String>, conversation_id: Option<String>) {
        *self.target.lock().unwrap() = ChatTarget::new(persona_id, conversation_id);
    }

    pub(crate) fn show_message(&self, kind: &str, message: impl Into<String>) {
        self.ui
            .invoke_show_message(SharedString::from(kind), SharedString::from(message.into()));
    }

    pub(crate) fn set_histories(&self, rows: Vec<ChatHistory>) {
        self.ui.set_histories(ModelRc::new(VecModel::from(rows)));
        self.ui
            .set_stream_tick(self.ui.get_stream_tick().wrapping_add(1));
    }

    pub(crate) fn clear_histories(&self) {
        self.set_histories(Vec::new());
    }
}

pub mod api;
mod avatar;
pub mod chat;
mod config;
mod first_run;
mod media;
pub mod session;
mod settings;
mod state;
mod voice_settings;
