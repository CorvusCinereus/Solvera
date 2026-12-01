"""Offline smoke check: real local speech models, mock LLM, isolated chat data."""
import argparse
import asyncio
import base64
from dataclasses import replace
import json
import os
from pathlib import Path
import sys
import tempfile
import time

import httpx

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from solvera_server.api import create_app
from solvera_server.config import Settings
from solvera_server.voice import inspect_wave, model_paths


async def smoke(args):
    base = Settings.from_env()
    asr, tts = model_paths(base)
    runtime = ROOT / ".venv-voice" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    interpreter = base.voice_python or (runtime if runtime.is_file() else None)
    with tempfile.TemporaryDirectory(prefix="voice-smoke-", dir=ROOT / ".tmp") as directory:
        settings = replace(base, data_dir=Path(directory), voice_provider="local", voice_python=interpreter,
                           voice_asr_path=asr, voice_tts_path=tts, voice_asr_device=args.asr_device,
                           voice_tts_device=args.tts_device, voice_timeout=args.timeout, provider="mock", gate_mode="keyword",
                           voice_reference_enabled=args.reference,
                           embedding_base="", embedding_model="", embedding_key="", image_provider="disabled")
        app = create_app(settings)
        async with app.router.lifespan_context(app):
            account = app.state.store.create_user("voice-smoke")
            async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://local",
                                         headers={"Authorization": "Bearer " + account["token"]}) as client:
                def require(response, expected=200):
                    if response.status_code != expected:
                        raise RuntimeError(f"{response.status_code}: {response.text[:200]}")
                    return response
                persona = require(await client.get("/personas")).json()[0]["id"]
                cid = require(await client.post("/conversations", json={"persona_id": persona}), 201).json()["id"]
                start = time.monotonic()
                print("Synthesizing a short Chinese test sentence...", flush=True)
                reference_text = "你好，很高兴认识你。今天的语音测试使用的是合成参考声音。" if args.reference else "你好，很高兴认识你。"
                audio = require(await client.post("/voice/synthesize", json={"text": reference_text, "voice": "female"})).content
                duration = inspect_wave(audio, output=True)
                print(json.dumps({"tts_seconds": round(time.monotonic() - start, 2),
                                  "audio_duration": round(duration, 2), "audio_bytes": len(audio)}), flush=True)
                print("Transcribing and submitting a real voice run...", flush=True)
                start = time.monotonic()
                accepted = require(await client.post(f"/conversations/{cid}/voice-runs?request_id=voice-smoke&language=zh",
                    content=audio, headers={"Content-Type": "audio/wav"}), 202).json()
                deadline = time.monotonic() + 30
                while True:
                    result = require(await client.get("/runs/" + accepted["id"])).json()
                    if result["status"] not in ("queued", "running"):
                        break
                    if time.monotonic() > deadline:
                        raise TimeoutError("Mock LLM run did not complete")
                    await asyncio.sleep(.1)
                if result["status"] != "completed" or not accepted["transcript"]:
                    raise RuntimeError("Voice run did not complete")
                print(json.dumps({"voice_smoke": "passed", "asr_and_run_seconds": round(time.monotonic() - start, 2),
                                  "transcript": accepted["transcript"], "run_status": result["status"],
                                  "memory_pipeline": "memory" in result["diagnostics"], "llm": "mock"},
                                 ensure_ascii=False), flush=True)
                if args.reference:
                    # The reference sample is synthetic and generated just above,
                    # not the voice of a real person.
                    print("Testing reference synthesis and persona binding with the generated synthetic sample...", flush=True)
                    ref = {"reference_audio": base64.b64encode(audio).decode("ascii"), "reference_text": reference_text, "consent": True}
                    start = time.monotonic()
                    generated = require(await client.post("/voice/imitate", json={**ref, "text":"今天是语音系统测试。"}))
                    if generated.headers.get("X-Voice-Mode") != "reference":
                        raise RuntimeError("Reference mode was not selected")
                    seconds = inspect_wave(generated.content, output=True)
                    status = require(await client.post(f"/personas/{persona}/voice/reference", json=ref)).json()
                    if not status["active"]:
                        raise RuntimeError("Reference not bound")
                    bound = require(await client.post(f"/runs/{accepted['id']}/speech"))
                    if bound.headers.get("X-Voice-Mode") != "reference":
                        raise RuntimeError("Persona reference not used")
                    inspect_wave(bound.content, output=True)
                    require(await client.delete(f"/personas/{persona}/voice/reference"))
                    print(json.dumps({"reference_voice_smoke":"passed", "generated_speech_seconds":round(seconds,2),
                                      "elapsed_seconds":round(time.monotonic()-start,2), "sample":"synthetic",
                                      "bound_and_removed":True}, ensure_ascii=False), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--asr-device", choices=("cpu", "cuda"), default="cpu")
    parser.add_argument("--tts-device", choices=("cpu", "cuda"), default="cpu")
    parser.add_argument("--timeout", type=float, default=300)
    parser.add_argument("--reference", action="store_true", help="Additionally verify consented reference synthesis, binding and deletion using a synthetic sample")
    args = parser.parse_args()
    (ROOT / ".tmp").mkdir(exist_ok=True)
    asyncio.run(smoke(args))


if __name__ == "__main__":
    main()
