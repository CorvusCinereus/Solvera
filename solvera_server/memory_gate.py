"""Local write gate for the shared memory library."""
from dataclasses import dataclass
from functools import lru_cache
import hashlib
import json
from pathlib import Path
import re
from tempfile import NamedTemporaryFile
from threading import RLock
from typing import Literal
import unicodedata

from pydantic import BaseModel, Field, model_validator

from solvera_memory.text import tokens, weighted_jaccard


MODEL_NAME = "BAAI/bge-small-zh-v1.5"
DIMENSIONS = 512
MIN_SIMILARITY = 0.45
MIN_MARGIN = 0.015
_MODEL_LOCK = RLock()

_HYPOTHETICAL = ("如果", "假如", "假设", "要是", "设想")
_REQUEST = re.compile(
    r"^(?:请问|这次(?:只|请|回答)|(?:你)?(?:能不能|能否|能|可以|可不可以)(?:帮我|给我)"
    r"|(?:请)?帮我(?:解释|推荐|分析|看看|介绍|举例|查|改|写|翻译)|解释一下|举个例子|翻译"
    r"|(?:(?:请|麻烦|你|您|能不能|能否|可不可以|可以|能|给我|帮我|我想请|我想让|再)\s*){0,4}"
    r"(?:推荐|告诉我|列出|找出|说说|讲讲|(?:说|讲|介绍|列|找|举)(?:一下|一些|一点|点|[一两几][个家处种条道款位])))"
)
_QUOTED_EXAMPLE = re.compile(r'“[^”]*”|「[^」]*」|『[^』]*』|"[^"]*"')
_QUESTION = re.compile(r"什么|为啥|为什么|怎么|如何|哪里|哪些|哪种|哪家|哪一|第几|有几|是谁|多少|多久|多大|多远|多高|是不是|是否|[吗么]$")
_WORK_TITLE = re.compile(r"《([^《》]{2,24})》")
_KNOWLEDGE_REQUEST = re.compile(r"^(?:(?:请|帮我|给我|你能|能不能)\s*){0,3}(?:解释|讲解|介绍一下)")
_NON_KNOWLEDGE_REQUEST = re.compile(
    r"我|咱们|(?:还)?记得|推荐|附近|周围|这个|那段|上一条|这次|接着|继续"
    r"|(?:今天|昨天|前天|刚才|上次|那天).*?(?:了|过)(?:什么|啥|哪些)"
    r"|^(?:今天|明天|中午|晚上)?(?:吃|喝|做|玩|穿)(?:点)?(?:什么|啥)"
    r"|^(?:能|可以|能不能|可不可以|麻烦|请|再|你能)(?:给|再|先|把|发|说|用|写|改|翻译|列)"
    r"|(?:哪里|哪儿|哪家|哪个地方)[^。！？]{0,28}(?:餐厅|饭店|店|外卖|好吃|适合)"
    r"|\bsk-[a-z0-9_-]{12,}\b", re.IGNORECASE
)
_REPORTED_QUESTION = re.compile(
    r"^(?:我|用户)?(?:今天|昨晚|昨天|前天|刚才|今早)?(?:问了|问过)(?:你)?[：:\s]*"
    r"(?!什么|哪些|哪个|啥)[^，,；;\n]{4,180}$"
)
_REFERENCE = re.compile(r"(?:我)?(?:今天|昨天|刚才|平时)?(?:也一样|也这么做)(?:了)?")
_EMBEDDED_FACT = re.compile(
    r"我(?:最近|今天|昨晚|昨天|平时|一直|刚|已经)?"
    r"(?:吃了|喝了|买了|跑完|学了|在学|不吃|不喝|更喜欢|喜欢|住在)"
    r"(?!什么|哪些|多少|哪|啥|吗).+"
)
_ATTRIBUTE_RULE = re.compile(
    r"^(?:我(?:的)?(?:名字|生日|家|室友|同学|朋友|同事|父母|妈妈|爸爸|姐姐|弟弟|猫|狗|工作|专业)|"
    r"我(?:平时|一直|最近|现在|目前|从小|更|最|很)?(?:喜欢|不喜欢|讨厌|习惯|偏好|只喝|不吃|不喝|叫|来自|住在|是|在学|在做|改喝|开始学|爱好)|"
    r"(?:以后|今后|长期|每次)(?:都)?(?:请|希望|用|先)|我想(?:提高|练习|练|学会|完成|养成))"
)
_EVENT_RULE = re.compile(
    r"(?:我|我们|咱们|今天|昨天|前天|昨晚|今早|刚才|刚|午饭|晚饭|早饭|周[一二三四五六日天]|明天|后天|下周|包|手机|电脑).{0,70}"
    r"(?:吃了|喝了|买了|跑完|跑了|做了|去了|看了|下班|到家|到达|换了|送去|完成了|打了|打球|开了|学了|参加了|约好|约了|定好|安排好|有点烦|挺开心|难过|疲惫|焦虑|生气)"
)


