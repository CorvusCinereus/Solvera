"""One-pass structured memory planning, adapted from the standalone chat's GlobalMemory.

Planning is read-only. The runtime commits validated new facts separately, after
the reply has completed. Candidate and scope authorization are server-side.
"""
from datetime import date, datetime, timedelta
import re
from pathlib import Path
from typing import Literal
from zoneinfo import ZoneInfo

from pydantic import BaseModel, ConfigDict, Field, ValidationError

from solvera_memory.text import tokens, weighted_jaccard

from .storage import DomainError, encode


KINDS = {"event", "preference", "profile", "instruction", "note"}
FOOD = ("饮食", "吃", "喝", "午餐", "早餐", "晚餐", "饭", "口味", "菜", "外卖", "牛肉", "鸡肉", "咖啡", "奶茶", "食物")
TOPIC_TERMS = {
    "饮食": FOOD + ("美食", "餐食", "口粮", "口味偏好", "食谱", "餐饮"),
    "出行": ("出行", "旅行", "交通", "旅游", "车站", "坐车", "地铁", "航班", "散步"),
    "运动": ("运动", "锻炼", "健身", "跑步", "游泳", "打球"),
    "健康": ("健康", "身体", "看病", "睡眠", "病", "过敏"),
    "工作学习": ("工作", "学习", "编程", "代码", "开发", "项目", "coding", "python", "课程", "考试", "研究", "论文"),
    "兴趣": ("兴趣", "爱好", "音乐", "看书", "游戏", "电影", "绘画", "阅读"),
    "个人信息": ("个人信息", "名字", "姓名", "昵称", "身份", "生日"),
    "回答要求": ("回答要求", "回答格式", "回复格式", "回答风格", "语气", "回答结构", "回复风格"),
}
PRIVATE_MARKERS = ("我们", "咱们", "只有你", "只和你", "你叫我", "你陪我", "你和我", "与你约定", "只对你")
PROJECT_MARKERS = ("项目", "仓库", "代码库", "当前工程", "本工程", "当前系统", "项目需求")
RELATIVE_DAYS = {"今天": 0, "昨天": 1, "前天": 2}
_HYPOTHETICAL = re.compile(r"[？?]|(?:假设|假如|如果|举例|比如|例如|小说|角色扮演|他说|她说)")
_SECRET = re.compile(
    r"(?:api[\s_\-]*key|access[\s_\-]*key|private[\s_\-]*key|secret[\s_\-]*key|"
    r"\bbearer\s+[\w.\-]{8,}|\bsk-[A-Za-z0-9_-]{8,}|授权令牌|访问令牌|令牌|token|"
    r"password|密码|口令|凭据|密钥|验证码|私钥)", re.I)


class Fact(BaseModel):
    model_config = ConfigDict(strict=True, str_strip_whitespace=True, extra="forbid")
    kind: Literal["event", "preference", "profile", "instruction"]
    topic: str = Field(min_length=1, max_length=24)
    summary: str = Field(min_length=1, max_length=240)
    event_date: str | None = Field(default=None, max_length=10)
    evidence: str = Field(min_length=1, max_length=500)
    scope: Literal["user", "persona", "project"] = "persona"


class Selection(BaseModel):
    model_config = ConfigDict(strict=True, extra="forbid")
    selected_ids: list[str] = Field(max_length=8)
    new_memories: list[Fact] = Field(max_length=8)


def canonical_topic(topic, summary=""):
    value = topic.strip()
    if value in TOPIC_TERMS:
        return value
    for name, terms in TOPIC_TERMS.items():
        if any(term.lower() in value.lower() for term in terms):
            return name
    if value and value != "通用":
        return value[:24]
    for name, terms in TOPIC_TERMS.items():
        if any(term.lower() in summary.lower() for term in terms):
            return name
    return "通用"


