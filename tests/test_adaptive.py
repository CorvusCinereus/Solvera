import asyncio
from datetime import datetime, timedelta
import json
from pathlib import Path
import tempfile
import time
import unittest
from unittest.mock import patch
from zoneinfo import ZoneInfo

import httpx

from solvera_server.adaptive_memory import BEIJING, model_record, normalize_date
from solvera_server.api import create_app
from solvera_server.config import Settings
from solvera_server.models import MockModel
from solvera_server.storage import DomainError
from solvera_server.memory_gate import MemoryGate
from solvera_server.storage import Store


ROOT = Path(__file__).resolve().parents[1]
(ROOT / ".tmp").mkdir(exist_ok=True)


class Recorder(MockModel):
    def __init__(self):
        self.calls, self.replies = [], []
        self.fail = False
        self.fail_answer = False
        self.reply = "模拟回答"

    async def extract_adaptive(self, instructions, payload):
        self.calls.append(payload)
        if self.fail:
            raise DomainError("summary_plan_failed", 502)
        return await super().extract_adaptive(instructions, payload)

    async def stream(self, messages, tools):
        self.replies.append(messages)
        yield {"type": "model", "model": "adaptive-test"}
        yield {"type": "delta", "text": self.reply}
        if self.fail_answer:
            raise DomainError("model_output_incomplete", 502)


class AdaptiveTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory(dir=ROOT / ".tmp")
        self.model = Recorder()
        self.settings = Settings(data_dir=Path(self.temp.name), provider="mock", gate_mode="keyword", run_timeout=5)
        self.app = create_app(self.settings, model=self.model)
        self.store, self.memory, self.adaptive = self.app.state.store, self.app.state.memory, self.app.state.runtime.adaptive
        self.life = self.app.router.lifespan_context(self.app)
        await self.life.__aenter__()
        self.client = httpx.AsyncClient(transport=httpx.ASGITransport(app=self.app), base_url="http://test")
        self.owner = self.store.create_user("adaptive")
        self.other = self.store.create_user("other")
        self.headers = {"Authorization": "Bearer " + self.owner["token"]}

    async def asyncTearDown(self):
        await self.client.aclose()
        await self.life.__aexit__(None, None, None)
        self.temp.cleanup()

    async def api(self, method, path, data=None, status=200, headers=None):
        result = await self.client.request(method, path, json=data, headers=headers or self.headers)
        self.assertEqual(result.status_code, status, result.text)
        return result.json()

    async def new_chat(self, index=0, headers=None, purpose="companion", project=None):
        persona = (await self.api("GET", "/personas", headers=headers))[index]
        return (await self.api("POST", "/conversations", {"persona_id": persona["id"], "purpose": purpose, "project_id": project}, status=201, headers=headers))["id"]

    def conv(self, cid):
        return self.store.owned("conversations", cid, self.owner["user_id"])

    async def chat(self, cid, text, **extra):
        run = await self.api("POST", f"/conversations/{cid}/runs", {"request_id": str(time.time_ns()), "text": text, "allowed_tools": [], **extra}, status=202)
        for _ in range(200):
            result = await self.api("GET", "/runs/" + run["id"])
            if result["status"] not in ("queued", "running"):
                return result
            await asyncio.sleep(.025)
        self.fail("run timeout")

    async def test_default_gate_local_question_and_conditional_model_call(self):
        cid = await self.new_chat()
        result = await self.chat(cid, "太阳系有多大？")
        self.assertEqual(result["input"]["algorithm"], "adaptive")
        self.assertEqual(result["diagnostics"]["memory"]["gate"], "本地记录知识提问")
        self.assertEqual(result["diagnostics"]["memory"]["saved"], 1)
        self.assertFalse(result["diagnostics"]["memory"]["extraction_called"])
        self.assertEqual(len(self.model.calls), 0)
        skip = await self.chat(cid, "继续")
        self.assertEqual(skip["diagnostics"]["memory"]["selected"], [])
        self.assertEqual(len(self.model.calls), 0)
        event = await self.chat(cid, "我昨天吃了牛肉")
        self.assertTrue(event["diagnostics"]["memory"]["extraction_called"])
        self.assertEqual(event["diagnostics"]["memory"]["saved"], 1)
        self.assertEqual(len(self.model.calls), 1)
        second = await self.new_chat(1)
        recall = await self.chat(second, "昨天吃了什么？", recent_turns=0)
        self.assertEqual(recall["status"], "completed")
        self.assertEqual(len(self.model.calls), 1)
        self.assertEqual(recall["diagnostics"]["context"]["current_chat_history"], [])
        self.assertEqual([item["kind"] for item in recall["diagnostics"]["memory"]["selected"]], ["event"])
        self.assertIn("牛肉", recall["diagnostics"]["memory"]["selected"][0]["summary"])

    async def test_repeat_reinforces_once_and_does_not_duplicate(self):
        a, b = await self.new_chat(), await self.new_chat()
        first = await self.chat(a, "我今天吃了牛肉")
        self.assertEqual(first["diagnostics"]["memory"]["saved"], 1)
        again = await self.chat(b, "我今天吃了牛肉")
        self.assertEqual(again["diagnostics"]["memory"]["saved"], 0)
        self.assertEqual(again["diagnostics"]["memory"]["reinforced"], 1)
        rows = await self.api("GET", "/memories?conversation_id=" + a)
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["mention_count"], 2)
        self.assertEqual(rows[0]["retention_multiplier"], 1.5)
        self.assertEqual(len(self.store.rows("SELECT * FROM memory_mentions")), 1)
        await self.api("DELETE", "/memories/" + rows[0]["id"])
        self.assertEqual(await self.api("GET", "/memories?conversation_id=" + a), [])
        self.assertEqual(len(self.store.rows("SELECT * FROM messages WHERE role='user' AND memory_blocked=1")), 2)

    async def test_retention_projection_hides_alternate_raw_fields_and_tool_uses_it(self):
        cid = await self.new_chat()
        conv = self.conv(cid)
        now = datetime.now(BEIJING)
        origin = now - timedelta(days=30)
        raw = self.memory.add(conv, "用户在深大打篮球得了20分", "user", kind="event", topic="运动", location="深大", event_date=origin.date().isoformat(), created_at=origin.timestamp())
        def get(days):
            return self.adaptive.library(conv, origin + timedelta(days=days))[0]
        self.assertEqual(get(6)[0]["memory_stage"], "full")
        self.assertEqual(get(7)[0]["memory_stage"], "dated")
        self.assertIn("深大", get(7)[0]["summary"])
        self.assertEqual(get(21)[0]["memory_stage"], "faded")
        self.assertEqual(get(21)[0]["event_date"], "")
        self.assertNotIn("20分", json.dumps(get(21)[0], ensure_ascii=False))
        self.assertNotIn("keywords", get(21)[0])
        self.assertEqual(get(45), [])
        self.assertIn("20分", self.store.owned("memories", raw["id"], self.owner["user_id"])["payload"])
        tool = await self.app.state.runtime.tools.execute({"input": '{"algorithm":"adaptive"}', "created": now.timestamp()}, conv,
            {"id":"search", "function":{"name":"memory_search", "arguments":'{"query":"深大打篮球"}'}}, ["memory_search"])
        self.assertNotIn("20分", json.dumps(tool, ensure_ascii=False))

    async def test_interest_group_replay_and_scope(self):
        a, b = await self.new_chat(), await self.new_chat(1)
        for cid, prompt in ((a,"Re0 的莱因哈鲁特是谁？"), (b,"《Re:0》的莱因哈鲁特是谁？"), (a,"《Re:0》的故事发生在哪里？"), (b,"《Re:0》的动画有几季？")):
            await self.chat(cid, prompt)
        entries = await self.api("GET", "/memories?conversation_id=" + a)
        inferred = [item for item in entries if item.get("inferred")]
        self.assertEqual(len(inferred), 1)
        self.assertEqual(inferred[0]["support_count"], 3)
        self.assertEqual(inferred[0]["scope"], "user")
        await self.chat(b, "我喜欢Re0")
        entries = await self.api("GET", "/memories?conversation_id=" + a)
        self.assertFalse(any(item.get("inferred") for item in entries))
        self.assertTrue(any(item["kind"] == "preference" for item in entries))
        await self.chat(b, "我不喜欢Re0")
        entries = await self.api("GET", "/memories?conversation_id=" + a)
        preferences = [item for item in entries if item["kind"] == "preference"]
        self.assertEqual(len(preferences), 1)
        self.assertIn("不喜欢", preferences[0]["summary"])
        await self.chat(b, "我喜欢Re0")
        entries = await self.api("GET", "/memories?conversation_id=" + a)
        preferences = [item for item in entries if item["kind"] == "preference"]
        self.assertEqual(len(preferences), 1)
        self.assertNotIn("不喜欢", preferences[0]["summary"])
        # A private group must not appear in the other personality's library.
        for i in range(3):
            self.memory.add(self.conv(a), "用户去练吉他" + str(i), "persona", kind="event", topic="兴趣")
        self.assertTrue(any(item.get("inferred") and item["topic"] == "吉他" for item in self.adaptive.library(self.conv(a))[0]))
        self.assertFalse(any(item.get("inferred") and item["topic"] == "吉他" for item in self.adaptive.library(self.conv(b))[0]))
        other_headers = {"Authorization": "Bearer " + self.other["token"]}
        other_chat = await self.new_chat(headers=other_headers)
        self.assertEqual(await self.api("GET", "/memories?conversation_id=" + other_chat, headers=other_headers), [])

    async def test_extraction_failure_keeps_recall_failed_reply_does_not_write(self):
        cid = await self.new_chat()
        await self.chat(cid, "我今天吃了牛肉")
        self.model.fail = True
        fallback = await self.chat(cid, "我今天喝了咖啡")
        self.assertEqual(fallback["status"], "completed")
        self.assertEqual(fallback["diagnostics"]["memory"]["notice"], "adaptive_extraction_failed_local_recall_kept")
        self.assertTrue(fallback["diagnostics"]["memory"]["selected"])
        self.model.fail = False
        self.model.fail_answer = True
        failure = await self.chat(cid, "我今天喝了咖啡")
        self.assertEqual(failure["status"], "failed")
        rows = await self.api("GET", "/memories?conversation_id=" + cid)
        self.assertEqual(len(rows), 1)

    async def test_plan_mood_and_short_preference_confirmation(self):
        cid = await self.new_chat()
        for prompt in ("我约好明天和同学打球", "我今天有点烦"):
            result = await self.chat(cid, prompt)
            self.assertEqual(result["diagnostics"]["memory"]["saved"], 1)
        self.model.reply = "你喜欢《Re:0》的莱因哈鲁特吗？"
        await self.chat(cid, "你好")
        self.model.reply = "了解。"
        confirmation = await self.chat(cid, "我喜欢", recent_turns=0)
        self.assertEqual(confirmation["diagnostics"]["memory"]["saved"], 1)
        self.assertEqual(confirmation["diagnostics"]["memory"]["gate"], "偏好确认")
        rows = await self.api("GET", "/memories?conversation_id=" + cid)
        by_kind = {item["kind"]: item for item in rows}
        self.assertEqual(by_kind["plan"]["event_date"], (datetime.now(BEIJING).date() + timedelta(days=1)).isoformat())
        self.assertEqual(by_kind["mood"]["event_date"], datetime.now(BEIJING).date().isoformat())
        self.assertIn("莱因哈鲁特", by_kind["preference"]["summary"])

    async def test_project_questions_not_shared_and_report_routes(self):
        project = await self.api("POST", "/projects", {"name": "secret-work"}, status=201)
        coding = await self.new_chat(purpose="coding", project=project["id"])
        companion = await self.new_chat()
        result = await self.chat(coding, "什么是链式法则？")
        self.assertEqual(result["diagnostics"]["memory"]["saved"], 1)
        self.assertEqual((await self.api("GET", "/memories?conversation_id=" + coding))[0]["scope"], "project")
        self.assertEqual(await self.api("GET", "/memories?conversation_id=" + companion), [])
        self.assertEqual((await self.api("GET", "/memory/policy"))["retention"]["forget_days"], 45)
        for path in ("/memory-lab/gate-report", "/memory-lab/group-replay"):
            self.assertEqual((await self.client.get(path)).status_code, 200)

    async def test_sensitive_inputs_do_not_become_memory(self):
        cid = await self.new_chat()
        result = await self.chat(cid, "请记住我的密码是测试文本")
        self.assertEqual(result["diagnostics"]["memory"]["saved"], 0)
        self.assertEqual(result["diagnostics"]["memory"]["gate"], "敏感内容跳过")
        self.assertEqual(len(self.model.calls), 0)

    async def test_old_server_database_preserves_summary_during_schema_upgrade(self):
        cid = await self.new_chat()
        item = await self.api("POST", "/memories", {"conversation_id": cid, "content": "原有用户偏好", "scope": "user", "kind": "preference"}, status=201)
        with self.store.connect(True) as db:
            db.execute("DROP VIEW global_memories")
            db.execute("CREATE VIEW global_memories AS SELECT id,COALESCE(json_extract(payload,'$.evidence'),'') AS evidence,created,user_id FROM memories")
        reopened = Store(self.store.path)
        self.assertEqual(reopened.owned("memories", item["id"], self.owner["user_id"])["status"], "active")
        self.assertIn("location", reopened.rows("SELECT * FROM global_memories")[0])

    async def test_future_plan_retention_begins_at_plan_date(self):
        c = self.conv(await self.new_chat())
        now = datetime.now(BEIJING)
        self.memory.add(c, "用户下月开会", "user", kind="plan", topic="日程", event_date=(now.date()+timedelta(days=10)).isoformat(), created_at=(now-timedelta(days=60)).timestamp())
        library, _ = self.adaptive.library(c, now)
        self.assertEqual(library[0]["memory_stage"], "full")


