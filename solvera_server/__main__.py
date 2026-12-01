import argparse
import json
from .config import Settings
from .storage import Store


def main():
    parser = argparse.ArgumentParser(description="Solvera Agent server management")
    commands = parser.add_subparsers(dest="command", required=True)
    create = commands.add_parser("create-user", help="Create a user or issue another token for an existing username")
    create.add_argument("name")
    commands.add_parser("list-users")
    revoke = commands.add_parser("revoke-token")
    revoke.add_argument("token_id")
    commands.add_parser("check")
    commands.add_parser("warm-memory-gate", help="Download/warm the public BGE model and reference vectors")
    warm_image = commands.add_parser("warm-image-model", help="Verify and preload local FLUX model on configured CPU/CUDA")
    warm_image.add_argument("--download", action="store_true", help="Allow downloading public model weights")
    warm_image.add_argument("--timeout", type=float, default=7200, help="Maximum warm-up seconds")
    warm_voice = commands.add_parser("warm-voice-models", help="Load and verify offline voice models")
    warm_voice.add_argument("--model", choices=("asr", "tts", "both"), default="both")
    args = parser.parse_args()
    settings = Settings.from_env()
    settings.validate()
    if args.command == "warm-voice-models":
        import asyncio
        from dataclasses import replace
        from .voice import VoiceProcess
        from .storage import DomainError
        async def warm():
            backend = VoiceProcess(replace(settings, voice_provider="local"))
            try:
                for name in ("asr", "tts") if args.model == "both" else (args.model,):
                    await asyncio.wait_for(backend.request({"op": "warm_" + name}), settings.voice_timeout)
            finally:
                await backend.close()
        try:
            asyncio.run(warm())
        except (DomainError, TimeoutError) as exc:
            raise SystemExit(f"Voice warm-up failed: {exc.code if isinstance(exc, DomainError) else 'voice_timeout'}") from None
        print(json.dumps({"status": "ready", "model": args.model, "note": "worker stopped after load check"}))
        return
    if args.command == "warm-image-model":
        import asyncio
        from dataclasses import replace
        from .images import ImageProcess
        from .storage import DomainError
        if not 0 < args.timeout <= 86400:
            parser.error("warm-image-model timeout must be 1 to 86400 seconds")
        async def warm():
            backend = ImageProcess(replace(settings, image_provider="flux", image_allow_download=args.download or settings.image_allow_download))
            try:
                await asyncio.wait_for(backend.request({"op":"warm"}), args.timeout)
            finally:
                await backend.close()
        try:
            asyncio.run(warm())
        except (DomainError, TimeoutError) as exc:
            raise SystemExit(f"Image warm-up failed: {exc.code if isinstance(exc, DomainError) else 'image_generation_timeout'}") from None
        print(json.dumps({"status":"ready", "model":"FLUX.2-klein-4B", "device":settings.image_device, "dtype":settings.image_dtype, "note":"model loaded successfully; worker stopped after check"}))
        return
    if args.command == "warm-memory-gate":
        from pathlib import Path
        from .memory_gate import MemoryGate, MODEL_NAME
        gate = MemoryGate(Path(__file__).with_name("memory_gate.json"), settings.gate_cache_dir or settings.data_dir / ".cache" / "memory-embeddings")
        try:
            gate.warm()
        except Exception:
            raise SystemExit("Local BGE warm-up failed. Install requirements-memory.txt and check model cache/network access.") from None
        print(json.dumps({"status": "ready", "model": MODEL_NAME, "cache_dir": str(gate.cache_dir)}, ensure_ascii=False))
        return
    store = Store(settings.data_dir / "agent.sqlite3")
    if args.command == "create-user":
        if not 1 <= len(args.name.strip()) <= 100:
            parser.error("Username must contain 1 to 100 characters")
        print(json.dumps(store.create_user(args.name.strip()), ensure_ascii=False, indent=2))
        print("Save this token privately. The database stores only its hash.")
    elif args.command == "list-users":
        print(json.dumps(store.rows("SELECT id,name,created FROM users"), ensure_ascii=False, indent=2))
    elif args.command == "revoke-token":
        with store.connect(True) as db:
            count = db.execute("UPDATE tokens SET revoked=1 WHERE id=?", (args.token_id,)).rowcount
        print(json.dumps({"revoked": bool(count)}))
    elif args.command == "check":
        print(json.dumps({"database": str(store.path), "model_provider": settings.provider,
                          "model_key_configured": bool(settings.api_key), "image_provider": settings.image_provider,
                          "image_device": settings.image_device, "image_dtype": settings.image_dtype,
                          "voice_provider": settings.voice_provider, "voice_reference_enabled": settings.voice_reference_enabled,
                          "single_process_required": True}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
