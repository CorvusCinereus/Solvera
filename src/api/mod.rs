// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! HTTP/SSE client for the Solvera server.
//!
//! The text chat path is implemented here end to end (`create_run` +
//! `stream_run_events`). Image, voice and device endpoints live in the
//! submodules; the chat UI uses images and speech through `crate::media`.

use std::{pin::Pin, sync::Arc};

use futures_util::{Stream, StreamExt, TryStreamExt};
use reqwest::{Client, RequestBuilder, StatusCode, header::ACCEPT};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::sync::Mutex;

use sse::{SseDecoder, SseEvent};

pub mod device;
pub mod image;
pub mod voice;

mod sse;

/// Tools the server enables when a run does not ask for anything else.
pub const DEFAULT_ALLOWED_TOOLS: [&str; 3] = ["calculator", "current_time", "memory_search"];

#[derive(Debug)]
pub enum ApiError {
    Http(reqwest::Error),
    Json(serde_json::Error),
    Status {
        status: u16,
        code: String,
        message: String,
    },
    Protocol(String),
    Unsupported(String),
}

impl ApiError {
    fn from_response(status: StatusCode, body: String) -> Self {
        let value = serde_json::from_str::<Value>(&body).ok();

        let code = value
            .as_ref()
            .and_then(|value| {
                value
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("code").and_then(Value::as_str))
                    .or_else(|| value.get("error").and_then(Value::as_str))
            })
            .unwrap_or("http_error")
            .to_string();

        let message = value
            .as_ref()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("detail").and_then(Value::as_str))
                    .or_else(|| value.get("message").and_then(Value::as_str))
                    .or_else(|| value.get("error").and_then(Value::as_str))
            })
            .unwrap_or(body.as_str())
            .trim()
            .to_string();

        Self::Status {
            status: status.as_u16(),
            code,
            message,
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(error) => write!(formatter, "网络请求失败: {error}"),
            Self::Json(error) => write!(formatter, "响应解析失败: {error}"),
            Self::Status { status: 401, .. } => write!(
                formatter,
                "用户令牌无效或已被撤销（401）。请填写 create-user 输出中的 token 字段，而不是 token_id；如果令牌已丢失，请重新执行 create-user <用户名> 签发。"
            ),
            Self::Status {
                status,
                code,
                message,
            } => {
                if message.is_empty() || message == code {
                    write!(formatter, "服务端错误 {status}: {code}")
                } else {
                    write!(formatter, "服务端错误 {status} ({code}): {message}")
                }
            }
            Self::Protocol(message) => write!(formatter, "协议错误: {message}"),
            Self::Unsupported(message) => write!(formatter, "暂不支持: {message}"),
        }
    }
}

impl std::error::Error for ApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Status { .. } | Self::Protocol(_) | Self::Unsupported(_) => None,
        }
    }
}

impl From<reqwest::Error> for ApiError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error)
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// A cloneable handle around the HTTP client and the credentials.
#[derive(Clone)]
pub struct ApiClient {
    http: Client,
    base_url: String,
    token: String,
}

impl ApiClient {
    pub fn new(base_url: impl AsRef<str>, token: impl Into<String>) -> Self {
        Self {
            http: Client::new(),
            base_url: normalize_base_url(base_url.as_ref()),
            token: normalize_token(token.into()),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Reserved for a settings screen that changes the endpoint at runtime.
    pub fn set_credentials(&mut self, base_url: impl AsRef<str>, token: impl Into<String>) {
        self.base_url = normalize_base_url(base_url.as_ref());
        self.token = normalize_token(token.into());
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn authorize(&self, request: RequestBuilder) -> RequestBuilder {
        if self.token.is_empty() {
            request
        } else {
            request.bearer_auth(&self.token)
        }
    }

    async fn send_json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ApiError> {
        let response = request.send().await?;
        let status = response.status();
        let body = response.text().await?;

        if !status.is_success() {
            return Err(ApiError::from_response(status, body));
        }

        if body.trim().is_empty() {
            return Err(ApiError::Protocol("服务端返回了空响应".to_string()));
        }

        serde_json::from_str(&body).map_err(ApiError::Json)
    }

    async fn send_bytes(&self, request: RequestBuilder) -> Result<Vec<u8>, ApiError> {
        let response = request.send().await?;
        let status = response.status();

        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ApiError::from_response(status, body));
        }

        Ok(response.bytes().await?.to_vec())
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        self.send_json(self.authorize(self.http.get(self.url(path))))
            .await
    }

    pub(crate) async fn get_query<T: DeserializeOwned, Q: Serialize + ?Sized>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<T, ApiError> {
        self.send_json(self.authorize(self.http.get(self.url(path)).query(query)))
            .await
    }

    pub(crate) async fn post_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ApiError> {
        self.send_json(self.authorize(self.http.post(self.url(path)).json(body)))
            .await
    }

    pub(crate) async fn post_empty<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        self.send_json(self.authorize(self.http.post(self.url(path))))
            .await
    }

