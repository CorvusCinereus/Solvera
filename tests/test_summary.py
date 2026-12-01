import asyncio
from datetime import datetime, timedelta
import json
from pathlib import Path
import tempfile
import time
import unittest
from zoneinfo import ZoneInfo

import httpx

from solvera_server.api import create_app
from solvera_server.config import Settings
from solvera_server.models import MockModel, ModelGateway
from solvera_server.storage import DomainError


ROOT = Path(__file__).resolve().parents[1]
(ROOT / ".tmp").mkdir(exist_ok=True)


class RecordingPlanner(MockModel):
    def __init__(self):
        self.plans = []
        self.replies = []
        self.fail_plan = False
        self.fail_reply = False

    async def plan_memory(self, instructions, payload):
        self.plans.append(payload)
        if self.fail_plan:
            raise DomainError("summary_plan_failed", 502)
        return await super().plan_memory(instructions, payload)

    async def stream(self, messages, tools):
        self.replies.append(messages)
        yield {"type": "model", "model": "mock-summary-test"}
        yield {"type": "delta", "text": "测试回答"}
        if self.fail_reply:
            raise DomainError("model_output_incomplete", 502)


class SummaryTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory(dir=ROOT / ".tmp")
        self.model = RecordingPlanner()
        self.settings = Settings(data_dir=Path(self.temp.name), provider="mock", run_timeout=4)
        self.app = create_app(self.settings, model=self.model)
        self.store = self.app.state.store
        self.life = self.app.router.lifespan_context(self.app)
        await self.life.__aenter__()
        self.client = httpx.AsyncClient(transport=httpx.ASGITransport(app=self.app), base_url="http://test")
        self.account = self.store.create_user("summary-owner")
        self.other = self.store.create_user("different-owner")
        self.headers = {"Authorization": "Bearer " + self.account["token"]}

    async def asyncTearDown(self):
        await self.client.aclose()
        await self.life.__aexit__(None, None, None)
        self.temp.cleanup()

    async def api(self, method, path, data=None, status=200, headers=None):
        response = await self.client.request(method, path, json=data, headers=headers or self.headers)
        self.assertEqual(response.status_code, status, response.text)
        return response.json()

    async def new_chat(self, persona_index=0, headers=None):
        personas = await self.api("GET", "/personas", headers=headers)
        return (await self.api("POST", "/conversations", {"persona_id": personas[persona_index]["id"]}, status=201, headers=headers))["id"]

    async def chat(self, cid, text, **extra):
        run = await self.api("POST", f"/conversations/{cid}/runs", {"request_id": str(time.time_ns()), "text": text, "algorithm": "summary", "allowed_tools": [], **extra}, status=202)
        for _ in range(160):
            final = await self.api("GET", f"/runs/{run['id']}")
            if final["status"] not in ("queued", "running"):
                return final
            await asyncio.sleep(.025)
        self.fail("summary run timed out")

    async def test_life_event_date_recall_and_deduplication(self):
        first = await self.new_chat()
        last_day = (datetime.now(ZoneInfo("Asia/Shanghai")).date() - timedelta(days=1)).isoformat()
        message = "我昨天吃了牛肉"
        saved = await self.chat(first, message)
        self.assertEqual(saved["status"], "completed")
        self.assertEqual(saved["answer"], "测试回答")
        self.assertEqual(len(self.model.plans), 1)
        self.assertEqual(len(self.model.replies), 1)
        self.assertEqual(saved["diagnostics"]["memory"]["selected"], [])
        self.assertEqual(saved["diagnostics"]["memory"]["saved"], 1)
        record = self.store.rows("SELECT * FROM global_memories WHERE user_id=?", (self.account["user_id"],))[0]
        self.assertEqual((record["kind"], record["topic"], record["event_date"], record["scope"]), ("event", "饮食", last_day, "user"))
        self.assertIn("牛肉", record["summary"])
        self.assertEqual(record["evidence"], message)

        second = await self.new_chat(1)
        recalled = await self.chat(second, "昨天吃了什么？", recent_turns=0)
        chosen = recalled["diagnostics"]["memory"]["selected"]
        self.assertEqual([item["id"] for item in chosen], [record["id"]])
        self.assertEqual(recalled["diagnostics"]["context"]["current_chat_history"], [])
        self.assertIn("牛肉", self.model.replies[-1][1]["content"])
        self.assertNotEqual(record["kind"], "preference")

        duplicate = await self.chat(second, message)
        self.assertEqual(duplicate["diagnostics"]["memory"]["saved"], 0)
        self.assertEqual(len(self.store.rows("SELECT * FROM global_memories")), 1)

    async def test_current_window_raw_history_and_other_window_summaries_only(self):
        first, second = await self.new_chat(), await self.new_chat()
        await self.chat(first, "这个临时问题是独特原文，不要写入长期记忆？")
        await self.chat(second, "本窗口的普通问题？")
        result = await self.chat(second, "继续")
        self.assertEqual(result["status"], "completed")
        context = result["diagnostics"]["context"]
        self.assertIn("本窗口的普通问题", json.dumps(context, ensure_ascii=False))
        self.assertNotIn("独特原文", json.dumps(context, ensure_ascii=False))

    async def test_storage_deduplicates_same_event_date_across_chats(self):
        a, b = await self.new_chat(), await self.new_chat(1)
        today = datetime.now(ZoneInfo("Asia/Shanghai")).date()
        body = {"conversation_id": a, "content": "用户吃了牛肉", "kind": "event", "topic": "饮食", "scope": "user", "event_date": today.isoformat()}
        first = await self.api("POST", "/memories", body, status=201)
        second = await self.api("POST", "/memories", {**body, "conversation_id": b}, status=201)
        third = await self.api("POST", "/memories", {**body, "conversation_id": b, "event_date": (today - timedelta(days=1)).isoformat()}, status=201)
        self.assertTrue(first["inserted"])
        self.assertFalse(second["inserted"])
        self.assertEqual(first["id"], second["id"])
        self.assertNotEqual(first["id"], third["id"])
        self.assertEqual(len(self.store.rows("SELECT * FROM global_memories")), 2)

    async def test_invalid_model_evidence_and_non_candidate_ids_are_ignored(self):
        c = await self.new_chat()
        async def ungrounded_plan(instructions, payload):
            return {"selected_ids": ["not-authorized"], "new_memories": [
                {"kind": "profile", "topic": "个人信息", "summary": "编造事实", "evidence": "根本没说", "scope": "user"},
                {"kind": "profile", "topic": "个人信息", "summary": "敏感凭据", "evidence": "我的密码是示例", "scope": "user"}]}
        self.model.plan_memory = ungrounded_plan
        result = await self.chat(c, "我的密码是示例")
        self.assertEqual(result["status"], "completed")
        self.assertEqual(result["diagnostics"]["memory"]["selected"], [])
        self.assertEqual(result["diagnostics"]["memory"]["saved"], 0)
        self.assertEqual(self.store.rows("SELECT * FROM global_memories"), [])

    async def test_scope_filter_and_stop_before_model_selection(self):
        a, b = await self.new_chat(), await self.new_chat(1)
        headers = {"Authorization": "Bearer " + self.other["token"]}
        c = await self.new_chat(headers=headers)
        private = await self.api("POST", "/memories", {"conversation_id": a, "content": "当前人格私密饮食事件", "scope": "persona", "kind": "event", "topic": "饮食"}, status=201)
        shared = await self.api("POST", "/memories", {"conversation_id": a, "content": "用户喜欢牛肉", "scope": "user", "kind": "preference", "topic": "饮食"}, status=201)
        await self.api("POST", "/memories", {"conversation_id": c, "content": "其他用户秘密", "scope": "user", "kind": "profile"}, status=201, headers=headers)
        await self.chat(b, "今天吃什么")
        candidate_ids = {item["id"] for item in self.model.plans[-1]["candidates"]}
        self.assertNotIn(private["id"], candidate_ids)
        self.assertIn(shared["id"], candidate_ids)
        self.assertNotIn("其他用户秘密", json.dumps(self.model.plans[-1], ensure_ascii=False))
        await self.api("PATCH", f"/memories/{shared['id']}/active", {"active": False})
        await self.chat(b, "今天吃什么")
        self.assertNotIn(shared["id"], {item["id"] for item in self.model.plans[-1]["candidates"]})
        hidden_list = await self.api("GET", f"/memories?conversation_id={b}&include_disabled=true")
        self.assertEqual(hidden_list[0]["status"], "disabled")
        await self.api("PATCH", f"/memories/{shared['id']}/active", {"active": True})
        await self.chat(b, "今天吃什么")
        self.assertIn(shared["id"], {item["id"] for item in self.model.plans[-1]["candidates"]})

    async def test_plan_failure_uses_chat_and_failed_answer_never_saves(self):
        c = await self.new_chat()
        self.model.fail_plan = True
        fallback = await self.chat(c, "我今天吃了牛肉")
        self.assertEqual(fallback["status"], "completed")
        self.assertEqual(fallback["diagnostics"]["memory"]["notice"], "summary_plan_failed_current_chat_only")
        self.assertEqual(self.store.rows("SELECT * FROM global_memories"), [])
        self.model.fail_plan = False
        self.model.fail_reply = True
        failed = await self.chat(c, "我今天吃了牛肉")
        self.assertEqual(failed["status"], "failed")
        self.assertEqual(failed["answer"], "测试回答")
        self.assertEqual(self.store.rows("SELECT * FROM global_memories"), [])

    async def test_mock_gateway_is_exactly_one_nonstream_plan(self):
        calls = []
        def transport(request):
            calls.append(json.loads(request.content))
            return httpx.Response(200, json={"choices": [{"finish_reason": "stop", "message": {"content": '{"selected_ids":[],"new_memories":[]}'}}]})
        gateway = ModelGateway(Settings(api_key="test-key"), transport=httpx.MockTransport(transport))
        try:
            self.assertEqual(await gateway.plan_memory("rules", {"user_message": "hello"}), {"selected_ids": [], "new_memories": []})
            self.assertEqual(len(calls), 1)
            self.assertFalse(calls[0]["stream"])
            self.assertNotIn("tools", calls[0])
        finally:
            await gateway.close()
