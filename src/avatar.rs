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
//!
//! Decoding happens on a worker thread and the result is downscaled to the
//! size the avatar is actually drawn at. Large photos therefore neither block
//! the UI nor occupy memory and GPU textures at their full resolution. Animated
//! GIFs are pre-decoded frame by frame and played by the UI timer.

use std::{
    collections::{HashMap, HashSet},
    io::BufReader,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use image::{AnimationDecoder, ImageDecoder as _};
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use crate::{AppWindow, PersonaStore, Solvera, config::ConfigStore};

/// Largest edge kept for still avatars. The avatar is drawn at the panel
/// width, so larger files only waste time and memory.
const MAX_STILL_EDGE: u32 = 768;
/// Animated avatars need one buffer per frame; keep those smaller.
const MAX_ANIMATED_EDGE: u32 = 512;
/// Stop decoding an animation once this much pixel memory is used.
const MAX_ANIMATION_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ANIMATION_FRAMES: usize = 300;
/// Browsers show frames with a delay of 10ms or less for 100ms.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(100);
const MAX_FRAME_DELAY: Duration = Duration::from_secs(10);

/// Persona id -> image path chosen when this run first showed that persona.
#[derive(Default)]
pub(crate) struct AvatarState {
    chosen: HashMap<String, String>,
    /// Persona whose picture belongs in the character panel / settings.
    display_persona: Option<String>,
    edit_persona: Option<String>,
    /// What the panel and the settings preview should show right now.
    desired_main: Option<DesiredAvatar>,
    desired_preview: Option<DesiredAvatar>,
    /// What is currently set on the UI, used to avoid re-applying frames.
    displayed_main: Option<DesiredAvatar>,
    displayed_preview: Option<DesiredAvatar>,
    /// Downscaled frames keyed by file path.
    decoded: HashMap<String, Arc<DecodedAvatar>>,
    /// Persona id -> token of the decode currently running for it.
    pending: HashMap<String, u64>,
    next_token: u64,
    /// Personas whose configured files could not be decoded this run.
    failed: HashSet<String>,
    /// Playback state of the main avatar.
    animation: Option<ActiveAnimation>,
}

impl AvatarState {
    fn next_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.next_token
    }

    /// Drop everything remembered for a persona after its image list changed.
    fn forget(&mut self, persona_id: &str) {
        self.chosen.remove(persona_id);
        self.failed.remove(persona_id);
        self.pending.remove(persona_id);
        // Files may have been replaced on disk, so cached decodes are stale.
        self.decoded.clear();

        let matches = |avatar: &DesiredAvatar| avatar.persona_id == persona_id;
        if self.desired_main.as_ref().is_some_and(matches) {
            self.desired_main = None;
        }
        if self.displayed_main.as_ref().is_some_and(matches) {
            self.displayed_main = None;
        }
        if self.desired_preview.as_ref().is_some_and(matches) {
            self.desired_preview = None;
        }
        if self.displayed_preview.as_ref().is_some_and(matches) {
            self.displayed_preview = None;
        }
        if self
            .animation
            .as_ref()
            .is_some_and(|animation| animation.persona_id == persona_id)
        {
            self.animation = None;
        }
    }
}

#[derive(Clone)]
struct DesiredAvatar {
    persona_id: String,
    path: String,
    /// The chosen file first, followed by the other configured files.
    candidates: Vec<String>,
}

// The candidate order is irrelevant when deciding whether the picture on
// screen is already the desired one.
impl PartialEq for DesiredAvatar {
    fn eq(&self, other: &Self) -> bool {
        self.persona_id == other.persona_id && self.path == other.path
    }
}

impl Eq for DesiredAvatar {}

struct DecodedAvatar {
    frames: Vec<DecodedFrame>,
    /// Number of full plays; `None` repeats forever.
    plays: Option<u32>,
}

struct DecodedFrame {
    pixels: SharedPixelBuffer<Rgba8Pixel>,
    delay: Duration,
}

