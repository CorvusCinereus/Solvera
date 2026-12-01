import json
import unittest

import httpx

from solvera_server.client import AgentAPIError, AgentClient, AgentConnectionError


TOKEN = "test-client-token"


def sse(cursor, kind, data):
    return f"id: {cursor}\nevent: {kind}\ndata: {json.dumps(data, ensure_ascii=False)}\n\n".encode()


class BrokenStream(httpx.SyncByteStream):
    def __iter__(self):
        yield sse(1, "delta", {"text": "你好"})
        yield b'id: 2\nevent: delta\ndata: {"text":"truncated"}'
        raise httpx.ReadError("incomplete stream")


class ClientTests(unittest.TestCase):
    def client(self, handler, **kwargs):
        return AgentClient("https://agent.example.invalid:8000", TOKEN, retry_delay=0,
                           transport=httpx.MockTransport(handler), **kwargs)

    def test_session_creation_and_same_conversation_reuse(self):
        calls = []

        def handle(request):
            self.assertEqual(request.headers["Authorization"], "Bearer " + TOKEN)
            body = json.loads(request.content) if request.content else None
            calls.append((request.url.path, body))
            if request.url.path == "/conversations":
                return httpx.Response(201, json={"id": "conversation-1"})
            return httpx.Response(202, json={"id": f"run-{len(calls)}", "conversation_id": "conversation-1"})

        with self.client(handle) as client:
            cid = client.create_conversation("persona-1", project_id="project-1", purpose="coding", title="Python后端")["id"]
            client.start_run(cid, "第一轮")
            client.start_run(cid, "第二轮", allowed_tools=[])
        self.assertEqual(calls[0][1], {"persona_id": "persona-1", "purpose": "coding", "project_id": "project-1", "title": "Python后端"})
        self.assertEqual([path for path, _ in calls[1:]], ["/conversations/conversation-1/runs"] * 2)
        self.assertEqual(calls[1][1]["algorithm"], "adaptive")
        self.assertIsNone(calls[1][1]["recent_turns"])
        self.assertEqual(calls[2][1]["allowed_tools"], [])
        self.assertNotEqual(calls[1][1]["request_id"], calls[2][1]["request_id"])

    def test_submit_retry_preserves_entire_body_and_idempotency_key(self):
        submitted = []

        def handle(request):
            submitted.append(request.content)
            if len(submitted) == 1:
                raise httpx.ReadError("reply lost after acceptance")
            if len(submitted) == 2:
                return httpx.Response(503, json={"error": "temporarily_unavailable"})
            return httpx.Response(202, json={"id": "existing-run"})

        with self.client(handle) as client:
            run = client.start_run("conversation", "你好", allowed_tools=["calculator"])
        self.assertEqual(run["id"], "existing-run")
        self.assertEqual(submitted, [submitted[0]] * 3)
        self.assertTrue(json.loads(submitted[0])["request_id"])

    def test_non_idempotent_conversation_creation_does_not_retry(self):
        attempts = []

        def handle(request):
            attempts.append(request.url.path)
            raise httpx.ReadError("reply lost")

        with self.client(handle) as client, self.assertRaises(AgentConnectionError):
            client.create_conversation("persona")
        self.assertEqual(attempts, ["/conversations"])

    def test_request_id_available_when_transient_submit_retry_exhausted(self):
        def handle(request):
            return httpx.Response(503, json={"error": "temporarily_unavailable"})

        with self.client(handle, retries=1) as client, self.assertRaises(AgentAPIError) as raised:
            client.start_run("conversation", "hello", request_id="stable-request")
        self.assertEqual(raised.exception.request_id, "stable-request")

    def test_sse_reconnect_replays_truncated_record_and_suppresses_duplicate(self):
        cursors = []

        def handle(request):
            self.assertEqual(request.url.path, "/runs/run-1/events")
            cursors.append(int(request.url.params["after"]))
            if len(cursors) == 1:
                return httpx.Response(200, stream=BrokenStream())
            content = b": heartbeat\n\n" + sse(1, "delta", {"text": "你好"}) + sse(2, "delta", {"text": "世界"}) + sse(3, "done", {"status": "completed"})
            return httpx.Response(200, content=content)

        with self.client(handle) as client:
            events = list(client.stream_run("run-1"))
        self.assertEqual(cursors, [0, 1])
        self.assertEqual([e.cursor for e in events], [1, 2, 3])
        self.assertEqual("".join(e.data["text"] for e in events if e.kind == "delta"), "你好世界")

    def test_sse_exhaustion_reports_existing_run_and_last_complete_cursor(self):
        def handle(request):
            if request.url.params["after"] == "0":
                return httpx.Response(200, stream=BrokenStream())
            raise httpx.ReadError("disconnected")

        with self.client(handle, retries=1) as client, self.assertRaises(AgentConnectionError) as raised:
            list(client.stream_run("run-1"))
        self.assertEqual(raised.exception.run_id, "run-1")
        self.assertEqual(raised.exception.after, 1)

    def test_chat_reads_persisted_reply_across_message_pages(self):
        cursors = []

        def handle(request):
            if request.url.path == "/conversations/c/runs":
                return httpx.Response(202, json={"id": "r"})
            if request.url.path == "/runs/r/events":
                return httpx.Response(200, content=sse(9, "delta", {"text": "partial stream"}) + sse(10, "done", {}))
            if request.url.path == "/runs/r":
                return httpx.Response(200, json={"id": "r", "conversation_id": "c", "assistant_message_id": "m501", "status": "completed", "response_model": "actual-model", "usage": {"total_tokens": 15}, "error": ""})
            if request.url.path == "/conversations/c/messages":
                after = int(request.url.params["after"])
                cursors.append(after)
                self.assertEqual(request.url.params["limit"], "500")
                if after == 0:
                    return httpx.Response(200, json=[{"id": f"m{i}", "seq": i, "content": "earlier"} for i in range(1, 501)])
                return httpx.Response(200, json=[{"id": "m501", "seq": 501, "content": "persisted complete answer"}])
            self.fail("Unexpected route: " + request.url.path)

        seen = []
        with self.client(handle) as client:
            reply = client.chat("c", "prompt", on_event=seen.append, request_id="key1")
        self.assertEqual([e.cursor for e in seen], [9, 10])
        self.assertEqual(cursors, [0, 500])
        self.assertEqual(reply.text, "persisted complete answer")
        self.assertEqual(reply.response_model, "actual-model")
        self.assertEqual(reply.usage, {"total_tokens": 15})

    def test_terminal_run_can_resume_after_terminal_cursor_and_read_failure_partial(self):
        def handle(request):
            if request.url.path == "/runs/r/events":
                self.assertEqual(request.url.params["after"], "99")
                return httpx.Response(200, content=b"")
            if request.url.path == "/runs/r":
                return httpx.Response(200, json={"id": "r", "conversation_id": "c", "assistant_message_id": "m", "status": "failed", "error": "run_timeout"})
            return httpx.Response(200, json=[{"id": "m", "seq": 1, "content": "partial"}])

        with self.client(handle) as client:
            self.assertEqual(list(client.stream_run("r", after=99)), [])
            reply = client.get_reply("r")
        self.assertEqual((reply.status, reply.text, reply.error), ("failed", "partial", "run_timeout"))

    def test_reply_uses_direct_persisted_answer_on_current_server(self):
        def handle(request):
            self.assertEqual(request.url.path, "/runs/r")
            return httpx.Response(200, json={"id": "r", "conversation_id": "c", "assistant_message_id": "m", "status": "completed", "answer": "saved"})
        with self.client(handle) as client:
            self.assertEqual(client.get_reply("r").text, "saved")

    def test_error_responses_do_not_echo_raw_response_body_or_retry_conflicts(self):
        attempts = []

        def handle(request):
            attempts.append(request.url.path)
            return httpx.Response(409, text=f"<html>private context: {TOKEN}</html>")

        with self.client(handle) as client, self.assertRaises(AgentAPIError) as raised:
            client.start_run("c", "prompt", request_id="same")
        self.assertEqual(len(attempts), 1)
        self.assertNotIn(TOKEN, str(raised.exception))
        self.assertEqual(raised.exception.status_code, 409)


if __name__ == "__main__":
    unittest.main()
