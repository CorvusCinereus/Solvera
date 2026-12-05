import asyncio
from contextlib import nullcontext
from dataclasses import replace
import json
from pathlib import Path
import struct
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, patch

import httpx

from solvera_server.api import create_app
from solvera_server.config import Settings
from solvera_server.image_worker import FluxPipeline, MODEL_ID, WorkerError
from solvera_server.images import ImageProcess, ImageService
from solvera_server.models import MockModel
from solvera_server.storage import Store


ROOT = Path(__file__).resolve().parents[1]
(ROOT / ".tmp").mkdir(exist_ok=True)


class BlockingBackend:
    def __init__(self):
        self.entered = asyncio.Event()
        self.stopped = asyncio.Event()

    async def generate(self, job, path):
        path.write_bytes(b"partial")
        self.entered.set()
        try:
            await asyncio.Future()
        finally:
            self.stopped.set()

    async def close(self):
        pass


class ImageBlockingChat(MockModel):
    async def stream(self, messages, tools):
        if messages[-1]["role"] == "tool":
            await asyncio.sleep(100)
            yield {"type":"delta", "text":"unexpected"}
        else:
            yield {"type":"tools", "calls":[{"id":"image-call", "type":"function", "function":{"name":"generate_image", "arguments":'{"prompt":"A dog.","width":256,"height":256}'}}]}


class BaseImageTest(unittest.IsolatedAsyncioTestCase):
    provider = "mock"
    blocking = False

    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="image-test-", dir=ROOT / ".tmp")
        self.settings = Settings(data_dir=Path(self.temp.name), provider="mock", image_provider=self.provider, image_timeout=8,
                                 image_max_pending_per_user=2, image_requests_per_minute=30, run_timeout=5)
        self.backend = BlockingBackend() if self.blocking else None
        self.app = create_app(self.settings, image_backend=self.backend)
        self.life = self.app.router.lifespan_context(self.app)
        await self.life.__aenter__()
        self.store = self.app.state.store
        self.images = self.app.state.images
        self.user = self.store.create_user("image-owner")
        self.other = self.store.create_user("image-other")
        self.headers = {"Authorization": "Bearer " + self.user["token"]}
        self.other_headers = {"Authorization": "Bearer " + self.other["token"]}
        self.http = httpx.AsyncClient(transport=httpx.ASGITransport(app=self.app), base_url="http://test")
        personas = await self.json("GET", "/personas")
        self.cid = (await self.json("POST", "/conversations", {"persona_id":personas[0]["id"]}, status=201))["id"]

    async def asyncTearDown(self):
        await self.http.aclose()
        await self.life.__aexit__(None,None,None)
        self.temp.cleanup()

    async def json(self, method, path, data=None, *, headers=None, status=200):
        response = await self.http.request(method,path,json=data,headers=self.headers if headers is None else headers)
        self.assertEqual(response.status_code,status,response.text)
        return response.json()

    async def create(self, key="one", **values):
        return await self.json("POST",f"/conversations/{self.cid}/images", {"request_id":key,"prompt":"A dog.","width":256,"height":320,"seed":0,**values}, status=202)

    async def wait(self, ident, *, run=False):
        for _ in range(350):
            row = await self.json("GET",("/runs/" if run else "/images/")+ident)
            if row["status"] not in ("queued","running"):
                return row
            await asyncio.sleep(.025)
        self.fail("job did not finish")


