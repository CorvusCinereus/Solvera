// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Chat images and server-generated speech.
//!
//! Image jobs live on the server and may still be queued when a run finishes.
//! This module downloads completed PNGs, polls pending jobs, and patches the
//! corresponding `ChatHistory` row. WAV replies are played through rodio in a
//! dedicated thread so decoding and playback never block the UI thread.

use std::{
    collections::HashSet,
    io::Cursor,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use slint::{Image as SlintImage, Model, Rgba8Pixel, SharedPixelBuffer, SharedString};
use tokio::{runtime::Handle, time::sleep};

use crate::{
    AppWindow, ChatHistory,
    api::{ApiClient, image::ImageTask},
    config::now_seconds,
};

/// Keep in-chat previews small; the original PNG is downloaded at full size.
const MAX_PREVIEW_EDGE: u32 = 720;

fn watchers() -> &'static Mutex<HashSet<String>> {
    static WATCHERS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    WATCHERS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn claim_watcher(image_id: &str) -> bool {
    watchers()
        .lock()
        .map(|mut watchers| watchers.insert(image_id.to_string()))
        .unwrap_or(false)
}

fn release_watcher(image_id: &str) {
    if let Ok(mut watchers) = watchers().lock() {
        watchers.remove(image_id);
    }
}

/// True while the placeholder should keep spinning: the job is queued,
/// running, or finished but its PNG has not been downloaded yet. Failed and
/// cancelled jobs show a static "unavailable" note instead.
fn image_pending(status: &str) -> bool {
    !matches!(status, "failed" | "cancelled" | "interrupted")
}

/// Build the row shown for an image task in the conversation.
pub(crate) fn image_row(seq: i32, task: &ImageTask) -> ChatHistory {
    ChatHistory {
        seq,
        role: SharedString::from("image"),
        content: SharedString::from(task.prompt.clone()),
        streaming: image_pending(&task.status),
        run_id: SharedString::from(task.run_id.clone().unwrap_or_default()),
        image: SlintImage::default(),
        has_image: false,
        image_id: SharedString::from(task.id.clone()),
        image_status: SharedString::from(task.status_label()),
        voice_available: false,
        voice_busy: false,
    }
}

/// Update the image row identified by the server task id.
pub(crate) fn patch_image_row(
    ui: &AppWindow,
    image_id: &str,
    patch: impl FnOnce(&mut ChatHistory),
) {
    let histories = ui.get_histories();

    for index in 0..histories.row_count() {
        let Some(mut row) = histories.row_data(index) else {
            continue;
        };

        if row.image_id.as_str() == image_id {
            patch(&mut row);
            histories.set_row_data(index, row);
            return;
        }
    }
}

/// Toggle the "synthesizing" indicator on every row that belongs to `run_id`.
pub(crate) fn patch_voice_row(ui: &AppWindow, run_id: &str, busy: bool) {
    let histories = ui.get_histories();

    for index in 0..histories.row_count() {
        let Some(mut row) = histories.row_data(index) else {
            continue;
        };

        if row.run_id.as_str() == run_id && row.voice_available {
            row.voice_busy = busy;
            histories.set_row_data(index, row);
        }
    }
}

/// Fetch a PNG, decode it on a blocking worker thread, and patch the row.
pub(crate) fn load_image(
    runtime: &Handle,
    ui: slint::Weak<AppWindow>,
    client: ApiClient,
    task: ImageTask,
) {
    let image_id = task.id.clone();
    let status_label = task.status_label();
    let runtime = runtime.clone();

    runtime.clone().spawn(async move {
        let bytes = match client.image_file(&image_id).await {
            Ok(bytes) => bytes,
            Err(error) => {
                let message = format!("读取图片失败: {error}");
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    patch_image_row(&ui, &image_id, |row| {
                        row.streaming = false;
                        row.image_status = SharedString::from(message);
                    });
                });
                return;
            }
        };

        let decoded = runtime
            .spawn_blocking(move || decode_preview(bytes))
            .await
            .ok()
            .flatten();

        let _ = ui.upgrade_in_event_loop(move |ui| {
            patch_image_row(&ui, &image_id, |row| {
                row.streaming = false;

                match decoded {
                    Some((buffer, width, height)) => {
                        row.image = SlintImage::from_rgba8(buffer);
                        row.has_image = true;
                        row.image_status =
                            SharedString::from(format!("{status_label} · {width}×{height}"));
                    }
                    None => {
                        row.image_status = SharedString::from("图片已生成，但无法解码预览");
                    }
                }
            });
            ui.set_stream_tick(ui.get_stream_tick().wrapping_add(1));
        });
    });
}

