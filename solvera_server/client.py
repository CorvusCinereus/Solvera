"""Reusable HTTP client for the single-port Solvera Agent service.

All model, persona, memory and tool execution stays on the server. A client
only needs the server URL, its own user token and a conversation ID to resume.
"""
from dataclasses import dataclass
import base64
import json
import time
from typing import Callable, Iterator
from urllib.parse import quote, urlsplit
import uuid

import httpx


ACTIVE = frozenset({"queued", "running"})
RETRYABLE = frozenset({408, 429, 500, 502, 503, 504})


class AgentClientError(RuntimeError):
    pass


class AgentAPIError(AgentClientError):
    def __init__(self, status_code, code):
        self.status_code, self.code = status_code, code
        super().__init__(f"Agent API {status_code}: {code}")


class AgentConnectionError(AgentClientError):
    """Preserve recovery identifiers when a request or SSE attempt is exhausted."""

    def __init__(self, *, request_id=None, run_id=None, after=0):
        self.request_id, self.run_id, self.after = request_id, run_id, after
        super().__init__("Agent connection interrupted; reuse the request ID or resume the existing run.")


class AgentProtocolError(AgentClientError):
    pass


@dataclass(frozen=True)
class AgentEvent:
    cursor: int
    kind: str
    data: dict


@dataclass(frozen=True)
class AgentReply:
    conversation_id: str
    run_id: str
    assistant_message_id: str
    text: str
    status: str
    response_model: str
    usage: dict
    error: str
    images: tuple[dict, ...] = ()


@dataclass(frozen=True)
class VoiceAudio:
    wav: bytes
    truncated: bool
    provider: str
    mode: str = "preset"


def _path(value):
    return quote(str(value), safe="")


def _check_response(response):
    if 200 <= response.status_code < 300:
        return
    try:
        code = response.json().get("error", "http_error")
    except (ValueError, AttributeError):
        code = "http_error"
    # Do not echo an HTML error body, a provider response, or other raw data.
    if not isinstance(code, str) or not code.isascii() or not code.replace("_", "").isalnum() or len(code) > 80:
        code = "http_error"
    raise AgentAPIError(response.status_code, code)


def _events(lines):
    """Only yield complete SSE records, so a truncated record is replayable."""
    cursor, kind, data = None, "message", []
    for line in lines:
        if not line:
            if data:
                try:
                    payload = json.loads("\n".join(data))
                    number = int(cursor)
                    if number <= 0 or not isinstance(payload, dict):
                        raise ValueError()
                except (TypeError, ValueError):
                    raise AgentProtocolError("Invalid Agent SSE record") from None
                yield AgentEvent(number, kind, payload)
            cursor, kind, data = None, "message", []
        elif not line.startswith(":"):
            field, _, value = line.partition(":")
            if value.startswith(" "):
                value = value[1:]
            if field == "id":
                cursor = value
            elif field == "event":
                kind = value
            elif field == "data":
                data.append(value)


