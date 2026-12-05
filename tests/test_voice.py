import asyncio
import base64
import io
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock
import wave

import httpx

from solvera_server.api import create_app
from solvera_server.client import AgentClient
from solvera_server.config import Settings
from solvera_server.voice import VoiceProcess, inspect_wave


ROOT = Path(__file__).resolve().parents[1]
(ROOT / ".tmp").mkdir(exist_ok=True)


def wav(seconds=1, sample=1, rate=16000):
    value = io.BytesIO()
    with wave.open(value, "wb") as writer:
        writer.setparams((1, 2, rate, 0, "NONE", "not compressed"))
        writer.writeframes(sample.to_bytes(2, "little") * int(seconds * rate))
    return value.getvalue()


class VoiceTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="voice-test-", dir=ROOT / ".tmp")
        self.app = create_app(Settings(data_dir=Path(self.temp.name), provider="mock", voice_provider="mock", gate_mode="keyword",
                                       voice_timeout=10, voice_requests_per_minute=30, run_timeout=5, voice_reference_enabled=True))
        self.life = self.app.router.lifespan_context(self.app)
        await self.life.__aenter__()
        store = self.app.state.store
        self.headers = {"Authorization": "Bearer " + store.create_user("alice")["token"]}
        self.other = {"Authorization": "Bearer " + store.create_user("bob")["token"]}
        self.http = httpx.AsyncClient(transport=httpx.ASGITransport(app=self.app), base_url="http://test")
        self.pid = (await self.http.get("/personas", headers=self.headers)).json()[0]["id"]
        self.cid = (await self.http.post("/conversations", headers=self.headers, json={"persona_id": self.pid})).json()["id"]

    async def asyncTearDown(self):
        await self.http.aclose()
        await self.life.__aexit__(None, None, None)
        self.temp.cleanup()

    async def upload(self, path, data=None, headers=None):
        return await self.http.post(path, content=data if data is not None else wav(),
                                    headers={**(headers if headers is not None else self.headers), "Content-Type": "audio/wav"})

    async def wait(self, rid):
        for _ in range(200):
            run = (await self.http.get("/runs/" + rid, headers=self.headers)).json()
            if run["status"] not in ("queued", "running"):
                return run
            await asyncio.sleep(.03)
        self.fail("voice run did not finish")

    async def test_voice_flow_uses_existing_chat_and_memory(self):
        caps = (await self.http.get("/voice/capabilities", headers=self.headers)).json()
        self.assertTrue(caps["mock"])
        old = await self.http.get("/voice-test")
        self.assertEqual(old.status_code, 307)
        self.assertEqual(old.headers["location"], "/#voice")
        self.assertIn("voiceReferenceFile", (await self.http.get("/")).text)
        self.assertEqual((await self.http.get("/test-client/voice.js")).status_code, 200)
        transcript = await self.upload("/voice/transcribe")
        self.assertEqual(transcript.status_code, 200, transcript.text)
        self.assertTrue(transcript.json()["mock"])
        self.assertEqual(transcript.json()["language"], "zh")
        path = f"/conversations/{self.cid}/voice-runs?request_id=voice-one"
        first = await self.upload(path)
        self.assertEqual(first.status_code, 202, first.text)
        rid = first.json()["id"]
        self.assertEqual(first.json()["transcript"], transcript.json()["text"])
        self.assertEqual((await self.upload(path)).json()["id"], rid)
        self.assertEqual((await self.upload(path, wav(sample=2))).status_code, 409)
        self.assertEqual((await self.upload(path, headers=self.other)).status_code, 404)
        run = await self.wait(rid)
        self.assertEqual(run["status"], "completed", run)
        self.assertEqual(run["input"]["algorithm"], "adaptive")
        self.assertIn("memory", run["diagnostics"])
        rows = (await self.http.get(f"/conversations/{self.cid}/messages", headers=self.headers)).json()
        self.assertEqual(rows[0]["content"], first.json()["transcript"])
        self.assertEqual(len(rows), 2)
        voice = await self.http.patch(f"/personas/{self.pid}/voice", headers=self.headers,
                                      json={"voice":"male_low", "speed":1.1})
        self.assertEqual(voice.json(), {"voice":"male_low", "speed":1.1})
        self.assertEqual((await self.http.get(f"/personas/{self.pid}/voice", headers=self.other)).status_code, 404)
        speech = await self.http.post(f"/runs/{rid}/speech", headers=self.headers)
        self.assertEqual(speech.status_code, 200, speech.text if speech.status_code != 200 else "")
        self.assertEqual(speech.headers["content-type"], "audio/wav")
        self.assertEqual(speech.headers["x-voice-provider"], "mock")
        self.assertGreater(inspect_wave(speech.content, output=True), 0)
        self.assertEqual((await self.http.post(f"/runs/{rid}/speech", headers=self.other)).status_code, 404)
        direct = await self.http.post("/voice/synthesize", headers=self.headers, json={"text":"测试"})
        self.assertEqual(direct.status_code, 200)
        self.assertEqual(self.app.state.voice.backend.process.returncode, None)
        self.assertEqual((await self.http.get("/export", headers=self.headers)).json()["persona_voices"][0]["voice"], "male_low")

    async def test_reference_consent_one_shot_binding_and_removal(self):
        cap = (await self.http.get("/voice/capabilities", headers=self.headers)).json()
        self.assertTrue(cap["reference_enabled"])
        self.assertTrue(cap["reference_consent_required"])
        body = {"reference_audio": base64.b64encode(wav(seconds=3)).decode("ascii"),
                "reference_text":"合成测试样本", "consent":True}
        target = {**body, "text":"测试音色模仿"}
        url = f"/personas/{self.pid}/voice/reference"
        self.assertEqual((await self.http.post("/voice/imitate", json=target)).status_code, 401)
        denied = await self.http.post("/voice/imitate", headers=self.headers, json={**target, "consent":False})
        self.assertEqual(denied.status_code, 422)
        self.assertEqual(denied.json()["error"], "voice_reference_consent_required")
        self.assertEqual((await self.http.post("/voice/imitate", headers=self.headers, json={**target, "reference_audio":"not base64!"})).status_code, 422)
        self.assertEqual((await self.http.post("/voice/imitate", headers=self.headers, json={**target, "reference_audio":base64.b64encode(wav()).decode()})).status_code, 422)
        mocked = await self.http.post("/voice/imitate", headers=self.headers, json=target)
        self.assertEqual(mocked.status_code, 200, mocked.text if mocked.is_error else "")
        self.assertEqual(mocked.headers["x-voice-mode"], "reference")
        self.assertEqual(mocked.headers["x-voice-provider"], "mock")
        self.assertFalse((await self.http.get(url, headers=self.headers)).json()["has_reference"])
        saved = await self.http.post(url, headers=self.headers, json=body)
        self.assertEqual(saved.status_code, 200, saved.text)
        self.assertTrue(saved.json()["active"])
        self.assertEqual(saved.json()["reference_text"], body["reference_text"])
        self.assertNotIn("audio", saved.json())
        for method in ("GET", "POST", "DELETE"):
            response = await self.http.request(method, url, headers=self.other, **({"json":body} if method=="POST" else {}))
            self.assertEqual(response.status_code, 404)
        exported = (await self.http.get("/export", headers=self.headers)).json()["persona_voice_references"]
        self.assertEqual(len(exported), 1)
        self.assertNotIn("audio", exported[0])
        run = await self.http.post(f"/conversations/{self.cid}/runs", headers=self.headers, json={"request_id":"ref-run", "text":"你好"})
        rid = run.json()["id"]
        self.assertEqual((await self.wait(rid))["status"], "completed")
        speech = await self.http.post(f"/runs/{rid}/speech", headers=self.headers)
        self.assertEqual(speech.headers["x-voice-mode"], "reference")
        removed = await self.http.delete(url, headers=self.headers)
        self.assertEqual(removed.json(), {"has_reference":False,"active":False})
        fallback = await self.http.post(f"/runs/{rid}/speech", headers=self.headers)
        self.assertEqual(fallback.headers["x-voice-mode"], "preset")
        self.assertFalse(self.app.state.store.rows("SELECT * FROM persona_voice_references"))

    async def test_reference_auto_transcription_and_disabled_switch(self):
        from dataclasses import replace
        body = {"reference_audio":base64.b64encode(wav(seconds=2)).decode(), "reference_text":"", "consent":True}
        url = f"/personas/{self.pid}/voice/reference"
        result = await self.http.post(url, headers=self.headers, json=body)
        self.assertEqual(result.status_code, 200, result.text)
        self.assertEqual(result.json()["reference_text"], "这是一段模拟语音测试。")
        service = self.app.state.voice
        service.settings = replace(service.settings, voice_reference_enabled=False)
        self.assertFalse((await self.http.get(url, headers=self.headers)).json()["active"])
        result = await self.http.post("/voice/imitate", headers=self.headers, json={**body,"text":"测试"})
        self.assertEqual(result.status_code, 503)
        self.assertEqual(result.json()["error"], "voice_reference_disabled")
        self.assertEqual((await self.http.delete(url, headers=self.headers)).status_code, 200)

    async def test_validation_and_request_limits(self):
        self.assertEqual((await self.upload("/voice/transcribe", headers={})).status_code, 401)
        self.assertEqual((await self.upload("/voice/transcribe", b"not a wav")).status_code, 422)
        self.assertEqual((await self.upload("/voice/transcribe", wav(seconds=61))).status_code, 422)
        valid_large = await self.upload("/voice/transcribe", wav(seconds=34))
        self.assertEqual(valid_large.status_code, 200, valid_large.text)
        too_large = await self.upload("/voice/transcribe", b"x" * (12 * 1024 * 1024 + 1))
        self.assertEqual(too_large.status_code, 413)
        self.assertEqual((await self.http.post("/voice/transcribe", headers=self.headers, json={})).status_code, 415)
        self.assertEqual((await self.http.post("/voice/synthesize", headers=self.headers, json={"text":"x"*1001})).status_code, 422)
        self.assertEqual((await self.http.post("/voice/synthesize", headers=self.headers, json={"text":"测试", "voice":"unknown"})).status_code, 422)
        self.assertEqual((await self.http.post("/voice/synthesize", headers=self.headers, json={"text":"测试", "speed":2})).status_code, 422)

    async def test_disabled_provider(self):
        from dataclasses import replace
        disabled = self.app.state.voice
        disabled.settings = replace(disabled.settings, voice_provider="disabled")
        response = await self.upload("/voice/transcribe")
        self.assertEqual(response.status_code, 503)
        self.assertEqual(response.json()["error"], "voice_disabled")