/// Poll a queued/running image until it reaches a terminal state, patching the
/// status text under the image bubble on every change.
pub(crate) fn watch_image(
    runtime: &Handle,
    ui: slint::Weak<AppWindow>,
    client: ApiClient,
    task: ImageTask,
) {
    if task.is_ready() {
        load_image(runtime, ui, client, task);
        return;
    }

    if task.is_terminal() {
        return;
    }

    let image_id = task.id.clone();
    if !claim_watcher(&image_id) {
        return;
    }

    let runtime = runtime.clone();
    runtime.clone().spawn(async move {
        let mut last_status = task.status.clone();

        for _ in 0..1_200 {
            sleep(Duration::from_millis(1_500)).await;

            let current = match client.image_task(&image_id).await {
                Ok(task) => task,
                Err(_) => continue,
            };

            if current.status != last_status {
                last_status = current.status.clone();
                let label = current.status_label();
                // Keep the spinner while a completed job is still downloading.
                let streaming = image_pending(&current.status);
                let message = current.error_text();

                let ui_for_status = ui.clone();
                let image_id_for_status = image_id.clone();
                let _ = ui_for_status.upgrade_in_event_loop(move |ui| {
                    patch_image_row(&ui, &image_id_for_status, |row| {
                        row.streaming = streaming;
                        row.image_status = SharedString::from(match &message {
                            Some(error) if !error.is_empty() => format!("{label}: {error}"),
                            _ => label,
                        });
                    });
                });
            }

            if current.is_ready() {
                load_image(&runtime, ui.clone(), client.clone(), current);
                break;
            }

            if current.is_terminal() {
                break;
            }
        }

        release_watcher(&image_id);
    });
}

/// Decode a PNG into a downscaled RGBA buffer. Returns the preview size.
/// The caller builds the Slint image on the UI thread.
pub(crate) fn decode_preview(bytes: Vec<u8>) -> Option<(SharedPixelBuffer<Rgba8Pixel>, u32, u32)> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let decoded = reader.decode().ok()?.into_rgba8();
    let (width, height) = decoded.dimensions();

    if width == 0 || height == 0 {
        return None;
    }

    let scale = (MAX_PREVIEW_EDGE as f64 / f64::from(width.max(height))).min(1.0);
    let preview_width = ((f64::from(width) * scale).round() as u32).max(1);
    let preview_height = ((f64::from(height) * scale).round() as u32).max(1);

    let preview = if preview_width != width || preview_height != height {
        image::imageops::resize(
            &decoded,
            preview_width,
            preview_height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };

    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        preview.as_raw(),
        preview_width,
        preview_height,
    );

    Some((buffer, preview_width, preview_height))
}

fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits
}

/// Play a server-generated WAV. Playback happens on a detached thread because
/// rodio's default sink blocks until the track ends. Opening the device is done
/// on the caller thread so failures can be reported in the UI.
pub(crate) fn play_wav(bytes: Vec<u8>) -> Result<(), String> {
    let sink = rodio::DeviceSinkBuilder::open_default_sink()
        .map_err(|error| format!("无法打开音频设备: {error}"))?;

    std::thread::spawn(
        move || match rodio::play(sink.mixer(), Cursor::new(bytes)) {
            Ok(player) => player.sleep_until_end(),
            Err(error) => eprintln!("[solvera] 无法播放语音: {error}"),
        },
    );

    Ok(())
}

/// A compact timestamp used in generated download names.
pub(crate) fn download_name(image_id: &str) -> String {
    // Take characters, not bytes: a server-provided id with non-ASCII content
    // must not panic on a slice boundary.
    let short_id: String = image_id.chars().take(8).collect();

    format!(
        "solvera-image-{}-{short_id}.png",
        (now_seconds() as i64).max(0),
    )
}