    pub(crate) async fn patch_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ApiError> {
        self.send_json(self.authorize(self.http.patch(self.url(path)).json(body)))
            .await
    }

    pub(crate) async fn delete_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        self.send_json(self.authorize(self.http.delete(self.url(path))))
            .await
    }

    pub(crate) async fn post_raw_bytes<T: DeserializeOwned>(
        &self,
        path: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<T, ApiError> {
        self.send_json(
            self.authorize(
                self.http
                    .post(self.url(path))
                    .header(reqwest::header::CONTENT_TYPE, content_type)
                    .body(bytes),
            ),
        )
        .await
    }

    pub(crate) async fn get_bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        self.send_bytes(self.authorize(self.http.get(self.url(path))))
            .await
    }

    pub(crate) async fn post_body_bytes<B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<Vec<u8>, ApiError> {
        self.send_bytes(self.authorize(self.http.post(self.url(path)).json(body)))
            .await
    }

    pub(crate) async fn post_empty_bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        self.send_bytes(self.authorize(self.http.post(self.url(path))))
            .await
    }

    // -- Core/account -----------------------------------------------------

    pub async fn health(&self) -> Result<Health, ApiError> {
        self.get_json("/health").await
    }

    pub async fn me(&self) -> Result<Value, ApiError> {
        self.get_json("/me").await
    }

    /// Name (or, as a fallback, the id) of the account that owns this token.
    pub async fn account_name(&self) -> Result<String, ApiError> {
        let me = self.me().await?;

        for field in ["name", "id"] {
            if let Some(value) = me.get(field).and_then(Value::as_str) {
                let value = value.trim();

                if !value.is_empty() {
                    return Ok(value.to_string());
                }
            }
        }

        Err(ApiError::Protocol("服务器没有返回用户账号信息。".into()))
    }

    pub async fn personas(&self) -> Result<Vec<Persona>, ApiError> {
        self.get_json("/personas").await
    }

    pub async fn create_persona(&self, name: &str, core: &str) -> Result<Persona, ApiError> {
        let body = PersonaWrite { name, core };
        self.post_json("/personas", &body).await
    }

    pub async fn update_persona(
        &self,
        persona_id: &str,
        name: &str,
        core: &str,
        expected_revision: i64,
    ) -> Result<Persona, ApiError> {
        let body = PersonaEdit {
            name,
            core,
            expected_revision,
        };
        self.patch_json(&format!("/personas/{persona_id}"), &body)
            .await
    }

    pub async fn bindings(&self) -> Result<Vec<Value>, ApiError> {
        self.get_json("/bindings").await
    }

    pub async fn create_conversation(
        &self,
        persona_id: &str,
        purpose: ConversationPurpose,
        project_id: Option<&str>,
        title: &str,
    ) -> Result<Conversation, ApiError> {
        let body = CreateConversation {
            persona_id,
            purpose: purpose.as_str(),
            project_id,
            title,
        };

        self.post_json("/conversations", &body).await
    }

    pub async fn conversations(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<Conversation>, ApiError> {
        self.get_query(
            "/conversations",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn conversation_messages(
        &self,
        conversation_id: &str,
        after: i64,
        limit: u32,
    ) -> Result<Vec<Message>, ApiError> {
        self.get_query(
            &format!("/conversations/{conversation_id}/messages"),
            &[("after", after.to_string()), ("limit", limit.to_string())],
        )
        .await
    }

    pub async fn delete_conversation(&self, conversation_id: &str) -> Result<Value, ApiError> {
        self.delete_json(&format!("/conversations/{conversation_id}"))
            .await
    }

    // -- Runs -------------------------------------------------------------

    pub async fn create_run(
        &self,
        conversation_id: &str,
        request: &RunRequest,
    ) -> Result<Run, ApiError> {
        self.post_json(&format!("/conversations/{conversation_id}/runs"), request)
            .await
    }

    pub async fn get_run(&self, run_id: &str) -> Result<Run, ApiError> {
        self.get_json(&format!("/runs/{run_id}")).await
    }

    pub async fn cancel_run(&self, run_id: &str) -> Result<Run, ApiError> {
        self.post_empty(&format!("/runs/{run_id}/cancel")).await
    }

    /// Open the SSE stream for a run.
    ///
    /// `after` resumes after the given event id, as described in the server
    /// documentation for reconnects.
    pub async fn stream_run_events(
        &self,
        run_id: &str,
        after: Option<u64>,
    ) -> Result<RunEventStream, ApiError> {
        let mut request = self
            .http
            .get(self.url(&format!("/runs/{run_id}/events")))
            .header(ACCEPT, "text/event-stream");

        if let Some(after) = after {
            request = request.query(&[("after", after)]);
        }

        let response = self.authorize(request).send().await?;
        let status = response.status();

        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ApiError::from_response(status, body));
        }

        let mut decoder = SseDecoder::default();
        let stream = response
            .bytes_stream()
            .map_err(ApiError::Http)
            .flat_map(move |chunk| {
                let events: Vec<Result<RunEvent, ApiError>> = match chunk {
                    Ok(bytes) => decoder
                        .push(&bytes)
                        .into_iter()
                        .map(RunEvent::from_sse)
                        .map(Ok)
                        .collect(),
                    Err(error) => vec![Err(error)],
                };

                futures_util::stream::iter(events)
            });

        Ok(Box::pin(stream))
    }

    // -- Memory (read-only view; reserved for a memory panel) -------------

    pub async fn memories(
        &self,
        conversation_id: &str,
        limit: u32,
    ) -> Result<Vec<Value>, ApiError> {
        self.get_query(
            "/memories",
            &[
                ("conversation_id", conversation_id.to_string()),
                ("limit", limit.to_string()),
            ],
        )
        .await
    }
}