class Example(BaseModel):
    text: str = Field(min_length=1)
    label: Literal["extract", "skip"]
    memory_type: Literal["attribute", "event"] | None = None
    attribute_type: Literal["personal_info", "personality", "hobby", "preference", "habit", "response_style"] | None = None


class EventRetention(BaseModel):
    detail_days: int = Field(default=7, gt=0)
    dated_days: int = Field(default=21, gt=0)
    forget_days: int = Field(default=45, gt=0)
    mention_multiplier: float = Field(default=0.5, ge=0, le=3)
    max_multiplier: float = Field(default=3.0, ge=1, le=30)

    @model_validator(mode="after")
    def ordered(self):
        if not self.detail_days < self.dated_days < self.forget_days:
            raise ValueError("事件保留阶段的天数必须依次递增。")
        return self


class GateConfig(BaseModel):
    skip_exact: tuple[str, ...]
    extract_prefixes: tuple[str, ...]
    examples: tuple[Example, ...]
    event_retention: EventRetention = Field(default_factory=EventRetention)
    question_topics: dict[str, tuple[str, ...]] = Field(default_factory=dict)


@dataclass(frozen=True)
class GateMatch:
    extract: bool
    method: str
    notice: str = ""
    positive: float | None = None
    negative: float | None = None
    transition: bool = False
    memory_type: Literal["attribute", "event"] | None = None


def _normalize(text):
    return unicodedata.normalize("NFKC", text).strip().rstrip("。.!?…").strip()


def _topic_text(text):
    return re.sub(r"[\s:：]", "", unicodedata.normalize("NFKC", text).casefold())


def _statement_text(prompt, transitions):
    statements = []
    for sentence in re.split(r"[。!?！？;；\n]+", prompt):
        clauses = [_normalize(clause) for clause in re.split(r"[，,]+", sentence)]
        clauses = [clause for clause in clauses if clause and clause not in transitions]
        if clauses and clauses[0].startswith(_HYPOTHETICAL):
            continue
        for clause in clauses:
            if _REQUEST.match(clause) or _QUESTION.search(clause):
                fact = _EMBEDDED_FACT.search(_QUOTED_EXAMPLE.sub("", clause))
                if fact:
                    statements.append(fact[0])
            else:
                statements.append(clause)
    return "，".join(statements)


def knowledge_question(prompt):
    text = _normalize(prompt)
    text = re.sub(r"^(?:我想(?:知道|问一下|了解)|请问)[：:,，\s]*", "", text, count=1)
    subject = _KNOWLEDGE_REQUEST.sub("", text, count=1).lstrip("：:,， ")
    if not 4 <= len(subject) <= 180 or subject.startswith(_HYPOTHETICAL) or _NON_KNOWLEDGE_REQUEST.search(subject):
        return ""
    if _REPORTED_QUESTION.fullmatch(text) or _QUOTED_EXAMPLE.search(text) or re.search(r"[。!？?；;\n]", text):
        return ""
    if not (_QUESTION.search(text) or _KNOWLEDGE_REQUEST.match(text)):
        return ""
    if _statement_text(text, ()) and not _KNOWLEDGE_REQUEST.match(text):
        return ""
    return text


