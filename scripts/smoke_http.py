"""Run a real Uvicorn HTTP smoke test using temporary data and the explicit mock model."""
import json
import io
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import uuid
import wave

import httpx

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from solvera_server.client import AgentClient


def main():
    (ROOT / ".tmp").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="http-smoke-", dir=ROOT / ".tmp") as directory:
        env = dict(os.environ, AGENT_DATA_DIR=directory, MODEL_PROVIDER="mock", MEMORY_EXTRACTION="rules",
                   IMAGE_PROVIDER="mock", IMAGE_PYTHON_EXECUTABLE="", IMAGE_MODEL_PATH="", IMAGE_ALLOW_DOWNLOAD="0",
                   VOICE_PROVIDER="mock", VOICE_PYTHON_EXECUTABLE="", VOICE_REFERENCE_ENABLED="1",
                   EMBEDDING_BASE_URL="", EMBEDDING_MODEL="", EMBEDDING_API_KEY="", LLM_API_KEY="",
                   LLM_EXTRA_BODY="{}", PYTHONUTF8="1", PYTHONDONTWRITEBYTECODE="1")
        flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        account = subprocess.run([sys.executable, "-m", "solvera_server", "create-user", "smoke-user"],
                                 cwd=ROOT, env=env, check=True, capture_output=True, text=True,
                                 encoding="utf-8", timeout=15, creationflags=flags)
        # The administrative command prints a token once. Keep it inside this process.
        credentials = json.JSONDecoder().raw_decode(account.stdout)[0]
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            port = reservation.getsockname()[1]
        with open(Path(directory) / "server.log", "w", encoding="utf-8") as log:
            process = subprocess.Popen([sys.executable, "-m", "uvicorn", "solvera_server.api:create_app", "--factory",
                                        "--host", "127.0.0.1", "--port", str(port), "--workers", "1"],
                                       cwd=ROOT, env=env, stdout=log, stderr=log, creationflags=flags)
            try:
                with httpx.Client(base_url=f"http://127.0.0.1:{port}", timeout=10, trust_env=False) as client:
                    deadline = time.monotonic() + 20
                    while True:
                        if process.poll() is not None:
                            raise AssertionError("Uvicorn exited before becoming healthy")
                        try:
                            if client.get("/health").status_code == 200:
                                break
                        except httpx.TransportError:
                            pass
                        if time.monotonic() > deadline:
                            raise AssertionError("HTTP server did not become healthy")
                        time.sleep(0.1)
                    assert client.get("/").status_code == 200
                    assert client.get("/test-client/images.js").status_code == 200
                    assert client.get("/voice-test").status_code == 307
                    assert client.get("/voice-test", follow_redirects=True).status_code == 200
                    assert client.get("/test-client/voice.js").status_code == 200
                    assert client.get("/memory-lab/gate-report").status_code == 200
                    assert client.get("/memory-lab/group-replay").status_code == 200
                    assert client.get("/personas").status_code == 401
                    client.headers["Authorization"] = "Bearer " + credentials["token"]

                    def api(method, path, data=None, status=200):
                        response = client.request(method, path, json=data)
                        assert response.status_code == status, f"{method} {path}: {response.status_code}"
                        return response.json()

                    def wait(rid):
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            run = api("GET", "/runs/" + rid)
                            if run["status"] not in ("queued", "running"):
                                assert run["status"] == "completed", run["error"]
                                return run
                            time.sleep(0.02)
                        raise AssertionError("HTTP run timed out")

                    persona = api("GET", "/personas")[0]["id"]
                    first = api("POST", "/conversations", {"persona_id": persona}, 201)
                    run = api("POST", f"/conversations/{first['id']}/runs",
                              {"request_id": uuid.uuid4().hex, "text": "计算 (2+3)*4"}, 202)
                    final = wait(run["id"])
                    assert final["response_model"] == "mock-offline-demo"
                    replay = client.get(f"/runs/{run['id']}/events")
                    assert replay.status_code == 200
                    assert "event: tool_result" in replay.text and "event: done" in replay.text
                    messages = api("GET", f"/conversations/{first['id']}/messages")
                    assert "20" in messages[-1]["content"]
                    memory = api("POST", "/memories", {"conversation_id": first["id"],
                                 "content": "我喜欢 Python 后端开发", "scope": "user"}, 201)
                    second = api("POST", "/conversations", {"persona_id": persona}, 201)
                    recall = api("POST", f"/conversations/{second['id']}/runs", {
                        "request_id": uuid.uuid4().hex, "text": "Python 后端开发", "algorithm": "keyword"}, 202)
                    recalled = wait(recall["id"])
                    assert memory["id"] in {m["id"] for m in recalled["diagnostics"]["memory"]["selected"]}
                    assert first["binding_id"] == second["binding_id"]
                    # A second HTTP client on the same port sees the first client's
                    # committed summary but does not receive its raw chat history.
                    with AgentClient(f"http://127.0.0.1:{port}", credentials["token"]) as agent:
                        reply = agent.chat(first["id"], "我昨天吃了牛肉", allowed_tools=[])
                        assert reply.status == "completed"
                        assert agent.get_run(reply.run_id)["diagnostics"]["memory"]["saved"] == 1
                        other_persona = agent.list_personas()[1]["id"]
                        third = agent.create_conversation(other_persona)["id"]
                        recall = agent.chat(third, "昨天吃了什么？", allowed_tools=[])
                        run_diagnostics = agent.get_run(recall.run_id)["diagnostics"]
                        context = run_diagnostics["context"]
                        assert context["current_chat_history"] == []
                        assert any(item["kind"] == "event" and "牛肉" in item["summary"] for item in context["global_memories"])
                        assert "牛肉" in recall.text
                        assert run_diagnostics["memory"]["extraction_called"] is False
                        repeat = agent.chat(third, "我昨天吃了牛肉", allowed_tools=[])
                        repeat_memory = agent.get_run(repeat.run_id)["diagnostics"]["memory"]
                        assert repeat_memory["saved"] == 0 and repeat_memory["reinforced"] == 1
                        event = next(item for item in api("GET", "/memories?conversation_id=" + third) if item["kind"] == "event")
                        assert event["mention_count"] == 2 and event["memory_stage"] == "full"
                        assert api("GET", "/memory/policy")["retention"]["forget_days"] == 45
                        assert agent.image_capabilities()["mock"] is True
                        created = agent.start_image(third, "A dog.", width=256, height=256, seed=0, request_id="image-smoke")
                        assert agent.start_image(third, "A dog.", width=256, height=256, seed=0, request_id="image-smoke")["id"] == created["id"]
                        rendered = agent.wait_image(created["id"], timeout=10, poll_interval=.05)
                        assert rendered["status"] == "completed" and rendered["mock"]
                        assert agent.download_image(rendered["id"])[:8] == b"\x89PNG\r\n\x1a\n"
                        drawing = agent.chat(third, "生成图片：一只小狗", allowed_tools=["generate_image"])
                        assert drawing.status == "completed" and len(drawing.images) == 1
                        attached = agent.wait_image(drawing.images[0]["id"], timeout=10, poll_interval=.05)
                        assert attached["status"] == "completed" and attached["run_id"] == drawing.run_id
                        assert "event: image_task" in client.get(f"/runs/{drawing.run_id}/events").text
                        audio = io.BytesIO()
                        with wave.open(audio, "wb") as writer:
                            writer.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
                            writer.writeframes(b"\x00\x00" * 16000)
                        assert agent.voice_capabilities()["mock"] is True
                        transcript, spoken, speech = agent.voice_chat(third, audio.getvalue(), request_id="voice-smoke")
                        assert transcript and spoken.status == "completed" and speech.provider == "mock"
                        assert speech.wav.startswith(b"RIFF")
                        assert agent.start_voice_run(third, audio.getvalue(), request_id="voice-smoke")["id"] == spoken.run_id
                        reference = io.BytesIO()
                        with wave.open(reference, "wb") as writer:
                            writer.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
                            writer.writeframes(b"\x00\x00" * 48000)
                        assert agent.imitate("test", reference.getvalue(), consent=True, reference_text="test").mode == "reference"
                        assert agent.set_voice_reference(other_persona, reference.getvalue(), consent=True, reference_text="test")["active"]
                        assert agent.synthesize_reply(spoken.run_id).mode == "reference"
                        assert not agent.clear_voice_reference(other_persona)["has_reference"]
                        assert agent.synthesize_reply(spoken.run_id).mode == "preset"
                    print(json.dumps({"http_smoke": "passed", "server": "uvicorn", "provider": "explicit-mock",
                                      "checks": ["health", "web-page", "authentication", "tool-loop", "SSE-replay",
                                                 "persisted-answer", "cross-chat-memory", "stable-persona-binding", "adaptive-date-recall", "conditional-extraction", "event-reinforcement", "memory-report-pages", "second-client-same-port", "image-worker-direct-png", "image-tool-attachment", "image-idempotency", "unified-voice-web-page", "voice-run-speech", "voice-idempotency", "reference-voice-binding-removal"]}))
            finally:
                # Windows venv python.exe can launch a second Python process.
                # Stop the complete test-only process tree before removing its database.
                if os.name == "nt" and process.poll() is None:
                    subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                   creationflags=flags, timeout=15, check=False)
                elif process.poll() is None:
                    process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
                lock = Path(directory) / ".server.lock"
                for attempt in range(50):
                    try:
                        lock.unlink(missing_ok=True)
                        break
                    except PermissionError:
                        if attempt == 49:
                            raise
                        time.sleep(0.1)


if __name__ == "__main__":
    main()