/// Accept what users actually paste: surrounding whitespace, quotes, or a
/// complete `Authorization: Bearer ...` value. The bare token is what the
/// server expects, so a pasted header would otherwise turn into
/// `Bearer Bearer ...` and fail with 401.
fn normalize_token(raw: String) -> String {
    fn strip_fillers(value: &str) -> String {
        value
            .trim()
            .trim_matches(|character: char| {
                character.is_whitespace() || character == '"' || character == '\''
            })
            .trim()
            .to_string()
    }

    let token = strip_fillers(&raw);

    match token.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bearer ") => strip_fillers(&token[7..]),
        _ => token,
    }
}

fn normalize_base_url(raw: &str) -> String {
    let raw = raw.trim();
    let with_scheme = if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("http://{raw}")
    };

    with_scheme.trim_end_matches('/').to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct Health {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub default_memory: Option<String>,
    #[serde(default)]
    pub image_provider: Option<String>,
    #[serde(default)]
    pub image_device: Option<String>,
    #[serde(default)]
    pub voice_provider: Option<String>,
    #[serde(default)]
    pub voice_reference_enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Persona {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub core: String,
    #[serde(default)]
    pub revision: i64,
}

impl Persona {
    pub(crate) fn to_cached(&self, created: f64) -> crate::config::StoredPersona {
        crate::config::StoredPersona {
            id: self.id.clone(),
            name: self.name.clone(),
            core: self.core.clone(),
            revision: self.revision,
            created,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub created: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Conversation {
    pub id: String,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    /// Unix timestamp with fractional seconds. The server stores it as a
    /// SQLite `REAL`, so it must not be deserialized as an integer.
    #[serde(default)]
    pub created: f64,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationPurpose {
    Companion,
    Work,
    Coding,
}

impl ConversationPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Companion => "companion",
            Self::Work => "work",
            Self::Coding => "coding",
        }
    }
}

#[derive(Serialize)]
struct CreateConversation<'a> {
    persona_id: &'a str,
    purpose: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<&'a str>,
    title: &'a str,
}

#[derive(Serialize)]
struct PersonaWrite<'a> {
    name: &'a str,
    core: &'a str,
}