@lru_cache(maxsize=4)
def _config(path, revision):
    return GateConfig.model_validate_json(path.read_text(encoding="utf-8-sig"))


@lru_cache(maxsize=2)
def _embedder(cache_dir, local_only=False):
    try:
        from fastembed import TextEmbedding
        return TextEmbedding(model_name=MODEL_NAME, cache_dir=str(cache_dir), threads=2, local_files_only=local_only)
    except Exception:
        return None


def _encode(texts, cache_dir, local_only=False):
    import numpy as np
    model = _embedder(cache_dir, local_only)
    if model is None:
        raise RuntimeError("Local embedding model is unavailable")
    matrix = np.asarray(list(model.embed(texts)), dtype=np.float32)
    if matrix.shape != (len(texts), DIMENSIONS) or not np.isfinite(matrix).all():
        raise ValueError("Invalid embedding shape or values")
    norms = np.linalg.norm(matrix, axis=1, keepdims=True)
    if (norms == 0).any():
        raise ValueError("Empty embedding")
    return matrix / norms


@lru_cache(maxsize=4)
def _references(texts, cache_dir, local_only=False):
    import numpy as np
    fingerprint = hashlib.sha256(json.dumps([MODEL_NAME, texts], ensure_ascii=False).encode()).hexdigest()
    cache_file = cache_dir / f"gate-{fingerprint}.npy"
    try:
        matrix = np.load(cache_file, allow_pickle=False)
        if matrix.shape == (len(texts), DIMENSIONS) and np.isfinite(matrix).all():
            return matrix
    except (OSError, ValueError, TypeError, EOFError):
        pass
    matrix = _encode(texts, cache_dir, local_only)
    temporary = None
    try:
        cache_dir.mkdir(parents=True, exist_ok=True)
        with NamedTemporaryFile(dir=cache_dir, suffix=".npy", delete=False) as stream:
            temporary = Path(stream.name)
            np.save(stream, matrix, allow_pickle=False)
        temporary.replace(cache_file)
    except OSError:
        pass
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    return matrix


def _best_score(scores, examples, label):
    return max((float(score) for score, example in zip(scores, examples) if example.label == label), default=0.0)


def _explicit_fallback(statement):
    """Conservative factual patterns for machines without the BGE model."""
    for clause in re.split(r"[，,。；;\n]+", statement):
        clause = clause.strip()
        if not clause or clause.startswith(_HYPOTHETICAL) or _REQUEST.match(clause) or _QUESTION.search(clause) or _QUOTED_EXAMPLE.search(clause):
            continue
        if _ATTRIBUTE_RULE.search(clause):
            return "attribute"
        if _EVENT_RULE.search(clause) or re.match(r"^(?:刚|昨天|今天|昨晚)?(?:跑完|买了|喝了|吃了|学完|打完|下班|约好|完成了|送去|换好了).+", clause):
            return "event"
    return None


