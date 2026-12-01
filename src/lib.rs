// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::rc::Rc;

slint::include_modules!();

pub struct Solvera {
    ui: AppWindow
}

impl Solvera {
    pub fn new() -> Result<Rc<Self>, Box<dyn std::error::Error>> {
        Ok(Rc::new(Solvera { ui: AppWindow::new()? }))
    }

    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.ui.run()?;
        Ok(())
    }
}