def event_date(value, evidence, today):
    """Normalize relative and explicit date claims against the actual Beijing day."""
    relative = set(re.findall(r"今天|昨天|前天", evidence))
    if len(relative) == 1:
        return (today - timedelta(days=RELATIVE_DAYS[relative.pop()])).isoformat()
    if len(relative) > 1:
        return ""  # ambiguous relative claims must be split into individual facts
    # An explicit ISO date in user evidence is authoritative, even if the
    # provider returned a different date or omitted it.
    explicit = set(re.findall(r"(?<!\d)\d{4}-\d{2}-\d{2}(?!\d)", evidence))
    if len(explicit) == 1:
        try:
            day = date.fromisoformat(explicit.pop())
            return day.isoformat() if day <= today else ""
        except ValueError:
            return ""
    if len(explicit) > 1:
        return ""
    for marker, days in (("今早", 0), ("昨晚", 1), ("昨夜", 1)):
        if marker in evidence:
            return (today - timedelta(days=days)).isoformat()
    if value:
        try:
            day = date.fromisoformat(value)
            if day <= today and day.isoformat() == value:
                # The model may resolve a Chinese textual calendar date, but it
                # must not invent one for an undated event.
                if re.search(r"\d{1,4}\s*(?:年|月|日|号|[-/])|上周|本周|星期|周[一二三四五六日天]|上个月|今年|去年|刚才|方才|今早|昨晚|昨夜", evidence):
                    return value
        except ValueError:
            pass
    return ""


def scope_for(fact, conversation):
    text = fact["evidence"] + " " + fact["summary"]
    project = bool(conversation.get("project_id")) and conversation.get("purpose") != "companion"
    if any(word in text for word in PROJECT_MARKERS):
        return "project" if project else "persona"
    if any(word in text for word in PRIVATE_MARKERS):
        return "project" if project else "persona"
    if fact["scope"] == "project":
        return "project" if project else "persona"
    if project and (fact["scope"] != "user" or (fact["topic"] == "工作学习" and fact["kind"] == "event")):
        return "project"
    return fact["scope"]


def memory_candidate(memory):
    """Adapt legacy content-only records without claiming a historical date."""
    summary = memory.get("summary") or memory.get("content") or ""
    kind = memory.get("kind", "note")
    return {"id": memory["id"], "kind": kind if kind in KINDS else "note",
            "topic": canonical_topic(memory.get("topic", "通用"), summary),
            "summary": summary, "event_date": memory.get("event_date") or "", "scope": memory["scope"]}


def candidates_for(query, memories):
    """Same shortlisting structure as the source project: relevant + fresh events + recent."""
    words = set(tokens(query))
    food_query = any(word in query for word in FOOD)
    items = [item for memory in memories if not _SECRET.search((item := memory_candidate(memory))["summary"])]

    def score(memory):
        overlap = weighted_jaccard(words, tokens(memory["summary"] + " " + memory["topic"]))
        return overlap + 0.5 * (food_query and memory["topic"] == "饮食") + 0.25 * (memory["kind"] == "instruction")

    relevant = sorted(items, key=score, reverse=True)[:32]
    recent = [item for item in items if item["kind"] == "event"][:12] + items[:16]
    return list({item["id"]: item for item in relevant + recent}.values())


def grounded(evidence, prompt):
    """Evidence must occur in a non-question, non-hypothetical source sentence."""
    if evidence not in prompt or _HYPOTHETICAL.search(evidence):
        return False
    # Keep terminating punctuation so a substring of a question cannot be
    # presented as a declarative fact.
    return any(evidence in sentence and not _HYPOTHETICAL.search(sentence)
               for sentence in re.findall(r"[^。！？!?；;\n]+[。！？!?；;\n]?", prompt))