struct ActiveAnimation {
    persona_id: String,
    path: String,
    frame: usize,
    /// Full plays left after the current one; `None` repeats forever.
    plays_left: Option<u32>,
    frame_started: Instant,
}

#[derive(Clone, Default)]
struct PersonaImages {
    /// Existing files configured for the persona, in selection order.
    paths: Vec<String>,
    /// The file shown for this run.
    chosen: Option<String>,
}

/// Refresh the left-panel avatar for `display_persona_id` and the preview in
/// the settings window for the persona currently being edited.
pub(crate) fn apply_avatar(
    ui: &AppWindow,
    store: &Mutex<ConfigStore>,
    state: &Arc<Mutex<AvatarState>>,
    display_persona_id: Option<&str>,
) {
    let edit_id = ui.global::<PersonaStore>().get_edit_id().to_string();
    let edit_persona_id = (!edit_id.is_empty()).then_some(edit_id.as_str());

    let main_images = persona_images(store, state, display_persona_id);
    let edit_images = if edit_persona_id == display_persona_id {
        main_images.clone()
    } else {
        persona_images(store, state, edit_persona_id)
    };

    let desired_main =
        display_persona_id
            .zip(main_images.chosen.as_ref())
            .map(|(persona_id, path)| DesiredAvatar {
                persona_id: persona_id.to_string(),
                path: path.clone(),
                candidates: candidates(&main_images),
            });

    let desired_preview = if edit_persona_id == display_persona_id {
        desired_main.clone()
    } else {
        edit_persona_id
            .zip(edit_images.chosen.as_ref())
            .map(|(persona_id, path)| DesiredAvatar {
                persona_id: persona_id.to_string(),
                path: path.clone(),
                candidates: candidates(&edit_images),
            })
    };

    let names: Vec<SharedString> = edit_images
        .paths
        .iter()
        .map(|path| SharedString::from(display_name(path)))
        .collect();

    ui.global::<PersonaStore>()
        .set_edit_images(ModelRc::new(VecModel::from(names)));

    if let Ok(mut state) = state.lock() {
        state.display_persona = display_persona_id.map(str::to_string);
        state.edit_persona = edit_persona_id.map(str::to_string);
        state.desired_main = desired_main;
        state.desired_preview = desired_preview;
    }

    display_ready_avatars(ui, state);
}

fn persona_images(
    store: &Mutex<ConfigStore>,
    state: &Mutex<AvatarState>,
    persona_id: Option<&str>,
) -> PersonaImages {
    let Some(persona_id) = persona_id else {
        return PersonaImages::default();
    };

    let mut paths = store
        .lock()
        .ok()
        .and_then(|store| store.persona_images(persona_id).ok())
        .unwrap_or_default();
    // A moved or deleted file must not break the session list layout.
    paths.retain(|path| Path::new(path).is_file());

    let chosen = {
        let Ok(mut state) = state.lock() else {
            return PersonaImages {
                paths,
                chosen: None,
            };
        };

        if state.failed.contains(persona_id) || paths.is_empty() {
            None
        } else {
            match state
                .chosen
                .get(persona_id)
                .filter(|chosen| paths.contains(chosen))
                .cloned()
            {
                Some(chosen) => Some(chosen),
                None => {
                    let chosen = paths[random_index(paths.len())].clone();
                    state.chosen.insert(persona_id.to_string(), chosen.clone());
                    Some(chosen)
                }
            }
        }
    };

    PersonaImages { paths, chosen }
}

fn candidates(images: &PersonaImages) -> Vec<String> {
    let Some(chosen) = images.chosen.as_ref() else {
        return Vec::new();
    };

    let mut candidates = Vec::with_capacity(images.paths.len());
    candidates.push(chosen.clone());
    candidates.extend(images.paths.iter().filter(|path| path != &chosen).cloned());
    candidates
}

