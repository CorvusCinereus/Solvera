"""Authenticated, bounded local speech service with one worker.

Raw audio is temporary by default. Only explicit opt-in persona references
are persisted, with ownership checks and a removal operation.
"""
import asyncio
import base64
import binascii
from collections import deque
from contextlib import asynccontextmanager
import io
import json
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import sys
import tempfile
import time
import wave

from .storage import DomainError, encode
from .voice_worker import (ASR_MODEL, TTS_MODEL, PRESETS, MAX_INPUT_SECONDS, MAX_OUTPUT_SECONDS,
                           MAX_AUDIO_BYTES, MAX_SPEECH_CHARS, ASR_FILES, TTS_FILES, has_weights,
                           MIN_REFERENCE_SECONDS, MAX_REFERENCE_SECONDS, MAX_REFERENCE_BYTES, MAX_REFERENCE_JSON)


ERRORS = {
    "voice_asr_dependencies_missing", "voice_tts_dependencies_missing", "voice_asr_weights_missing",
    "voice_tts_weights_missing", "voice_asr_load_failed", "voice_tts_load_failed", "voice_cuda_unavailable",
    "voice_cuda_out_of_memory", "voice_transcription_failed", "voice_synthesis_failed", "voice_output_invalid",
    "voice_worker_protocol_error", "voice_worker_internal_error",
    "voice_reference_text_required",
}


def model_paths(settings):
    base = settings.data_dir / ".cache" / "voice-models"
    return (settings.voice_asr_path or base / "faster-whisper-large-v3-turbo-ct2",
            settings.voice_tts_path or base / "OmniVoice")


def inspect_wave(data, *, output=False):
    error, status = ("voice_output_invalid", 502) if output else ("invalid_wav", 422)
    if len(data) > MAX_AUDIO_BYTES:
        raise DomainError(error if output else "voice_audio_too_large", status if output else 413)
    try:
        with wave.open(io.BytesIO(data), "rb") as reader:
            channels, width, rate, frames, compression, _ = reader.getparams()
            max_seconds = MAX_OUTPUT_SECONDS if output else MAX_INPUT_SECONDS
            if compression != "NONE" or channels not in (1, 2) or width != 2 or not 8000 <= rate <= 48000:
                raise ValueError()
            if not 0 < frames <= rate * max_seconds:
                raise ValueError()
            if len(reader.readframes(frames)) != frames * channels * width:
                raise ValueError()
    except (ValueError, EOFError, wave.Error, struct.error, OverflowError):
        raise DomainError(error, status) from None
    return frames / rate


class VoiceProcess:
    def __init__(self, settings):
        self.settings = settings
        self.process = None

    async def start(self):
        if self.process is not None and self.process.returncode is None:
            return
        s = self.settings
        asr, tts = model_paths(s)
        args = [str(s.voice_python or sys.executable), "-u", "-m", "solvera_server.voice_worker",
                "--provider", s.voice_provider, "--asr-path", str(asr), "--tts-path", str(tts),
                "--asr-device", s.voice_asr_device, "--tts-device", s.voice_tts_device]
        env = dict(os.environ, PYTHONUTF8="1", PYTHONDONTWRITEBYTECODE="1",
                   HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_DATASETS_OFFLINE="1")
        # Transformers 5 can try to fetch remote "hub kernels" while loading
        # even a fully local checkpoint. That optional request must not turn a
        # valid local OmniVoice install into voice_tts_load_failed.
        env.setdefault("USE_HUB_KERNELS", "NO")
        for secret in ("LLM_API_KEY", "EMBEDDING_API_KEY", "AGENT_DEVICE_TOKEN", "SOLVERA_USER_TOKEN", "OPENAI_API_KEY", "DEEPSEEK_API_KEY", "HF_TOKEN"):
            env.pop(secret, None)
        extra = {"creationflags": subprocess.CREATE_NO_WINDOW} if os.name == "nt" else {"start_new_session": True}
        try:
            self.process = await asyncio.create_subprocess_exec(*args, cwd=Path(__file__).resolve().parents[1],
                env=env, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.DEVNULL, limit=256 * 1024, **extra)
        except (OSError, NotImplementedError):
            raise DomainError("voice_worker_start_failed", 503) from None

    async def request(self, payload):
        try:
            await self.start()
            self.process.stdin.write((encode(payload) + "\n").encode("utf-8"))
            await self.process.stdin.drain()
            line = await self.process.stdout.readline()
            if not line:
                raise DomainError("voice_worker_exited", 502)
            result = json.loads(line)
            if not isinstance(result, dict) or result.get("ok") is not True:
                error = result.get("error") if isinstance(result, dict) else None
                raise DomainError(error if error in ERRORS else "voice_worker_protocol_error", 502)
            return result
        except (asyncio.CancelledError, DomainError):
            await self.close()
            raise
        except (OSError, ValueError, TypeError):
            await self.close()
            raise DomainError("voice_worker_protocol_error", 502) from None

    async def close(self):
        process, self.process = self.process, None
        if process is not None and process.returncode is None:
            try:
                if os.name == "nt":
                    killer = await asyncio.create_subprocess_exec("taskkill", "/PID", str(process.pid), "/T", "/F",
                        stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL,
                        creationflags=subprocess.CREATE_NO_WINDOW)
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


