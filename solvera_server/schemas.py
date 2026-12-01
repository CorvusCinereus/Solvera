from typing import Literal
from pydantic import BaseModel, ConfigDict, Field
from .voice_worker import MAX_REFERENCE_B64, MAX_SPEECH_CHARS


class Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", str_strip_whitespace=True)


class PersonaCreate(Strict):
    name: str = Field(min_length=1, max_length=100)
    core: str = Field(min_length=1, max_length=8000)


class PersonaEdit(PersonaCreate):
    expected_revision: int = Field(ge=0)


class ProjectCreate(Strict):
    name: str = Field(min_length=1, max_length=200)


class ConversationCreate(Strict):
    persona_id: str
    purpose: Literal["companion", "coding", "work"] = "companion"
    project_id: str | None = None
    title: str = Field(default="新聊天", max_length=200)


class RunCreate(Strict):
    request_id: str = Field(min_length=1, max_length=100)
    text: str = Field(min_length=1, max_length=16000)
    context_mode: Literal["selective", "full"] = "selective"
    algorithm: Literal["adaptive", "summary", "hybrid", "keyword", "embedding"] = "adaptive"
    top_k: int = Field(default=8, ge=1, le=20)
    recent_turns: int | None = Field(default=None, ge=0, le=20)
    allowed_tools: list[Literal["calculator", "current_time", "memory_search", "delegate_coding", "generate_image"]] = Field(default_factory=lambda: ["calculator", "current_time", "memory_search"], max_length=5)
    device_id: str | None = None


class MemoryCreate(Strict):
    conversation_id: str
    content: str = Field(min_length=1, max_length=4000)
    scope: Literal["user", "persona", "project"] = "persona"
    keywords: list[str] | None = Field(default=None, max_length=30)
    pinned: bool = False
    emotional_valence: float = Field(default=0, ge=-1, le=1, allow_inf_nan=False)
    arousal: float = Field(default=0, ge=0, le=1, allow_inf_nan=False)
    unresolved: bool = False
    expires_in_seconds: int | None = Field(default=None, ge=1, le=31536000)
    kind: Literal["note", "event", "plan", "mood", "question", "preference", "profile", "instruction"] = "note"
    topic: str = Field(default="通用", min_length=1, max_length=24)
    event_date: str | None = Field(default=None, max_length=10)
    location: str = Field(default="", max_length=80)


class ImagePrompt(Strict):
    prompt: str = Field(min_length=1, max_length=4000)
    width: int = Field(default=1024, ge=256, le=1024, multiple_of=64, strict=True)
    height: int = Field(default=1024, ge=256, le=1024, multiple_of=64, strict=True)
    seed: int | None = Field(default=None, ge=0, le=4294967295, strict=True)


class ImageCreate(ImagePrompt):
    request_id: str = Field(min_length=1, max_length=100)


VoicePreset = Literal["female", "male", "female_low", "male_low", "female_high", "male_high"]


class PersonaVoice(Strict):
    voice: VoicePreset = "female"
    speed: float = Field(default=1.0, ge=0.75, le=1.5, allow_inf_nan=False)


class SpeechCreate(PersonaVoice):
    text: str = Field(min_length=1, max_length=MAX_SPEECH_CHARS)


class VoiceReferenceCreate(Strict):
    reference_audio: str = Field(min_length=1, max_length=MAX_REFERENCE_B64)
    reference_text: str = Field(default="", max_length=MAX_SPEECH_CHARS)
    consent: bool = Field(strict=True)


class VoiceImitate(VoiceReferenceCreate):
    text: str = Field(min_length=1, max_length=MAX_SPEECH_CHARS)
    speed: float = Field(default=1.0, ge=0.75, le=1.5, allow_inf_nan=False)


class Feedback(Strict):
    memory_id: str
    label: Literal["helpful", "irrelevant"]


class MemoryActive(Strict):
    active: bool


class DeviceCreate(Strict):
    name: str = Field(min_length=1, max_length=100)


class DeviceResult(Strict):
    claim_token: str
    success: bool
    result: str = Field(max_length=64000)
