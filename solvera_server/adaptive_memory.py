"""Scoped local recall, conditional extraction, event retention and interest groups."""
import asyncio
from collections import defaultdict
from datetime import date, datetime, timedelta
import hashlib
import json
from pathlib import Path
import re
import unicodedata
from typing import Literal
from zoneinfo import ZoneInfo

from pydantic import BaseModel, ConfigDict, Field, ValidationError
from solvera_memory.text import tokens, weighted_jaccard

from .memory_gate import GateMatch, MemoryGate, MODEL_NAME, knowledge_question, _QUESTION
from .storage import DomainError, encode
from .summary_memory import canonical_topic, scope_for, _SECRET


BEIJING = ZoneInfo("Asia/Shanghai")
DATED = ("event", "plan", "mood", "question")
INTEREST_BATCH = 3
RELATIVE = {"大前天": -3, "前天": -2, "昨天": -1, "昨晚": -1, "昨早": -1,
            "今天": 0, "今早": 0, "今晚": 0, "刚才": 0, "现在": 0,
            "明天": 1, "明早": 1, "明晚": 1, "后天": 2}
RELATIVE_RE = re.compile("|".join(RELATIVE))
ISO_DATE = re.compile(r"(?<!\d)\d{4}-\d{2}-\d{2}(?!\d)")
QUOTED = re.compile(r"《[^》]*》|「[^」]*」|『[^』]*』|“[^”]*”")
PLACE = re.compile(r"在\s*([^，。！？的\s]{1,24}?)\s*(?=打(?:篮球|羽毛球|网球|球)|跑步|散步|吃[了过饭]|看(?:电影|展)|上课)")
PREFERENCE = re.compile(r"(?:用户|我)(?:确实|真的|还)?(?:很|挺|比较|更)?(不太喜欢|不喜欢|喜欢)(.+)")
PREFERENCE_QUESTION = re.compile(r"(?:你|您)(?:是)?(?:还|也)?(?:比较|更|平时|很)?(喜不喜欢|喜欢)\s*([^。？！?!；\n]{1,120})[？?]")
SHORT = re.compile(r"(?:是的|不是|没错|对|不对|去过|没去过|吃过|没吃过|会|不会)(?:啊|呀|的)?")
HYPOTHETICAL = re.compile(r"如果|假如|假设|要是|设想|举例|例如|比如|小说里|角色扮演|新闻里|他说|她说")


class Fact(BaseModel):
    model_config = ConfigDict(strict=True, str_strip_whitespace=True, extra="forbid")
    kind: Literal["event", "plan", "mood", "question", "preference", "profile", "instruction"]
    topic: str = Field(min_length=1, max_length=24)
    summary: str = Field(min_length=1, max_length=240)
    event_date: str | None = Field(default=None, max_length=10)
    location: str | None = Field(default=None, max_length=80)
    evidence: str = Field(min_length=1, max_length=500)
    repeat_of: str | None = Field(default=None, max_length=100)
    scope: Literal["user", "persona", "project"] = "persona"


def date_value(value):
    try:
        return date.fromisoformat(value) if value else None
    except (TypeError, ValueError):
        return None


def normalize_date(value, evidence, today, kind):
    if kind not in DATED:
        return ""
    if kind == "question":
        # A question's date is when it was asked, not dates in its subject.
        prefix = re.split(r"问了|问过|提问", evidence, maxsplit=1)
        if len(prefix) != 2:
            return today.isoformat()
        evidence = prefix[0]
    text = QUOTED.sub("", evidence)
    explicit = set(ISO_DATE.findall(text))
    offsets = {RELATIVE[w] for w in RELATIVE_RE.findall(text)}
    day = None
    if len(explicit) == 1:
        day = date_value(explicit.pop())
    elif len(offsets) == 1:
        day = today + timedelta(days=offsets.pop())
    elif not explicit and not offsets:
        weekday = re.search(r"(?:(上|下|本|这)周|星期|周)([一二三四五六日天])", text)
        if weekday:
            index = "一二三四五六日".index(weekday[2].replace("天", "日"))
            delta = index - today.weekday()
            prefix = weekday[1]
            if prefix == "上":
                delta -= 7
            elif prefix == "下":
                delta += 7
            elif not prefix and kind == "plan" and delta < 0:
                delta += 7
            elif not prefix and kind != "plan" and delta > 0:
                delta -= 7
            day = today + timedelta(days=delta)
        elif re.search(r"\d{1,4}\s*(?:年|月|日|号)|上个月|本月|去年|今年", text):
            day = date_value(value)
    if day and (day >= today if kind == "plan" else day <= today):
        return day.isoformat()
    if kind in ("mood", "question") or (kind == "event" and re.match(r"(?:我)?刚(?:吃|喝|跑|练|下|到|结束|完成|买|看|打|上)", text)):
        return today.isoformat()
    return ""


