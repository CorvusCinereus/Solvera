// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

/// The persona and conversation currently shown in the chat page.
///
/// The values mirror the local configuration so a run started from the UI can
/// keep using the same conversation even when the user edits settings while the
/// request is in flight.
#[derive(Debug, Clone, Default)]
pub struct ChatTarget {
    pub persona_id: Option<String>,
    pub conversation_id: Option<String>,
}

impl ChatTarget {
    pub fn new(persona_id: Option<String>, conversation_id: Option<String>) -> Self {
        Self {
            persona_id,
            conversation_id,
        }
    }
}