#[derive(Serialize)]
struct PersonaEdit<'a> {
    name: &'a str,
    core: &'a str,
    expected_revision: i64,
}

/// Request body for `POST /conversations/{id}/runs`.
#[derive(Debug, Clone, Serialize)]
pub struct RunRequest {
    pub request_id: String,
    pub text: String,
    pub context_mode: String,
    pub algorithm: String,
    pub top_k: u32,
    pub recent_turns: Option<u32>,
    pub allowed_tools: Vec<String>,
    pub device_id: Option<String>,
}

impl RunRequest {
    pub fn text(request_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            text: text.into(),
            context_mode: "selective".to_string(),
            algorithm: "adaptive".to_string(),
            top_k: 8,
            recent_turns: None,
            allowed_tools: default_tools(),
            device_id: None,
        }
    }

    pub fn with_context(
        mut self,
        context_mode: impl Into<String>,
        algorithm: impl Into<String>,
        top_k: u32,
    ) -> Self {
        self.context_mode = context_mode.into();
        self.algorithm = algorithm.into();
        self.top_k = top_k;
        self
    }

    pub fn with_recent_turns(mut self, turns: u32) -> Self {
        self.recent_turns = Some(turns);
        self
    }

    pub fn with_allowed_tools<S: Into<String>>(
        mut self,
        tools: impl IntoIterator<Item = S>,
    ) -> Self {
        self.allowed_tools = tools.into_iter().map(Into::into).collect();
        self
    }

    /// Required when `delegate_coding` is added to `allowed_tools`.
    pub fn with_device(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = Some(device_id.into());
        self
    }
}

pub fn default_tools() -> Vec<String> {
    DEFAULT_ALLOWED_TOOLS
        .iter()
        .map(|tool| (*tool).to_string())
        .collect()
}

/// A run row returned by the server.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub response_model: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub usage: Value,
    #[serde(default)]
    pub diagnostics: Value,
    #[serde(default)]
    pub images: Vec<image::ImageTask>,
    #[serde(default)]
    pub transcript: Option<String>,
}

impl Run {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "cancelled" | "interrupted"
        )
    }

    pub fn error_text(&self) -> Option<String> {
        self.error.as_ref().and_then(error_text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEventKind {
    Queued,
    Started,
    Memory,
    ModelStep,
    Delta,
    ToolStarted,
    ToolResult,
    DeviceTask,
    ImageTask,
    Done,
    Failed,
    Other(String),
}

impl RunEventKind {
    fn from_name(name: &str) -> Self {
        match name {
            "queued" => Self::Queued,
            "started" => Self::Started,
            "memory" => Self::Memory,
            "model_step" => Self::ModelStep,
            "delta" => Self::Delta,
            "tool_started" => Self::ToolStarted,
            "tool_result" => Self::ToolResult,
            "device_task" => Self::DeviceTask,
            "image_task" => Self::ImageTask,
            "done" => Self::Done,
            "failed" => Self::Failed,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Queued => "queued",
            Self::Started => "started",
            Self::Memory => "memory",
            Self::ModelStep => "model_step",
            Self::Delta => "delta",
            Self::ToolStarted => "tool_started",
            Self::ToolResult => "tool_result",
            Self::DeviceTask => "device_task",
            Self::ImageTask => "image_task",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Other(name) => name,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }
}

#[derive(Debug, Clone)]
pub struct RunEvent {
    pub id: Option<u64>,
    pub kind: RunEventKind,
    pub data: Value,
}

impl RunEvent {
    fn from_sse(event: SseEvent) -> Self {
        let data =
            serde_json::from_str(&event.data).unwrap_or_else(|_| Value::String(event.data.clone()));

        Self {
            id: event.id.and_then(|id| id.parse().ok()),
            kind: event
                .event
                .as_deref()
                .map(RunEventKind::from_name)
                .unwrap_or(RunEventKind::Other(String::new())),
            data,
        }
    }

    pub fn delta_text(&self) -> Option<&str> {
        self.data.get("text").and_then(Value::as_str)
    }

    pub fn error_text(&self) -> Option<String> {
        error_text(&self.data)
    }
}

pub type RunEventStream = Pin<Box<dyn Stream<Item = Result<RunEvent, ApiError>> + Send>>;

fn error_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Object(map) => map
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| map.get("code").and_then(Value::as_str))
            .or_else(|| map.get("error").and_then(Value::as_str))
            .map(str::to_string),
        _ => None,
    }
}