/// Apply every avatar whose decoded frames are ready, and start decoding the
/// ones that are not. Always call this on the UI thread.
fn display_ready_avatars(ui: &AppWindow, state: &Arc<Mutex<AvatarState>>) {
    enum Action {
        Keep,
        Set(Image),
        Reset,
    }

    let mut requests = Vec::new();
    let mut main_action = Action::Keep;
    let mut main_animating = None;
    let mut preview_action = Action::Keep;
    let mut mirror_preview = false;

    {
        let Ok(mut state) = state.lock() else {
            return;
        };

        match state.desired_main.clone() {
            None => {
                if state.displayed_main.take().is_some() {
                    main_action = Action::Reset;
                }
                state.animation = None;
                main_animating = Some(false);
            }
            Some(desired) => {
                if state.displayed_main.as_ref() == Some(&desired) {
                    // Already on screen; do not restart an animation.
                } else if let Some(decoded) = state.decoded.get(&desired.path).cloned() {
                    main_action = Action::Set(frame_to_image(&decoded.frames[0]));
                    state.displayed_main = Some(desired.clone());

                    if decoded.frames.len() > 1 {
                        state.animation = Some(ActiveAnimation {
                            persona_id: desired.persona_id.clone(),
                            path: desired.path.clone(),
                            frame: 0,
                            plays_left: decoded.plays.map(|plays| plays.saturating_sub(1)),
                            frame_started: Instant::now(),
                        });
                        main_animating = Some(true);
                    } else {
                        state.animation = None;
                        main_animating = Some(false);
                    }
                } else if is_svg(&desired.path) {
                    // SVG is vector data: Slint rasterizes it at the target
                    // size, so there is no full-resolution bitmap to cache.
                    match Image::load_from_path(Path::new(&desired.path)) {
                        Ok(image) => {
                            main_action = Action::Set(image);
                            state.displayed_main = Some(desired.clone());
                            state.animation = None;
                            main_animating = Some(false);
                        }
                        Err(_) => {
                            state.displayed_main = None;
                            state.animation = None;
                            state.failed.insert(desired.persona_id.clone());
                            main_action = Action::Reset;
                            main_animating = Some(false);
                        }
                    }
                } else {
                    // Show the default until the worker has decoded the file.
                    if state.displayed_main.take().is_some() {
                        main_action = Action::Reset;
                    }
                    state.animation = None;
                    main_animating = Some(false);

                    if !state.pending.contains_key(&desired.persona_id)
                        && !state.failed.contains(&desired.persona_id)
                    {
                        let token = state.next_token();
                        state.pending.insert(desired.persona_id.clone(), token);
                        requests.push((
                            desired.persona_id.clone(),
                            desired.candidates.clone(),
                            token,
                        ));
                    }
                }
            }
        }

        let same_persona = state.edit_persona.is_some()
            && state.edit_persona.as_deref() == state.display_persona.as_deref();

        if same_persona {
            mirror_preview = true;
            state.displayed_preview = state.desired_preview.clone();
        } else {
            match state.desired_preview.clone() {
                None => {
                    if state.displayed_preview.take().is_some() {
                        preview_action = Action::Reset;
                    }
                }
                Some(desired) => {
                    if state.displayed_preview.as_ref() != Some(&desired) {
                        if let Some(decoded) = state.decoded.get(&desired.path).cloned() {
                            preview_action = Action::Set(frame_to_image(&decoded.frames[0]));
                            state.displayed_preview = Some(desired.clone());
                        } else if is_svg(&desired.path) {
                            match Image::load_from_path(Path::new(&desired.path)) {
                                Ok(image) => {
                                    preview_action = Action::Set(image);
                                    state.displayed_preview = Some(desired.clone());
                                }
                                Err(_) => {
                                    preview_action = Action::Reset;
                                    state.displayed_preview = None;
                                    state.failed.insert(desired.persona_id.clone());
                                }
                            }
                        } else {
                            preview_action = Action::Reset;
                            state.displayed_preview = None;

                            if !state.pending.contains_key(&desired.persona_id)
                                && !state.failed.contains(&desired.persona_id)
                            {
                                let token = state.next_token();
                                state.pending.insert(desired.persona_id.clone(), token);
                                requests.push((
                                    desired.persona_id.clone(),
                                    desired.candidates.clone(),
                                    token,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    match main_action {
        Action::Set(image) => {
            ui.set_character_image(image);
            ui.set_has_character_image(true);
        }
        Action::Reset => {
            ui.set_character_image(Image::default());
            ui.set_has_character_image(false);
        }
        Action::Keep => {}
    }

    if let Some(animating) = main_animating {
        ui.set_avatar_animating(animating);
    }

    if mirror_preview {
        let persona_store = ui.global::<PersonaStore>();
        persona_store.set_edit_preview(ui.get_character_image());
        persona_store.set_edit_preview_available(ui.get_has_character_image());
    } else {
        match preview_action {
            Action::Set(image) => {
                let persona_store = ui.global::<PersonaStore>();
                persona_store.set_edit_preview(image);
                persona_store.set_edit_preview_available(true);
            }
            Action::Reset => {
                let persona_store = ui.global::<PersonaStore>();
                persona_store.set_edit_preview(Image::default());
                persona_store.set_edit_preview_available(false);
            }
            Action::Keep => {}
        }
    }

    for (persona_id, candidates, token) in requests {
        spawn_decode(
            ui.as_weak(),
            Arc::clone(state),
            persona_id,
            candidates,
            token,
        );
    }
}

/// Decode on a worker thread so a large photo cannot freeze the UI.
fn spawn_decode(
    ui: slint::Weak<AppWindow>,
    state: Arc<Mutex<AvatarState>>,
    persona_id: String,
    candidates: Vec<String>,
    token: u64,
) {
    std::thread::spawn(move || {
        let decoded = candidates
            .iter()
            .find_map(|path| decode_avatar(path).map(|avatar| (path.clone(), avatar)));

        let _ = ui.upgrade_in_event_loop(move |ui| {
            if let Ok(mut state) = state.lock() {
                if state.pending.get(&persona_id) == Some(&token) {
                    state.pending.remove(&persona_id);
                }

                // Ignore results that arrived after the user picked new images.
                let still_wanted = [&state.desired_main, &state.desired_preview]
                    .into_iter()
                    .flatten()
                    .any(|desired| {
                        desired.persona_id == persona_id && candidates.contains(&desired.path)
                    });

                match decoded {
                    Some((path, avatar)) => {
                        state.decoded.insert(path.clone(), Arc::new(avatar));

                        if still_wanted {
                            state.chosen.insert(persona_id.clone(), path.clone());

                            if let Some(desired) = state.desired_main.as_mut()
                                && desired.persona_id == persona_id
                                && candidates.contains(&desired.path)
                            {
                                desired.path = path.clone();
                            }
                            if let Some(desired) = state.desired_preview.as_mut()
                                && desired.persona_id == persona_id
                                && candidates.contains(&desired.path)
                            {
                                desired.path = path.clone();
                            }
                        }
                    }
                    None => {
                        if still_wanted {
                            state.chosen.remove(&persona_id);
                            state.failed.insert(persona_id.clone());
                            ui.invoke_show_message(
                                SharedString::from("warning"),
                                SharedString::from("角色图片无法读取，已改为显示默认图片。"),
                            );
                        }
                    }
                }
            }

            display_ready_avatars(&ui, &state);
        });
    });
}

fn decode_avatar(path: &str) -> Option<DecodedAvatar> {
    match image::ImageFormat::from_path(path).ok()? {
        image::ImageFormat::Gif => decode_gif(path),
        _ => decode_still(path),
    }
}

fn decode_still(path: &str) -> Option<DecodedAvatar> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let image = reader.decode().ok()?.into_rgba8();
    let frame = downscale(image, MAX_STILL_EDGE)?;

    Some(DecodedAvatar {
        frames: vec![frame],
        plays: None,
    })
}

fn decode_gif(path: &str) -> Option<DecodedAvatar> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = image::codecs::gif::GifDecoder::new(BufReader::new(file)).ok()?;
    decoder.set_limits(decode_limits()).ok()?;

    let plays = match decoder.loop_count() {
        image::metadata::LoopCount::Infinite => None,
        image::metadata::LoopCount::Finite(plays) => Some(plays.get()),
    };

    let mut frames = Vec::new();
    let mut bytes = 0u64;

    for frame in decoder.into_frames() {
        let Ok(frame) = frame else {
            break;
        };
        let delay = frame_delay(&frame);
        let Some(mut frame) = downscale(frame.into_buffer(), MAX_ANIMATED_EDGE) else {
            break;
        };
        frame.delay = delay;
        bytes += frame.pixels.as_bytes().len() as u64;
        frames.push(frame);

        if frames.len() >= MAX_ANIMATION_FRAMES || bytes >= MAX_ANIMATION_BYTES {
            break;
        }
    }

    if frames.is_empty() {
        return None;
    }

    Some(DecodedAvatar { frames, plays })
}

fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits
}

fn downscale(image: image::RgbaImage, max_edge: u32) -> Option<DecodedFrame> {
    let (width, height) = image.dimensions();

    if width == 0 || height == 0 {
        return None;
    }

    let image = if width > max_edge || height > max_edge {
        let scale = f64::from(max_edge) / f64::from(width.max(height));
        let new_width = ((f64::from(width) * scale).round() as u32).max(1);
        let new_height = ((f64::from(height) * scale).round() as u32).max(1);
        image::imageops::resize(
            &image,
            new_width,
            new_height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };

    let (width, height) = image.dimensions();
    let pixels = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(image.as_raw(), width, height);

    Some(DecodedFrame {
        pixels,
        delay: Duration::ZERO,
    })
}

fn frame_to_image(frame: &DecodedFrame) -> Image {
    Image::from_rgba8(frame.pixels.clone())
}

fn frame_delay(frame: &image::Frame) -> Duration {
    let (numerator, denominator) = frame.delay().numer_denom_ms();
    let millis = numerator.checked_div(denominator).unwrap_or(0);
    let delay = Duration::from_millis(u64::from(millis));

    if delay <= Duration::from_millis(10) {
        MIN_FRAME_DELAY
    } else {
        delay.min(MAX_FRAME_DELAY)
    }
}

fn is_svg(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("svg") || extension.eq_ignore_ascii_case("svgz")
        })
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

        {
            let weak = Rc::downgrade(&this);
            this.ui.on_avatar_animation_tick(move || {
                if let Some(this) = weak.upgrade() {
                    this.advance_avatar_animation();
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

    /// Advance an animated avatar to its next frame when its delay elapsed.
    fn advance_avatar_animation(&self) {
        let now = Instant::now();
        let mut image = None;
        let mut finished = false;
        let mut mirror_preview = false;

        let Ok(mut state) = self.avatar.lock() else {
            return;
        };

        let mirror = state.edit_persona.is_some()
            && state.edit_persona.as_deref() == state.display_persona.as_deref();

        let decoded = state
            .animation
            .as_ref()
            .and_then(|animation| state.decoded.get(&animation.path).cloned());

        let Some(decoded) = decoded else {
            state.animation = None;
            drop(state);
            self.ui.set_avatar_animating(false);
            return;
        };

        {
            let Some(animation) = state.animation.as_mut() else {
                drop(state);
                self.ui.set_avatar_animating(false);
                return;
            };

            let current_delay = decoded.frames[animation.frame].delay;

            if now.duration_since(animation.frame_started) >= current_delay {
                let next = animation.frame + 1;
                let next_frame = if next < decoded.frames.len() {
                    Some(next)
                } else {
                    match animation.plays_left {
                        None => Some(0),
                        Some(0) => None,
                        Some(left) => {
                            animation.plays_left = Some(left - 1);
                            Some(0)
                        }
                    }
                };

                match next_frame {
                    Some(next_frame) => {
                        animation.frame = next_frame;
                        animation.frame_started += current_delay;
                        if now.duration_since(animation.frame_started) > Duration::from_secs(5) {
                            animation.frame_started = now;
                        }
                        image = Some(frame_to_image(&decoded.frames[next_frame]));
                        mirror_preview = mirror;
                    }
                    None => finished = true,
                }
            }
        }

        if finished {
            state.animation = None;
            drop(state);
            self.ui.set_avatar_animating(false);
        } else {
            drop(state);
        }

        if let Some(image) = image {
            self.ui.set_character_image(image.clone());
            self.ui.set_has_character_image(true);

            if mirror_preview {
                let persona_store = self.ui.global::<PersonaStore>();
                persona_store.set_edit_preview(image);
                persona_store.set_edit_preview_available(true);
            }
        }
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

        let paths: Vec<String> = files
            .into_iter()
            .filter(|file| file.is_file())
            .map(|file| file.to_string_lossy().into_owned())
            .collect();

        if paths.is_empty() {
            self.show_message("warning", "所选文件不存在或无法读取。");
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
        self.show_message(
            "information",
            format!("已保存 {} 张角色图片。", paths.len()),
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temporary_path(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        std::env::temp_dir().join(format!(
            "solvera-avatar-{}-{}-{name}",
            std::process::id(),
            unique
        ))
    }

    fn rgba(width: u32, height: u32, color: [u8; 4]) -> image::RgbaImage {
        image::RgbaImage::from_pixel(width, height, image::Rgba(color))
    }

    #[test]
    fn downscales_to_the_configured_edge() {
        let frame = downscale(rgba(2000, 1000, [1, 2, 3, 255]), 512).unwrap();

        assert_eq!(frame.pixels.width(), 512);
        assert_eq!(frame.pixels.height(), 256);
    }

    #[test]
    fn keeps_small_images_at_their_size() {
        let frame = downscale(rgba(40, 30, [1, 2, 3, 255]), 512).unwrap();

        assert_eq!(frame.pixels.width(), 40);
        assert_eq!(frame.pixels.height(), 30);
    }

    #[test]
    fn decodes_png_from_path() {
        let path = temporary_path("still.png");
        rgba(1200, 800, [9, 8, 7, 255]).save(&path).unwrap();

        let decoded = decode_still(path.to_str().unwrap()).unwrap();

        assert_eq!(decoded.frames.len(), 1);
        assert_eq!(decoded.frames[0].pixels.width(), MAX_STILL_EDGE);
        assert_eq!(decoded.frames[0].pixels.height(), MAX_STILL_EDGE * 2 / 3);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn decodes_animated_gif_from_path() {
        let path = temporary_path("animated.gif");

        let frame = |color| image::Frame::new(rgba(600, 600, color));
        let mut encoder =
            image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
        encoder
            .encode_frames([
                frame([255, 0, 0, 255]),
                frame([0, 255, 0, 255]),
                frame([0, 0, 255, 255]),
            ])
            .unwrap();

        let decoded = decode_gif(path.to_str().unwrap()).unwrap();

        assert_eq!(decoded.frames.len(), 3);
        assert!(decoded.frames.iter().all(|frame| {
            frame.pixels.width() == MAX_ANIMATED_EDGE && frame.pixels.height() == MAX_ANIMATED_EDGE
        }));
        assert!(
            decoded
                .frames
                .iter()
                .all(|frame| frame.delay >= MIN_FRAME_DELAY)
        );

        let _ = std::fs::remove_file(path);
    }
}