class DateTests(unittest.TestCase):
    def test_absolute_and_weekday_dates(self):
        today = datetime(2026, 11, 28, tzinfo=ZoneInfo("Asia/Shanghai")).date()
        self.assertEqual(normalize_date(None, "明天去打球", today, "plan"), "2026-11-29")
        self.assertEqual(normalize_date(None, "昨天吃了饭", today, "event"), "2026-11-27")
        self.assertEqual(normalize_date(None, "下周一约了同学", today, "plan"), "2026-11-30")
        self.assertEqual(normalize_date("2026-01-01", "吃了饭", today, "event"), "")
        self.assertEqual(normalize_date(None, "昨天股价是多少？", today, "question"), "2026-11-28")

    def test_local_embedding_failure_uses_explicit_factual_rules(self):
        gate = MemoryGate(ROOT / "solvera_server" / "memory_gate.json", use_bge=True)
        with patch("solvera_server.memory_gate._references", side_effect=RuntimeError("offline")):
            result = gate.match("我最近在学西班牙语")
            self.assertTrue(result.extract)
            self.assertEqual(result.method, "关键词回退")
            self.assertIsNotNone(result.positive)
            self.assertFalse(gate.match("如果我最近在学西班牙语会怎样？").extract)

    def test_bge_score_and_margin_decision_with_simulated_vectors(self):
        try:
            import numpy as np
        except ImportError:
            self.skipTest("optional numpy dependency is not installed")
        gate = MemoryGate(ROOT / "solvera_server" / "memory_gate.json", use_bge=True)
        examples = gate._read().examples
        matrix = np.zeros((len(examples), 512), dtype=np.float32)
        positive = next(i for i, e in enumerate(examples) if e.label == "extract")
        negative = next(i for i, e in enumerate(examples) if e.label == "skip")
        query = np.zeros((1, 512), dtype=np.float32)
        query[0,0] = 1
        matrix[positive,0], matrix[negative,0] = .7,.5
        with patch("solvera_server.memory_gate._references", return_value=matrix), patch("solvera_server.memory_gate._encode", return_value=query):
            result = gate.match("白天在街上逛了很久")
            self.assertEqual(result.method, "BGE 句向量")
            self.assertTrue(result.extract)
            matrix[negative,0] = .695
            self.assertFalse(gate.match("白天在街上逛了很久").extract)
