// Prevent console window in addition to Slint window in Windows release builds when, e.g., starting the app via file manager. Ignored on other platforms.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod backend;
mod cli;
mod deploy;
mod desktop;
mod env_file;
mod http;
mod json_util;
mod model_scanner;
mod net;
mod process;
mod server;
mod settings;
mod ui_sink;
mod util;

use std::error::Error;
use std::time::Duration;

use slint::ComponentHandle;

fn main() -> Result<(), Box<dyn Error>> {
    let ui = AppWindow::new()?;

    let backend = backend::Backend::new(&ui);
    backend.bind_events(&ui);
    backend.initialize(&ui);

    // 总览每 2 秒按真实状态重建；服务应在线时同时探测 /health。
    let overview_timer = slint::Timer::default();
    {
        let backend = backend.clone();
        overview_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(2),
            move || backend.tick_overview(),
        );
    }

    // 日志在工作线程入队，每 100ms 合批刷到 AppState.logs。
    let log_timer = slint::Timer::default();
    {
        let sink = backend.ui_sink();
        log_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || sink.flush(),
        );
    }

    ui.run()?;

    overview_timer.stop();
    log_timer.stop();
    backend.shutdown();
    drop(ui);

    Ok(())
}
