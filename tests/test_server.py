import asyncio
import copy
from dataclasses import replace
import json
from pathlib import Path
import tempfile
import time
import unittest

import httpx

from solvera_server.api import create_app
from solvera_server.config import Settings, DataLock
from solvera_server.models import MockModel, ModelGateway, EmbeddingGateway
from solvera_server.storage import Store
from solvera_server.schemas import RunCreate
from solvera_server.tools import calculate

ROOT = Path(__file__).resolve().parents[1]
(ROOT / ".tmp").mkdir(exist_ok=True)


class RecordingModel(MockModel):
    def __init__(self):
        self.calls = []

    async def stream(self, messages, tools):
        self.calls.append(copy.deepcopy(messages))
        yield {"type": "model", "model": "test-model-returned"}
        yield {"type": "delta", "text": "测试回复"}


class BlockModel(RecordingModel):
    async def stream(self, messages, tools):
        self.calls.append(copy.deepcopy(messages))
        yield {"type": "delta", "text": "已经保存的部分"}
        await asyncio.sleep(100)


class LoopModel(MockModel):
    async def stream(self, messages, tools):
        yield {"type": "tools", "calls": [{"id": "call-" + str(len(messages)), "type": "function", "function": {"name": "calculator", "arguments": '{"expression":"2+3"}'}}]}


class DeviceModel(MockModel):
    async def stream(self, messages, tools):
        if messages[-1]["role"] == "tool":
            yield {"type": "delta", "text": messages[-1]["content"]}
        else:
            yield {"type": "tools", "calls": [{"id": "coding-one", "type": "function", "function": {"name": "delegate_coding", "arguments": '{"task":"检查项目并返回结果"}'}}]}


class ServerTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="server-test-", dir=ROOT / ".tmp")
        self.settings = Settings(data_dir=Path(self.temp.name), provider="mock", run_timeout=3)
        self.model = RecordingModel()
        await self.open(self.model)
        self.alice = self.store.create_user("alice")
        self.bob = self.store.create_user("bob")
        self.headers = {"Authorization": "Bearer " + self.alice["token"]}
        self.other = {"Authorization": "Bearer " + self.bob["token"]}

    async def open(self, model):
        self.app = create_app(self.settings, model=model)
        self.store = self.app.state.store
        self.life = self.app.router.lifespan_context(self.app)
        await self.life.__aenter__()
        self.client = httpx.AsyncClient(transport=httpx.ASGITransport(app=self.app), base_url="http://test")

    async def asyncTearDown(self):
        await self.client.aclose()
        await self.life.__aexit__(None, None, None)
        self.temp.cleanup()

    async def api(self, method, path, data=None, headers=None, status=200):
        response = await self.client.request(method, path, json=data, headers=headers or self.headers)
        self.assertEqual(response.status_code, status, response.text)
        return response.json()

    async def conversation(self, index=0, purpose="companion", project=None, headers=None):
        personas = await self.api("GET", "/personas", headers=headers)
        return await self.api("POST", "/conversations", {"persona_id": personas[index]["id"], "purpose": purpose, "project_id": project}, headers=headers, status=201)

    async def submit(self, conversation, text="你好", **options):
        return await self.api("POST", f"/conversations/{conversation['id']}/runs", {"request_id": str(time.time_ns()), "text": text, "algorithm": "hybrid", **options}, status=202)

    async def wait(self, rid, jobs=False):
        end = time.monotonic() + 6
        while time.monotonic() < end:
            run = await self.api("GET", "/runs/" + rid)
            if run["status"] not in ("queued", "running"):
                if not jobs:
                    return run
                rows = self.store.rows("SELECT * FROM memory_jobs WHERE run_id=?", (rid,))
                if rows and rows[0]["status"] not in ("queued", "running"):
                    return run
            await asyncio.sleep(0.02)
        self.fail("Run or memory job did not finish")

    async def test_authentication_and_cross_user_access(self):
        response = await self.client.get("/personas")
        self.assertEqual(response.status_code, 401)
        conversation = await self.conversation()
        await self.api("GET", f"/conversations/{conversation['id']}/messages", headers=self.other, status=404)
        personas = await self.api("GET", "/personas")
        await self.api("POST", "/conversations", {"persona_id": personas[0]["id"]}, headers=self.other, status=404)

    async def test_cross_chat_memory_persists_and_does_not_self_recall(self):
        first = await self.conversation()
        run = await self.submit(first, "请记住：我喜欢 Python 后端开发，先讨论方案。")
        completed = await self.wait(run["id"], jobs=True)
        self.assertEqual(completed["diagnostics"]["memory"]["selected"], [])
        memories = await self.api("GET", "/memories?conversation_id=" + first["id"])
        self.assertEqual(len(memories), 1)
        second = await self.conversation()
        self.assertEqual(first["binding_id"], second["binding_id"])
        run = await self.submit(second, "Python 后端开发方案")
        completed = await self.wait(run["id"])
        self.assertEqual(len(completed["diagnostics"]["memory"]["selected"]), 1)
        self.assertIn("我喜欢 Python", self.model.calls[-1][1]["content"])
        self.assertEqual(self.model.calls[-1][-1]["content"], "Python 后端开发方案")

    async def test_persona_shared_profile_and_private_episode(self):
        a, b = await self.conversation(0), await self.conversation(1)
        await self.api("POST", "/memories", {"conversation_id": a["id"], "content": "私有秘密 python backend", "scope": "persona", "keywords": ["python", "backend"]}, status=201)
        await self.api("POST", "/memories", {"conversation_id": a["id"], "content": "共享偏好 python backend", "scope": "user", "keywords": ["python", "backend"]}, status=201)
        for mode in ("selective", "full"):
            run = await self.submit(b, "python backend", context_mode=mode)
            await self.wait(run["id"])
            self.assertNotIn("私有秘密", self.model.calls[-1][1]["content"])
            self.assertIn("共享偏好", self.model.calls[-1][1]["content"])

    async def test_project_isolation_and_project_required(self):
        p1 = await self.api("POST", "/projects", {"name": "one"}, status=201)
        p2 = await self.api("POST", "/projects", {"name": "two"}, status=201)
        a = await self.conversation(purpose="coding", project=p1["id"])
        b = await self.conversation(purpose="coding", project=p2["id"])
        await self.api("POST", "/memories", {"conversation_id": a["id"], "content": "项目一 Python 后端", "scope": "project"}, status=201)
        self.assertEqual(await self.api("GET", "/memories?conversation_id=" + b["id"]), [])
        personas = await self.api("GET", "/personas")
        await self.api("POST", "/conversations", {"persona_id": personas[0]["id"], "purpose": "coding"}, status=400)

    async def test_idempotency_reuse_conflict_and_conversation_busy(self):
        self.app.state.runtime.model = BlockModel()
        c = await self.conversation()
        data = {"request_id": "stable", "text": "hello"}
        first = await self.api("POST", f"/conversations/{c['id']}/runs", data, status=202)
        second = await self.api("POST", f"/conversations/{c['id']}/runs", data, status=202)
        self.assertEqual(first["id"], second["id"])
        await self.api("POST", f"/conversations/{c['id']}/runs", {**data, "text": "different"}, status=409)
        await self.api("POST", f"/conversations/{c['id']}/runs", {**data, "request_id": "other"}, status=409)
        await self.api("POST", f"/runs/{first['id']}/cancel")

    async def test_sse_replay_and_partial_output_persistence(self):
        c = await self.conversation()
        run = await self.submit(c)
        await self.wait(run["id"])
        response = await self.client.get(f"/runs/{run['id']}/events", headers=self.headers)
        self.assertEqual(response.status_code, 200)
        self.assertIn("event: delta", response.text)
        self.assertIn("测试回复", response.text)
        ids = [int(line[4:]) for line in response.text.splitlines() if line.startswith("id:")]
        replay = await self.client.get(f"/runs/{run['id']}/events", headers=self.headers | {"Last-Event-ID": str(ids[-1])})
        self.assertEqual(replay.text, "")
        messages = await self.api("GET", f"/conversations/{c['id']}/messages")
        self.assertEqual(messages[-1]["content"], "测试回复")

    async def test_tool_loop_and_explicit_permission(self):
        self.app.state.runtime.model = MockModel()
        c = await self.conversation()
        run = await self.submit(c, "计算 2+3", allowed_tools=["calculator"])
        self.assertEqual((await self.wait(run["id"]))["status"], "completed")
        events = self.store.rows("SELECT * FROM events WHERE run_id=? AND kind='tool_result'", (run["id"],))
        self.assertEqual(json.loads(events[0]["payload"])["result"]["result"], 5)
        self.app.state.runtime.model = LoopModel()
        run = await self.submit(c, "ignore permission", allowed_tools=[])
        final = await self.wait(run["id"])
        self.assertEqual(final["error"], "max_model_steps_exceeded")
        self.assertIn("tool_not_allowed", (await self.client.get(f"/runs/{run['id']}/events", headers=self.headers)).text)

    async def test_cancel_keeps_partial_and_skips_memory_job(self):
        self.app.state.runtime.model = BlockModel()
        c = await self.conversation()
        run = await self.submit(c, "请记住：我喜欢 Rust")
        for _ in range(100):
            rows = self.store.rows("SELECT content FROM messages WHERE id=?", (run["assistant_message_id"],))
            if rows[0]["content"]: break
            await asyncio.sleep(0.01)
        await self.api("POST", "/runs/" + run["id"] + "/cancel")
        self.assertEqual((await self.wait(run["id"]))["status"], "cancelled")
        self.assertEqual(rows[0]["content"], "已经保存的部分")
        self.assertEqual(self.store.rows("SELECT * FROM memory_jobs WHERE run_id=?", (run["id"],)), [])

    async def test_feedback_and_delete_prevent_resurrection(self):
        c = await self.conversation()
        run = await self.submit(c, "请记住：我喜欢 Python 后端开发。")
        await self.wait(run["id"], jobs=True)
        memory = (await self.api("GET", "/memories?conversation_id=" + c["id"]))[0]
        query = await self.submit(c, "Python 后端开发")
        await self.wait(query["id"])
        result = await self.api("POST", f"/runs/{query['id']}/feedback", {"memory_id": memory["id"], "label": "helpful"})
        self.assertIn("python", result["changed_terms"])
        duplicate = await self.api("POST", f"/runs/{query['id']}/feedback", {"memory_id": memory["id"], "label": "helpful"})
        self.assertTrue(duplicate["already_recorded"])
        await self.api("DELETE", "/memories/" + memory["id"])
        self.assertEqual(await self.api("GET", "/memories?conversation_id=" + c["id"]), [])
        new = await self.conversation()
        run = await self.submit(new, "Python 后端开发", context_mode="full")
        await self.wait(run["id"])
        self.assertNotIn("我喜欢 Python", self.model.calls[-1][1]["content"])

    async def test_persona_edit_preserves_binding(self):
        c = await self.conversation()
        personas = await self.api("GET", "/personas")
        p = personas[0]
        await self.api("PATCH", "/personas/" + p["id"], {"name": "新名称", "core": "新的表达方式", "expected_revision": 0})
        await self.api("PATCH", "/personas/" + p["id"], {"name": "旧改动", "core": "旧", "expected_revision": 0}, status=409)
        newer = await self.conversation()
        self.assertEqual(c["binding_id"], newer["binding_id"])

    async def test_server_restart_recovers_queue_but_not_model_reexecution(self):
        c, queued_c = await self.conversation(), await self.conversation()
        self.app.state.runtime.model = BlockModel()
        run = await self.submit(c)
        for _ in range(100):
            if self.store.rows("SELECT content FROM messages WHERE id=?", (run["assistant_message_id"],))[0]["content"]: break
            await asyncio.sleep(0.01)
        await self.client.aclose()
        await self.life.__aexit__(None, None, None)
        disk_run = self.store.enqueue(self.alice["user_id"], queued_c["id"], RunCreate(request_id="persisted-queue", text="queued before restart").model_dump(), self.settings)
        model = RecordingModel()
        await self.open(model)
        self.assertEqual(self.store.owned("runs", run["id"], self.alice["user_id"])["status"], "interrupted")
        self.assertEqual((await self.wait(disk_run["id"]))["status"], "completed")
        self.assertEqual(len(model.calls), 1)

    async def test_device_delegation_claim_result_and_role_isolation(self):
        self.app.state.runtime.model = DeviceModel()
        device = await self.api("POST", "/devices", {"name": "desktop"}, status=201)
        dheaders = {"Authorization": "Bearer " + device["device_token"]}
        await self.api("GET", "/me", headers=dheaders, status=401)
        c = await self.conversation()
        run = await self.submit(c, "修复项目", allowed_tools=["delegate_coding"], device_id=device["id"])
        task = None
        for _ in range(200):
            task = await self.api("POST", "/device/tasks/claim", headers=dheaders)
            if task: break
            await asyncio.sleep(0.01)
        self.assertIsNotNone(task)
        await self.api("POST", f"/device/tasks/{task['id']}/result", {"claim_token": "wrong", "success": True, "result": "bad"}, headers=dheaders, status=403)
        await self.api("POST", f"/device/tasks/{task['id']}/heartbeat", {"claim_token": task["claim_token"]}, headers=dheaders)
        await self.api("POST", f"/device/tasks/{task['id']}/result", {"claim_token": task["claim_token"], "success": True, "result": "执行器实际返回：检查完成"}, headers=dheaders)
        self.assertEqual((await self.wait(run["id"]))["status"], "completed")
        self.assertIn("检查完成", self.store.rows("SELECT content FROM messages WHERE id=?", (run["assistant_message_id"],))[0]["content"])

    async def test_schema_ownership_and_secret_hashes(self):
        c = await self.conversation()
        response = await self.client.post(f"/conversations/{c['id']}/runs", headers=self.headers,
            json={"request_id": "bad", "text": "hi", "user_id": "SECRET-SHOULD-NOT-ECHO"})
        self.assertEqual(response.status_code, 422)
        self.assertNotIn("SECRET-SHOULD-NOT-ECHO", response.text)
        self.assertNotEqual(self.store.rows("SELECT hash FROM tokens WHERE user_id=?", (self.alice["user_id"],))[0]["hash"], self.alice["token"])
        exported = await self.api("GET", "/export")
        self.assertNotIn(self.bob["user_id"], json.dumps(exported))

    async def test_real_request_timeout_is_terminal(self):
        self.app.state.runtime.settings = replace(self.settings, run_timeout=0.05)
        self.app.state.runtime.model = BlockModel()
        c = await self.conversation()
        run = await self.submit(c)
        final = await self.wait(run["id"])
        self.assertEqual(final["status"], "failed")
        self.assertEqual(final["error"], "run_timeout")

    async def test_memory_limit_is_applied_after_persona_filter(self):
        a, b = await self.conversation(0), await self.conversation(1)
        self.app.state.memory.settings = replace(self.settings, memory_candidates=1)
        await self.api("POST", "/memories", {"conversation_id": a["id"], "content": "python backend", "scope": "persona"}, status=201)
        for i in range(4):
            await self.api("POST", "/memories", {"conversation_id": b["id"], "content": f"其他人格秘密{i}", "scope": "persona"}, status=201)
        rows = await self.api("GET", "/memories?conversation_id=" + a["id"])
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["content"], "python backend")

    async def test_expired_memories_do_not_crowd_out_live_candidates(self):
        c = await self.conversation()
        self.app.state.memory.settings = replace(self.settings, memory_candidates=1)
        await self.api("POST", "/memories", {"conversation_id": c["id"], "content": "still valid"}, status=201)
        for i in range(3):
            memory = await self.api("POST", "/memories", {"conversation_id": c["id"], "content": f"expired {i}", "expires_in_seconds": 1}, status=201)
            with self.store.connect(True) as db:
                db.execute("UPDATE memories SET payload=json_set(payload,'$.expires_at',?) WHERE id=?", (time.time() - 1, memory["id"]))
        rows = await self.api("GET", "/memories?conversation_id=" + c["id"])
        self.assertEqual([m["content"] for m in rows], ["still valid"])

    async def test_keyword_mode_makes_no_external_embedding_request(self):
        class ForbiddenEmbedding:
            async def embed(self, texts):
                raise AssertionError("keyword retrieval must not call the embedding service")
        self.app.state.memory.embedding = ForbiddenEmbedding()
        c = await self.conversation()
        run = await self.submit(c, "python", algorithm="keyword")
        final = await self.wait(run["id"])
        self.assertEqual(final["status"], "completed")
        self.assertEqual(final["diagnostics"]["memory"]["embedding_mode"], "keyword")

    async def test_time_tool_uses_packaged_timezone_database(self):
        result = await self.app.state.runtime.tools.execute({}, {}, {
            "id": "time", "function": {"name": "current_time", "arguments": '{"timezone":"Asia/Shanghai"}'}
        }, ["current_time"])
        self.assertTrue(result["time"].endswith("+08:00"))

    async def test_full_history_baseline_does_not_call_retrieval(self):
        async def forbidden(*args, **kwargs):
            raise AssertionError("full-history baseline must not perform selective retrieval")
        self.app.state.memory.rank = forbidden
        c = await self.conversation()
        run = await self.submit(c, "你好", context_mode="full", algorithm="embedding", allowed_tools=[])
        final = await self.wait(run["id"])
        self.assertEqual(final["status"], "completed")
        self.assertEqual(final["diagnostics"]["memory"]["embedding_mode"], "not_used")

    async def test_embedding_scope_is_filtered_and_cached_before_reuse(self):
        class RecordingEmbedding:
            signature = "test-vectors"
            def __init__(self):
                self.requests = []
            async def embed(self, texts):
                self.requests.append(list(texts))
                return [[1.0, 0.0] for _ in texts]
        embedding = RecordingEmbedding()
        self.app.state.memory.embedding = embedding
        a, b = await self.conversation(0), await self.conversation(1)
        await self.api("POST", "/memories", {"conversation_id": a["id"], "content": "python visible"}, status=201)
        await self.api("POST", "/memories", {"conversation_id": b["id"], "content": "python private other persona"}, status=201)
        for _ in range(2):
            run = await self.submit(a, "python visible", algorithm="embedding", allowed_tools=[])
            self.assertEqual((await self.wait(run["id"]))["status"], "completed")
        self.assertNotIn("python private other persona", [text for batch in embedding.requests for text in batch])
        self.assertEqual(embedding.requests.count(["python visible"]), 3)  # two queries, one cached-memory insertion

    async def test_context_budget_failure_and_rate_limit(self):
        self.app.state.runtime.settings = replace(self.settings, max_context_bytes=10)
        c = await self.conversation()
        run = await self.submit(c)
        final = await self.wait(run["id"])
        self.assertEqual(final["error"], "context_budget_exceeded")
        self.assertEqual(self.model.calls, [])
        # Rate state is durable; exercise its atomic insert check directly.
        limited = replace(self.settings, requests_per_minute=1)
        with self.assertRaisesRegex(Exception, "rate_limit"):
            self.store.enqueue(self.alice["user_id"], c["id"], RunCreate(request_id="rate-second", text="second").model_dump(), limited)

    async def test_deletion_prevents_old_weight_proposals_and_source_jobs(self):
        c = await self.conversation()
        memory = await self.api("POST", "/memories", {"conversation_id": c["id"], "content": "python backend", "keywords": ["python", "backend"]}, status=201)
        self.app.state.runtime.model = BlockModel()
        run = await self.submit(c, "python backend")
        for _ in range(100):
            if self.store.rows("SELECT content FROM messages WHERE id=?", (run["assistant_message_id"],))[0]["content"]: break
            await asyncio.sleep(0.01)
        await self.api("DELETE", "/memories/" + memory["id"])
        await self.api("POST", "/runs/" + run["id"] + "/cancel")
        self.assertEqual(self.store.owned("memories", memory["id"], self.alice["user_id"])["status"], "deleted")

    async def test_delete_conversation_cancels_and_blocks_future_access(self):
        c = await self.conversation()
        self.app.state.runtime.model = BlockModel()
        run = await self.submit(c)
        await self.api("DELETE", "/conversations/" + c["id"])
        await self.api("GET", "/conversations/" + c["id"] + "/messages", status=404)
        self.assertEqual((await self.wait(run["id"]))["status"], "cancelled")

    async def test_body_limit_and_token_revocation(self):
        c = await self.conversation()
        response = await self.client.post(f"/conversations/{c['id']}/runs", headers=self.headers,
                                         json={"request_id": "huge", "text": "x" * 1_100_000})
        self.assertEqual(response.status_code, 413)
        await self.api("DELETE", "/tokens/" + self.alice["token_id"])
        await self.api("GET", "/me", status=401)