class VoiceClientTests(unittest.TestCase):
    def test_http_sdk_audio_formats(self):
        requests = []
        def handler(request):
            requests.append(request)
            if request.url.path.endswith("voice-runs"):
                return httpx.Response(202, json={"id":"run", "transcript":"你好"})
            if request.url.path.endswith("speech"):
                return httpx.Response(200, content=wav(), headers={"content-type":"audio/wav",
                    "x-speech-truncated":"true", "x-voice-provider":"mock"})
            if request.url.path.endswith("imitate"):
                return httpx.Response(200, content=wav(), headers={"content-type":"audio/wav",
                    "x-voice-mode":"reference", "x-voice-provider":"mock"})
            return httpx.Response(200, json={"text":"你好"})
        with AgentClient("http://test", "user-token", transport=httpx.MockTransport(handler)) as client:
            self.assertEqual(client.transcribe(wav())["text"], "你好")
            self.assertEqual(client.start_voice_run("cid", wav(), request_id="stable")["id"], "run")
            result = client.synthesize_reply("run")
            self.assertTrue(result.truncated)
            self.assertEqual(result.provider, "mock")
            self.assertEqual(result.wav, wav())
            imitation = client.imitate("测试", wav(seconds=3), consent=True)
            self.assertEqual(imitation.mode, "reference")
            client.set_voice_reference("pid", wav(seconds=3), consent=True, reference_text="参考")
            client.clear_voice_reference("pid")
        self.assertEqual(requests[1].url.params["request_id"], "stable")
        self.assertEqual(requests[0].headers["content-type"], "audio/wav")
        self.assertTrue(json.loads(requests[3].content)["consent"])
        self.assertEqual(base64.b64decode(json.loads(requests[4].content)["reference_audio"]), wav(seconds=3))
        self.assertTrue(all(r.headers["authorization"] == "Bearer user-token" for r in requests))


class VoiceWorkerEnvironmentTests(unittest.TestCase):
    def test_local_worker_disables_remote_hub_kernels(self):
        captured = {}

        async def fake_exec(*args, **kwargs):
            captured.update(kwargs)
            return SimpleNamespace(returncode=None)

        with tempfile.TemporaryDirectory(dir=ROOT / ".tmp") as folder, \
                mock.patch("solvera_server.voice.asyncio.create_subprocess_exec", new=fake_exec):
            process = VoiceProcess(Settings(data_dir=Path(folder), voice_provider="local"))
            asyncio.run(process.start())
            process.process = None
        self.assertEqual(captured["env"]["USE_HUB_KERNELS"], "NO")
        self.assertEqual(captured["env"]["TRANSFORMERS_OFFLINE"], "1")
