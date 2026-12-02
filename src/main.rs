// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use solvera::Solvera;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = Solvera::new()?;
    Solvera::bind_events(app.clone());
    app.run()?;

    Ok(())
}