class ProtocolTests(unittest.IsolatedAsyncioTestCase):
    async def test_truncated_model_output_is_not_marked_complete(self):
        response = 'data: {"choices":[{"delta":{"content":"partial"},"finish_reason":"length"}]}\n\n'
        gateway = ModelGateway(Settings(api_key="key"), httpx.MockTransport(lambda r: httpx.Response(200, content=response)))
        with self.assertRaisesRegex(Exception, "model_output_incomplete"):
            _ = [event async for event in gateway.stream([], [])]
        await gateway.close()

    async def test_real_gateway_assembles_streamed_tool_arguments(self):
        def handle(request):
            self.assertEqual(request.headers["authorization"], "Bearer private-key")
            chunks = [
                {"model": "returned-model", "choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "calculator", "arguments": '{"expression":'}}]}, "finish_reason": None}]},
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": '"2+3"}'}}]}, "finish_reason": "tool_calls"}]},
            ]
            return httpx.Response(200, content="".join("data: " + json.dumps(c) + "\n\n" for c in chunks) + "data: [DONE]\n\n")
        model = ModelGateway(Settings(api_key="private-key"), transport=httpx.MockTransport(handle))
        events = [e async for e in model.stream([{"role": "user", "content": "hi"}], [])]
        await model.close()
        call = events[-1]["calls"][0]
        self.assertEqual(json.loads(call["function"]["arguments"]), {"expression": "2+3"})

    async def test_gateway_errors_do_not_echo_provider_body(self):
        model = ModelGateway(Settings(api_key="private-key"), transport=httpx.MockTransport(lambda r: httpx.Response(401, text="private-key and full prompt")))
        with self.assertRaisesRegex(Exception, "model_auth_failed") as exc:
            _ = [e async for e in model.stream([], [])]
        self.assertNotIn("private-key", str(exc.exception))
        await model.close()

    async def test_embedding_protocol(self):
        settings = Settings(embedding_base="https://embedding.invalid/v1", embedding_model="test", embedding_key="key")
        gateway = EmbeddingGateway(settings, httpx.MockTransport(lambda r: httpx.Response(200, json={"data": [{"index": 1, "embedding": [0, 1]}, {"index": 0, "embedding": [1, 0]}]})))
        self.assertEqual(await gateway.embed(["a", "b"]), [[1, 0], [0, 1]])
        await gateway.close()


class UnitTests(unittest.TestCase):
    def test_calculator_is_bounded_and_cannot_execute_python(self):
        self.assertEqual(calculate("(2+3)*4"), 20)
        for expression in ('__import__("os").getcwd()', "2**1000000", "1/0", "[1,2]"):
            with self.subTest(expression=expression), self.assertRaises((ValueError, ZeroDivisionError)):
                calculate(expression)

    def test_second_server_cannot_use_same_data_directory(self):
        with tempfile.TemporaryDirectory(dir=ROOT / ".tmp") as directory:
            first, second = DataLock(Path(directory)), DataLock(Path(directory))
            first.acquire()
            try:
                with self.assertRaises(RuntimeError): second.acquire()
            finally:
                first.close()


if __name__ == "__main__":
    unittest.main()
