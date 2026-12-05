// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Character voice settings: preset selection and authorized reference WAVs.
//!
//! The reference file never leaves the machine except as the documented
//! Base64 request to the user's own Solvera server. The UI requires an explicit
//! consent checkbox before the upload button is enabled.

use std::rc::Rc;

use base64::Engine as _;
use slint::{ComponentHandle, SharedString};

use crate::{
    MediaStore, PersonaStore, Solvera,
    api::{
        ApiError,
        voice::{VoicePresetRequest, VoiceReferenceRequest},
    },
    config::{VOICE_PRESETS, voice_preset_from_index},
};

const MAX_REFERENCE_BYTES: u64 = 3 * 1024 * 1024;
const MIN_REFERENCE_SECONDS: f64 = 2.0;
const MAX_REFERENCE_SECONDS: f64 = 15.0;
const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 48_000;

/// Read the duration of a 16-bit PCM WAV using the same format rules the server
/// applies (`inspect_wave`): mono/stereo, 8–48 kHz, no compressed codecs.
///
/// The server rejects anything outside 2–15 seconds with
/// `voice_reference_duration_invalid`, so checking here keeps the user from
/// uploading a file only to get a 422.
fn wav_duration(bytes: &[u8]) -> Result<f64, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("不是有效的 RIFF/WAVE 文件".to_string());
    }

    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut data_len: Option<u32> = None;
    let mut position = 12usize;

    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes(
            bytes[position + 4..position + 8]
                .try_into()
                .expect("4-byte chunk size"),
        ) as usize;
        let body = position + 8;

        match id {
            b"fmt " => {
                if size < 16 || body + 16 > bytes.len() {
                    return Err("WAV 的 fmt 块不完整".to_string());
                }

                format = Some((
                    u16::from_le_bytes([bytes[body], bytes[body + 1]]),
                    u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]),
                    u32::from_le_bytes(
                        bytes[body + 4..body + 8]
                            .try_into()
                            .expect("4-byte sample rate"),
                    ),
                    u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]),
                ));
            }
            b"data" => {
                let available = bytes.len() - body;
                if size > available {
                    return Err("WAV 的 data 块被截断".to_string());
                }
                data_len = Some(size as u32);
            }
            _ => {}
        }

        // Chunks are word-aligned: an odd size is followed by one pad byte.
        let advance = size.checked_add(size & 1).ok_or("WAV 块长度无效")?;
        position = body.checked_add(advance).ok_or("WAV 块长度无效")?;
    }

    let (audio_format, channels, rate, bits) = format.ok_or("WAV 缺少 fmt 块")?;

    if audio_format != 1 {
        return Err("参考音频必须是 16-bit PCM WAV，不能使用压缩格式".to_string());
    }
    if channels != 1 && channels != 2 {
        return Err("参考音频必须是单声道或双声道 WAV".to_string());
    }
    if bits != 16 {
        return Err("参考音频必须是 16-bit PCM WAV".to_string());
    }
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
        return Err(format!("采样率必须在 8–48 kHz 之间（当前 {rate} Hz）"));
    }

    let data_len = data_len.ok_or("WAV 缺少 data 块")?;
    let frame_bytes = f64::from(channels) * 2.0;
    Ok(f64::from(data_len) / frame_bytes / f64::from(rate))
}