class ImageTests(BaseImageTest):
    async def test_actual_worker_png_idempotency_and_account_isolation(self):
        cap = await self.json("GET","/images/capabilities")
        self.assertTrue(cap["mock"])
        first = await self.create()
        same = await self.create()
        self.assertEqual(first["id"],same["id"])
        await self.json("POST",f"/conversations/{self.cid}/images", {"request_id":"one","prompt":"Different"},status=409)
        final = await self.wait(first["id"])
        self.assertEqual(final["status"],"completed")
        self.assertEqual(final["model"],"mock-image-fixture")
        self.assertTrue(final["mock"])
        self.assertEqual(final["seed"],0)
        self.assertNotIn("output_path",final)
        encoded = await self.http.get(final["file_url"],headers=self.headers)
        self.assertEqual(encoded.status_code,200)
        self.assertEqual(encoded.headers["content-type"],"image/png")
        self.assertEqual(struct.unpack("!2I",encoded.content[16:24]),(256,320))
        self.assertEqual(encoded.content[:8],b"\x89PNG\r\n\x1a\n")
        self.assertIn(b"MOCK fixture",encoded.content)
        self.assertEqual(len(encoded.content),final["output_bytes"])
        pid = self.images.backend.process.pid
        another = await self.wait((await self.create("two"))["id"])
        second = await self.http.get(another["file_url"],headers=self.headers)
        self.assertEqual(second.content,encoded.content)
        self.assertEqual(self.images.backend.process.pid,pid)
        await self.json("GET",final["status_url"],headers=self.other_headers,status=404)
        self.assertEqual((await self.http.get(final["file_url"],headers=self.other_headers)).status_code,404)
        self.assertEqual((await self.http.get(final["file_url"])).status_code,401)
        await self.json("GET",f"/conversations/{self.cid}/images",headers=self.other_headers,status=404)

    async def test_chat_tool_records_image_attachment_and_sse(self):
        run = await self.json("POST",f"/conversations/{self.cid}/runs", {"request_id":"image-chat","text":"生成图片：一只小狗","allowed_tools":["generate_image"]},status=202)
        terminal = await self.wait(run["id"],run=True)
        self.assertEqual(terminal["status"],"completed")
        self.assertEqual(len(terminal["images"]),1)
        image = await self.wait(terminal["images"][0]["id"])
        self.assertEqual(image["status"],"completed")
        self.assertEqual(image["run_id"],run["id"])
        events = await self.http.get(f"/runs/{run['id']}/events",headers=self.headers)
        self.assertIn("event: image_task",events.text)
        self.assertIn(image["id"],events.text)
        denied = await self.app.state.runtime.tools.execute({"id":"x"},{"id":self.cid}, {"id":"not-allowed","function":{"name":"generate_image","arguments":"{}"}}, [])
        self.assertEqual(denied,{"error":"tool_not_allowed"})

    async def test_dimension_validation_and_logical_conversation_deletion(self):
        for invalid in ({"width":257}, {"height":2048}, {"seed":-1}, {"prompt":""}, {"model_path":"bad"}):
            await self.json("POST",f"/conversations/{self.cid}/images", {"request_id":"invalid","prompt":"A dog.",**invalid}, status=422)
        img = await self.wait((await self.create())["id"])
        await self.json("DELETE",f"/conversations/{self.cid}")
        self.assertEqual((await self.http.get(img["file_url"],headers=self.headers)).status_code,404)
        await self.json("GET",img["status_url"],status=404)


class ImageControlTests(BaseImageTest):
    blocking = True

    async def test_queue_limits_cancel_and_unfinished_file(self):
        first = await self.create("first")
        await asyncio.wait_for(self.backend.entered.wait(),3)
        queued = await self.create("second")
        await self.json("POST",f"/conversations/{self.cid}/images", {"request_id":"third","prompt":"A dog."},status=429)
        self.assertEqual((await self.http.get(f"/images/{first['id']}/file",headers=self.headers)).status_code,409)
        cancelled = await self.json("POST",f"/images/{queued['id']}/cancel")
        self.assertEqual(cancelled["status"],"cancelled")
        await self.json("POST",f"/images/{first['id']}/cancel")
        await asyncio.wait_for(self.backend.stopped.wait(),3)
        for _ in range(60):
            if not self.images.path(self.images.get(self.user["user_id"],first["id"]),staging=True).exists():
                break
            await asyncio.sleep(.02)
        self.assertFalse(self.images.path(self.images.get(self.user["user_id"],first["id"]),staging=True).exists())

    async def test_time_limit_and_cancellation_of_parent_run(self):
        self.images.settings = replace(self.settings,image_timeout=.2)
        failed = await self.wait((await self.create("timeout"))["id"])
        self.assertEqual((failed["status"],failed["error"]),("failed","image_generation_timeout"))
        await asyncio.wait_for(self.backend.stopped.wait(),3)
        self.images.settings = self.settings
        self.backend.entered.clear(); self.backend.stopped.clear()
        self.app.state.runtime.model = ImageBlockingChat()
        run = await self.json("POST",f"/conversations/{self.cid}/runs", {"request_id":"cancel-parent","text":"画图","allowed_tools":["generate_image"]},status=202)
        await asyncio.wait_for(self.backend.entered.wait(),3)
        await self.json("POST",f"/runs/{run['id']}/cancel")
        terminal = await self.wait(run["id"],run=True)
        self.assertEqual(terminal["status"],"cancelled")
        self.assertEqual(terminal["images"][0]["status"],"cancelled")
        await asyncio.wait_for(self.backend.stopped.wait(),3)


