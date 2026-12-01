from contextlib import contextmanager
import hashlib
import json
import secrets
import sqlite3
import time
import uuid


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def uid():
    return uuid.uuid4().hex


def token_hash(token):
    return hashlib.sha256(token.encode()).hexdigest()


class DomainError(Exception):
    def __init__(self, code, status=400):
        self.code, self.status = code, status
        super().__init__(code)


class Store:
    def __init__(self, path):
        self.path = path
        path.parent.mkdir(parents=True, exist_ok=True)
        with self.connect() as db:
            db.executescript('''
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS users(id TEXT PRIMARY KEY,name TEXT UNIQUE NOT NULL,created REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS tokens(id TEXT PRIMARY KEY,user_id TEXT NOT NULL REFERENCES users(id),hash TEXT UNIQUE NOT NULL,revoked INTEGER NOT NULL DEFAULT 0,created REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS personas(id TEXT PRIMARY KEY,user_id TEXT NOT NULL REFERENCES users(id),name TEXT NOT NULL,core TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS persona_voices(persona_id TEXT PRIMARY KEY REFERENCES personas(id),user_id TEXT NOT NULL REFERENCES users(id),voice TEXT NOT NULL,speed REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS persona_voice_references(
                persona_id TEXT PRIMARY KEY REFERENCES personas(id),user_id TEXT NOT NULL REFERENCES users(id),
                audio BLOB NOT NULL,reference_text TEXT NOT NULL,duration_seconds REAL NOT NULL,updated REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS projects(id TEXT PRIMARY KEY,user_id TEXT NOT NULL REFERENCES users(id),name TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS bindings(id TEXT PRIMARY KEY,user_id TEXT NOT NULL,persona_id TEXT NOT NULL REFERENCES personas(id),completed_runs INTEGER NOT NULL DEFAULT 0,UNIQUE(user_id,persona_id));
            CREATE TABLE IF NOT EXISTS conversations(id TEXT PRIMARY KEY,user_id TEXT NOT NULL REFERENCES users(id),persona_id TEXT NOT NULL REFERENCES personas(id),binding_id TEXT NOT NULL REFERENCES bindings(id),project_id TEXT,purpose TEXT NOT NULL,title TEXT NOT NULL,created REAL NOT NULL,deleted INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS messages(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE NOT NULL,conversation_id TEXT NOT NULL REFERENCES conversations(id),user_id TEXT NOT NULL,run_id TEXT NOT NULL,role TEXT NOT NULL,content TEXT NOT NULL,status TEXT NOT NULL,created REAL NOT NULL,memory_blocked INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS runs(id TEXT PRIMARY KEY,user_id TEXT NOT NULL,conversation_id TEXT NOT NULL REFERENCES conversations(id),request_key TEXT NOT NULL,fingerprint TEXT NOT NULL,input TEXT NOT NULL,status TEXT NOT NULL,created REAL NOT NULL,updated REAL NOT NULL,user_message_id TEXT NOT NULL,assistant_message_id TEXT NOT NULL,error TEXT NOT NULL DEFAULT '',diagnostics TEXT NOT NULL DEFAULT '{}',response_model TEXT NOT NULL DEFAULT '',usage TEXT NOT NULL DEFAULT '{}',UNIQUE(user_id,request_key));
            CREATE UNIQUE INDEX IF NOT EXISTS one_active_run ON runs(conversation_id) WHERE status IN ('queued','running');
            CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT,run_id TEXT NOT NULL REFERENCES runs(id),kind TEXT NOT NULL,payload TEXT NOT NULL,created REAL NOT NULL);
            CREATE INDEX IF NOT EXISTS event_run ON events(run_id,seq);
            CREATE TABLE IF NOT EXISTS memories(id TEXT PRIMARY KEY,user_id TEXT NOT NULL,conversation_id TEXT NOT NULL,source_id TEXT NOT NULL,scope TEXT NOT NULL,binding_id TEXT NOT NULL,project_id TEXT,status TEXT NOT NULL,revision INTEGER NOT NULL,payload TEXT NOT NULL,created REAL NOT NULL,UNIQUE(user_id,source_id,id));
            CREATE INDEX IF NOT EXISTS memory_owner ON memories(user_id,status);
            CREATE TABLE IF NOT EXISTS memory_mentions(memory_id TEXT NOT NULL REFERENCES memories(id),source_message_id TEXT NOT NULL REFERENCES messages(id),user_id TEXT NOT NULL,mentioned_at REAL NOT NULL,PRIMARY KEY(memory_id,source_message_id));
            CREATE INDEX IF NOT EXISTS mention_owner ON memory_mentions(user_id,memory_id);
            CREATE VIEW IF NOT EXISTS global_memories AS
                SELECT id,user_id,conversation_id,source_id AS source_message_id,scope,binding_id,project_id,
                       COALESCE(json_extract(payload,'$.kind'),'note') AS kind,
                       COALESCE(json_extract(payload,'$.topic'),'通用') AS topic,
                       COALESCE(json_extract(payload,'$.summary'),json_extract(payload,'$.content')) AS summary,
                       COALESCE(json_extract(payload,'$.event_date'),'') AS event_date,
                       COALESCE(json_extract(payload,'$.evidence'),'') AS evidence,
                       COALESCE(json_extract(payload,'$.location'),'') AS location,created,
                       CASE WHEN status='active' THEN 1 ELSE 0 END AS active,status
                FROM memories;
            CREATE TABLE IF NOT EXISTS vocab(binding_id TEXT PRIMARY KEY,user_id TEXT NOT NULL,revision INTEGER NOT NULL,payload TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS memory_jobs(id TEXT PRIMARY KEY,user_id TEXT NOT NULL,run_id TEXT UNIQUE NOT NULL,source_id TEXT UNIQUE NOT NULL,conversation_id TEXT NOT NULL,method TEXT NOT NULL,status TEXT NOT NULL,attempts INTEGER NOT NULL DEFAULT 0,error TEXT NOT NULL DEFAULT '',created REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS blocked_sources(source_id TEXT PRIMARY KEY,user_id TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS context_versions(user_id TEXT PRIMARY KEY,revision INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS feedback(run_id TEXT NOT NULL,memory_id TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(run_id,memory_id));
            CREATE TABLE IF NOT EXISTS devices(id TEXT PRIMARY KEY,user_id TEXT NOT NULL,name TEXT NOT NULL,hash TEXT UNIQUE NOT NULL,created REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS device_tasks(id TEXT PRIMARY KEY,user_id TEXT NOT NULL,device_id TEXT NOT NULL REFERENCES devices(id),run_id TEXT NOT NULL REFERENCES runs(id),call_id TEXT NOT NULL,status TEXT NOT NULL,prompt TEXT NOT NULL,claim_hash TEXT,lease_until REAL,result TEXT NOT NULL DEFAULT '',created REAL NOT NULL,UNIQUE(run_id,call_id));
            CREATE TABLE IF NOT EXISTS image_jobs(
                id TEXT PRIMARY KEY,user_id TEXT NOT NULL REFERENCES users(id),conversation_id TEXT NOT NULL REFERENCES conversations(id),
                run_id TEXT REFERENCES runs(id),request_key TEXT NOT NULL,fingerprint TEXT NOT NULL,provider TEXT NOT NULL,model TEXT NOT NULL,
                prompt TEXT NOT NULL,width INTEGER NOT NULL,height INTEGER NOT NULL,seed INTEGER NOT NULL,
                status TEXT NOT NULL,created REAL NOT NULL,updated REAL NOT NULL,started REAL,finished REAL,error TEXT NOT NULL DEFAULT '',
                output_bytes INTEGER NOT NULL DEFAULT 0,generation_seconds REAL,UNIQUE(user_id,request_key));
            CREATE INDEX IF NOT EXISTS image_queue ON image_jobs(status,created);
            CREATE INDEX IF NOT EXISTS image_owner ON image_jobs(user_id,conversation_id,created);
            ''')
            # Upgrade only the server's older read-only projection. Never
            # rebuild the underlying memory table or overwrite a local database.
            existing = db.execute("SELECT type,sql FROM sqlite_master WHERE name='global_memories'").fetchone()
            if existing and existing["type"] == "view" and "location" not in {row[1] for row in db.execute("PRAGMA table_info(global_memories)")}:
                definition = existing["sql"].replace("AS evidence,created,", "AS evidence,COALESCE(json_extract(payload,'$.location'),'') AS location,created,")
                if definition != existing["sql"]:
                    db.execute("BEGIN IMMEDIATE")
                    db.execute("DROP VIEW global_memories")
                    db.execute(definition)

    @contextmanager
    def connect(self, write=False):
        db = sqlite3.connect(self.path, timeout=10)
        db.row_factory = sqlite3.Row
        db.execute("PRAGMA foreign_keys=ON")
        try:
            if write:
                db.execute("BEGIN IMMEDIATE")
            with db:
                yield db
        finally:
            db.close()

    def rows(self, sql, args=()):
        with self.connect() as db:
            return [dict(row) for row in db.execute(sql, args)]

    def owned(self, table, item_id, user):
        if table not in {"personas", "projects", "conversations", "runs", "memories", "devices", "memory_jobs"}:
            raise ValueError("Invalid internal table")
        rows = self.rows(f"SELECT * FROM {table} WHERE id=? AND user_id=?", (item_id, user))
        if not rows or (table == "conversations" and rows[0]["deleted"]):
            raise DomainError("not_found", 404)
        return rows[0]

    def create_user(self, name):
        token, token_id = secrets.token_urlsafe(32), uid()
        with self.connect(True) as db:
            existing = db.execute("SELECT id FROM users WHERE name=?", (name,)).fetchone()
            user = existing[0] if existing else uid()
            if not existing:
                db.execute("INSERT INTO users VALUES(?,?,?)", (user, name, time.time()))
                for label, core in (("温和", "你是温和、耐心、尊重边界的陪伴和工作助手。"), ("直接", "你是直接、清晰、注重行动的陪伴和工作助手。")):
                    db.execute("INSERT INTO personas VALUES(?,?,?,?,0)", (uid(), user, label, core))
            db.execute("INSERT INTO tokens VALUES(?,?,?,0,?)", (token_id, user, token_hash(token), time.time()))
        return {"user_id": user, "token_id": token_id, "token": token}

    def authenticate(self, token, device=False):
        if not token or len(token) > 512:
            raise DomainError("unauthorized", 401)
        sql = "SELECT * FROM devices WHERE hash=?" if device else "SELECT user_id FROM tokens WHERE hash=? AND revoked=0"
        rows = self.rows(sql, (token_hash(token),))
        if not rows:
            raise DomainError("unauthorized", 401)
        return rows[0] if device else rows[0]["user_id"]

    def create_conversation(self, user, data):
        self.owned("personas", data["persona_id"], user)
        if data.get("project_id"):
            self.owned("projects", data["project_id"], user)
        if data["purpose"] != "companion" and not data.get("project_id"):
            raise DomainError("project_required")
        if data["purpose"] == "companion" and data.get("project_id"):
            raise DomainError("companion_has_no_project")
        cid = uid()
        with self.connect(True) as db:
            db.execute("INSERT OR IGNORE INTO bindings(id,user_id,persona_id) VALUES(?,?,?)", (uid(), user, data["persona_id"]))
            binding = db.execute("SELECT id FROM bindings WHERE user_id=? AND persona_id=?", (user, data["persona_id"])).fetchone()[0]
            db.execute("INSERT INTO conversations VALUES(?,?,?,?,?,?,?,?,0)",
                       (cid, user, data["persona_id"], binding, data.get("project_id"), data["purpose"], data["title"], time.time()))
        return self.owned("conversations", cid, user)

    @staticmethod
    def event(db, run_id, kind, data):
        db.execute("INSERT INTO events(run_id,kind,payload,created) VALUES(?,?,?,?)", (run_id, kind, encode(data), time.time()))

    @staticmethod
    def run_fingerprint(cid, data, voice_source=None):
        payload = {"conversation_id": cid, **data}
        if voice_source is not None:
            payload.pop("text", None)
            payload["voice_source"] = voice_source
        return hashlib.sha256(encode(payload).encode()).hexdigest()

    def enqueue(self, user, cid, data, settings, *, voice_source=None):
        self.owned("conversations", cid, user)
        if data.get("device_id"):
            self.owned("devices", data["device_id"], user)
        if "delegate_coding" in data["allowed_tools"] and not data.get("device_id"):
            raise DomainError("device_required_for_coding")
        fingerprint = self.run_fingerprint(cid, data, voice_source)
        rid, user_mid, assistant_mid, now = uid(), uid(), uid(), time.time()
        with self.connect(True) as db:
            previous = db.execute("SELECT * FROM runs WHERE user_id=? AND request_key=?", (user, data["request_id"])).fetchone()
            if previous:
                if previous["fingerprint"] != fingerprint:
                    raise DomainError("idempotency_conflict", 409)
                return dict(previous)
            if db.execute("SELECT COUNT(*) FROM runs WHERE user_id=? AND created>?", (user, now - 60)).fetchone()[0] >= settings.requests_per_minute:
                raise DomainError("rate_limit", 429)
            if db.execute("SELECT COUNT(*) FROM runs WHERE user_id=? AND status IN ('queued','running')", (user,)).fetchone()[0] >= settings.max_pending_per_user:
                raise DomainError("queue_limit", 429)
            try:
                db.execute("INSERT INTO runs(id,user_id,conversation_id,request_key,fingerprint,input,status,created,updated,user_message_id,assistant_message_id) VALUES(?,?,?,?,?,?,'queued',?,?,?,?)",
                           (rid, user, cid, data["request_id"], fingerprint, encode(data), now, now, user_mid, assistant_mid))
            except sqlite3.IntegrityError:
                raise DomainError("conversation_busy", 409) from None
            for mid, role, content, status in ((user_mid, "user", data["text"], "complete"), (assistant_mid, "assistant", "", "pending")):
                db.execute("INSERT INTO messages(id,conversation_id,user_id,run_id,role,content,status,created) VALUES(?,?,?,?,?,?,?,?)", (mid, cid, user, rid, role, content, status, now))
            self.event(db, rid, "queued", {"run_id": rid})
        return self.owned("runs", rid, user)

    def claim_run(self):
        with self.connect(True) as db:
            row = db.execute("SELECT * FROM runs WHERE status='queued' ORDER BY created LIMIT 1").fetchone()
            if not row:
                return None
            db.execute("UPDATE runs SET status='running',updated=? WHERE id=?", (time.time(), row["id"]))
            self.event(db, row["id"], "started", {"run_id": row["id"]})
            return dict(row)

    def update_run(self, rid, **fields):
        allowed = {"diagnostics", "response_model", "usage"}
        if not fields or set(fields) - allowed:
            raise ValueError("Invalid internal run fields")
        with self.connect(True) as db:
            db.execute("UPDATE runs SET " + ",".join(key + "=?" for key in fields) + " WHERE id=? AND status='running'",
                       (*[encode(v) if key in ("diagnostics", "usage") else v for key, v in fields.items()], rid))

    def append(self, rid, kind, data):
        with self.connect(True) as db:
            run = db.execute("SELECT * FROM runs WHERE id=?", (rid,)).fetchone()
            if not run or run["status"] != "running":
                raise DomainError("run_not_active", 409)
            self.event(db, rid, kind, data)
            if kind == "delta":
                db.execute("UPDATE messages SET content=content||? WHERE id=?", (data["text"], run["assistant_message_id"]))

    def end_run(self, rid, status, error="", extraction="rules", memory_updates=None, summary_commit=None):
        with self.connect(True) as db:
            row = db.execute("SELECT * FROM runs WHERE id=?", (rid,)).fetchone()
            if not row or row["status"] not in ("queued", "running"):
                return False
            if status == "completed" and memory_updates:
                for update in memory_updates["proposed_updates"]:
                    memory = db.execute("SELECT * FROM memories WHERE id=? AND user_id=? AND status='active' AND revision=?",
                                        (update["memory_id"], row["user_id"], update["expected_revision"])).fetchone()
                    if memory:
                        payload = json.loads(memory["payload"])
                        payload.update(update["proposed_state"])
                        db.execute("UPDATE memories SET payload=?,revision=? WHERE id=?", (encode(payload), payload["revision"], memory["id"]))
            db.execute("UPDATE runs SET status=?,error=?,updated=? WHERE id=?", (status, error, time.time(), rid))
            db.execute("UPDATE messages SET status=? WHERE id=?", ("complete" if status == "completed" else "failed", row["assistant_message_id"]))
            db.execute("UPDATE device_tasks SET status='cancelled' WHERE run_id=? AND status IN ('queued','running')", (rid,))
            if status != "completed":
                db.execute("UPDATE image_jobs SET status='cancelled',error='parent_run_ended',updated=?,finished=? WHERE run_id=? AND status IN ('queued','running')", (time.time(), time.time(), rid))
            if status == "completed":
                conversation = db.execute("SELECT * FROM conversations WHERE id=?", (row["conversation_id"],)).fetchone()
                db.execute("UPDATE bindings SET completed_runs=completed_runs+1 WHERE id=?", (conversation["binding_id"],))
                job_status, job_error = "queued", ""
                if summary_commit is not None:
                    # The answer and summary are committed together. A summary write
                    # failure must not turn a valid model answer into a failed run.
                    diagnostics = json.loads(row["diagnostics"])
                    db.execute("SAVEPOINT summary_write")
                    try:
                        committed = summary_commit(db, dict(conversation), dict(row))
                        if isinstance(committed, dict):
                            diagnostics["memory"].update(committed)
                        else:
                            diagnostics["memory"]["saved"] = committed
                        job_status = "completed"
                    except Exception:
                        db.execute("ROLLBACK TO summary_write")
                        diagnostics["memory"]["save_error"] = job_error = "summary_save_failed"
                        job_status = "failed"
                    finally:
                        db.execute("RELEASE summary_write")
                    db.execute("UPDATE runs SET diagnostics=? WHERE id=?", (encode(diagnostics), rid))
                db.execute("INSERT OR IGNORE INTO memory_jobs(id,user_id,run_id,source_id,conversation_id,method,status,error,created) VALUES(?,?,?,?,?,?,?,?,?)",
                           (uid(), row["user_id"], rid, row["user_message_id"], row["conversation_id"], extraction, job_status, job_error, time.time()))
            self.event(db, rid, "done" if status == "completed" else "failed", {"run_id": rid, "status": status, "error": error, "memory_pending": status == "completed" and summary_commit is None})
            return True

    def recover(self):
        for row in self.rows("SELECT id FROM runs WHERE status='running'"):
            self.end_run(row["id"], "interrupted", "server_interrupted")
        with self.connect(True) as db:
            db.execute("UPDATE memory_jobs SET status=CASE WHEN method='model' THEN 'failed' ELSE 'queued' END,error='server_interrupted' WHERE status='running'")
            db.execute("UPDATE device_tasks SET status='failed',result='device_interrupted' WHERE status='running'")
            db.execute("UPDATE image_jobs SET status='interrupted',error='server_interrupted',updated=?,finished=? WHERE status='running'", (time.time(), time.time()))

    def cancel(self, user, rid):
        self.owned("runs", rid, user)
        self.end_run(rid, "cancelled", "cancelled_by_user")

    def delete_conversation(self, user, cid):
        self.owned("conversations", cid, user)
        for run in self.rows("SELECT id FROM runs WHERE conversation_id=? AND status IN ('queued','running')", (cid,)):
            self.end_run(run["id"], "cancelled", "conversation_deleted")
        with self.connect(True) as db:
            db.execute("INSERT INTO context_versions VALUES(?,1) ON CONFLICT(user_id) DO UPDATE SET revision=revision+1", (user,))
            db.execute("UPDATE conversations SET deleted=1 WHERE id=? AND user_id=?", (cid, user))
            db.execute("UPDATE messages SET memory_blocked=1 WHERE conversation_id=?", (cid,))
            db.execute("UPDATE memories SET status='deleted',revision=revision+1 WHERE conversation_id=? AND user_id=?", (cid, user))
            db.execute("UPDATE memory_jobs SET status='cancelled' WHERE conversation_id=? AND status IN ('queued','running')", (cid,))
            db.execute("UPDATE image_jobs SET status='cancelled',error='conversation_deleted',updated=?,finished=? WHERE conversation_id=? AND user_id=? AND status IN ('queued','running')", (time.time(), time.time(), cid, user))