class VoiceService:
    def __init__(self, store, settings, backend=None):
        self.store, self.settings = store, settings
        self.backend = backend or VoiceProcess(settings)
        self.lock = asyncio.Lock()
        self.pending = 0
        self.pending_users = set()
        self.recent = {}

    @property
    def enabled(self):
        return self.settings.voice_provider != "disabled"

    @property
    def reference_enabled(self):
        return self.enabled and self.settings.voice_reference_enabled

    def capabilities(self):
        local = self.settings.voice_provider == "local"
        asr, tts = model_paths(self.settings)
        return {"enabled": self.enabled, "provider": self.settings.voice_provider,
                "mock": self.settings.voice_provider == "mock",
                "asr_model": ASR_MODEL if local else None,
                "tts_model": TTS_MODEL if local else None,
                "asr_weights_present": has_weights(asr, ASR_FILES) if local else None,
                "tts_weights_present": has_weights(tts, TTS_FILES) if local else None,
                "asr_device": self.settings.voice_asr_device, "tts_device": self.settings.voice_tts_device,
                "input_format": "16-bit PCM WAV, mono/stereo, 8000-48000 Hz",
                "output_format": "audio/wav", "max_input_bytes": MAX_AUDIO_BYTES,
                "max_input_seconds": MAX_INPUT_SECONDS, "max_speech_chars": MAX_SPEECH_CHARS,
                "voices": list(PRESETS), "voice_design_only": not self.reference_enabled,
                "reference_enabled": self.reference_enabled, "reference_consent_required": True,
                "min_reference_seconds": MIN_REFERENCE_SECONDS, "max_reference_seconds": MAX_REFERENCE_SECONDS,
                "max_reference_bytes": MAX_REFERENCE_BYTES}

    def persona_voice(self, user, persona_id):
        self.store.owned("personas", persona_id, user)
        rows = self.store.rows("SELECT voice,speed FROM persona_voices WHERE persona_id=? AND user_id=?", (persona_id, user))
        return rows[0] if rows else {"voice": "female", "speed": 1.0}

    def set_persona_voice(self, user, persona_id, data):
        self.store.owned("personas", persona_id, user)
        with self.store.connect(True) as db:
            db.execute("INSERT INTO persona_voices(persona_id,user_id,voice,speed) VALUES(?,?,?,?) ON CONFLICT(persona_id) DO UPDATE SET voice=excluded.voice,speed=excluded.speed",
                       (persona_id, user, data["voice"], data["speed"]))
        return self.persona_voice(user, persona_id)

    def reference_status(self, user, persona_id):
        self.store.owned("personas", persona_id, user)
        rows = self.store.rows("SELECT reference_text,duration_seconds,updated FROM persona_voice_references WHERE persona_id=? AND user_id=?",
                               (persona_id, user))
        if not rows:
            return {"has_reference": False, "active": False}
        return {"has_reference": True, "active": self.reference_enabled, **rows[0]}

    def clear_reference(self, user, persona_id):
        self.store.owned("personas", persona_id, user)
        with self.store.connect(True) as db:
            db.execute("DELETE FROM persona_voice_references WHERE persona_id=? AND user_id=?", (persona_id, user))
        return {"has_reference": False, "active": False}

    def bound_reference(self, user, persona_id):
        self.store.owned("personas", persona_id, user)
        if not self.reference_enabled:
            return None
        rows = self.store.rows("SELECT audio,reference_text FROM persona_voice_references WHERE persona_id=? AND user_id=?",
                               (persona_id, user))
        return rows[0] if rows else None

    def reference_payload(self, data):
        if not self.reference_enabled:
            raise DomainError("voice_reference_disabled", 503)
        if data["consent"] is not True:
            raise DomainError("voice_reference_consent_required", 422)
        try:
            raw = base64.b64decode(data["reference_audio"], validate=True)
        except (ValueError, binascii.Error):
            raise DomainError("voice_reference_invalid", 422) from None
        if not 0 < len(raw) <= MAX_REFERENCE_BYTES:
            raise DomainError("voice_reference_too_large", 413)
        duration = inspect_wave(raw)
        if not MIN_REFERENCE_SECONDS <= duration <= MAX_REFERENCE_SECONDS:
            raise DomainError("voice_reference_duration_invalid", 422)
        return {"audio": raw, "reference_text": data["reference_text"].strip(), "duration_seconds": duration}

    async def _reference_text(self, reference, path):
        text = reference["reference_text"]
        if not text:
            text, _ = await self._transcribe_file(path, "auto")
            if len(text) > MAX_SPEECH_CHARS:
                raise DomainError("voice_reference_text_too_long", 422)
        return text

    async def save_reference(self, user, persona_id, data):
        self.store.owned("personas", persona_id, user)
        reference = self.reference_payload(data)
        async with self.slot(user):
            if not reference["reference_text"]:
                with tempfile.TemporaryDirectory(prefix="voice-reference-") as directory:
                    path = Path(directory) / "reference.wav"
                    path.write_bytes(reference["audio"])
                    reference["reference_text"] = await self._reference_text(reference, path)
            with self.store.connect(True) as db:
                db.execute("""INSERT INTO persona_voice_references(persona_id,user_id,audio,reference_text,duration_seconds,updated)
                              VALUES(?,?,?,?,?,?) ON CONFLICT(persona_id) DO UPDATE SET
                              audio=excluded.audio,reference_text=excluded.reference_text,duration_seconds=excluded.duration_seconds,updated=excluded.updated""",
                           (persona_id, user, reference["audio"], reference["reference_text"], reference["duration_seconds"], time.time()))
        return self.reference_status(user, persona_id)

    @asynccontextmanager
    async def slot(self, user):
        if not self.enabled:
            raise DomainError("voice_disabled", 503)
        if self.pending >= self.settings.voice_queue_limit or user in self.pending_users:
            raise DomainError("voice_queue_limit", 429)
        now = time.monotonic()
        for key, times in list(self.recent.items()):
            while times and times[0] <= now - 60:
                times.popleft()
            if not times:
                self.recent.pop(key, None)
        recent = self.recent.setdefault(user, deque())
        if len(recent) >= self.settings.voice_requests_per_minute:
            raise DomainError("voice_rate_limit", 429)
        recent.append(now)
        self.pending += 1
        self.pending_users.add(user)
        try:
            async with self.lock:
                yield
        finally:
            self.pending -= 1
            self.pending_users.discard(user)

    async def call(self, payload):
        try:
            return await asyncio.wait_for(self.backend.request(payload), self.settings.voice_timeout)
        except TimeoutError:
            await self.backend.close()
            raise DomainError("voice_timeout", 504) from None

    async def _transcribe_file(self, path, language):
        result = await self.call({"op": "transcribe", "input": str(path), "language": language})
        text, detected = result.get("text"), result.get("language")
        if not isinstance(text, str) or not isinstance(detected, str) or len(text) > 16000 or not re.fullmatch("[a-z]{2,3}", detected):
            raise DomainError("voice_worker_protocol_error", 502)
        if not text.strip():
            raise DomainError("voice_no_speech", 422)
        return text.strip(), detected

    async def transcribe(self, user, raw, language):
        if language != "auto" and not re.fullmatch("[a-z]{2,3}", language):
            raise DomainError("invalid_voice_language", 422)
        duration = inspect_wave(raw)
        async with self.slot(user):
            with tempfile.TemporaryDirectory(prefix="voice-") as directory:
                path = Path(directory) / "input.wav"
                path.write_bytes(raw)
                text, detected = await self._transcribe_file(path, language)
        return {"text": text, "language": detected, "duration_seconds": duration,
                "mock": self.settings.voice_provider == "mock"}

    async def synthesize(self, user, text, voice, speed, *, reference=None):
        if reference is not None and not self.reference_enabled:
            raise DomainError("voice_reference_disabled", 503)
        async with self.slot(user):
            with tempfile.TemporaryDirectory(prefix="voice-") as directory:
                path = Path(directory) / "output.wav"
                payload = {"op": "synthesize", "text": text, "voice": voice, "speed": speed, "output": str(path)}
                if reference is not None:
                    ref_path = Path(directory) / "reference.wav"
                    ref_path.write_bytes(reference["audio"])
                    payload.update(reference_input=str(ref_path), reference_text=await self._reference_text(reference, ref_path))
                await self.call(payload)
                if not path.is_file() or path.stat().st_size > MAX_AUDIO_BYTES:
                    raise DomainError("voice_output_invalid", 502)
                result = path.read_bytes()
                inspect_wave(result, output=True)
                return result

    async def stop(self):
        await self.backend.close()
