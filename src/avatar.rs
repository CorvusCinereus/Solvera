// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Local character avatar images.
//!
//! Avatars are a desktop-side setting: the server only knows personas. Each
//! persona may have any number of local image files. When more than one is
//! configured, one of them is picked at random for this run, so restarting the
//! application shows a different picture.

use std::{
    collections::HashMap,
    path::Path,
    rc::Rc,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use crate::{AppWindow, PersonaStore, Solvera, config::ConfigStore};

/// Persona id -> image path chosen when this run first showed that persona.
#[derive(Debug, Default)]
pub(crate) struct AvatarState {
    chosen: HashMap<String, String>,
}

impl AvatarState {
    fn forget(&mut self, persona_id: &str) {
        self.chosen.remove(persona_id);
    }
}

#[derive(Default)]
struct PersonaAvatar {
    /// Existing files configured for the persona, in selection order.
    paths: Vec<String>,
    /// The image displayed for this run, if one could be loaded.
    image: Option<Image>,
}

/// Refresh the left-panel avatar for `display_persona_id` and the preview in
/// the settings window for the persona currently being edited.
pub(crate) fn apply_avatar(
    ui: &AppWindow,
    store: &Mutex<ConfigStore>,
    state: &Mutex<AvatarState>,
    display_persona_id: Option<&str>,
) {
    let display = persona_avatar(store, state, display_persona_id);

    ui.set_character_image(display.image.clone().unwrap_or_default());
    ui.set_has_character_image(display.image.is_some());

    let edit_id = ui.global::<PersonaStore>().get_edit_id().to_string();
    let edit = if !edit_id.is_empty() && display_persona_id != Some(edit_id.as_str()) {
        persona_avatar(store, state, Some(&edit_id))
    } else {
        display
    };

    let names: Vec<SharedString> = edit
        .paths
        .iter()
        .map(|path| SharedString::from(display_name(path)))
        .collect();

    let persona_store = ui.global::<PersonaStore>();
    persona_store.set_edit_images(ModelRc::new(VecModel::from(names)));
    persona_store.set_edit_preview(edit.image.clone().unwrap_or_default());
    persona_store.set_edit_preview_available(edit.image.is_some());
}

fn persona_avatar(
    store: &Mutex<ConfigStore>,
    state: &Mutex<AvatarState>,
    persona_id: Option<&str>,
) -> PersonaAvatar {
    let Some(persona_id) = persona_id else {
        return PersonaAvatar::default();
    };

    let mut paths = store
        .lock()
        .ok()
        .and_then(|store| store.persona_images(persona_id).ok())
        .unwrap_or_default();
    // A moved or deleted file must not break the session list layout.
    paths.retain(|path| Path::new(path).is_file());

    let image = choose_image(state, persona_id, &paths);

    PersonaAvatar { paths, image }
}

/// Reuse the image picked earlier in this run, or pick a random one from the
/// configured files. Missing or undecodable files are skipped.
fn choose_image(state: &Mutex<AvatarState>, persona_id: &str, paths: &[String]) -> Option<Image> {
    if paths.is_empty() {
        return None;
    }

    let remembered = state
        .lock()
        .ok()
        .and_then(|state| state.chosen.get(persona_id).cloned())
        .filter(|path| paths.iter().any(|candidate| candidate == path));

    if let Some(path) = remembered
        && let Ok(image) = Image::load_from_path(Path::new(&path))
    {
        return Some(image);
    }

    let start = random_index(paths.len());

    for offset in 0..paths.len() {
        let path = &paths[(start + offset) % paths.len()];

        if let Ok(image) = Image::load_from_path(Path::new(path)) {
            if let Ok(mut state) = state.lock() {
                state.chosen.insert(persona_id.to_string(), path.clone());
            }
            return Some(image);
        }
    }

    if let Ok(mut state) = state.lock() {
        state.chosen.remove(persona_id);
    }

    None
}

fn display_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Random starting index for the image list. The process starts with a fresh
/// seed, so the first pick of every launch differs.
fn random_index(len: usize) -> usize {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default();
    let mut seed = nanos ^ COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);

    // xorshift64*
    seed ^= seed >> 12;
    seed ^= seed << 25;
    seed ^= seed >> 27;

    (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) as usize) % len
}

impl Solvera {
    pub(crate) fn bind_avatar_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_choose_persona_images(move || {
                    if let Some(this) = weak.upgrade() {
                        this.choose_persona_images();
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_clear_persona_images(move || {
                    if let Some(this) = weak.upgrade() {
                        this.clear_persona_images();
                    }
                });
        }
    }

    /// Re-read the avatar of the persona shown in the chat panel.
    pub(crate) fn refresh_avatar(&self) {
        let persona_id = self.target_snapshot().persona_id;
        self.refresh_avatar_for(persona_id.as_deref());
    }

    pub(crate) fn refresh_avatar_for(&self, persona_id: Option<&str>) {
        apply_avatar(&self.ui, &self.store, &self.avatar, persona_id);
    }

    fn choose_persona_images(&self) {
        let persona_id = self.ui.global::<PersonaStore>().get_edit_id().to_string();

        if persona_id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        let Some(files) = rfd::FileDialog::new()
            .set_title("选择角色图片")
            .add_filter(
                "图片 (PNG / JPEG / SVG / GIF)",
                &["png", "jpg", "jpeg", "svg", "gif"],
            )
            .pick_files()
        else {
            return;
        };

        let mut paths = Vec::new();
        let mut skipped = 0;

        for file in files {
            if !file.is_file() || Image::load_from_path(&file).is_err() {
                skipped += 1;
                continue;
            }

            paths.push(file.to_string_lossy().into_owned());
        }

        if paths.is_empty() {
            self.show_message(
                "warning",
                "所选文件无法作为图片读取。支持 PNG、JPEG、SVG 和 GIF。",
            );
            return;
        }

        {
            let Ok(store) = self.store.lock() else {
                self.show_message("error", "本地配置当前不可用。");
                return;
            };

            if let Err(error) = store.replace_persona_images(&persona_id, &paths) {
                self.show_message("error", format!("保存角色图片失败: {error}"));
                return;
            }
        }

        if let Ok(mut state) = self.avatar.lock() {
            state.forget(&persona_id);
        }

        self.refresh_avatar();

        if skipped > 0 {
            self.show_message(
                "warning",
                format!(
                    "已保存 {} 张角色图片，{} 个文件无法读取，已跳过。",
                    paths.len(),
                    skipped
                ),
            );
        } else {
            self.show_message(
                "information",
                format!("已保存 {} 张角色图片。", paths.len()),
            );
        }
    }

    fn clear_persona_images(&self) {
        let persona_id = self.ui.global::<PersonaStore>().get_edit_id().to_string();

        if persona_id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        {
            let Ok(store) = self.store.lock() else {
                self.show_message("error", "本地配置当前不可用。");
                return;
            };

            if let Err(error) = store.replace_persona_images(&persona_id, &[]) {
                self.show_message("error", format!("保存角色图片失败: {error}"));
                return;
            }
        }

        if let Ok(mut state) = self.avatar.lock() {
            state.forget(&persona_id);
        }

        self.refresh_avatar();
        self.show_message("information", "已恢复默认角色图片。");
    }
}