def absolute_summary(summary, day):
    if not day:
        return summary
    parts = re.split(r"(《[^》]*》|「[^」]*」|『[^』]*』|“[^”]*”)", summary)
    for i in range(0, len(parts), 2):
        parts[i] = RELATIVE_RE.sub(day, parts[i])
    return " ".join("".join(parts).split())


def supported(evidence, prompt):
    if not evidence or evidence not in prompt or _SECRET.search(evidence) or HYPOTHETICAL.search(evidence):
        return False
    # A factual clause in a mixed fact/question message may be valid. Reject
    # hypothetical/quoted statements even when the extraction copied a substring.
    for sentence in re.split(r"[。！？!?；;\n]+", prompt):
        if evidence in sentence and not HYPOTHETICAL.search(sentence) and not sentence.lstrip().startswith(('“', '「', '『', '"')):
            return True
    # An exact short confirmation may include punctuation at the end.
    fragment = evidence.rstrip("。！？!?")
    return bool(fragment and fragment in prompt and not HYPOTHETICAL.search(prompt) and not prompt.lstrip().startswith(('“', '「', '『', '"')))


def valid_evidence(fact, prompt):
    if not supported(fact["evidence"], prompt):
        return False
    if fact["kind"] == "question":
        return bool(knowledge_question(prompt) or re.search(r"问了|问过|提问", fact["evidence"]))
    # The cited evidence should be the declarative part, not a question about
    # the user. A mixed message can cite its separate factual clause.
    evidence = fact["evidence"]
    return not bool(re.search(r"[？?]", evidence) or _QUESTION.search(evidence))


def audience(item):
    return (item["scope"], "" if item["scope"] == "user" else item["binding_id"],
            item.get("project_id", "") if item["scope"] == "project" else "")


def scoped_fact(fact, conversation):
    scope = scope_for(fact, conversation)
    if conversation.get("project_id") and conversation["purpose"] != "companion" and fact["kind"] in DATED:
        # Project discussions/questions should not become a public user profile.
        scope = "project"
    return scope


def preference_identity(summary, gate):
    if match := PREFERENCE.fullmatch(summary):
        subject = gate.confirmed_interest(summary) or re.sub(r"[\W_]+", "", unicodedata.normalize("NFKC", match[2]).casefold())
        return (subject, not match[1].startswith("不")) if subject else None
    return None


def preference_from_turn(prompt, recent):
    raw = prompt.strip().rstrip("。！!")
    if raw.endswith(("?", "？")) or HYPOTHETICAL.search(raw) or _SECRET.search(raw):
        return None
    text = re.sub(r"^(?:请记住|帮我记一下|帮我记住)[，,:：\s]*", "", raw)
    match = re.fullmatch(r"我(?:很|挺|比较|更)?(不太喜欢|不喜欢|喜欢)(.*)", text)
    if not match:
        return None
    verb, target = match.groups()
    target = target.strip(" 啊呀呢的了")
    if not target and recent and recent[-1]["role"] == "assistant" and recent[-1].get("status", "complete") == "complete":
        targets = {q[2].strip().rstrip("吗么呢不") for q in PREFERENCE_QUESTION.finditer(recent[-1]["content"])
                   if q[1] == "喜不喜欢" or q[2].rstrip().endswith(("吗", "么", "呢", "不"))}
        if len(targets) == 1:
            target = targets.pop()
    if not target or len(target) > 120 or re.search(r"什么|哪个|哪些|是谁|还是|[。？！!?；;，,\n]|^(?:他|她|它|那个|这个)$", target):
        return None
    return {"kind": "preference", "topic": "饮食" if target.startswith(("吃", "喝")) else "兴趣", "summary": "用户" + verb + target,
            "event_date": "", "location": "", "evidence": raw, "repeat_of": None, "scope": "user"}


