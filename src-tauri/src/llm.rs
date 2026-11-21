use std::time::Duration;

use tauri::ipc::Channel;

#[tauri::command]
pub async fn chat(channel: Channel<String>, message: String) -> Result<(), String> {
    for token in message.chars() {
        channel.send(token.to_string()).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_secs_f32(0.5));
    }
    Ok(())
}