class SummaryMemory:
    def __init__(self, memory, settings):
        self.memory, self.settings = memory, settings

    async def prepare(self, conversation, prompt, recent, now: datetime, model, top_k):
        if now.tzinfo is None:
            raise ValueError("SummaryMemory requires an aware datetime")
        beijing = now.astimezone(ZoneInfo("Asia/Shanghai"))
        try:
            rules = Path(__file__).with_name("MEMORY_RULES.md").read_text(encoding="utf-8-sig")
        except (OSError, UnicodeError):
            raise DomainError("memory_rules_unavailable", 500) from None
        instructions = rules + (
            "\n\n只输出一个 JSON 对象。selected_ids 最多 8 个，只能为候选中的字符串 id。"
            "new_memories 最多 8 条。日期可以是 null 或 YYYY-MM-DD；摘要不能超过 240 字，"
            "主题不能超过 24 字，原话不能超过 500 字。请严格遵守以下结构："
            '\n{"selected_ids":[],"new_memories":[{"kind":"event","topic":"饮食",'
            '"summary":"用户吃了牛肉","event_date":null,"evidence":"我今天吃了牛肉","scope":"user"}]}')
        visible = self.memory.visible(conversation)
        limited = len(visible) > self.settings.memory_candidates
        visible = visible[:self.settings.memory_candidates]
        shortlist = candidates_for(prompt, visible)
        payload = {"beijing_time": beijing.isoformat(), "user_message": prompt,
                   "recent_messages": recent[-2:], "candidates": [],
                   "purpose": conversation["purpose"], "has_project": bool(conversation.get("project_id"))}
        base = len(instructions.encode("utf-8")) + len(encode(payload).encode("utf-8"))
        available = min(20_000, self.settings.memory_budget_bytes, self.settings.max_context_bytes - base - 256)
        if available < 0:
            raise DomainError("memory_plan_budget_exceeded")
        included = payload["candidates"]
        for item in shortlist:
            size = len(encode(item).encode("utf-8")) + 2
            if size <= available:
                included.append(item)
                available -= size
            else:
                limited = True
        try:
            result = Selection.model_validate(await model.plan_memory(instructions, payload))
        except (ValidationError, ValueError, TypeError, AttributeError):
            raise DomainError("memory_plan_invalid", 502) from None

        # Ignore unauthorized/non-candidate IDs; never trust records returned by the provider.
        # Re-filter after awaiting the model so deleted or expired memories cannot be injected.
        current = {m["id"] for m in self.memory.visible(conversation)}
        allowed = {item["id"]: item for item in included if item["id"] in current}
        selected = [dict(allowed[mid], content=allowed[mid]["summary"])
                    for mid in dict.fromkeys(result.selected_ids) if mid in allowed]
        # A dated historical question must never inject unrelated dated events.
        wanted_date = requested_event_date(prompt, beijing.date())
        if wanted_date:
            selected = [m for m in selected if m["kind"] == "instruction" or
                        (m["kind"] == "event" and m["event_date"] == wanted_date and m["topic"] == "饮食")]
        selected = selected[:min(8, top_k)]

        facts, seen = [], set()
        for value in result.new_memories:
            fact = value.model_dump()
            evidence = fact["evidence"]
            if not grounded(evidence, prompt) or _SECRET.search(evidence + " " + fact["summary"]):
                continue
            fact["topic"] = canonical_topic(fact["topic"], fact["summary"])
            fact["event_date"] = event_date(fact["event_date"], evidence, beijing.date()) if fact["kind"] == "event" else ""
            fact["scope"] = scope_for(fact, conversation)
            key = tuple(fact[name] for name in ("scope", "kind", "topic", "summary", "event_date"))
            if key not in seen:
                seen.add(key)
                facts.append(fact)
        return {"selected": selected, "facts": facts, "proposed_updates": [], "ranking": [],
                "embedding_mode": "summary_model", "candidate_limit_reached": limited}


