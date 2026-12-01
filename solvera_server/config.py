from dataclasses import dataclass, field
import json
import os
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]


@dataclass(frozen=True)
class Settings:
    data_dir: Path = ROOT / "data"
    provider: str = "openai"
    base_url: str = "https://api.deepseek.com"
    model: str = "deepseek-v4-pro"
    api_key: str = field(default="", repr=False)
    extra_body: dict = field(default_factory=dict)
    embedding_base: str = ""
    embedding_model: str = ""
    embedding_key: str = field(default="", repr=False)
    extraction: str = "rules"
    gate_mode: str = "bge"
    gate_timeout: float = 20
    gate_allow_download: bool = False
    gate_cache_dir: Path | None = None
    image_provider: str = "disabled"
    image_cache_dir: Path | None = None
    image_model_path: Path | None = None
    image_python: Path | None = None
    image_allow_download: bool = False
    image_cpu_offload: bool = True
    image_device: str = "cuda"
    image_cpu_threads: int = 4
    image_dtype: str = "bf16"
    image_timeout: float = 300
    image_max_pending_per_user: int = 3
    image_queue_limit: int = 32
    image_requests_per_minute: int = 6
    voice_provider: str = "disabled"
    voice_asr_path: Path | None = None
    voice_tts_path: Path | None = None
    voice_python: Path | None = None
    voice_asr_device: str = "cpu"
    voice_tts_device: str = "cuda"
    voice_timeout: float = 180
    voice_queue_limit: int = 4
    voice_requests_per_minute: int = 12
    voice_reference_enabled: bool = False
    workers: int = 2
    run_timeout: float = 180
    model_timeout: float = 60
    max_steps: int = 6
    max_output_tokens: int = 4096
    max_context_bytes: int = 128000
    memory_budget_bytes: int = 20000
    memory_candidates: int = 1000
    requests_per_minute: int = 30
    max_pending_per_user: int = 10
    cors_origins: tuple = ()

    @classmethod
    def from_env(cls):
        from dotenv import load_dotenv
        load_dotenv(ROOT / ".env")
        path = Path(os.getenv("AGENT_DATA_DIR", "data")).expanduser()
        cache = os.getenv("MEMORY_GATE_CACHE_DIR", "").strip()
        cache_path = Path(cache).expanduser() if cache else None
        def optional_path(name):
            value = os.getenv(name, "").strip()
            if not value:
                return None
            result = Path(value).expanduser()
            return (result if result.is_absolute() else ROOT / result).resolve()
        return cls(data_dir=(path if path.is_absolute() else ROOT / path).resolve(),
            provider=os.getenv("MODEL_PROVIDER", "openai"), base_url=os.getenv("LLM_BASE_URL", "https://api.deepseek.com").rstrip("/"),
            model=os.getenv("LLM_MODEL", "deepseek-v4-pro"), api_key=os.getenv("LLM_API_KEY", ""),
            extra_body=json.loads(os.getenv("LLM_EXTRA_BODY", "{}")),
            embedding_base=os.getenv("EMBEDDING_BASE_URL", "").rstrip("/"), embedding_model=os.getenv("EMBEDDING_MODEL", ""),
            embedding_key=os.getenv("EMBEDDING_API_KEY", ""), extraction=os.getenv("MEMORY_EXTRACTION", "rules"),
            gate_mode=os.getenv("MEMORY_GATE_MODE", "bge"), gate_timeout=float(os.getenv("MEMORY_GATE_TIMEOUT_SECONDS", "20")),
            gate_allow_download=os.getenv("MEMORY_GATE_ALLOW_DOWNLOAD", "0").lower() in ("1", "true", "yes"),
            gate_cache_dir=(cache_path if cache_path.is_absolute() else ROOT / cache_path).resolve() if cache_path else None,
            image_provider=os.getenv("IMAGE_PROVIDER", "disabled"), image_cache_dir=optional_path("IMAGE_CACHE_DIR"),
            image_model_path=optional_path("IMAGE_MODEL_PATH"), image_python=optional_path("IMAGE_PYTHON_EXECUTABLE"),
            image_allow_download=os.getenv("IMAGE_ALLOW_DOWNLOAD", "0").lower() in ("1", "true", "yes"),
            image_cpu_offload=os.getenv("IMAGE_CPU_OFFLOAD", "1").lower() in ("1", "true", "yes"),
            image_device=os.getenv("IMAGE_DEVICE", "cuda"), image_cpu_threads=int(os.getenv("IMAGE_CPU_THREADS", "4")),
            image_dtype=os.getenv("IMAGE_DTYPE", "bf16"), image_timeout=float(os.getenv("IMAGE_TIMEOUT_SECONDS", "300")),
            image_max_pending_per_user=int(os.getenv("IMAGE_MAX_PENDING_PER_USER", "3")),
            image_queue_limit=int(os.getenv("IMAGE_QUEUE_LIMIT", "32")),
            image_requests_per_minute=int(os.getenv("IMAGE_REQUESTS_PER_MINUTE", "6")),
            voice_provider=os.getenv("VOICE_PROVIDER", "disabled"),
            voice_asr_path=optional_path("VOICE_ASR_MODEL_PATH"), voice_tts_path=optional_path("VOICE_TTS_MODEL_PATH"),
            voice_python=optional_path("VOICE_PYTHON_EXECUTABLE"), voice_asr_device=os.getenv("VOICE_ASR_DEVICE", "cpu"),
            voice_tts_device=os.getenv("VOICE_TTS_DEVICE", "cuda"), voice_timeout=float(os.getenv("VOICE_TIMEOUT_SECONDS", "180")),
            voice_queue_limit=int(os.getenv("VOICE_QUEUE_LIMIT", "4")), voice_requests_per_minute=int(os.getenv("VOICE_REQUESTS_PER_MINUTE", "12")),
            voice_reference_enabled=os.getenv("VOICE_REFERENCE_ENABLED", "0").lower() in ("1", "true", "yes"),
            workers=int(os.getenv("MAX_WORKERS", "2")), run_timeout=float(os.getenv("RUN_TIMEOUT_SECONDS", "180")),
            model_timeout=float(os.getenv("MODEL_TIMEOUT_SECONDS", "60")), max_steps=int(os.getenv("MAX_MODEL_STEPS", "6")),
            max_output_tokens=int(os.getenv("MAX_OUTPUT_TOKENS", "4096")), max_context_bytes=int(os.getenv("MAX_CONTEXT_BYTES", "128000")),
            memory_budget_bytes=int(os.getenv("MEMORY_BUDGET_BYTES", "20000")), memory_candidates=int(os.getenv("MAX_MEMORY_CANDIDATES", "1000")),
            requests_per_minute=int(os.getenv("USER_REQUESTS_PER_MINUTE", "30")), max_pending_per_user=int(os.getenv("MAX_PENDING_PER_USER", "10")),
            cors_origins=tuple(x.strip() for x in os.getenv("CORS_ORIGINS", "").split(",") if x.strip()))

    def validate(self):
        if self.provider not in ("openai", "mock") or self.extraction not in ("rules", "model", "off") or self.gate_mode not in ("bge", "keyword"):
            raise ValueError("Invalid provider or memory extraction mode")
        if self.image_provider not in ("disabled", "mock", "flux") or self.image_dtype not in ("bf16", "fp16", "fp32") or self.image_device not in ("cpu", "cuda"):
            raise ValueError("Invalid image provider, device or dtype")
        if self.image_provider == "flux" and self.image_device == "cpu" and self.image_dtype == "fp16":
            raise ValueError("CPU image generation requires fp32 or bf16")
        if not 1 <= self.image_cpu_threads <= 128:
            raise ValueError("IMAGE_CPU_THREADS must be from 1 to 128")
        if self.image_python and not self.image_python.is_file():
            raise ValueError("IMAGE_PYTHON_EXECUTABLE must be an existing executable file")
        if self.voice_provider not in ("disabled", "mock", "local") or self.voice_asr_device not in ("cpu", "cuda") or self.voice_tts_device not in ("cpu", "cuda"):
            raise ValueError("Invalid voice provider or device")
        if self.voice_python and not self.voice_python.is_file():
            raise ValueError("VOICE_PYTHON_EXECUTABLE must be an existing executable file")
        for value in (self.workers, self.run_timeout, self.model_timeout, self.gate_timeout, self.max_steps, self.max_output_tokens,
                      self.max_context_bytes, self.memory_budget_bytes, self.memory_candidates, self.requests_per_minute, self.max_pending_per_user,
                      self.image_timeout, self.image_max_pending_per_user, self.image_queue_limit, self.image_requests_per_minute,
                      self.voice_timeout, self.voice_queue_limit, self.voice_requests_per_minute):
            if not 0 < value < 10_000_000:
                raise ValueError("Invalid positive server limit")
        if not isinstance(self.extra_body, dict) or set(self.extra_body) & {"messages", "model", "stream", "tools", "tool_choice", "max_tokens"}:
            raise ValueError("LLM_EXTRA_BODY may not override runtime control fields")
        for value in (self.base_url, self.embedding_base):
            if value:
                url = urlsplit(value)
                if url.scheme not in ("http", "https") or not url.hostname or url.username or url.password or url.query or url.fragment:
                    raise ValueError("Invalid configured model endpoint")


class DataLock:
    """One service process per data directory; multiple async workers live inside it."""
    def __init__(self, root):
        root.mkdir(parents=True, exist_ok=True)
        self.path = root / ".server.lock"
        self.handle = None

    def acquire(self):
        self.handle = self.path.open("a+b")
        if self.path.stat().st_size == 0:
            self.handle.write(b"0")
            self.handle.flush()
        self.handle.seek(0)
        try:
            if os.name == "nt":
                import msvcrt
                msvcrt.locking(self.handle.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(self.handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            self.handle.close()
            self.handle = None
            raise RuntimeError("This data directory is already served; use one Uvicorn process") from None

    def close(self):
        if self.handle:
            self.handle.close()
            self.handle = None
