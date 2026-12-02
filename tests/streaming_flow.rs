use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};

use futures_util::StreamExt;
use solvera::api::{ApiClient, ConversationPurpose, RunEventKind, RunRequest};

fn spawn_mock_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();

    thread::spawn(move || {
        for _ in 0..10 {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };

            let mut buffer = [0_u8; 8192];
            let read = socket.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]);
            let request_line = request.lines().next().unwrap_or_default();

            let (content_type, body) = if request_line.starts_with("GET /personas") {
                ("application/json", r#"[{"id":"persona-1","name":"温和"}]"#)
            } else if request_line.starts_with("POST /conversations/conversation-1/runs") {
                (
                    "application/json",
                    r#"{"id":"run-1","status":"queued","conversation_id":"conversation-1"}"#,
                )
            } else if request_line.starts_with("POST /conversations") {
                (
                    "application/json",
                    r#"{"id":"conversation-1","persona_id":"persona-1","purpose":"companion","title":"test","created":1796208616.2799067,"deleted":0}"#,
                )
            } else if request_line.starts_with("GET /runs/run-1/events") {
                (
                    "text/event-stream",
                    "id: 1\nevent: queued\ndata: {\"run_id\":\"run-1\"}\n\n\
                     id: 2\nevent: started\ndata: {\"run_id\":\"run-1\"}\n\n\
                     id: 3\nevent: delta\ndata: {\"text\":\"你好\"}\n\n\
                     id: 4\nevent: delta\ndata: {\"text\":\"，我是 Solvera。\"}\n\n\
                     id: 5\nevent: done\ndata: {}\n\n",
                )
            } else if request_line.starts_with("GET /runs/run-1") {
                (
                    "application/json",
                    r#"{"id":"run-1","status":"completed","answer":"你好，我是 Solvera。"}"#,
                )
            } else {
                ("application/json", r#"{"status":"ok"}"#)
            };

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes());
        }
    });

    address
}

#[test]
fn streams_text_run_against_mock_server() {
    let address = spawn_mock_server();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    runtime.block_on(async move {
        let client = ApiClient::new(&address, "test-token");

        let personas = client.personas().await.unwrap();
        assert_eq!(personas[0].id, "persona-1");

        let conversation = client
            .create_conversation(
                &personas[0].id,
                ConversationPurpose::Companion,
                None,
                "test",
            )
            .await
            .unwrap();

        let run = client
            .create_run(&conversation.id, &RunRequest::text("request-1", "你好"))
            .await
            .unwrap();

        let mut stream = client.stream_run_events(&run.id, None).await.unwrap();
        let mut deltas = String::new();
        let mut saw_done = false;

        while let Some(event) = stream.next().await {
            let event = event.unwrap();
            match event.kind {
                RunEventKind::Delta => deltas.push_str(event.delta_text().unwrap_or_default()),
                RunEventKind::Done => saw_done = true,
                _ => {}
            }
        }

        assert!(saw_done);
        assert_eq!(deltas, "你好，我是 Solvera。");

        let finished = client.get_run("run-1").await.unwrap();
        assert!(finished.is_terminal());
        assert_eq!(finished.answer.as_deref(), Some("你好，我是 Solvera。"));
    });
}