def projection(item, now, retention):
    data = dict(item)
    data.pop("embedding", None)
    data.pop("embedding_model", None)
    data["saved_at"] = datetime.fromtimestamp(item["created_at"], BEIJING).isoformat(timespec="seconds")
    data["memory_type"] = "event" if item["kind"] in DATED else "attribute"
    if item["kind"] not in DATED:
        data.pop("last_mentioned", None)
        return data
    anchor = item["last_mentioned"]
    if item["kind"] == "plan" and (day := date_value(item["event_date"])):
        anchor = max(anchor, datetime.combine(day, datetime.min.time(), BEIJING).timestamp())
    factor = min(retention.max_multiplier, 1 + (item["mention_count"] - 1) * retention.mention_multiplier)
    age = (now.timestamp() - anchor) / 86400
    if age >= retention.forget_days * factor:
        return None
    stage = "full" if age < retention.detail_days * factor else "dated" if age < retention.dated_days * factor else "faded"
    data.update(memory_stage=stage, retention_multiplier=factor,
                detail_until=datetime.fromtimestamp(anchor + retention.detail_days * factor * 86400, BEIJING).isoformat(),
                dated_until=datetime.fromtimestamp(anchor + retention.dated_days * factor * 86400, BEIJING).isoformat(),
                forget_at=datetime.fromtimestamp(anchor + retention.forget_days * factor * 86400, BEIJING).isoformat())
    if stage == "full":
        return data
    # A faded record must not carry original full text, evidence or keywords in
    # any alternate field that the chat prompt or tool could expose.
    for key in ("evidence", "source_id", "source_message_id", "keywords", "created_at", "updated_at", "last_mentioned", "session_id"):
        data.pop(key, None)
    if stage == "faded":
        data["event_date"] = ""
        for key in ("saved_at", "detail_until", "dated_until", "forget_at"):
            data.pop(key, None)  # these precise timestamps could reconstruct the hidden day
    when = f"于 {data['event_date']} " if data["event_date"] else "曾"
    label = {"plan": "计划", "mood": "情绪记录", "question": "知识提问"}.get(item["kind"], "事件")
    data["summary"] = (f"用户{when}{'计划在' if item['kind'] == 'plan' else '在'}{item['location']}" if item["location"]
                       else f"用户{when}有一条与「{item['topic']}」有关的{label}")
    data["content"] = data["summary"]
    return data


def model_record(item):
    keys = ("id", "kind", "scope", "topic", "summary", "event_date", "location", "memory_type", "memory_stage", "inferred", "support_count")
    return {key: item[key] for key in keys if key in item} | {"content": item["summary"]}