class MemoryGate:
    def __init__(self, config_path, cache_dir=None, use_bge=True, allow_download=False):
        self.config_path = Path(config_path)
        self.cache_dir = Path(cache_dir) if cache_dir else self.config_path.parent / ".cache" / "memory-embeddings"
        self.use_bge = use_bge
        self.allow_download = allow_download

    def warm(self, local_only=False):
        config = self._read()
        with _MODEL_LOCK:
            _references(tuple(example.text for example in config.examples), self.cache_dir, local_only)
            _encode(("本地记忆筛选预热",), self.cache_dir, local_only)

    def _read(self):
        info = self.config_path.stat()
        return _config(self.config_path, (info.st_mtime_ns, info.st_size))

    def retention(self):
        try:
            return self._read().event_retention
        except (OSError, ValueError):
            return EventRetention()

    def _question_topics(self):
        try:
            return self._read().question_topics
        except (OSError, ValueError):
            return {}

    def question_topic(self, text):
        normalized = _topic_text(text)
        matches = {topic for topic, aliases in self._question_topics().items()
                   if any(_topic_text(alias) in normalized for alias in aliases if alias.strip())}
        if len(matches) == 1:
            return matches.pop()
        titles = set(_WORK_TITLE.findall(text))
        return f"《{titles.pop()}》" if not matches and len(titles) == 1 else "知识提问"

    def confirmed_interest(self, summary):
        text = _normalize(summary)
        target = re.fullmatch(r"(?:用户|我)(?:很|挺|比较)?(?:不太喜欢|不喜欢|喜欢|不爱看|爱看)(.+)", text)
        if not target:
            target = re.fullmatch(r"(?:用户|我)对(.+?)(?:不太|不|很|挺|比较)?感兴趣", text)
        if target:
            title = _topic_text(target[1]).strip("《》")
            for topic, aliases in self._question_topics().items():
                if title in {_topic_text(name).strip("《》") for name in (*aliases, topic)}:
                    return topic
            if _WORK_TITLE.fullmatch(target[1].strip()):
                return target[1].strip()
        return ""

    def topic_fingerprint(self, text, topic):
        normalized = _topic_text(text)
        names = (*self._question_topics().get(topic, ()), topic)
        aliases = sorted({_topic_text(name).strip("《》") for name in names} - {""}, key=len, reverse=True)
        canonical = re.sub("|".join(map(re.escape, aliases)), "主题", normalized)
        canonical = re.sub(r"^用户问过[「『“]?", "", canonical)
        return re.sub(r"[\W_]+", "", canonical)

    def match(self, prompt, recent=(), *, use_bge=None):
        try:
            config = self._read()
        except (OSError, ValueError):
            return GateMatch(False, "筛选配置", "无法读取 memory_gate.json，本轮跳过新摘要。")

        text = _normalize(prompt)
        if text in config.skip_exact:
            return GateMatch(False, "过渡语", transition=True)
        if text.startswith(config.extract_prefixes):
            return GateMatch(True, "明确要求记住")
        if _REPORTED_QUESTION.fullmatch(text):
            return GateMatch(True, "明确陈述提问经历", memory_type="event")
        for example in config.examples:
            if text == _normalize(example.text):
                return GateMatch(example.label == "extract", "例句原文", memory_type=example.memory_type)

        statement = _statement_text(prompt, config.skip_exact)
        if _REFERENCE.fullmatch(text):
            previous = next((item["content"] for item in reversed(recent[-2:]) if item["role"] == "user"), "")
            if previous:
                statement = _statement_text(previous, config.skip_exact)
        if not statement:
            return GateMatch(False, "纯提问或临时指令")

        examples = config.examples
        enabled = self.use_bge if use_bge is None else use_bge
        try:
            if not enabled:
                raise RuntimeError("BGE disabled")
            if not _MODEL_LOCK.acquire(blocking=False):
                raise RuntimeError("Local model busy")
            try:
                references = _references(tuple(example.text for example in examples), self.cache_dir, not self.allow_download)
                scores = references @ _encode((statement,), self.cache_dir, not self.allow_download)[0]
            finally:
                _MODEL_LOCK.release()
            positive = _best_score(scores, examples, "extract")
            negative = _best_score(scores, examples, "skip")
            extract = positive >= MIN_SIMILARITY and positive - negative >= MIN_MARGIN
            nearest = next((example for score, example in zip(scores, examples)
                            if extract and example.label == "extract" and float(score) == positive), None)
            return GateMatch(extract, "BGE 句向量", positive=positive, negative=negative,
                             memory_type=nearest.memory_type if nearest else None)
        except Exception:
            words = tokens(statement)
            scores = [weighted_jaccard(words, tokens(example.text)) for example in examples]
            positive = _best_score(scores, examples, "extract")
            negative = _best_score(scores, examples, "skip")
            explicit = _explicit_fallback(statement)
            return GateMatch(bool(explicit) or (positive >= 0.2 and positive - negative >= 0.02), "关键词回退" if enabled else "关键词模式",
                             "本地 BGE 暂不可用，本轮用规则和关键词判断。" if enabled else "",
                             positive=positive, negative=negative, memory_type=explicit)
