// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Voice endpoints: transcription, voice runs and speech synthesis.
//!
//! The chat UI synthesizes completed replies and can bind an authorized
//! reference WAV to a persona. Audio plays through `crate::media`.

use serde::{Deserialize, Serialize};

use super::{ApiClient, ApiError, Run};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct VoiceCapabilities {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub mock: bool,
    #[serde(default)]
    pub asr_model: Option<String>,
    #[serde(default)]
    pub tts_model: Option<String>,
    #[serde(default)]
    pub asr_device: Option<String>,
    #[serde(default)]
    pub tts_device: Option<String>,
    #[serde(default)]
    pub input_format: Option<String>,
    #[serde(default)]
    pub output_format: Option<String>,
    #[serde(default)]
    pub max_input_seconds: Option<u32>,
    #[serde(default)]
    pub max_speech_chars: Option<u32>,
    #[serde(default)]
    pub voices: Vec<String>,
    #[serde(default)]
    pub reference_enabled: bool,
    #[serde(default)]
    pub reference_consent_required: bool,
    #[serde(default)]
    pub min_reference_seconds: Option<f32>,
    #[serde(default)]
    pub max_reference_seconds: Option<f32>,
    #[serde(default)]
    pub max_reference_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Transcription {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PersonaVoice {
    #[serde(default)]
    pub voice: String,
    #[serde(default)]
    pub speed: f32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct VoiceReferenceStatus {
    #[serde(default)]
    pub has_reference: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub reference_text: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f32>,
    #[serde(default)]
    pub updated: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpeechRequest {
    pub text: String,
    pub voice: String,
    pub speed: f32,
}

impl SpeechRequest {
    pub fn new(text: impl Into<String>, voice: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            voice: voice.into(),
            speed: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct VoiceReferenceRequest {
    /// Base64 encoded 16-bit PCM WAV.
    pub reference_audio: String,
    pub reference_text: String,
    pub consent: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImitateRequest {
    pub reference_audio: String,
    pub reference_text: String,
    pub consent: bool,
    pub text: String,
    pub speed: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct VoicePresetRequest {
    pub voice: String,
    pub speed: f32,
}

impl ApiClient {
    pub async fn voice_capabilities(&self) -> Result<VoiceCapabilities, ApiError> {
        self.get_json("/voice/capabilities").await
    }

    /// One-off transcription. The input must be a real 16-bit PCM WAV.
    pub async fn transcribe(
        &self,
        wav: Vec<u8>,
        language: Option<&str>,
    ) -> Result<Transcription, ApiError> {
        let path = match language {
            Some(language) => format!("/voice/transcribe?language={language}"),
            None => "/voice/transcribe".to_string(),
        };

        self.post_raw_bytes(&path, "audio/wav", wav).await
    }

    /// Upload a WAV, let the server transcribe it and start a normal Run.
    /// The returned Run can be streamed with `stream_run_events`.
    pub async fn submit_voice_run(
        &self,
        conversation_id: &str,
        request_id: &str,
        wav: Vec<u8>,
        language: Option<&str>,
        algorithm: Option<&str>,
        context_mode: Option<&str>,
    ) -> Result<Run, ApiError> {
        let mut path =
            format!("/conversations/{conversation_id}/voice-runs?request_id={request_id}");

        if let Some(language) = language {
            path.push_str("&language=");
            path.push_str(language);
        }

        if let Some(algorithm) = algorithm {
            path.push_str("&algorithm=");
            path.push_str(algorithm);
        }

        if let Some(context_mode) = context_mode {
            path.push_str("&context_mode=");
            path.push_str(context_mode);
        }

        self.post_raw_bytes(&path, "audio/wav", wav).await
    }

    /// Independent synthesis test; it ignores the persona binding.
    pub async fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>, ApiError> {
        self.post_body_bytes("/voice/synthesize", request).await
    }

    /// Read an already completed run aloud.
    pub async fn speech_for_run(&self, run_id: &str) -> Result<Vec<u8>, ApiError> {
        self.post_empty_bytes(&format!("/runs/{run_id}/speech"))
            .await
    }

    pub async fn set_persona_voice(
        &self,
        persona_id: &str,
        request: &VoicePresetRequest,
    ) -> Result<PersonaVoice, ApiError> {
        self.patch_json(&format!("/personas/{persona_id}/voice"), request)
            .await
    }

    pub async fn persona_voice(&self, persona_id: &str) -> Result<PersonaVoice, ApiError> {
        self.get_json(&format!("/personas/{persona_id}/voice"))
            .await
    }

    /// One-off voice imitation. Requires explicit consent.
    pub async fn imitate(&self, request: &ImitateRequest) -> Result<Vec<u8>, ApiError> {
        self.post_body_bytes("/voice/imitate", request).await
    }

    pub async fn bind_voice_reference(
        &self,
        persona_id: &str,
        request: &VoiceReferenceRequest,
    ) -> Result<VoiceReferenceStatus, ApiError> {
        self.post_json(&format!("/personas/{persona_id}/voice/reference"), request)
            .await
    }

    pub async fn voice_reference(
        &self,
        persona_id: &str,
    ) -> Result<VoiceReferenceStatus, ApiError> {
        self.get_json(&format!("/personas/{persona_id}/voice/reference"))
            .await
    }

    pub async fn delete_voice_reference(
        &self,
        persona_id: &str,
    ) -> Result<VoiceReferenceStatus, ApiError> {
        self.delete_json(&format!("/personas/{persona_id}/voice/reference"))
            .await
    }
}
