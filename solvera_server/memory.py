import hashlib
import json
import re
import time
from datetime import date, datetime
from zoneinfo import ZoneInfo

from solvera_memory import process
from solvera_memory.text import keywords
from .storage import DomainError, encode, uid


class MemoryService:
    def __init__(self, store, settings, embedding=None):
        self.store, self.settings, self.embedding = store, settings, embedding

    def context(self, conversation):
        return {"user_id": conversation["user_id"], "persona_id": conversation["persona_id"], "binding_id": conversation["binding_id"],
                "session_id": conversation["id"], "project_id": conversation["project_id"] or "", "purpose": conversation["purpose"], "now": time.time()}

    def visible(self, conversation, limit=None, include_disabled=False, retention=None, now=None):
        statuses = "('active','disabled')" if include_disabled else "('active')"
        timestamp = time.time() if now is None else now.timestamp()
        source, prefix, tail, tail_args = "memories", (), "", ()
        order = "created DESC,id"
        if retention is not None:
            # Only surviving, same-owner source messages contribute reinforcement.
            source = """(SELECT m.*,1+COALESCE(p.n,0) AS mention_count,
                MAX(COALESCE(raw.created,m.created),COALESCE(p.latest,0)) AS last_mentioned
                FROM memories m LEFT JOIN messages raw ON raw.id=m.source_id AND raw.user_id=m.user_id
                LEFT JOIN (SELECT mm.memory_id,COUNT(*) AS n,MAX(mm.mentioned_at) AS latest
                  FROM memory_mentions mm JOIN messages msg ON msg.id=mm.source_message_id AND msg.user_id=mm.user_id
                  JOIN conversations c ON c.id=msg.conversation_id AND c.user_id=mm.user_id
                  WHERE mm.user_id=? AND msg.memory_blocked=0 AND c.deleted=0 GROUP BY mm.memory_id) p ON p.memory_id=m.id) memories"""
            prefix = (conversation["user_id"],)
            tail = """ AND (COALESCE(json_extract(payload,'$.kind'),'note') NOT IN ('event','plan','mood','question') OR
                ? - MAX(last_mentioned, CASE WHEN json_extract(payload,'$.kind')='plan'
                    THEN COALESCE(unixepoch(json_extract(payload,'$.event_date') || ' 00:00:00+08:00'),last_mentioned)
                    ELSE last_mentioned END) < 86400 * ? * MIN(?,1+(mention_count-1)*?))"""
            tail_args = (timestamp, retention.forget_days, retention.max_multiplier, retention.mention_multiplier)
            order = "last_mentioned DESC,created DESC,id"
        rows = self.store.rows(f"SELECT * FROM {source} WHERE user_id=? AND status IN {statuses} AND (json_extract(payload,'$.expires_at') IS NULL OR json_extract(payload,'$.expires_at')>?) AND (scope='user' OR (scope='persona' AND binding_id=?) OR (scope='project' AND ?!='companion' AND project_id=? AND EXISTS (SELECT 1 FROM json_each(memories.payload,'$.allowed_persona_ids') WHERE value=?))){tail} ORDER BY {order} LIMIT ?",
                               (*prefix, conversation["user_id"], timestamp, conversation["binding_id"], conversation["purpose"], conversation["project_id"], conversation["persona_id"], *tail_args, limit or self.settings.memory_candidates + 1))
        result = []
        for row in rows:
            scope = row["scope"]
            if scope == "persona" and row["binding_id"] != conversation["binding_id"]:
                continue
            data = json.loads(row["payload"])
            if data.get("expires_at") is not None and data["expires_at"] <= timestamp:
                continue
            if scope == "project" and (conversation["purpose"] == "companion" or not conversation["project_id"] or row["project_id"] != conversation["project_id"] or conversation["persona_id"] not in data.get("allowed_persona_ids", [])):
                continue
            # Columns are authoritative, including deletion and optimistic revision.
            data.update(status=row["status"], revision=row["revision"], user_id=row["user_id"])
            data.setdefault("kind", "note")
            data.setdefault("topic", "通用")
            data.setdefault("summary", data["content"])
            data.setdefault("event_date", "")
            data.setdefault("location", "")
            data["source_message_id"] = row["source_id"]
            if retention is not None:
                data.update(mention_count=row["mention_count"], last_mentioned=row["last_mentioned"], created_at=row["created"])
            result.append(data)
        return result

    def vocabulary(self, conversation):
        rows = self.store.rows("SELECT payload FROM vocab WHERE binding_id=? AND user_id=?", (conversation["binding_id"], conversation["user_id"]))
        return json.loads(rows[0]["payload"]) if rows else {"user_id": conversation["user_id"], "binding_id": conversation["binding_id"], "weights": {}, "revision": 0}

    def add(self, conversation, content, scope="persona", source_id=None, evidence="", terms=None, pinned=False, db=None,
            emotional_valence=0, arousal=0, unresolved=False, expires_in_seconds=None, kind="note", topic="通用", event_date=None,
            location="", created_at=None):
        if scope == "project" and not conversation["project_id"]:
            raise DomainError("project_required")
        if kind not in ("note", "event", "plan", "mood", "question", "preference", "profile", "instruction") or not 1 <= len(topic) <= 24:
            raise DomainError("invalid_memory_kind_or_topic")
        if kind != "note" and len(content) > 240:
            raise DomainError("summary_too_long")
        if not isinstance(location, str) or len(location) > 80 or (location and kind not in ("event", "plan")):
            raise DomainError("invalid_memory_location")
        origin = time.time() if created_at is None else created_at
        day = event_date or ""
        today = datetime.fromtimestamp(origin, ZoneInfo("Asia/Shanghai")).date()
        if day:
            try:
                actual = date.fromisoformat(day)
                if kind not in ("event", "plan", "mood", "question") or actual.isoformat() != day or (actual < today if kind == "plan" else actual > today):
                    raise ValueError()
            except (TypeError, ValueError):
                raise DomainError("invalid_event_date") from None
        source_id = source_id or "manual:" + uid()
        if kind == "note":
            mid = hashlib.sha256((conversation["user_id"] + source_id + scope + content).encode()).hexdigest()
        else:
            # Typed summaries are deduplicated across chats, but not across owners
            # or relationship/project boundaries. Deleted summaries stay tombstoned.
            audience = [] if scope == "user" else [conversation["binding_id"]]
            if scope == "project":
                audience.append(conversation["project_id"])
            key = [conversation["user_id"], scope, audience, kind, topic, content, day]
            if location:
                key.append(location)
            mid = hashlib.sha256(encode(key).encode()).hexdigest()
        now = time.time()
        data = {"id": mid, **self.context(conversation), "content": content, "scope": scope, "created_at": origin, "updated_at": max(origin, now),
                "keywords": terms or keywords(content), "weight": 0.5, "status": "active", "revision": 0,
                "pinned": pinned, "source_id": source_id, "evidence": evidence, "allowed_persona_ids": [conversation["persona_id"]],
                "kind": kind, "topic": topic, "summary": content, "event_date": day, "location": location}
        data.pop("now", None)
        data.update(emotional_valence=emotional_valence, arousal=arousal, unresolved=unresolved)
        if expires_in_seconds:
            data["expires_at"] = now + expires_in_seconds
        def write(conn):
            if conn.execute("SELECT 1 FROM blocked_sources WHERE source_id=?", (source_id,)).fetchone():
                return None, False
            if not conn.execute("SELECT 1 FROM conversations WHERE id=? AND user_id=? AND deleted=0", (conversation["id"], conversation["user_id"])).fetchone():
                return None, False
            inserted = conn.execute("INSERT OR IGNORE INTO memories VALUES(?,?,?,?,?,?,?,'active',0,?,?)",
                         (mid, conversation["user_id"], conversation["id"], source_id, scope, conversation["binding_id"], conversation["project_id"], encode(data), origin))
            existing = conn.execute("SELECT payload,status,revision FROM memories WHERE id=? AND user_id=?", (mid, conversation["user_id"])).fetchone()
            return dict(json.loads(existing["payload"]), status=existing["status"], revision=existing["revision"]), bool(inserted.rowcount)
        if db is not None:
            result, inserted = write(db)
        else:
            with self.store.connect(True) as conn:
                result, inserted = write(conn)
        if result is None:
            raise DomainError("memory_source_blocked", 409)
        return dict(result, inserted=inserted)

    def save_summary_facts(self, db, conversation, run, facts):
        source = db.execute("SELECT content,memory_blocked FROM messages WHERE id=? AND user_id=? AND role='user'", (run["user_message_id"], run["user_id"])).fetchone()
        if not source or source["memory_blocked"] or db.execute("SELECT 1 FROM blocked_sources WHERE source_id=?", (run["user_message_id"],)).fetchone():
            raise DomainError("memory_source_blocked", 409)
        count = 0
        for fact in facts:
            if not fact["evidence"] or fact["evidence"] not in source["content"]:
                raise DomainError("invalid_memory_evidence")
            item = self.add(conversation, fact["summary"], fact["scope"], source_id=run["user_message_id"], evidence=fact["evidence"],
                            kind=fact["kind"], topic=fact["topic"], event_date=fact["event_date"], db=db)
            count += int(item["inserted"])
        return count

    def delete(self, user, mid):
        memory = self.store.owned("memories", mid, user)
        with self.store.connect(True) as db:
            db.execute("INSERT INTO context_versions VALUES(?,1) ON CONFLICT(user_id) DO UPDATE SET revision=revision+1", (user,))
            sources = {memory["source_id"]} | {row[0] for row in db.execute("SELECT source_message_id FROM memory_mentions WHERE memory_id=? AND user_id=?", (mid, user))}
            for source_id in sources:
                db.execute("UPDATE memories SET status='deleted',revision=revision+1 WHERE user_id=? AND source_id=?", (user, source_id))
                db.execute("INSERT OR IGNORE INTO blocked_sources VALUES(?,?)", (source_id, user))
                source = db.execute("SELECT run_id FROM messages WHERE id=? AND user_id=?", (source_id, user)).fetchone()
                if source:
                    db.execute("UPDATE messages SET memory_blocked=1 WHERE run_id=? AND user_id=?", (source[0], user))
                db.execute("UPDATE memory_jobs SET status='cancelled' WHERE source_id=? AND user_id=?", (source_id, user))

    def set_active(self, user, mid, active):
        self.store.owned("memories", mid, user)
        with self.store.connect(True) as db:
            row = db.execute("SELECT * FROM memories WHERE id=? AND user_id=?", (mid, user)).fetchone()
            if row["status"] not in ("active", "disabled"):
                raise DomainError("memory_deleted", 409)
            status = "active" if active else "disabled"
            if row["status"] != status:
                db.execute("UPDATE memories SET status=?,revision=revision+1 WHERE id=? AND user_id=?", (status, mid, user))
                db.execute("INSERT INTO context_versions VALUES(?,1) ON CONFLICT(user_id) DO UPDATE SET revision=revision+1", (user,))
            return {"id": mid, "active": active, "status": status}

    async def rank(self, conversation, text, request_id, config):
        memories = self.visible(conversation)
        limited = len(memories) > self.settings.memory_candidates
        memories = memories[:self.settings.memory_candidates]
        query = {"text": text}
        if config.get("mode") == "embedding" and self.embedding is None:
            raise DomainError("embedding_not_configured")
        use_embedding = self.embedding is not None and config.get("mode") != "keyword"
        if use_embedding:
            query.update(embedding=(await self.embedding.embed([text]))[0], embedding_model=self.embedding.signature)
            missing = [m for m in memories if m.get("embedding_model") != self.embedding.signature or not m.get("embedding")]
            for offset in range(0, len(missing), 32):
                batch = missing[offset:offset + 32]
                vectors = await self.embedding.embed([m["content"] for m in batch])
                with self.store.connect(True) as db:
                    for memory, vector in zip(batch, vectors):
                        memory.update(embedding=vector, embedding_model=self.embedding.signature)
                        new_revision = memory["revision"] + 1
                        changed = db.execute("UPDATE memories SET payload=?,revision=? WHERE id=? AND user_id=? AND revision=? AND status='active'",
                            (encode(dict(memory, revision=new_revision)), new_revision, memory["id"], conversation["user_id"], memory["revision"]))
                        if changed.rowcount:
                            memory["revision"] = new_revision
            current = {m["id"]: m for m in self.visible(conversation)}
            memories = [current[m["id"]] for m in memories if m["id"] in current]
        result = process({"version": 1, "request_id": request_id, "operation": "rank", "context": self.context(conversation),
                          "query": query, "memories": memories, "vocabulary": self.vocabulary(conversation), "config": config})["result"]
        result.update(candidate_limit_reached=limited, embedding_mode="external" if use_embedding else "keyword" if config.get("mode") == "keyword" else "lexical_fallback")
        return result

    def feedback(self, user, rid, mid, label):
        run = self.store.owned("runs", rid, user)
        if run["status"] != "completed":
            raise DomainError("run_not_completed", 409)
        diagnostics = json.loads(run["diagnostics"])
        if json.loads(run["input"]).get("algorithm") in ("summary", "adaptive"):
            raise DomainError("feedback_only_for_weighted_retrieval")
        if diagnostics.get("context_mode") != "selective" or mid not in {m["id"] for m in diagnostics.get("memory", {}).get("selected", [])}:
            raise DomainError("memory_not_used_by_run")
        conversation = self.store.owned("conversations", run["conversation_id"], user)
        with self.store.connect(True) as db:
            if db.execute("SELECT 1 FROM feedback WHERE run_id=? AND memory_id=?", (rid, mid)).fetchone():
                return {"already_recorded": True}
            row = db.execute("SELECT payload FROM vocab WHERE binding_id=? AND user_id=?", (conversation["binding_id"], user)).fetchone()
            vocabulary = json.loads(row[0]) if row else {"user_id": user, "binding_id": conversation["binding_id"], "weights": {}, "revision": 0}
            memory = db.execute("SELECT * FROM memories WHERE id=? AND user_id=? AND status='active'", (mid, user)).fetchone()
            if not memory:
                raise DomainError("memory_not_available", 409)
            value = json.loads(memory["payload"])
            value.update(revision=memory["revision"], status=memory["status"])
            result = process({"version": 1, "request_id": f"feedback:{rid}:{mid}", "operation": "feedback", "context": self.context(conversation),
                "query": {"text": json.loads(run["input"])["text"]}, "memories": [value], "vocabulary": vocabulary,
                "feedback": [{"memory_id": mid, "label": label}]})["result"]
            new = result["proposed_vocabulary"]
            db.execute("INSERT INTO vocab VALUES(?,?,?,?) ON CONFLICT(binding_id) DO UPDATE SET payload=excluded.payload,revision=excluded.revision",
                       (conversation["binding_id"], user, new["revision"], encode(new)))
            db.execute("INSERT INTO feedback VALUES(?,?,?)", (rid, mid, label))
            return {"changed_terms": result["changed_terms"]}

    @staticmethod
    def candidates(text, conversation):
        result = []
        for sentence in re.split(r"[。！!\n]+", text):
            sentence = sentence.strip()
            if not sentence or any(x in sentence for x in ("?", "？", "如果", "假设", "假如", "小说", "角色扮演", '"', "“", "他说", "她说")):
                continue
            explicit = re.match(r"^(?:请)?记住[：:,，\s]*(.+)", sentence)
            general = re.match(r"^(?:我(?:最|更)?喜欢|我习惯|我偏好|以后请|我叫|我的名字是)", sentence)
            if explicit or general:
                content = explicit.group(1).strip() if explicit else sentence
                scope = "user" if general or re.match(r"^我(?:最|更)?喜欢", content) else "persona"
                result.append({"content": content, "scope": scope, "evidence": sentence})
        return result[:8]

    @staticmethod
    def constrain_scope(candidate, conversation):
        text = candidate["evidence"]
        scope = candidate["scope"]
        if any(x in text for x in ("我们", "咱们", "只有你", "只和你", "你叫我")):
            scope = "persona"
        if conversation["project_id"] and (scope != "user" or any(x in text for x in ("项目", "这个仓库", "当前仓库"))):
            scope = "project"
        if scope == "project" and not conversation["project_id"]:
            scope = "persona"
        return scope

    def claim_job(self):
        with self.store.connect(True) as db:
            row = db.execute("SELECT * FROM memory_jobs WHERE status='queued' ORDER BY created LIMIT 1").fetchone()
            if row:
                db.execute("UPDATE memory_jobs SET status='running',attempts=attempts+1 WHERE id=?", (row["id"],))
                return dict(row)

    async def execute_job(self, job, model):
        try:
            conversation = self.store.owned("conversations", job["conversation_id"], job["user_id"])
            if job["method"] in ("summary", "adaptive"):
                # Retry only a failed durable save, never repeat a paid memory plan.
                run = self.store.owned("runs", job["run_id"], job["user_id"])
                diagnostics = json.loads(run["diagnostics"])
                with self.store.connect(True) as db:
                    current = db.execute("SELECT status FROM memory_jobs WHERE id=?", (job["id"],)).fetchone()
                    if current[0] != "running":
                        return
                    if job["method"] == "adaptive":
                        diagnostics["memory"].update(self.adaptive.save(db, conversation, run, diagnostics["memory"]))
                    else:
                        diagnostics["memory"]["saved"] = self.save_summary_facts(db, conversation, run, diagnostics["memory"].get("facts", []))
                    diagnostics["memory"].pop("save_error", None)
                    db.execute("UPDATE runs SET diagnostics=? WHERE id=?", (encode(diagnostics), run["id"]))
                    db.execute("UPDATE memory_jobs SET status='completed',error='' WHERE id=?", (job["id"],))
                return
            source = self.store.rows("SELECT * FROM messages WHERE id=? AND user_id=? AND memory_blocked=0", (job["source_id"], job["user_id"]))
            if not source or job["method"] == "off":
                candidates = []
            elif job["method"] == "model":
                candidates = await model.extract(source[0]["content"])
            else:
                candidates = self.candidates(source[0]["content"], conversation)
            if not isinstance(candidates, list) or len(candidates) > 8:
                raise DomainError("invalid_memory_extraction")
            for candidate in candidates:
                if not isinstance(candidate, dict) or not isinstance(candidate.get("content"), str) or not 1 <= len(candidate["content"].strip()) <= 4000 or candidate.get("scope") not in ("user", "persona", "project"):
                    raise DomainError("invalid_memory_extraction")
                if not isinstance(candidate.get("evidence"), str) or not candidate["evidence"].strip() or candidate["evidence"] not in source[0]["content"]:
                    raise DomainError("invalid_memory_evidence")
            with self.store.connect(True) as db:
                current = db.execute("SELECT status FROM memory_jobs WHERE id=?", (job["id"],)).fetchone()
                if current[0] != "running":
                    return
                for candidate in candidates:
                    self.add(conversation, candidate["content"].strip(), self.constrain_scope(candidate, conversation), job["source_id"], candidate["evidence"], db=db)
                db.execute("UPDATE memory_jobs SET status='completed',error='' WHERE id=?", (job["id"],))
        except DomainError as exc:
            with self.store.connect(True) as db:
                db.execute("UPDATE memory_jobs SET status='failed',error=? WHERE id=? AND status='running'", (exc.code, job["id"]))
