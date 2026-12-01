import asyncio
from contextlib import asynccontextmanager
import hashlib
import json
from pathlib import Path
import secrets
import time
from typing import Literal

from fastapi import Depends, FastAPI, Header, HTTPException, Query, Request
from fastapi.exceptions import RequestValidationError
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse, JSONResponse, RedirectResponse, Response, StreamingResponse
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer

from .config import DataLock, Settings
from .images import ImageService
from .memory import MemoryService
from .models import EmbeddingGateway, MockModel, ModelGateway
from .runtime import Runtime
from .schemas import ConversationCreate, DeviceCreate, DeviceResult, Feedback, ImageCreate, MemoryActive, MemoryCreate, PersonaCreate, PersonaEdit, PersonaVoice, ProjectCreate, RunCreate, SpeechCreate, Strict, VoiceImitate, VoiceReferenceCreate
from .storage import DomainError, Store, encode, token_hash, uid
from .tools import Tools
from .voice import VoiceService, MAX_AUDIO_BYTES, MAX_SPEECH_CHARS, MAX_REFERENCE_JSON


class Claim(Strict):
    claim_token: str


class BodyLimit:
    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http":
            return await self.app(scope, receive, send)
        path = scope["path"]
        voice_upload = scope["method"] == "POST" and (path == "/voice/transcribe" or
            (path.startswith("/conversations/") and path.endswith("/voice-runs")))
        reference_upload = scope["method"] == "POST" and (path == "/voice/imitate" or
            (path.startswith("/personas/") and path.endswith("/voice/reference")))
        limit = MAX_AUDIO_BYTES if voice_upload else MAX_REFERENCE_JSON if reference_upload else 1_048_576
        size = 0
        async def limited():
            nonlocal size
            message = await receive()
            if message["type"] == "http.request":
                size += len(message.get("body", b""))
                if size > limit:
                    raise HTTPException(413, "request_too_large")
            return message
        await self.app(scope, limited, send)


def public_run(row):
    result = dict(row)
    for name in ("input", "diagnostics", "usage"):
        result[name] = json.loads(result[name])
    return result


