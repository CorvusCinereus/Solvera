"""Persistent, owner-scoped image jobs with one isolated CPU/CUDA subprocess."""
import asyncio
import hashlib
import json
import math
import os
from pathlib import Path
import re
import secrets
import signal
import struct
import subprocess
import sys
import time

from .image_worker import MODEL_ID, STEPS, GUIDANCE
from .storage import DomainError, encode, uid


ACTIVE = ("queued", "running")
MAX_PNG_BYTES = 16 * 1024 * 1024
WORKER_ERRORS = {"image_dependencies_missing", "image_cuda_unavailable", "image_bf16_unsupported", "image_model_path_not_found",
                 "image_model_load_failed", "image_cuda_out_of_memory", "image_cpu_out_of_memory", "image_cpu_dtype_unsupported", "image_generation_failed", "invalid_image_request",
                 "image_worker_protocol_error", "image_worker_internal_error"}


class ImageProcess:
    """A single persistent model worker, killed on timeout/cancellation."""
    def __init__(self, settings):
        self.settings = settings
        self.process = None

    async def start(self):
        if self.process is not None and self.process.returncode is None:
            return
        settings = self.settings
        args = [str(settings.image_python or sys.executable), "-u", "-m", "solvera_server.image_worker",
                "--provider", settings.image_provider, "--cache-dir", str(settings.image_cache_dir or settings.data_dir / ".cache" / "flux"),
                "--dtype", settings.image_dtype, "--device", settings.image_device, "--cpu-threads", str(settings.image_cpu_threads)]
        if settings.image_model_path:
            args.extend(["--model-path", str(settings.image_model_path)])
        if settings.image_cpu_offload and settings.image_device == "cuda":
            args.append("--cpu-offload")
        if settings.image_allow_download:
            args.append("--allow-download")
        env = dict(os.environ, PYTHONUTF8="1", PYTHONDONTWRITEBYTECODE="1")
        # Avoid optional remote kernel downloads during local model loading.
        env.setdefault("USE_HUB_KERNELS", "NO")
        for secret in ("LLM_API_KEY", "EMBEDDING_API_KEY", "AGENT_DEVICE_TOKEN", "SOLVERA_USER_TOKEN", "OPENAI_API_KEY", "DEEPSEEK_API_KEY"):
            env.pop(secret, None)
        extra = {"creationflags": subprocess.CREATE_NO_WINDOW} if os.name == "nt" else {"start_new_session": True}
        try:
            self.process = await asyncio.create_subprocess_exec(*args, cwd=Path(__file__).resolve().parents[1], env=env,
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL, **extra)
        except (OSError, NotImplementedError):
            raise DomainError("image_worker_start_failed", 503) from None

    async def request(self, payload):
        try:
            await self.start()
            process = self.process
            process.stdin.write((encode(payload) + "\n").encode("utf-8"))
            await process.stdin.drain()
            line = await process.stdout.readline()
            if not line:
                raise DomainError("image_worker_exited", 502)
            result = json.loads(line)
            if not isinstance(result, dict) or result.get("ok") is not True:
                error = result.get("error") if isinstance(result, dict) else None
                raise DomainError(error if error in WORKER_ERRORS else "image_worker_protocol_error", 502)
            elapsed = result.get("generation_seconds")
            if type(elapsed) not in (int, float) or elapsed < 0 or not math.isfinite(elapsed):
                raise DomainError("image_worker_protocol_error", 502)
            return elapsed
        except asyncio.CancelledError:
            await self.close()
            raise
        except DomainError:
            await self.close()
            raise
        except (OSError, ValueError, TypeError):
            await self.close()
            raise DomainError("image_worker_protocol_error", 502) from None

    async def generate(self, job, path):
        return await self.request({"op": "generate", "job": {k: job[k] for k in ("prompt", "width", "height", "seed")}, "output": str(path)})

    async def close(self):
        process, self.process = self.process, None
        if process is None or process.returncode is not None:
            return
        try:
            if os.name == "nt":
                killer = await asyncio.create_subprocess_exec("taskkill", "/PID", str(process.pid), "/T", "/F",
                    stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
                await asyncio.wait_for(killer.wait(), 10)
            else:
                os.killpg(process.pid, signal.SIGKILL)
            await asyncio.wait_for(process.wait(), 10)
        except (ProcessLookupError, OSError, TimeoutError):
            if process.returncode is None:
                try:
                    process.kill()
                except ProcessLookupError:
                    pass
                await process.wait()


class ImageService:
    def __init__(self, store, settings, backend=None):
        self.store, self.settings = store, settings
        self.backend = backend or ImageProcess(settings)
        self.task = None
        self.root = (settings.data_dir / "images").resolve()

    @property
    def enabled(self):
        return self.settings.image_provider != "disabled"

    @property
    def model(self):
        if self.settings.image_provider == "mock":
            return "mock-image-fixture"
        return "local-flux2-klein-4b" if self.settings.image_model_path else MODEL_ID

    def capabilities(self):
        return {"enabled": self.enabled, "provider": self.settings.image_provider, "model": self.model if self.enabled else None,
                "device": self.settings.image_device if self.settings.image_provider == "flux" else None,
                "dtype": self.settings.image_dtype if self.settings.image_provider == "flux" else None,
                "recommended_dimension": 256 if self.settings.image_provider == "flux" and self.settings.image_device == "cpu" else 1024,
                "steps": STEPS, "guidance_scale": GUIDANCE, "min_dimension": 256, "max_dimension": 1024, "dimension_multiple": 64,
                "queue_limit": self.settings.image_queue_limit, "mock": self.settings.image_provider == "mock"}

    @staticmethod
    def public(row):
        return {k: row[k] for k in ("id", "conversation_id", "run_id", "provider", "model", "prompt", "width", "height", "seed", "status", "created", "updated", "started", "finished", "error", "output_bytes", "generation_seconds")} | {
            "status_url": f"/images/{row['id']}", "file_url": f"/images/{row['id']}/file" if row["status"] == "completed" else None,
            "steps": STEPS, "guidance_scale": GUIDANCE, "mock": row["provider"] == "mock"}

    def enqueue(self, user, cid, values, request_key, run_id=None):
        fingerprint = hashlib.sha256(encode({"conversation_id": cid, "run_id": run_id, **values}).encode()).hexdigest()
        now = time.time()
        with self.store.connect(True) as db:
            if not db.execute("SELECT 1 FROM conversations WHERE id=? AND user_id=? AND deleted=0", (cid, user)).fetchone():
                raise DomainError("not_found", 404)
            existing = db.execute("SELECT * FROM image_jobs WHERE user_id=? AND request_key=?", (user, request_key)).fetchone()
            if existing:
                if existing["fingerprint"] != fingerprint:
                    raise DomainError("image_idempotency_conflict", 409)
                return self.public(existing)
            if not self.enabled:
                raise DomainError("image_generation_disabled", 503)
            if run_id and not db.execute("SELECT 1 FROM runs WHERE id=? AND conversation_id=? AND user_id=? AND status='running'", (run_id,cid,user)).fetchone():
                raise DomainError("run_not_active", 409)
            if db.execute("SELECT COUNT(*) FROM image_jobs WHERE user_id=? AND status IN ('queued','running')", (user,)).fetchone()[0] >= self.settings.image_max_pending_per_user:
                raise DomainError("image_user_queue_limit", 429)
            if db.execute("SELECT COUNT(*) FROM image_jobs WHERE status IN ('queued','running')").fetchone()[0] >= self.settings.image_queue_limit:
                raise DomainError("image_queue_limit", 429)
            if db.execute("SELECT COUNT(*) FROM image_jobs WHERE user_id=? AND created>?", (user, now-60)).fetchone()[0] >= self.settings.image_requests_per_minute:
                raise DomainError("image_rate_limit", 429)
            ident, seed = uid(), values["seed"] if values["seed"] is not None else secrets.randbits(32)
            db.execute("INSERT INTO image_jobs(id,user_id,conversation_id,run_id,request_key,fingerprint,provider,model,prompt,width,height,seed,status,created,updated) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,'queued',?,?)",
                (ident,user,cid,run_id,request_key,fingerprint,self.settings.image_provider,self.model,values["prompt"],values["width"],values["height"],seed,now,now))
            return self.public(db.execute("SELECT * FROM image_jobs WHERE id=?", (ident,)).fetchone())

    def get(self, user, ident):
        rows = self.store.rows("SELECT i.* FROM image_jobs i JOIN conversations c ON c.id=i.conversation_id WHERE i.id=? AND i.user_id=? AND c.deleted=0", (ident,user))
        if not rows:
            raise DomainError("not_found", 404)
        return rows[0]

    def list(self, user, cid, limit=100, offset=0):
        self.store.owned("conversations", cid, user)
        return [self.public(row) for row in self.store.rows("SELECT * FROM image_jobs WHERE user_id=? AND conversation_id=? ORDER BY created DESC,id LIMIT ? OFFSET ?", (user,cid,limit,offset))]

    def for_run(self, user, rid):
        return [self.public(row) for row in self.store.rows("SELECT i.* FROM image_jobs i JOIN conversations c ON c.id=i.conversation_id WHERE i.run_id=? AND i.user_id=? AND c.deleted=0 ORDER BY i.created", (rid,user))]

    def cancel(self, user, ident):
        self.get(user, ident)
        now = time.time()
        with self.store.connect(True) as db:
            db.execute("UPDATE image_jobs SET status='cancelled',error='cancelled_by_user',updated=?,finished=? WHERE id=? AND user_id=? AND status IN ('queued','running')", (now,now,ident,user))
        return self.public(self.get(user, ident))

    def path(self, row, *, staging=False):
        if not all(re.fullmatch(r"[a-f0-9]{32}", row[k]) for k in ("user_id", "id")):
            raise DomainError("image_storage_error", 500)
        suffix = ".part" if staging else ".png"
        expected = self.root / row["user_id"] / (row["id"] + suffix)
        path = expected.resolve()
        if not path.is_relative_to(self.root) or path != expected:
            raise DomainError("image_storage_error", 500)
        return path

    def file(self, user, ident):
        row = self.get(user, ident)
        if row["status"] != "completed":
            raise DomainError("image_not_ready", 409)
        path = self.path(row)
        if not path.is_file():
            raise DomainError("image_file_missing", 404)
        return path

    def claim(self):
        with self.store.connect(True) as db:
            row = db.execute("SELECT * FROM image_jobs WHERE status='queued' AND provider=? ORDER BY created,id LIMIT 1", (self.settings.image_provider,)).fetchone()
            if not row:
                return None
            now = time.time()
            db.execute("UPDATE image_jobs SET status='running',started=?,updated=? WHERE id=?", (now,now,row["id"]))
            return dict(row)

    def status(self, ident):
        return self.store.rows("SELECT status FROM image_jobs WHERE id=?", (ident,))[0]["status"]

    def fail(self, ident, status, error):
        now = time.time()
        with self.store.connect(True) as db:
            db.execute("UPDATE image_jobs SET status=?,error=?,updated=?,finished=? WHERE id=? AND status='running'", (status,error,now,now,ident))

    @staticmethod
    def inspect_png(path, job):
        length = path.stat().st_size
        if not 33 <= length <= MAX_PNG_BYTES:
            raise DomainError("image_output_invalid", 502)
        with path.open("rb") as stream:
            header = stream.read(24)
            stream.seek(-12, os.SEEK_END)
            trailer = stream.read(12)
        if header[:16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR" or struct.unpack("!2I", header[16:24]) != (job["width"],job["height"]) or trailer != b"\0\0\0\0IEND\xaeB`\x82":
            raise DomainError("image_output_invalid", 502)
        return length

    async def perform(self, job):
        stage, final, generation = None, None, None
        try:
            stage, final = self.path(job, staging=True), self.path(job)
            stage.parent.mkdir(parents=True, exist_ok=True)
            stage.unlink(missing_ok=True)
            generation = asyncio.create_task(self.backend.generate(job,stage))
            deadline = time.monotonic() + self.settings.image_timeout
            while not generation.done():
                await asyncio.wait({generation}, timeout=.15)
                if self.status(job["id"]) != "running":
                    return
                if time.monotonic() >= deadline and not generation.done():
                    raise DomainError("image_generation_timeout", 504)
            duration = generation.result()
            size = self.inspect_png(stage,job)
            now = time.time()
            with self.store.connect(True) as db:
                if db.execute("SELECT status FROM image_jobs WHERE id=?", (job["id"],)).fetchone()[0] == "running":
                    os.replace(stage,final)
                    db.execute("UPDATE image_jobs SET status='completed',updated=?,finished=?,output_bytes=?,generation_seconds=? WHERE id=?", (now,now,size,duration,job["id"]))
        except asyncio.CancelledError:
            self.fail(job["id"], "interrupted", "server_shutdown")
            raise
        except DomainError as exc:
            self.fail(job["id"], "failed", exc.code)
        except Exception:
            self.fail(job["id"], "failed", "image_storage_or_worker_error")
        finally:
            if generation and not generation.done():
                generation.cancel()
                await asyncio.gather(generation, return_exceptions=True)
            elif generation:
                await asyncio.gather(generation, return_exceptions=True)
            if stage:
                try:
                    stage.unlink(missing_ok=True)
                except OSError:
                    pass  # partial files are private and never served
            if final and self.status(job["id"]) != "completed":
                try:
                    final.unlink(missing_ok=True)
                except OSError:
                    pass

    async def worker(self):
        while True:
            job = self.claim()
            if job:
                await self.perform(job)
            else:
                await asyncio.sleep(.15)

    async def start(self):
        # Runtime recovery has already marked previously running jobs interrupted.
        for row in self.store.rows("SELECT id,user_id FROM image_jobs WHERE status='interrupted'"):
            try:
                self.path(row, staging=True).unlink(missing_ok=True)
            except (OSError, DomainError):
                pass
        if self.enabled:
            with self.store.connect(True) as db:
                now = time.time()
                db.execute("UPDATE image_jobs SET status='failed',error='image_provider_changed',updated=?,finished=? WHERE status='queued' AND provider!=?", (now,now,self.settings.image_provider))
            self.task = asyncio.create_task(self.worker(), name="image-worker")

    async def stop(self):
        if self.task:
            self.task.cancel()
            await asyncio.gather(self.task, return_exceptions=True)
            self.task = None
        await self.backend.close()
