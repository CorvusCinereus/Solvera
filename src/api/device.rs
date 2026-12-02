// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Device registration for Coding delegation.
//!
//! A device token is a different credential from the user token and is only
//! returned once, when the device is registered.

use serde::{Deserialize, Serialize};

use super::{ApiClient, ApiError};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Device {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Only present in the response to `register_device`.
    #[serde(default)]
    pub device_token: Option<String>,
    /// Unix timestamp with fractional seconds, stored as SQLite `REAL`.
    #[serde(default)]
    pub created: Option<f64>,
}

#[derive(Serialize)]
struct CreateDevice<'a> {
    name: &'a str,
}

impl ApiClient {
    pub async fn register_device(&self, name: &str) -> Result<Device, ApiError> {
        self.post_json("/devices", &CreateDevice { name }).await
    }

    pub async fn devices(&self) -> Result<Vec<Device>, ApiError> {
        self.get_json("/devices").await
    }
}