/// The conversation/persona pair used by a chat mode.
#[derive(Debug, Clone)]
pub struct ConversationContext {
    pub conversation_id: String,
    pub persona_id: String,
}

#[derive(Debug, Default)]
struct SessionInner {
    conversation_id: Option<String>,
    persona_id: Option<String>,
}

/// Lazily creates (and then remembers) the conversation used by the UI.
///
/// Keeping this separate from the UI lets image/voice/coding modes reuse the
/// same conversation later without duplicating the persona lookup.
#[derive(Debug, Clone, Default)]
pub struct ConversationSession {
    inner: Arc<Mutex<SessionInner>>,
}

impl ConversationSession {
    pub async fn ensure(
        &self,
        client: &ApiClient,
        purpose: ConversationPurpose,
        project_id: Option<&str>,
        title: &str,
    ) -> Result<ConversationContext, ApiError> {
        let mut inner = self.inner.lock().await;

        let persona_id = match inner.persona_id.clone() {
            Some(persona_id) => persona_id,
            None => {
                let personas: Vec<_> = client
                    .personas()
                    .await?
                    .into_iter()
                    .filter(|persona| {
                        !crate::config::is_builtin_preset(
                            &persona.name,
                            &persona.core,
                            persona.revision,
                        )
                    })
                    .collect();
                let persona_id = personas
                    .first()
                    .map(|persona| persona.id.clone())
                    .ok_or_else(|| ApiError::Protocol("当前账号没有可用人格".to_string()))?;

                inner.persona_id = Some(persona_id.clone());
                persona_id
            }
        };

        let conversation_id = match inner.conversation_id.clone() {
            Some(conversation_id) => conversation_id,
            None => {
                let conversation = client
                    .create_conversation(&persona_id, purpose, project_id, title)
                    .await?;

                inner.conversation_id = Some(conversation.id.clone());
                conversation.id
            }
        };

        Ok(ConversationContext {
            conversation_id,
            persona_id,
        })
    }

    pub async fn conversation_id(&self) -> Option<String> {
        self.inner.lock().await.conversation_id.clone()
    }

    pub async fn persona_id(&self) -> Option<String> {
        self.inner.lock().await.persona_id.clone()
    }

    /// Reserved for switching conversations from a session list.
    pub async fn set_conversation(&self, conversation_id: Option<String>) {
        self.inner.lock().await.conversation_id = conversation_id;
    }

    pub async fn set_persona(&self, persona_id: Option<String>) {
        self.inner.lock().await.persona_id = persona_id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_pasted_tokens() {
        assert_eq!(normalize_token("  abc123  ".into()), "abc123");
        assert_eq!(normalize_token("Bearer abc123".into()), "abc123");
        assert_eq!(normalize_token("bearer   abc123 ".into()), "abc123");
        assert_eq!(normalize_token("\"abc123\"".into()), "abc123");
        assert_eq!(normalize_token("'Bearer \"abc123\"'".into()), "abc123");
    }

    #[test]
    fn unauthorized_error_explains_token_fields() {
        let error = ApiError::Status {
            status: 401,
            code: "unauthorized".into(),
            message: "unauthorized".into(),
        };
        let message = error.to_string();

        assert!(message.contains("401"));
        assert!(message.contains("token_id"));
    }
}