class AgentClient:
    """Use a single configured HTTP endpoint; no local model credentials needed."""

    def __init__(self, server_url: str, token: str, *, timeout=30, stream_timeout=60,
                 retries=3, retry_delay=0.5, transport=None):
        self.server_url = server_url.rstrip("/")
        target = urlsplit(self.server_url)
        if target.scheme not in ("http", "https") or not target.hostname or target.username or target.password or target.query or target.fragment:
            raise ValueError("Provide an HTTP(S) Agent server URL without credentials")
        if not token or retries < 0 or retry_delay < 0:
            raise ValueError("A user token and valid retry settings are required")
        self._http = httpx.Client(base_url=self.server_url, headers={"Authorization": "Bearer " + token},
                                  timeout=timeout, follow_redirects=False, transport=transport)
        self._stream_timeout = stream_timeout
        self._retries, self._retry_delay = retries, retry_delay

    def close(self):
        self._http.close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def _pause(self, attempt):
        time.sleep(min(self._retry_delay * (2 ** attempt), 4))

    def _request(self, method, path, *, retry=False, request_id=None, run_id=None, **kwargs):
        attempts = self._retries + 1 if retry else 1
        for attempt in range(attempts):
            try:
                response = self._http.request(method, path, **kwargs)
                _check_response(response)
                try:
                    return response.json()
                except ValueError:
                    raise AgentProtocolError("Agent returned invalid JSON") from None
            except httpx.TransportError:
                if attempt == attempts - 1:
                    raise AgentConnectionError(request_id=request_id, run_id=run_id) from None
            except AgentAPIError as exc:
                if exc.status_code not in RETRYABLE or attempt == attempts - 1:
                    raise
            self._pause(attempt)

    def health(self):
        return self._request("GET", "/health", retry=True)

    def list_personas(self):
        return self._request("GET", "/personas", retry=True)

    def list_projects(self):
        return self._request("GET", "/projects", retry=True)

    def create_project(self, name):
        return self._request("POST", "/projects", json={"name": name})

    def list_conversations(self, *, limit=100, offset=0):
        return self._request("GET", "/conversations", retry=True, params={"limit": limit, "offset": offset})

    def create_conversation(self, persona_id, *, purpose="companion", project_id=None, title="新聊天"):
        # The create route has no idempotency key; never retry it automatically.
        return self._request("POST", "/conversations", json={"persona_id": persona_id, "purpose": purpose,
                             "project_id": project_id, "title": title})

    def start_run(self, conversation_id, text, *, request_id=None, context_mode="selective", algorithm="adaptive",
                  top_k=8, recent_turns=None, allowed_tools=None, device_id=None):
        request_id = request_id if request_id is not None else uuid.uuid4().hex
        body = {"request_id": request_id, "text": text, "context_mode": context_mode, "algorithm": algorithm,
                "top_k": top_k, "recent_turns": recent_turns, "device_id": device_id}
        if allowed_tools is not None:
            body["allowed_tools"] = allowed_tools
        # A POST transport failure can occur after acceptance. Keep exactly the
        # same request ID and body on retry, letting server deduplication decide.
        try:
            return self._request("POST", f"/conversations/{_path(conversation_id)}/runs", retry=True,
                                 request_id=request_id, json=body)
        except AgentClientError as exc:
            exc.request_id = request_id
            raise

    def get_run(self, run_id):
        return self._request("GET", f"/runs/{_path(run_id)}", retry=True, run_id=run_id)

    def cancel_run(self, run_id):
        return self._request("POST", f"/runs/{_path(run_id)}/cancel", retry=True, run_id=run_id)

    def list_messages(self, conversation_id, *, after=0, limit=100):
        return self._request("GET", f"/conversations/{_path(conversation_id)}/messages", retry=True,
                             params={"after": after, "limit": limit})

    def image_capabilities(self):
        return self._request("GET", "/images/capabilities", retry=True)

    def start_image(self, conversation_id, prompt, *, width=1024, height=1024, seed=None, request_id=None):
        request_id = request_id if request_id is not None else uuid.uuid4().hex
        body = {"request_id":request_id, "prompt":prompt, "width":width, "height":height, "seed":seed}
        try:
            return self._request("POST", f"/conversations/{_path(conversation_id)}/images", retry=True, request_id=request_id, json=body)
        except AgentClientError as exc:
            exc.request_id = request_id
            raise

    def get_image(self, image_id):
        return self._request("GET", f"/images/{_path(image_id)}", retry=True)

    def list_images(self, conversation_id, *, limit=100, offset=0):
        return self._request("GET", f"/conversations/{_path(conversation_id)}/images", retry=True, params={"limit":limit, "offset":offset})

    def cancel_image(self, image_id):
        return self._request("POST", f"/images/{_path(image_id)}/cancel", retry=True)

    def wait_image(self, image_id, *, timeout=360, poll_interval=.5):
        if timeout <= 0 or poll_interval <= 0:
            raise ValueError("Image polling limits must be positive")
        deadline = time.monotonic() + timeout
        while True:
            job = self.get_image(image_id)
            if job["status"] not in ACTIVE:
                return job
            if time.monotonic() >= deadline:
                raise TimeoutError(f"Image job {image_id} is still pending; resume with get_image")
            time.sleep(min(poll_interval, max(0, deadline - time.monotonic())))

    def download_image(self, image_id):
        # Do not follow a URL supplied by a provider/model: image bytes come from
        # the same configured server, authenticated by the client token.
        with self._http.stream("GET", f"/images/{_path(image_id)}/file") as response:
            if not response.is_success:
                response.read()
                _check_response(response)
            if not response.headers.get("content-type", "").startswith("image/png"):
                raise AgentProtocolError("Invalid image response")
            result = bytearray()
            for chunk in response.iter_bytes():
                result.extend(chunk)
                if len(result) > 16 * 1024 * 1024:
                    raise AgentProtocolError("Image exceeded server output limit")
            if not result.startswith(b"\x89PNG\r\n\x1a\n"):
                raise AgentProtocolError("Invalid PNG response")
            return bytes(result)

    def voice_capabilities(self):
        return self._request("GET", "/voice/capabilities", retry=True)

    def persona_voice(self, persona_id):
        return self._request("GET", f"/personas/{_path(persona_id)}/voice", retry=True)

    def set_persona_voice(self, persona_id, voice, *, speed=1.0):
        return self._request("PATCH", f"/personas/{_path(persona_id)}/voice", json={"voice": voice, "speed": speed})

    def persona_voice_reference(self, persona_id):
        return self._request("GET", f"/personas/{_path(persona_id)}/voice/reference", retry=True)

    def set_voice_reference(self, persona_id, wav, *, consent, reference_text="", timeout=360):
        return self._request("POST", f"/personas/{_path(persona_id)}/voice/reference", timeout=timeout,
                             json={"reference_audio": base64.b64encode(wav).decode("ascii"), "reference_text": reference_text,
                                   "consent": consent})

    def clear_voice_reference(self, persona_id):
        return self._request("DELETE", f"/personas/{_path(persona_id)}/voice/reference", retry=True)

    def transcribe(self, wav, *, language="zh", timeout=240):
        return self._request("POST", "/voice/transcribe", params={"language": language},
                             content=wav, headers={"Content-Type": "audio/wav"}, timeout=timeout)

    def start_voice_run(self, conversation_id, wav, *, language="zh", request_id=None,
                        algorithm="adaptive", context_mode="selective", timeout=240):
        request_id = request_id or uuid.uuid4().hex
        return self._request("POST", f"/conversations/{_path(conversation_id)}/voice-runs",
                             retry=True, request_id=request_id, params={"request_id": request_id, "language": language,
                             "algorithm": algorithm, "context_mode": context_mode}, content=wav,
                             headers={"Content-Type": "audio/wav"}, timeout=timeout)

    def _speech(self, path, *, timeout=240, **kwargs):
        try:
            with self._http.stream("POST", path, timeout=timeout, **kwargs) as response:
                if not response.is_success:
                    response.read()
                    _check_response(response)
                if not response.headers.get("content-type", "").startswith("audio/wav"):
                    raise AgentProtocolError("Invalid speech response")
                data = bytearray()
                for chunk in response.iter_bytes():
                    data.extend(chunk)
                    if len(data) > 12 * 1024 * 1024:
                        raise AgentProtocolError("Speech exceeded server output limit")
                if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
                    raise AgentProtocolError("Invalid WAV response")
                return VoiceAudio(bytes(data), response.headers.get("x-speech-truncated") == "true",
                                  response.headers.get("x-voice-provider", ""), response.headers.get("x-voice-mode", "preset"))
        except httpx.TransportError:
            raise AgentConnectionError() from None

    def synthesize(self, text, *, voice="female", speed=1.0, timeout=240):
        return self._speech("/voice/synthesize", json={"text": text, "voice": voice, "speed": speed}, timeout=timeout)

    def imitate(self, text, wav, *, consent, reference_text="", speed=1.0, timeout=360):
        return self._speech("/voice/imitate", timeout=timeout, json={"text": text,
            "reference_audio": base64.b64encode(wav).decode("ascii"), "reference_text": reference_text,
            "consent": consent, "speed": speed})

    def synthesize_reply(self, run_id, *, timeout=240):
        return self._speech(f"/runs/{_path(run_id)}/speech", timeout=timeout)

    def voice_chat(self, conversation_id, wav, *, on_event=None, **options):
        """Transcribe, run the existing Agent pipeline, and synthesize its completed answer."""
        run = self.start_voice_run(conversation_id, wav, **options)
        for event in self.stream_run(run["id"]):
            if on_event:
                on_event(event)
        reply = self.get_reply(run["id"])
        audio = self.synthesize_reply(run["id"]) if reply.status == "completed" and reply.text else None
        return run["transcript"], reply, audio

    def stream_run(self, run_id, *, after=0) -> Iterator[AgentEvent]:
        """Replay and follow a persisted run, reconnecting from the last complete SSE event."""
        if after < 0:
            raise ValueError("after must be nonnegative")
        cursor = after
        for attempt in range(self._retries + 1):
            try:
                received_event = False
                with self._http.stream("GET", f"/runs/{_path(run_id)}/events", params={"after": cursor},
                                       timeout=self._stream_timeout) as response:
                    # HTTP errors on unopened streaming bodies need read() first.
                    if not response.is_success:
                        response.read()
                        _check_response(response)
                    for event in _events(response.iter_lines()):
                        if event.cursor <= cursor:
                            continue
                        cursor = event.cursor
                        received_event = True
                        yield event
                        if event.kind in ("done", "failed"):
                            return
                if not received_event and self.get_run(run_id)["status"] not in ACTIVE:
                    # A caller can reconnect after an already-consumed terminal
                    # record. Its final answer is still available via get_reply.
                    return
            except AgentAPIError as exc:
                if exc.status_code not in RETRYABLE:
                    raise
            except (httpx.TransportError, AgentConnectionError):
                pass
            if attempt < self._retries:
                self._pause(attempt)
        raise AgentConnectionError(run_id=run_id, after=cursor)

    def get_reply(self, run_id) -> AgentReply:
        """Read the canonical persisted answer, even if earlier SSE failed/disconnected."""
        run = self.get_run(run_id)
        if run["status"] in ACTIVE:
            raise AgentAPIError(409, "run_not_finished")
        if isinstance(run.get("answer"), str):
            return AgentReply(run["conversation_id"], run["id"], run["assistant_message_id"], run["answer"], run["status"],
                              run.get("response_model", ""), run.get("usage", {}), run.get("error", ""), tuple(run.get("images", [])))
        # Compatibility with a 0.1 server which did not expose the answer on /runs.
        after = 0
        while True:
            rows = self.list_messages(run["conversation_id"], after=after, limit=500)
            for row in rows:
                if row["id"] == run["assistant_message_id"]:
                    return AgentReply(run["conversation_id"], run["id"], row["id"], row["content"], run["status"],
                                      run.get("response_model", ""), run.get("usage", {}), run.get("error", ""), tuple(run.get("images", [])))
            if len(rows) < 500 or rows[-1]["seq"] <= after:
                raise AgentProtocolError("The run's persisted assistant message is missing")
            after = rows[-1]["seq"]

    def chat(self, conversation_id, text, *, on_event: Callable[[AgentEvent], None] | None = None, **run_options) -> AgentReply:
        run = self.start_run(conversation_id, text, **run_options)
        for event in self.stream_run(run["id"]):
            if on_event:
                on_event(event)
        try:
            return self.get_reply(run["id"])
        except AgentClientError as exc:
            exc.run_id = run["id"]
            raise