class AdaptiveMemory:
    def __init__(self, memory, settings):
        self.memory, self.settings = memory, settings
        self.gate = MemoryGate(Path(__file__).with_name("memory_gate.json"),
                               settings.gate_cache_dir or settings.data_dir / ".cache" / "memory-embeddings",
                               use_bge=settings.gate_mode == "bge" and settings.provider != "mock", allow_download=settings.gate_allow_download)

    def policy(self):
        return {"mode": "bge" if self.gate.use_bge else "keyword", "model": MODEL_NAME, "allow_download": self.gate.allow_download,
                "retention": self.gate.retention().model_dump(), "interest_batch": INTEREST_BATCH}

    def library(self, conversation, now=None, *, include_disabled=False):
        now = now or datetime.now(BEIJING)
        retention = self.gate.retention()
        raw = self.memory.visible(conversation, retention=retention, now=now, include_disabled=include_disabled)
        limited = len(raw) > self.settings.memory_candidates
        records, groups, confirmed = [], defaultdict(list), set()
        for item in raw[:self.settings.memory_candidates]:
            view = projection(item, now, retention)
            if view is None:
                continue
            subject = self.gate.question_topic(item["summary"])
            if item["kind"] == "question" and subject != "知识提问":
                view["topic"] = subject
            if subject != "知识提问" and item["kind"] in ("question", "event", "preference"):
                view["interest_topic"] = subject
                if item["status"] == "active" and item["kind"] in ("question", "event"):
                    groups[(audience(item), subject)].append((item, view))
            if item["status"] == "active" and item["kind"] == "preference":
                if topic := self.gate.confirmed_interest(item["summary"]):
                    confirmed.add(topic)
            records.append(view)
        inferred = []
        for (scope_key, subject), entries in groups.items():
            sources, fingerprints, accepted = set(), set(), []
            for item, view in sorted(entries, key=lambda pair: (pair[0]["created_at"], pair[0]["id"])):
                fingerprint = (item["kind"], item["event_date"] if item["kind"] == "event" else "", self.gate.topic_fingerprint(item["summary"], subject))
                if item["source_message_id"] in sources or fingerprint in fingerprints:
                    continue
                sources.add(item["source_message_id"])
                fingerprints.add(fingerprint)
                accepted.append(item)
            batches, pending = divmod(len(accepted), INTEREST_BATCH)
            for _, view in entries:
                view["interest_progress"] = {"count": len(accepted), "pending": pending, "confirmed": subject in confirmed}
            if batches and subject not in confirmed:
                support = batches * INTEREST_BATCH
                identity = hashlib.sha256(encode([conversation["user_id"], scope_key, subject]).encode()).hexdigest()
                summary = f"用户可能对{subject}感兴趣（依据 {support} 条同主题记录）"
                inferred.append({"id": "interest:" + identity, "scope": scope_key[0], "topic": subject, "kind": "inferred_interest",
                                 "memory_type": "attribute", "summary": summary, "content": summary, "event_date": "", "location": "",
                                 "status": "active", "inferred": True, "support_count": support, "inference_count": batches,
                                 "interest_progress": {"count": len(accepted), "pending": pending, "confirmed": False}})
        return inferred + records, limited

    def recall(self, conversation, query, now, top_k=8):
        library, limited = self.library(conversation, now)
        words = set(tokens(query))
        food = bool(re.search(r"吃(?!透|亏|力)|喝|饭|口味|外卖|饮食|午餐|晚餐|菜", query))
        preference = bool(re.search(r"我[^，。！？?]{0,10}(?:喜欢|偏好|爱)[^，。！？?]{0,16}(?:什么|哪些|哪个|谁|来着)|我对(?:什么|哪些).{0,12}感兴趣", query))
        asked = bool(re.search(r"(?:问了|问过)[^，。！？?]{0,10}(?:什么|哪些|啥)", query))
        history_question = bool(re.search(r"(?:了什么|了啥|哪些事|吃的什么|喝的什么|做过什么|问过什么|哪些问题)", query))
        target = None
        if history_question:
            dates = set(ISO_DATE.findall(query))
            days = {RELATIVE[x] for x in RELATIVE_RE.findall(query)}
            target = (date_value(dates.pop()) if len(dates) == 1 else now.date() + timedelta(days=days.pop()) if len(days) == 1 else None)
        subject = self.gate.question_topic(query)
        scored = []
        for item in library:
            if _SECRET.search(item["summary"] + " " + item.get("location", "")):
                continue
            instruction = item["kind"] == "instruction"
            same_day = bool(target and item.get("event_date") == target.isoformat())
            food_match = food and not asked and item["topic"] == "饮食"
            preference_match = preference and item["kind"] in ("preference", "inferred_interest") and (not food or food_match)
            subject_match = subject != "知识提问" and subject in (item["topic"], item.get("interest_topic"))
            asked_match = asked and item["kind"] == "question"
            if target and not instruction and (not same_day or (food and not (food_match and item["kind"] == "event"))):
                continue
            if asked and not (instruction or asked_match):
                continue
            if preference and not (instruction or preference_match):
                continue
            overlap = weighted_jaccard(words, tokens(item["summary"] + " " + item["topic"]))
            if overlap < .18 and not (instruction or same_day or food_match or preference_match or asked_match or subject_match):
                continue
            score = overlap + .5 * food_match + .5 * same_day + .25 * instruction + .35 * preference_match + .4 * subject_match
            scored.append((score, item))
        scored.sort(key=lambda pair: pair[0], reverse=True)
        selected, ranking = [], []
        for score, item in scored:
            record = model_record(item)
            if len(selected) < min(8, top_k) and len(encode(selected + [record]).encode()) <= self.settings.memory_budget_bytes:
                selected.append(record)
                ranking.append({"id": item["id"], "score": round(score, 4)})
        return selected, ranking, limited

    async def prepare(self, conversation, prompt, recent, now, model, top_k):
        recent = recent[-6:]
        preference = preference_from_turn(prompt, recent)
        question = knowledge_question(prompt)
        if _SECRET.search(prompt):
            match, preference, question = GateMatch(False, "敏感内容跳过"), None, ""
        elif preference:
            match = GateMatch(True, "偏好确认", memory_type="attribute")
        elif SHORT.fullmatch(prompt.strip().rstrip("。！!")) and recent and recent[-1]["role"] == "assistant" and re.search(r"你[^？?]{1,100}[？?]", recent[-1]["content"]):
            match = GateMatch(True, "承接前文")
        elif question:
            match = GateMatch(False, "本地记录知识提问", memory_type="event")
        elif (not HYPOTHETICAL.search(prompt) and not re.search(r"[？?]|什么|哪里|怎么|如何", prompt)
              and re.match(r"^(?:我|我们|咱们)(?:今天|昨天|前天|刚才|今早|昨晚)?(?:吃了|喝了|去了|买了|跑了|完成了|做了|参加了).{1,160}$", prompt.strip().rstrip("。！!"))):
            match = GateMatch(True, "明确生活事件", memory_type="event")
        else:
            try:
                match = await asyncio.wait_for(asyncio.to_thread(self.gate.match, prompt, recent), self.settings.gate_timeout)
            except TimeoutError:
                match = self.gate.match(prompt, recent, use_bge=False)
                match = GateMatch(match.extract, "关键词回退", "本地 BGE 超时，使用关键词筛选。", match.positive, match.negative, match.transition, match.memory_type)
        selected, ranking, limited = ([], [], False) if match.transition else self.recall(conversation, prompt, now, top_k)
        plan = {"selected": selected, "facts": [], "ranking": ranking, "proposed_updates": [], "embedding_mode": "adaptive_local",
                "candidate_limit_reached": limited, "gate": match.method, "gate_extract": match.extract,
                "positive": match.positive, "negative": match.negative, "extraction_called": False,
                "candidate_count": 0, "gate_notice": match.notice, "ready_to_save": 0}
        if self.settings.extraction == "off":
            return plan
        facts = []
        if question:
            facts.append({"kind": "question", "topic": self.gate.question_topic(question), "summary": f"用户问过「{question}」", "event_date": now.date().isoformat(),
                          "evidence": prompt.strip()[:500], "location": "", "repeat_of": None, "scope": "user"})
        if match.extract:
            try:
                rules = Path(__file__).with_name("ADAPTIVE_MEMORY_RULES.md").read_text(encoding="utf-8-sig")
                instructions = rules + ('\n只输出 JSON 对象 {"new_memories":[{"kind":"event","topic":"饮食","summary":"用户吃了牛肉",'
                    '"event_date":null,"location":null,"evidence":"我今天吃了牛肉","repeat_of":null,"scope":"user"}]}。最多8条。'
                    'scope 必须为 user（通用事实偏好）、persona（与当前人格的经历）、project（项目事实）。repeat_of 只能是候选中的字符串ID。')
                payload = {"beijing_time": now.isoformat(), "user_message": prompt, "recent_messages": [], "candidates": [],
                           "suggested_memory_type": match.memory_type, "purpose": conversation["purpose"], "has_project": bool(conversation.get("project_id"))}
                available = min(self.settings.memory_budget_bytes, 20000, self.settings.max_context_bytes - len(instructions.encode()) - len(encode(payload).encode()) - 256)
                if available < 0:
                    raise DomainError("memory_plan_budget_exceeded")
                for entry in reversed(recent):
                    record = {"role": entry["role"], "content": entry["content"][-1500:], "timestamp": datetime.fromtimestamp(entry["created"], BEIJING).isoformat(), "status": entry.get("status", "complete")}
                    size = len(encode(record).encode()) + 2
                    if size <= available:
                        payload["recent_messages"].insert(0, record)
                        available -= size
                for entry in selected:
                    size = len(encode(entry).encode()) + 2
                    if size <= available:
                        payload["candidates"].append(entry)
                        available -= size
                plan["extraction_called"] = True
                result = await asyncio.wait_for(model.extract_adaptive(instructions, payload), self.settings.model_timeout)
                values = result.get("new_memories") if isinstance(result, dict) else None
                if not isinstance(values, list) or len(values) > 8:
                    raise DomainError("adaptive_extraction_invalid")
                plan["candidate_count"] = len(values)
                for value in values:
                    try:
                        facts.append(Fact.model_validate(value).model_dump())
                    except ValidationError:
                        continue
            except Exception:
                plan["notice"] = "adaptive_extraction_failed_local_recall_kept"
        if preference:
            # Resolve a bare confirmation from the adjacent question, never
            # retain an incomplete "用户喜欢" returned by the model.
            confirmations = {"我喜欢", "我不喜欢", "我很喜欢", "我挺喜欢", "我不太喜欢"}
            if preference["evidence"] in confirmations:
                facts = [value for value in facts if value["kind"] != "preference"]
                facts.append(preference)
            elif not any(value["kind"] == "preference" and PREFERENCE.fullmatch(value["summary"]) for value in facts):
                facts.append(preference)
        seen, validated = set(), []
        for fact in facts[:8]:
            if not valid_evidence(fact, prompt) or _SECRET.search(fact["summary"] + " " + (fact.get("location") or "")):
                continue
            # Question facts must be actual local knowledge questions or explicit reported questions.
            if fact["kind"] == "question" and not question and not re.search(r"问过|问了|提问", fact["evidence"]):
                continue
            fact["topic"] = self.gate.question_topic(fact["summary"]) if fact["kind"] == "question" else canonical_topic(fact["topic"], fact["summary"])
            fact["event_date"] = normalize_date(fact.get("event_date"), fact["evidence"], now.date(), fact["kind"])
            fact["summary"] = absolute_summary(fact["summary"], fact["event_date"]) if fact["kind"] != "question" else fact["summary"]
            value = fact.get("location") or ""
            fact["location"] = value if value and value in prompt and fact["kind"] in ("event", "plan") else ""
            if not fact["location"] and fact["kind"] in ("event", "plan") and (place := PLACE.search(fact["evidence"])):
                fact["location"] = place[1]
            fact["scope"] = scoped_fact(fact, conversation)
            fact["repeat_of"] = fact.get("repeat_of") if fact.get("repeat_of") in {x["id"] for x in selected if x["kind"] in DATED} else None
            key = tuple(fact[x] for x in ("scope", "kind", "topic", "summary", "event_date", "location"))
            if key not in seen:
                seen.add(key)
                validated.append(fact)
        plan["facts"] = validated
        plan["ready_to_save"] = len(validated)
        return plan

    def save(self, db, conversation, run, plan):
        source_id, user = run["user_message_id"], run["user_id"]
        source = db.execute("SELECT content,created,memory_blocked FROM messages WHERE id=? AND user_id=? AND role='user'", (source_id, user)).fetchone()
        if not source or source["memory_blocked"] or db.execute("SELECT 1 FROM blocked_sources WHERE source_id=?", (source_id,)).fetchone():
            raise DomainError("memory_source_blocked", 409)
        saved = reinforced = updated = 0
        changed_context = False
        selected_ids = {x["id"] for x in plan.get("selected", []) if x["kind"] in DATED}
        for fact in plan.get("facts", []):
            if not valid_evidence(fact, source["content"]) or _SECRET.search(fact["summary"] + " " + fact["location"]):
                raise DomainError("invalid_memory_evidence")
            scope = scoped_fact(fact, conversation)
            args = [user, scope]
            clause = "user_id=? AND scope=?"
            if scope != "user":
                clause += " AND binding_id=?"
                args.append(conversation["binding_id"])
            if scope == "project":
                clause += " AND project_id=?"
                args.append(conversation["project_id"])
            core = " AND json_extract(payload,'$.kind')=? AND json_extract(payload,'$.topic')=? AND COALESCE(json_extract(payload,'$.event_date'),'')=?"
            matches = db.execute("SELECT * FROM memories WHERE " + clause + core,
                                 (*args, fact["kind"], fact["topic"], fact["event_date"])).fetchall()
            existing = None
            for row in matches:
                old = json.loads(row["payload"])
                loc = old.get("location", "")
                if loc and fact["location"] and loc != fact["location"]:
                    continue
                exact = old.get("summary", old["content"]) == fact["summary"]
                repeat = (fact["kind"] in DATED and fact["event_date"] and fact.get("repeat_of") == row["id"] and row["id"] in selected_ids
                          and weighted_jaccard(tokens(old.get("summary", old["content"])), tokens(fact["summary"])) >= .5)
                if exact or repeat:
                    existing = row
                    break
            if existing:
                if existing["status"] == "active" and fact["kind"] in DATED and fact["event_date"] and existing["source_id"] != source_id:
                    changed = db.execute("INSERT OR IGNORE INTO memory_mentions VALUES(?,?,?,?)", (existing["id"], source_id, user, source["created"]))
                    reinforced += changed.rowcount
                if fact["kind"] != "preference" or existing["status"] not in ("active", "superseded"):
                    continue
                mid = existing["id"]
                if existing["status"] == "superseded":
                    # Reaffirming a superseded preference is a new user fact.
                    # Explicit deletion or disabling is never automatically undone.
                    value = json.loads(existing["payload"])
                    value.update(status="active", revision=existing["revision"]+1, source_id=source_id, evidence=fact["evidence"],
                                 session_id=conversation["id"], created_at=source["created"], updated_at=source["created"])
                    db.execute("UPDATE memories SET status='active',revision=revision+1,source_id=?,conversation_id=?,payload=?,created=? WHERE id=?",
                               (source_id, conversation["id"], encode(value), source["created"], mid))
                    updated += 1
                    changed_context = True
            else:
                item = self.memory.add(conversation, fact["summary"], scope, source_id=source_id, evidence=fact["evidence"], kind=fact["kind"],
                                       topic=fact["topic"], event_date=fact["event_date"], location=fact["location"], created_at=source["created"], db=db)
                saved += int(item["inserted"])
                if fact["kind"] != "preference" or item["status"] != "active":
                    continue
                mid = item["id"]
            if identity := preference_identity(fact["summary"], self.gate):
                for old in db.execute("SELECT id,payload FROM memories WHERE " + clause + " AND status='active' AND id!=? AND json_extract(payload,'$.kind')='preference'", (*args, mid)).fetchall():
                    old_value = json.loads(old["payload"])
                    previous = preference_identity(old_value.get("summary", old_value["content"]), self.gate)
                    if previous and previous[0] == identity[0] and previous[1] != identity[1]:
                        db.execute("UPDATE memories SET status='superseded',revision=revision+1 WHERE id=?", (old["id"],))
                        updated += 1
                        changed_context = True
        if changed_context:
            db.execute("INSERT INTO context_versions VALUES(?,1) ON CONFLICT(user_id) DO UPDATE SET revision=revision+1", (user,))
        return {"saved": saved, "reinforced": reinforced, "updated": updated}