class DisabledImageTests(BaseImageTest):
    provider = "disabled"

    async def test_disabled_does_not_start_process_or_break_chat(self):
        self.assertFalse((await self.json("GET","/images/capabilities"))["enabled"])
        await self.json("POST",f"/conversations/{self.cid}/images", {"request_id":"one","prompt":"A dog."},status=503)
        await self.json("POST",f"/conversations/{self.cid}/runs", {"request_id":"drawing","text":"画图","allowed_tools":["generate_image"]},status=503)
        normal = await self.json("POST",f"/conversations/{self.cid}/runs", {"request_id":"chat","text":"你好"},status=202)
        self.assertEqual((await self.wait(normal["id"],run=True))["status"],"completed")
        self.assertIsNone(self.images.backend.process)


class ImageWorkerTests(unittest.TestCase):
    def test_cpu_uses_cpu_generator_and_never_touches_cuda(self):
        pipe = MagicMock()
        image = MagicMock()
        pipe.return_value = SimpleNamespace(images=[image])
        loader = MagicMock(return_value=pipe)
        generator = MagicMock()
        generator.manual_seed.return_value = generator
        cuda = SimpleNamespace(is_available=MagicMock(return_value=False), is_bf16_supported=MagicMock(),
                               synchronize=MagicMock(), OutOfMemoryError=MemoryError)
        fake_torch = SimpleNamespace(float32="fp32", cuda=cuda, set_num_threads=MagicMock(),
                                     Generator=MagicMock(return_value=generator), inference_mode=nullcontext)
        fake_diffusers = SimpleNamespace(Flux2KleinPipeline=SimpleNamespace(from_pretrained=loader))
        args = SimpleNamespace(device="cpu", cpu_threads=3, dtype="fp32", model_path="", cache_dir="cache",
                               allow_download=False, cpu_offload=True)
        with patch.dict(sys.modules, {"torch": fake_torch, "diffusers": fake_diffusers}):
            FluxPipeline(args).generate({"prompt":"A dog.","width":256,"height":256,"seed":1}, "cpu.part")
        fake_torch.set_num_threads.assert_called_once_with(3)
        pipe.to.assert_called_once_with("cpu")
        pipe.enable_model_cpu_offload.assert_not_called()
        fake_torch.Generator.assert_called_once_with(device="cpu")
        cuda.is_available.assert_not_called()
        cuda.synchronize.assert_not_called()
        loader.assert_called_once_with(MODEL_ID, torch_dtype="fp32", cache_dir="cache", local_files_only=True, use_safetensors=True)
        image.save.assert_called_once_with("cpu.part", format="PNG")

    def test_cpu_settings_and_recommended_image_size(self):
        valid = Settings(image_provider="flux", image_device="cpu", image_dtype="bf16")
        valid.validate()
        cap = ImageService(None, valid).capabilities()
        self.assertEqual((cap["device"],cap["dtype"],cap["recommended_dimension"]), ("cpu","bf16",256))
        with self.assertRaisesRegex(ValueError, "CPU image generation requires"):
            Settings(image_provider="flux", image_device="cpu", image_dtype="fp16").validate()
        with self.assertRaisesRegex(ValueError, "IMAGE_CPU_THREADS"):
            Settings(image_cpu_threads=0).validate()

    def test_flux_uses_original_settings_loads_once_and_never_needs_gpu_in_test(self):
        pipe = MagicMock()
        image = MagicMock()
        pipe.return_value = SimpleNamespace(images=[image])
        loader = MagicMock(return_value=pipe)
        fake_generator = MagicMock()
        fake_generator.manual_seed.return_value = fake_generator
        fake_torch = SimpleNamespace(bfloat16="bf16",float16="fp16", cuda=SimpleNamespace(is_available=lambda:True,is_bf16_supported=lambda:True,
            synchronize=lambda:None, OutOfMemoryError=MemoryError), Generator=MagicMock(return_value=fake_generator),inference_mode=nullcontext)
        fake_diffusers = SimpleNamespace(Flux2KleinPipeline=SimpleNamespace(from_pretrained=loader))
        args = SimpleNamespace(dtype="bf16",model_path="",cache_dir="cache",allow_download=False,cpu_offload=True)
        with patch.dict(sys.modules,{"torch":fake_torch,"diffusers":fake_diffusers}):
            engine = FluxPipeline(args)
            job = {"prompt":"A dog.","width":1024,"height":1024,"seed":0}
            engine.generate(job,"first.part")
            engine.generate(job,"second.part")
        loader.assert_called_once_with(MODEL_ID,torch_dtype="bf16",cache_dir="cache",local_files_only=True,use_safetensors=True)
        pipe.enable_model_cpu_offload.assert_called_once()
        self.assertEqual(pipe.call_count,2)
        self.assertEqual(pipe.call_args.kwargs["guidance_scale"],1.0)
        self.assertEqual(pipe.call_args.kwargs["num_inference_steps"],4)
        fake_generator.manual_seed.assert_called_with(0)
        image.save.assert_called_with("second.part",format="PNG")

    def test_no_cuda_fails_explicitly_without_loading_model(self):
        loader = MagicMock()
        fake_torch = SimpleNamespace(cuda=SimpleNamespace(is_available=lambda:False))
        fake_diffusers = SimpleNamespace(Flux2KleinPipeline=SimpleNamespace(from_pretrained=loader))
        args = SimpleNamespace(dtype="bf16",model_path="",cache_dir="cache",allow_download=False,cpu_offload=True)
        with patch.dict(sys.modules,{"torch":fake_torch,"diffusers":fake_diffusers}), self.assertRaisesRegex(WorkerError,"image_cuda_unavailable"):
            FluxPipeline(args).load()
        loader.assert_not_called()

    def test_restart_never_repeats_uncertain_running_image(self):
        with tempfile.TemporaryDirectory(dir=ROOT/".tmp") as folder:
            settings = Settings(data_dir=Path(folder),image_provider="mock")
            store = Store(settings.data_dir/"agent.sqlite3")
            user=store.create_user("restart")["user_id"]
            persona=store.rows("SELECT id FROM personas WHERE user_id=?",(user,))[0]["id"]
            cid=store.create_conversation(user,{"persona_id":persona,"purpose":"companion","project_id":None,"title":"test"})["id"]
            images=ImageService(store,settings)
            values={"prompt":"A dog.","width":256,"height":256,"seed":0}
            first=images.enqueue(user,cid,values,"first")
            second=images.enqueue(user,cid,values,"second")
            self.assertEqual(images.claim()["id"],first["id"])
            self.assertEqual(images.get(user,first["id"])["status"],"running")
            Store(store.path).recover()
            self.assertEqual(images.get(user,first["id"])["status"],"interrupted")
            self.assertEqual(images.get(user,second["id"])["status"],"queued")


class ImageWorkerEnvironmentTests(unittest.TestCase):
    def test_local_worker_disables_remote_hub_kernels(self):
        captured = {}

        async def fake_exec(*args, **kwargs):
            captured.update(kwargs)
            return SimpleNamespace(returncode=None)

        with tempfile.TemporaryDirectory(dir=ROOT / ".tmp") as folder, \
                patch("solvera_server.images.asyncio.create_subprocess_exec", new=fake_exec):
            process = ImageProcess(Settings(data_dir=Path(folder), image_provider="flux"))
            asyncio.run(process.start())
            process.process = None
        self.assertEqual(captured["env"]["USE_HUB_KERNELS"], "NO")
