// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Image task endpoints.
//!
//! The chat UI submits independent image jobs and polls jobs associated with a
//! text run; `crate::media` downloads and displays completed PNGs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ApiClient, ApiError};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImageCapabilities {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub dtype: Option<String>,
    #[serde(default)]
    pub recommended_dimension: Option<u32>,
    #[serde(default)]
    pub steps: Option<u32>,
    #[serde(default)]
    pub guidance_scale: Option<f32>,
    #[serde(default)]
    pub min_dimension: Option<u32>,
    #[serde(default)]
    pub max_dimension: Option<u32>,
    #[serde(default)]
    pub dimension_multiple: Option<u32>,
    #[serde(default)]
    pub queue_limit: Option<u32>,
    #[serde(default)]
    pub mock: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageRequest {
    pub request_id: String,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

impl ImageRequest {
    /// The documentation recommends 256x256 as the first real-CPU attempt.
    pub fn new(request_id: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            prompt: prompt.into(),
            width: 256,
            height: 256,
            seed: None,
        }
    }

    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    pub fn with_seed(mut self, seed: u32) -> Self {
        self.seed = Some(seed);
        self
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImageTask {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub seed: Option<u32>,
    #[serde(default)]
    pub created: f64,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub generation_seconds: Option<f64>,
    #[serde(default)]
    pub file_url: Option<String>,
    #[serde(default)]
    pub mock: bool,
}

impl ImageTask {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "cancelled" | "interrupted"
        )
    }

    pub fn is_ready(&self) -> bool {
        self.status == "completed"
    }

    /// Short label shown under an image in the chat transcript.
    pub fn status_label(&self) -> String {
        let suffix = if self.mock {
            " · 模拟图".to_string()
        } else if let Some(provider) = self
            .provider
            .as_deref()
            .filter(|provider| !provider.is_empty())
        {
            format!(" · {provider}")
        } else {
            String::new()
        };

        let label = match self.status.as_str() {
            "queued" => "排队中",
            "running" => "生成中",
            "completed" => "已生成",
            "failed" => "生成失败",
            "cancelled" => "已取消",
            "interrupted" => "已中断",
            other => other,
        };

        format!("{label}{suffix}")
    }

    pub fn error_text(&self) -> Option<String> {
        match self.error.as_ref()? {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Object(map) => map
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| map.get("code").and_then(Value::as_str))
                .map(str::to_string),
            _ => None,
        }
    }
}

impl ApiClient {
    pub async fn image_capabilities(&self) -> Result<ImageCapabilities, ApiError> {
        self.get_json("/images/capabilities").await
    }

    pub async fn submit_image(
        &self,
        conversation_id: &str,
        request: &ImageRequest,
    ) -> Result<ImageTask, ApiError> {
        self.post_json(&format!("/conversations/{conversation_id}/images"), request)
            .await
    }

    pub async fn image_task(&self, image_id: &str) -> Result<ImageTask, ApiError> {
        self.get_json(&format!("/images/{image_id}")).await
    }

    /// Returns the PNG bytes. Only valid once the task reached `completed`.
    pub async fn image_file(&self, image_id: &str) -> Result<Vec<u8>, ApiError> {
        self.get_bytes(&format!("/images/{image_id}/file")).await
    }

    pub async fn cancel_image(&self, image_id: &str) -> Result<ImageTask, ApiError> {
        self.post_empty(&format!("/images/{image_id}/cancel")).await
    }

    pub async fn conversation_images(
        &self,
        conversation_id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<ImageTask>, ApiError> {
        self.get_query(
            &format!("/conversations/{conversation_id}/images"),
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }
}