def create_app(settings=None, model=None, embedding=None, image_backend=None, voice_backend=None):
    settings = settings or Settings.from_env()
    settings.validate()
    store = Store(settings.data_dir / "agent.sqlite3")
    model = model or (MockModel() if settings.provider == "mock" else ModelGateway(settings))
    if embedding is None and settings.embedding_base and settings.embedding_model and settings.embedding_key:
        embedding = EmbeddingGateway(settings)
    memory = MemoryService(store, settings, embedding)
    images = ImageService(store, settings, image_backend)
    voice = VoiceService(store, settings, voice_backend)
    tools = Tools(store, memory, images)
    runtime = Runtime(store, settings, model, memory, tools)
    lock = DataLock(settings.data_dir)

    @asynccontextmanager
    async def lifespan(app):
        lock.acquire()
        try:
            await runtime.start()
            await images.start()
            yield
        finally:
            await runtime.stop()
            await images.stop()
            await voice.stop()
            await model.close()
            if embedding:
                await embedding.close()
            lock.close()

    app = FastAPI(title="Solvera Agent Server", version="0.6.0", lifespan=lifespan)
    app.add_middleware(BodyLimit)
    if settings.cors_origins:
        app.add_middleware(CORSMiddleware, allow_origins=list(settings.cors_origins), allow_methods=["GET", "POST", "PATCH", "DELETE"], allow_headers=["Authorization", "Content-Type", "Last-Event-ID"], expose_headers=["X-Speech-Truncated", "X-Voice-Provider", "X-Voice-Mode"])
    app.state.store, app.state.runtime, app.state.memory, app.state.settings = store, runtime, memory, settings
    app.state.images = images
    app.state.voice = voice
    bearer = HTTPBearer(auto_error=False)

    async def user_auth(credentials: HTTPAuthorizationCredentials | None = Depends(bearer)):
        return store.authenticate(credentials.credentials if credentials else "")

    async def device_auth(credentials: HTTPAuthorizationCredentials | None = Depends(bearer)):
        return store.authenticate(credentials.credentials if credentials else "", device=True)

    @app.exception_handler(DomainError)
    async def domain_error(request, exc):
        return JSONResponse({"error": exc.code}, status_code=exc.status, headers={"WWW-Authenticate": "Bearer"} if exc.status == 401 else None)

    @app.exception_handler(RequestValidationError)
    async def validation_error(request, exc):
        return JSONResponse({"error": "invalid_request", "fields": [list(item["loc"]) for item in exc.errors()]}, status_code=422)

    @app.get("/health")
    async def health():
        return {"status": "ok", "version": "0.6.0", "default_memory": "adaptive", "image_provider": settings.image_provider,
                "image_device": settings.image_device if settings.image_provider == "flux" else None,
                "voice_provider": settings.voice_provider, "voice_reference_enabled": voice.reference_enabled}

    @app.get("/", include_in_schema=False)
    async def index():
        return FileResponse(Path(__file__).parent / "static" / "index.html", headers={"Cache-Control": "no-store", "X-Content-Type-Options": "nosniff"})

    @app.get("/test-client/images.js", include_in_schema=False)
    async def image_client_script():
        return FileResponse(Path(__file__).parent / "static" / "image_client.js", media_type="text/javascript", headers={"Cache-Control":"no-store", "X-Content-Type-Options":"nosniff"})

    @app.get("/test-client/voice.js", include_in_schema=False)
    async def voice_client_script():
        return FileResponse(Path(__file__).parent / "static" / "voice_client.js", media_type="text/javascript", headers={"Cache-Control":"no-store", "X-Content-Type-Options":"nosniff"})

    @app.get("/voice-test", include_in_schema=False)
    async def voice_test():
        return RedirectResponse("/#voice", status_code=307, headers={"Cache-Control": "no-store"})

    @app.get("/memory-lab/gate-report", include_in_schema=False)
    async def gate_report():
        return FileResponse(Path(__file__).parent / "static" / "memory-gate-report.html", media_type="text/html")

    @app.get("/memory-lab/group-replay", include_in_schema=False)
    async def group_replay():
        return FileResponse(Path(__file__).parent / "static" / "memory-group-replay.html", media_type="text/html")

    @app.get("/me")
    async def me(user=Depends(user_auth)):
        row = store.rows("SELECT id,name,created FROM users WHERE id=?", (user,))[0]
        return row

    @app.get("/tokens")
    async def tokens(user=Depends(user_auth)):
        return store.rows("SELECT id,created,revoked FROM tokens WHERE user_id=?", (user,))

    @app.delete("/tokens/{token_id}")
    async def revoke_token(token_id: str, user=Depends(user_auth)):
        with store.connect(True) as db:
            if not db.execute("UPDATE tokens SET revoked=1 WHERE id=? AND user_id=?", (token_id, user)).rowcount:
                raise DomainError("not_found", 404)
        return {"revoked": True}

    @app.get("/personas")
    async def personas(user=Depends(user_auth)):
        return store.rows("SELECT * FROM personas WHERE user_id=? ORDER BY rowid", (user,))

    @app.post("/personas", status_code=201)
    async def add_persona(data: PersonaCreate, user=Depends(user_auth)):
        pid = uid()
        with store.connect(True) as db:
            db.execute("INSERT INTO personas VALUES(?,?,?,?,0)", (pid, user, data.name, data.core))
        return store.owned("personas", pid, user)

    @app.patch("/personas/{pid}")
    async def edit_persona(pid: str, data: PersonaEdit, user=Depends(user_auth)):
        store.owned("personas", pid, user)
        with store.connect(True) as db:
            if not db.execute("UPDATE personas SET name=?,core=?,revision=revision+1 WHERE id=? AND user_id=? AND revision=?", (data.name, data.core, pid, user, data.expected_revision)).rowcount:
                raise DomainError("revision_conflict", 409)
        return store.owned("personas", pid, user)

    @app.get("/personas/{pid}/voice")
    async def get_persona_voice(pid: str, user=Depends(user_auth)):
        return voice.persona_voice(user, pid)

    @app.patch("/personas/{pid}/voice")
    async def edit_persona_voice(pid: str, data: PersonaVoice, user=Depends(user_auth)):
        return voice.set_persona_voice(user, pid, data.model_dump())

    @app.get("/personas/{pid}/voice/reference")
    async def get_voice_reference(pid: str, user=Depends(user_auth)):
        return voice.reference_status(user, pid)

    @app.post("/personas/{pid}/voice/reference")
    async def save_voice_reference(pid: str, data: VoiceReferenceCreate, user=Depends(user_auth)):
        return await voice.save_reference(user, pid, data.model_dump())

    @app.delete("/personas/{pid}/voice/reference")
    async def clear_voice_reference(pid: str, user=Depends(user_auth)):
        return voice.clear_reference(user, pid)

    @app.get("/projects")
    async def projects(user=Depends(user_auth)):
        return store.rows("SELECT * FROM projects WHERE user_id=?", (user,))

    @app.get("/bindings")
    async def bindings(user=Depends(user_auth)):
        return store.rows("SELECT * FROM bindings WHERE user_id=?", (user,))

    @app.post("/projects", status_code=201)
    async def create_project(data: ProjectCreate, user=Depends(user_auth)):
        pid = uid()
        with store.connect(True) as db:
            db.execute("INSERT INTO projects VALUES(?,?,?)", (pid, user, data.name))
        return store.owned("projects", pid, user)

    @app.get("/conversations")
    async def conversations(user=Depends(user_auth), limit: int = Query(100, ge=1, le=200), offset: int = Query(0, ge=0)):
        return store.rows("SELECT * FROM conversations WHERE user_id=? AND deleted=0 ORDER BY created DESC LIMIT ? OFFSET ?", (user, limit, offset))

    @app.post("/conversations", status_code=201)
    async def create_conversation(data: ConversationCreate, user=Depends(user_auth)):
        return store.create_conversation(user, data.model_dump())

    @app.delete("/conversations/{cid}")
    async def delete_conversation(cid: str, user=Depends(user_auth)):
        store.delete_conversation(user, cid)
        return {"deleted": True}

    @app.get("/conversations/{cid}/messages")
    async def messages(cid: str, user=Depends(user_auth), after: int = Query(0, ge=0), limit: int = Query(100, ge=1, le=500)):
        store.owned("conversations", cid, user)
        return store.rows("SELECT * FROM messages WHERE conversation_id=? AND user_id=? AND seq>? ORDER BY seq LIMIT ?", (cid, user, after, limit))

    @app.post("/conversations/{cid}/runs", status_code=202)
    async def submit(cid: str, data: RunCreate, user=Depends(user_auth)):
        if data.context_mode == "selective" and data.algorithm == "embedding" and memory.embedding is None:
            raise DomainError("embedding_not_configured")
        if "generate_image" in data.allowed_tools and not images.enabled:
            raise DomainError("image_generation_disabled", 503)
        return public_run(store.enqueue(user, cid, data.model_dump(), settings))

    @app.get("/runs/{rid}")
    async def get_run(rid: str, user=Depends(user_auth)):
        run = public_run(store.owned("runs", rid, user))
        message = store.rows("SELECT content FROM messages WHERE id=? AND user_id=?", (run["assistant_message_id"], user))
        run["answer"] = message[0]["content"] if message else ""
        run["images"] = images.for_run(user, rid)
        return run

    @app.get("/voice/capabilities")
    async def voice_capabilities(user=Depends(user_auth)):
        return voice.capabilities()

    async def audio_input(request):
        if request.headers.get("content-type", "").split(";", 1)[0].strip().lower() not in ("audio/wav", "audio/x-wav"):
            raise DomainError("voice_requires_wav", 415)
        return await request.body()

    @app.post("/voice/transcribe")
    async def transcribe(request: Request, language: str = Query("zh", pattern="^(auto|[a-z]{2,3})$"), user=Depends(user_auth)):
        return await voice.transcribe(user, await audio_input(request), language)

    @app.post("/conversations/{cid}/voice-runs", status_code=202)
    async def voice_run(cid: str, request: Request, request_id: str = Query(..., min_length=1, max_length=100),
                        language: str = Query("zh", pattern="^(auto|[a-z]{2,3})$"),
                        algorithm: Literal["adaptive", "summary", "hybrid", "keyword", "embedding"] = "adaptive",
                        context_mode: Literal["selective", "full"] = "selective", user=Depends(user_auth)):
        store.owned("conversations", cid, user)
        if context_mode == "selective" and algorithm == "embedding" and memory.embedding is None:
            raise DomainError("embedding_not_configured")
        raw = await audio_input(request)
        if not request_id.strip():
            raise DomainError("invalid_request", 422)
        source = {"sha256": hashlib.sha256(raw).hexdigest(), "language": language}
        data = RunCreate(request_id=request_id, text="pending", algorithm=algorithm, context_mode=context_mode).model_dump()
        prior = store.rows("SELECT * FROM runs WHERE user_id=? AND request_key=?", (user, data["request_id"]))
        if prior:
            if prior[0]["fingerprint"] != store.run_fingerprint(cid, data, source):
                raise DomainError("idempotency_conflict", 409)
            row = public_run(prior[0])
        else:
            transcript = await voice.transcribe(user, raw, language)
            data["text"] = transcript["text"]
            row = public_run(store.enqueue(user, cid, data, settings, voice_source=source))
        return row | {"transcript": row["input"]["text"]}

    def speech_response(audio, *, truncated=False, mode="preset"):
        return Response(audio, media_type="audio/wav", headers={"Cache-Control": "private, no-store",
            "X-Content-Type-Options": "nosniff", "X-Speech-Truncated": str(truncated).lower(),
            "X-Voice-Provider": settings.voice_provider, "X-Voice-Mode": mode})

    @app.post("/voice/synthesize")
    async def synthesize(data: SpeechCreate, user=Depends(user_auth)):
        return speech_response(await voice.synthesize(user, data.text, data.voice, data.speed))

    @app.post("/voice/imitate")
    async def imitate(data: VoiceImitate, user=Depends(user_auth)):
        reference = voice.reference_payload(data.model_dump())
        return speech_response(await voice.synthesize(user, data.text, "female", data.speed, reference=reference), mode="reference")

    @app.post("/runs/{rid}/speech")
    async def run_speech(rid: str, user=Depends(user_auth)):
        run = store.owned("runs", rid, user)
        conversation = store.owned("conversations", run["conversation_id"], user)
        if run["status"] != "completed":
            raise DomainError("run_not_finished", 409)
        rows = store.rows("SELECT content FROM messages WHERE id=? AND user_id=?", (run["assistant_message_id"], user))
        text = rows[0]["content"].strip() if rows else ""
        if not text:
            raise DomainError("voice_no_text", 422)
        preset = voice.persona_voice(user, conversation["persona_id"])
        reference = voice.bound_reference(user, conversation["persona_id"])
        return speech_response(await voice.synthesize(user, text[:MAX_SPEECH_CHARS], preset["voice"], preset["speed"], reference=reference),
                               truncated=len(text) > MAX_SPEECH_CHARS, mode="reference" if reference else "preset")

    @app.get("/images/capabilities")
    async def image_capabilities(user=Depends(user_auth)):
        return images.capabilities()

    @app.post("/conversations/{cid}/images", status_code=202)
    async def create_image(cid: str, data: ImageCreate, user=Depends(user_auth)):
        values = data.model_dump(exclude={"request_id"})
        return images.enqueue(user, cid, values, "direct:" + data.request_id)

    @app.get("/conversations/{cid}/images")
    async def list_images(cid: str, user=Depends(user_auth), limit: int = Query(100, ge=1, le=200), offset: int = Query(0, ge=0)):
        return images.list(user, cid, limit, offset)

    @app.get("/images/{iid}")
    async def image_status(iid: str, user=Depends(user_auth)):
        return images.public(images.get(user, iid))

    @app.get("/images/{iid}/file")
    async def image_file(iid: str, user=Depends(user_auth)):
        return FileResponse(images.file(user, iid), media_type="image/png", headers={"Cache-Control": "private, no-store", "X-Content-Type-Options": "nosniff"})

    @app.post("/images/{iid}/cancel")
    async def cancel_image(iid: str, user=Depends(user_auth)):
        return images.cancel(user, iid)

    @app.post("/runs/{rid}/cancel")
    async def cancel_run(rid: str, user=Depends(user_auth)):
        runtime.cancel(user, rid)
        return public_run(store.owned("runs", rid, user))

    @app.get("/runs/{rid}/events")
    async def events(rid: str, request: Request, after: int = Query(0, ge=0), last_event_id: str | None = Header(None), user=Depends(user_auth)):
        store.owned("runs", rid, user)
        try:
            cursor = max(after, int(last_event_id or "0"))
        except ValueError:
            raise DomainError("invalid_event_cursor") from None
        if cursor < 0:
            raise DomainError("invalid_event_cursor")
        async def stream():
            nonlocal cursor
            last_ping = time.monotonic()
            while True:
                rows = store.rows("SELECT * FROM events WHERE run_id=? AND seq>? ORDER BY seq LIMIT 100", (rid, cursor))
                for row in rows:
                    cursor = row["seq"]
                    yield f"id: {cursor}\nevent: {row['kind']}\ndata: {row['payload']}\n\n"
                state = store.owned("runs", rid, user)["status"]
                if state not in ("queued", "running") and len(rows) < 100:
                    break
                if await request.is_disconnected():
                    break
                if time.monotonic() - last_ping >= 15:
                    yield ": ping\n\n"
                    last_ping = time.monotonic()
                await asyncio.sleep(0.1)
        return StreamingResponse(stream(), media_type="text/event-stream", headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"})

    @app.get("/memories")
    async def list_memories(conversation_id: str, user=Depends(user_auth), limit: int = Query(100, ge=1, le=200), include_disabled: bool = False, view: Literal["adaptive", "stored"] = "adaptive"):
        conversation = store.owned("conversations", conversation_id, user)
        if view == "stored":
            return memory.visible(conversation, limit, include_disabled=include_disabled)
        records, _ = runtime.adaptive.library(conversation, include_disabled=include_disabled)
        return records[:limit]

    @app.get("/memory/policy")
    async def memory_policy(user=Depends(user_auth)):
        return runtime.adaptive.policy()

    @app.post("/memories", status_code=201)
    async def add_memory(data: MemoryCreate, user=Depends(user_auth)):
        conversation = store.owned("conversations", data.conversation_id, user)
        return memory.add(conversation, data.content, data.scope, terms=data.keywords, pinned=data.pinned,
                          emotional_valence=data.emotional_valence, arousal=data.arousal, unresolved=data.unresolved,
                          expires_in_seconds=data.expires_in_seconds, kind=data.kind, topic=data.topic, event_date=data.event_date, location=data.location)

    @app.delete("/memories/{mid}")
    async def delete_memory(mid: str, user=Depends(user_auth)):
        memory.delete(user, mid)
        return {"deleted": True, "source_excluded_from_future_context": True, "historical_audit_records_erased": False}

    @app.patch("/memories/{mid}/active")
    async def activate_memory(mid: str, data: MemoryActive, user=Depends(user_auth)):
        return memory.set_active(user, mid, data.active)

    @app.post("/runs/{rid}/feedback")
    async def feedback(rid: str, data: Feedback, user=Depends(user_auth)):
        return memory.feedback(user, rid, data.memory_id, data.label)

    @app.get("/memory-jobs")
    async def memory_jobs(user=Depends(user_auth), limit: int = Query(100, ge=1, le=200)):
        return store.rows("SELECT * FROM memory_jobs WHERE user_id=? ORDER BY created DESC LIMIT ?", (user, limit))

    @app.post("/memory-jobs/{jid}/retry")
    async def retry_memory(jid: str, user=Depends(user_auth)):
        job = store.owned("memory_jobs", jid, user)
        store.owned("conversations", job["conversation_id"], user)
        with store.connect(True) as db:
            if db.execute("SELECT 1 FROM blocked_sources WHERE source_id=?", (job["source_id"],)).fetchone():
                raise DomainError("memory_source_blocked", 409)
            if not db.execute("UPDATE memory_jobs SET status='queued',error='' WHERE id=? AND status='failed' AND attempts<3", (jid,)).rowcount:
                raise DomainError("memory_job_not_retryable", 409)
        return {"queued": True}

    @app.get("/skills")
    async def skills(user=Depends(user_auth)):
        return [{"name": s["name"], "description": s["description"]} for s in tools.skills]

    @app.get("/devices")
    async def devices(user=Depends(user_auth)):
        return store.rows("SELECT id,name,created FROM devices WHERE user_id=?", (user,))

    @app.post("/devices", status_code=201)
    async def create_device(data: DeviceCreate, user=Depends(user_auth)):
        did, token = uid(), secrets.token_urlsafe(32)
        with store.connect(True) as db:
            db.execute("INSERT INTO devices VALUES(?,?,?,?,?)", (did, user, data.name, token_hash(token), time.time()))
        return {"id": did, "name": data.name, "device_token": token}

    @app.post("/device/tasks/claim")
    async def claim_device(device=Depends(device_auth)):
        return tools.claim_device_task(device)

    @app.post("/device/tasks/{tid}/heartbeat")
    async def heartbeat(tid: str, data: Claim, device=Depends(device_auth)):
        return tools.device_result(device, tid, data.claim_token)

    @app.post("/device/tasks/{tid}/result")
    async def device_result(tid: str, data: DeviceResult, device=Depends(device_auth)):
        return tools.device_result(device, tid, data.claim_token, data.success, data.result)

    @app.get("/export")
    async def export(user=Depends(user_auth)):
        result = {}
        for table in ("personas", "persona_voices", "projects", "bindings", "conversations", "messages", "memories", "memory_mentions", "runs", "memory_jobs", "image_jobs"):
            result[table] = store.rows(f"SELECT * FROM {table} WHERE user_id=?", (user,))
        result["persona_voice_references"] = store.rows("SELECT persona_id,duration_seconds,updated,reference_text FROM persona_voice_references WHERE user_id=?", (user,))
        result["events"] = store.rows("SELECT e.* FROM events e JOIN runs r ON r.id=e.run_id WHERE r.user_id=?", (user,))
        return result

    return app