fn duration_text(seconds: f64) -> String {
    format!("{seconds:.1} 秒")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, rate: u32, frames: u32, bits: u16) -> Vec<u8> {
        let data_len = frames * u32::from(channels) * 2;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + data_len).to_le_bytes());
        bytes.extend(b"WAVE");
        bytes.extend(b"fmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(channels.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * u32::from(channels) * 2).to_le_bytes());
        bytes.extend((channels * 2).to_le_bytes());
        bytes.extend(bits.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        bytes
    }

    #[test]
    fn measures_mono_and_stereo_duration() {
        assert!((wav_duration(&wav(1, 16_000, 48_000, 16)).unwrap() - 3.0).abs() < 1e-9);
        assert!((wav_duration(&wav(2, 44_100, 441_000, 16)).unwrap() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_formats_the_server_rejects() {
        // 8-bit samples.
        assert!(wav_duration(&wav(1, 16_000, 16_000, 8)).is_err());
        // 7 kHz is below the server's 8 kHz floor.
        assert!(wav_duration(&wav(1, 7_000, 14_000, 16)).is_err());
    }

    #[test]
    fn rejects_truncated_or_non_wav_data() {
        let mut truncated = wav(1, 16_000, 32_000, 16);
        truncated.truncate(truncated.len() - 100);
        assert!(wav_duration(&truncated).is_err());
        assert!(wav_duration(b"not a wave file").is_err());
    }
}

impl Solvera {
    pub(crate) fn bind_voice_settings_callbacks(this: Rc<Self>) {
        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_choose_persona_voice(move || {
                    if let Some(this) = weak.upgrade() {
                        this.choose_persona_voice();
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<PersonaStore>().on_bind_persona_voice(
                move |reference_text, consent| {
                    if let Some(this) = weak.upgrade() {
                        this.bind_persona_voice(reference_text.to_string(), consent);
                    }
                },
            );
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui
                .global::<PersonaStore>()
                .on_clear_persona_voice(move || {
                    if let Some(this) = weak.upgrade() {
                        this.clear_persona_voice();
                    }
                });
        }

        {
            let weak = Rc::downgrade(&this);
            this.ui.global::<PersonaStore>().on_save_persona_voice(
                move |preset_index, speed_percent| {
                    if let Some(this) = weak.upgrade() {
                        this.save_persona_voice(preset_index, speed_percent);
                    }
                },
            );
        }
    }

    fn choose_persona_voice(&self) {
        if !self.ui.global::<MediaStore>().get_voice_reference_enabled() {
            self.show_message("warning", "服务端当前未启用参考声音。");
            return;
        }

        let persona_id = self.ui.global::<PersonaStore>().get_edit_id().to_string();

        if persona_id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        let Some(path) = rfd::FileDialog::new()
            .set_title("选择角色参考声音")
            .add_filter("WAV 音频", &["wav"])
            .pick_file()
        else {
            return;
        };

        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                self.show_message("error", format!("无法读取所选 WAV: {error}"));
                return;
            }
        };

        if !metadata.is_file() {
            self.show_message("warning", "所选路径不是文件。");
            return;
        }

        if metadata.len() == 0 || metadata.len() > MAX_REFERENCE_BYTES {
            self.show_message("warning", "参考 WAV 必须大于 0 且不超过 3 MiB。");
            return;
        }

        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.show_message("error", format!("读取参考 WAV 失败: {error}"));
                return;
            }
        };

        let duration = match wav_duration(&bytes) {
            Ok(duration) => duration,
            Err(message) => {
                self.clear_pending_voice_file();
                self.show_message("warning", message);
                return;
            }
        };

        if !(MIN_REFERENCE_SECONDS..=MAX_REFERENCE_SECONDS).contains(&duration) {
            self.clear_pending_voice_file();
            self.show_message(
                "warning",
                format!(
                    "参考音频时长必须在 2–15 秒之间，当前为 {}。请裁剪或换一段录音。",
                    duration_text(duration)
                ),
            );
            return;
        }

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        self.pending_voice_file
            .replace(Some(path.display().to_string()));

        let store = self.ui.global::<PersonaStore>();
        store.set_voice_file_name(SharedString::from(format!(
            "{name} · {}",
            duration_text(duration)
        )));
        store.set_voice_file_ready(true);
        store.set_voice_consent(false);
    }

    /// Forget the file chosen for the character being edited.
    fn clear_pending_voice_file(&self) {
        self.pending_voice_file.replace(None);

        let store = self.ui.global::<PersonaStore>();
        store.set_voice_file_ready(false);
        store.set_voice_file_name(SharedString::from(""));
        store.set_voice_consent(false);
    }

    fn bind_persona_voice(&self, reference_text: String, consent: bool) {
        if !self.ui.global::<MediaStore>().get_voice_reference_enabled() {
            self.show_message("warning", "服务端当前未启用参考声音。");
            return;
        }

        let persona_id = self.ui.global::<PersonaStore>().get_edit_id().to_string();

        if persona_id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        if !consent {
            self.show_message("warning", "需要确认拥有该参考声音的授权。");
            return;
        }

        let path = self.pending_voice_file.borrow().clone();
        let Some(path) = path else {
            self.show_message("warning", "请先选择参考 WAV 文件。");
            return;
        };

        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.show_message("error", format!("读取参考 WAV 失败: {error}"));
                return;
            }
        };

        if bytes.is_empty() || bytes.len() as u64 > MAX_REFERENCE_BYTES {
            self.show_message("warning", "参考 WAV 必须大于 0 且不超过 3 MiB。");
            return;
        }

        let duration = match wav_duration(&bytes) {
            Ok(duration) => duration,
            Err(message) => {
                self.show_message("warning", message);
                return;
            }
        };

        if !(MIN_REFERENCE_SECONDS..=MAX_REFERENCE_SECONDS).contains(&duration) {
            self.show_message(
                "warning",
                format!(
                    "参考音频时长必须在 2–15 秒之间，当前为 {}。请重新选择文件。",
                    duration_text(duration)
                ),
            );
            return;
        }

        let request = VoiceReferenceRequest {
            reference_audio: base64::engine::general_purpose::STANDARD.encode(bytes),
            reference_text: reference_text.trim().to_string(),
            consent: true,
        };

        self.ui.global::<PersonaStore>().set_voice_busy(true);

        let client = self.api();
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = client.bind_voice_reference(&persona_id, &request).await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                let store = ui.global::<PersonaStore>();
                store.set_voice_busy(false);

                match result {
                    Ok(status) => {
                        let seconds = status
                            .duration_seconds
                            .map(|seconds| format!("，{seconds:.1} 秒"))
                            .unwrap_or_default();
                        store.set_voice_summary(SharedString::from(if status.active {
                            format!("参考声音已绑定{seconds}，后续回复将优先使用该声音。")
                        } else {
                            format!("参考声音已保存{seconds}，但服务端当前未启用参考声音。")
                        }));
                        store.set_voice_consent(false);
                        store.set_voice_file_ready(false);
                        store.set_voice_file_name(SharedString::from(""));
                        ui.invoke_show_message(
                            SharedString::from("information"),
                            SharedString::from("角色参考声音已导入。"),
                        );
                    }
                    Err(error) => {
                        let message = match &error {
                            ApiError::Status { code, .. } => match code.as_str() {
                                "voice_reference_duration_invalid" => {
                                    "参考音频时长必须在 2–15 秒之间。".to_string()
                                }
                                "voice_no_speech" => {
                                    "无法从参考音频中识别出语音；请填写参考原文，或换一段清晰的录音。"
                                        .to_string()
                                }
                                "voice_transcription_failed" => {
                                    "服务端语音识别失败，请检查服务端的语音模型与依赖。".to_string()
                                }
                                "voice_reference_disabled" => {
                                    "服务端当前未启用参考声音。".to_string()
                                }
                                "voice_reference_consent_required" => {
                                    "服务端要求确认该参考声音的授权。".to_string()
                                }
                                "voice_reference_text_too_long" => "参考原文过长。".to_string(),
                                "voice_reference_too_large" | "voice_audio_too_large" => {
                                    "参考音频文件过大。".to_string()
                                }
                                _ => format!("导入角色声音失败: {error}"),
                            },
                            _ => format!("导入角色声音失败: {error}"),
                        };

                        ui.invoke_show_message(
                            SharedString::from("error"),
                            SharedString::from(message),
                        );
                    }
                }
            });
        });
    }

    fn clear_persona_voice(&self) {
        let persona_id = self.ui.global::<PersonaStore>().get_edit_id().to_string();

        if persona_id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        self.ui.global::<PersonaStore>().set_voice_busy(true);

        let client = self.api();
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = client.delete_voice_reference(&persona_id).await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                let store = ui.global::<PersonaStore>();
                store.set_voice_busy(false);

                match result {
                    Ok(_) => {
                        store.set_voice_summary(SharedString::from(
                            "已解除参考声音绑定，后续回复使用预设音色。",
                        ));
                        store.set_voice_consent(false);
                        store.set_voice_file_ready(false);
                        store.set_voice_file_name(SharedString::from(""));
                        ui.invoke_show_message(
                            SharedString::from("information"),
                            SharedString::from("角色参考声音已解除绑定。"),
                        );
                    }
                    Err(error) => ui.invoke_show_message(
                        SharedString::from("error"),
                        SharedString::from(format!("解除声音绑定失败: {error}")),
                    ),
                }
            });
        });
    }

    fn save_persona_voice(&self, preset_index: i32, speed_percent: i32) {
        let persona_id = self.ui.global::<PersonaStore>().get_edit_id().to_string();

        if persona_id.is_empty() {
            self.show_message("warning", "请先选择一个角色。");
            return;
        }

        let preset = voice_preset_from_index(preset_index);
        let speed = (speed_percent.clamp(75, 150) as f32) / 100.0;
        let request = VoicePresetRequest {
            voice: preset.to_string(),
            speed,
        };

        self.ui.global::<PersonaStore>().set_voice_busy(true);

        let client = self.api();
        let ui = self.ui.as_weak();

        self.runtime.spawn(async move {
            let result = client.set_persona_voice(&persona_id, &request).await;

            let _ = ui.upgrade_in_event_loop(move |ui| {
                let store = ui.global::<PersonaStore>();
                store.set_voice_busy(false);

                match result {
                    Ok(voice) => {
                        let index = VOICE_PRESETS
                            .iter()
                            .position(|preset| *preset == voice.voice)
                            .unwrap_or(0) as i32;
                        store.set_voice_preset_index(index);
                        store.set_voice_speed_percent(
                            (voice.speed * 100.0).round().clamp(75.0, 150.0) as i32,
                        );
                        store.set_voice_summary(SharedString::from("角色音色预设已保存。"));
                        ui.invoke_show_message(
                            SharedString::from("information"),
                            SharedString::from("角色音色预设已保存。"),
                        );
                    }
                    Err(error) => ui.invoke_show_message(
                        SharedString::from("error"),
                        SharedString::from(format!("保存角色音色失败: {error}")),
                    ),
                }
            });
        });
    }
}