def mock_extract(payload):
    """Offline fixture, not a trained semantic extractor."""
    from .summary_memory import _mock_candidates
    today = datetime.fromisoformat(payload["beijing_time"]).date()
    facts = _mock_candidates({**payload, "candidates": []}, today)
    text = payload["user_message"].strip().rstrip("。！!")
    if not _SECRET.search(text) and not HYPOTHETICAL.search(text) and not text.endswith(("?", "？")):
        # Explicit examples used to demonstrate the new record types.
        if re.search(r"(?:约好|约定|定好|计划|安排).{0,80}(?:明天|后天|周[一二三四五六日天]|打球|打篮球|见面|开会)|(?:明天|后天|周[一二三四五六日天]).{0,80}(?:约好|约定|定好|计划|安排)", text):
            facts = [{"kind": "plan", "topic": "运动" if "球" in text else "日程", "summary": text.replace("我", "用户", 1), "evidence": text, "event_date": None, "scope": "user"}]
        elif re.search(r"(?:今天|现在|刚才).{0,12}(?:烦|开心|难过|疲惫|焦虑)", text):
            facts = [{"kind": "mood", "topic": "情绪", "summary": text.replace("我", "用户", 1), "evidence": text, "event_date": None, "scope": "user"}]
        elif (place := PLACE.search(text)) and re.search(r"打了|打篮球|跑了|跑步|散步|看了|吃了|上课", text) and re.search(r"今天|昨天|前天|刚才|昨晚", text):
            facts = [{"kind": "event", "topic": "运动" if "球" in text or "跑" in text else "通用", "summary": text.replace("我", "用户", 1),
                      "evidence": text, "event_date": None, "scope": "user", "location": place[1]}]
    for fact in facts:
        fact.setdefault("location", None)
        fact.setdefault("repeat_of", None)
    return {"new_memories": facts}