def requested_event_date(prompt, today):
    """Narrowly identify questions about a dated food event, not meal suggestions."""
    if any(word in prompt for word in FOOD) and re.search(r"吃了什么|喝了什么|吃的什么|喝的什么|吃过什么|(?:午|晚|早)餐是什么|吃了啥|喝了啥", prompt):
        relative = set(re.findall(r"今天|昨天|前天", prompt))
        if len(relative) == 1:
            return (today - timedelta(days=RELATIVE_DAYS[relative.pop()])).isoformat()
    return None


def _mock_candidates(payload, today):
    """Deterministic, limited demonstration of the protocol; not semantic ML."""
    facts = []
    for sentence in re.split(r"[。！!；;\n]+", payload["user_message"]):
        evidence = sentence.strip()
        if not evidence or _HYPOTHETICAL.search(evidence) or _SECRET.search(evidence):
            continue
        text = re.sub(r"^(?:请)?记住[：:,，\s]*", "", evidence)
        if not text or len(evidence) > 500:
            continue
        kind = None
        if re.match(r"^(?:以后(?:都)?请|以后(?:都)?用|今后|始终|一直(?:用|保持)|每次(?:回答|回复))", text):
            kind = "instruction"
        elif re.match(r"^(?:我(?:最|更|很)?喜欢|我(?:不喜欢|习惯|偏好|讨厌|爱喝|爱吃))", text):
            kind = "preference"
        elif re.match(r"^(?:我叫|我的名字是|我的生日|我来自|我住在)", text):
            kind = "profile"
        elif re.match(r"^(?:我|我们|咱们)?(?:今天|昨天|前天|今早|昨晚|早上|中午|晚上)?(?:我|我们|咱们)?(?:吃了|喝了|去了|跑了|看了|坐了|买了|完成了|回来|参加了|做了|学了)", text):
            kind = "event"
        elif text != evidence:
            kind = "instruction" if any(x in text for x in ("回答", "回复", "称呼", "记得")) else "profile"
        if not kind:
            continue
        summary = re.sub(r"^我", "用户", text, count=1) if text.startswith("我") and not text.startswith("我们") else text
        if kind == "event":
            summary = re.sub(r"今天|昨天|前天", "", summary)
            if not summary.startswith("用户") and not any(x in summary for x in ("我们", "咱们")):
                summary = "用户" + summary
        topic = "回答要求" if kind == "instruction" else "个人信息" if kind == "profile" else canonical_topic("通用", summary)
        claimed = event_date(None, evidence, today) if kind == "event" else None
        fact = {"kind": kind, "topic": topic, "summary": summary[:240], "event_date": claimed or None,
                "evidence": evidence, "scope": "user"}
        project = payload.get("has_project", False) and payload.get("purpose") != "companion"
        scope_context = {"purpose": payload.get("purpose", "companion"), "project_id": "project" if project else None}
        fact["scope"] = scope_for(fact, scope_context)
        match = lambda candidate: all((candidate.get(key) or "") == (fact.get(key) or "") for key in ("kind", "topic", "summary", "event_date", "scope"))
        if not any(match(candidate) for candidate in payload["candidates"]) and not any(match(previous) for previous in facts):
            facts.append(fact)
    return facts[:8]


def mock_plan(payload):
    today = datetime.fromisoformat(payload["beijing_time"]).date()
    prompt = payload["user_message"]
    target = requested_event_date(prompt, today)
    query_words = tokens(prompt)
    food_query = any(word in prompt for word in FOOD)

    def score(item):
        if target:
            return 2.0 if item["kind"] == "event" and item["topic"] == "饮食" and item.get("event_date") == target else 0.0
        overlap = weighted_jaccard(query_words, tokens(item["summary"] + " " + item["topic"]))
        return overlap + 0.5 * (food_query and item["topic"] == "饮食") + 0.25 * (item["kind"] == "instruction")

    ranked = sorted(payload["candidates"], key=score, reverse=True)
    return {"selected_ids": [item["id"] for item in ranked if score(item) > 0][:8],
            "new_memories": _mock_candidates(payload, today)}
