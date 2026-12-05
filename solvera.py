#!/usr/bin/env python3
"""Solvera 本机管理 CLI。

集中处理常见的本地运维操作：创建账号、创建人格/角色、开关图像与语音
生成功能，以及启动单进程 HTTP 服务。数据库和配置与服务器使用同一份
AGENT_DATA_DIR / .env。
"""
from __future__ import annotations

import argparse
import errno
import json
import logging
import os
import socket
import sys
from pathlib import Path

from solvera_server.config import DataLock, ROOT, Settings
from solvera_server.storage import Store, uid

ENV_PATH = ROOT / ".env"
ENV_EXAMPLE = ROOT / ".env.example"

# Record the shell environment before python-dotenv imports .env into os.environ.
# This lets the TUI distinguish real terminal overrides from values it loaded.
_INITIAL_ENV_KEYS = frozenset(os.environ)

DEFAULT_PERSONA_CORE = "你是{name}，请用自然、清晰、尊重用户边界的方式陪伴和协助用户。"


def _print_json(value):
    print(json.dumps(value, ensure_ascii=False, indent=2))


def ensure_env_file(path=None):
    """缺少 .env 时从模板复制一份，避免首次使用得到空配置。"""
    path = Path(path or ENV_PATH)
    if path.exists():
        return path
    if not ENV_EXAMPLE.exists():
        raise SystemExit(f"缺少配置模板：{ENV_EXAMPLE}")
    path.write_text(ENV_EXAMPLE.read_text(encoding="utf-8"), encoding="utf-8")
    print(f"已从 {ENV_EXAMPLE.name} 创建 {path.name}，请按需填写模型密钥。")
    return path


def update_env_file(updates, path=None):
    """只更新指定键，保留注释、顺序和其他配置。"""
    path = Path(path or ENV_PATH)
    raw = path.read_text(encoding="utf-8") if path.exists() else ""
    newline = "\r\n" if "\r\n" in raw else "\n"
    lines = raw.splitlines()
    output = []
    seen = set()
    for line in lines:
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or "=" not in stripped:
            output.append(line)
            continue
        candidate = stripped
        prefix = ""
        if candidate.startswith("export "):
            prefix = "export "
            candidate = candidate[len("export "):].lstrip()
        key = candidate.split("=", 1)[0].strip()
        if key in updates:
            output.append(f"{prefix}{key}={updates[key]}")
            seen.add(key)
        else:
            output.append(line)
    for key, value in updates.items():
        if key not in seen:
            output.append(f"{key}={value}")
    with path.open("w", encoding="utf-8", newline="") as handle:
        handle.write(newline.join(output) + newline)
    return path


def _warn_terminal_overrides(keys):
    """python-dotenv 不覆盖已有环境变量；提醒用户重启前先取消旧设置。"""
    for key in keys:
        if key in _INITIAL_ENV_KEYS:
            print(f"警告：当前终端的 {key}={os.environ.get(key, '')} 会覆盖 .env；请取消该变量或换一个终端。", file=sys.stderr)


def _sync_process_env(updates):
    """让同一进程里的 TUI 立即看到刚写入 .env 的非终端覆盖配置。"""
    for key, value in updates.items():
        if key not in _INITIAL_ENV_KEYS:
            os.environ[key] = str(value)


def _settings(validate=True):
    settings = Settings.from_env()
    if not validate:
        return settings
    try:
        settings.validate()
    except ValueError as exc:
        raise SystemExit(f"配置无效：{exc}") from None
    return settings


def _store(settings):
    return Store(settings.data_dir / "agent.sqlite3")


def _resolve_user(store, identity):
    identity = identity.strip()
    if not identity:
        raise SystemExit("用户名或 user_id 不能为空")
    rows = store.rows("SELECT id,name FROM users WHERE name=?", (identity,))
    if not rows:
        rows = store.rows("SELECT id,name FROM users WHERE id=?", (identity,))
    if not rows:
        raise SystemExit(f"找不到账号：{identity}")
    return rows[0]


def _create_user(settings, name):
    name = name.strip()
    if not 1 <= len(name) <= 100:
        raise SystemExit("用户名长度必须为 1–100 个字符")
    result = _store(settings).create_user(name)
    _print_json(result)
    print("请私下保存 token。数据库只保存令牌哈希；重新执行会额外签发新 token。")
    return result


def command_create_user(args):
    _create_user(_settings(), args.name)


def command_list_users(args):
    settings = _settings()
    rows = _store(settings).rows("SELECT id,name,created FROM users ORDER BY rowid")
    _print_json(rows)


def command_create_persona(args):
    settings = _settings()
    store = _store(settings)
    user = _resolve_user(store, args.user)
    name = args.name.strip()
    if not 1 <= len(name) <= 100:
        raise SystemExit("角色名长度必须为 1–100 个字符")
    if args.core_file:
        try:
            core = Path(args.core_file).expanduser().read_text(encoding="utf-8")
        except OSError as exc:
            raise SystemExit(f"无法读取角色设定文件：{exc}") from None
    elif args.core is not None:
        core = args.core
    else:
        core = DEFAULT_PERSONA_CORE.format(name=name)
    core = core.strip()
    if not 1 <= len(core) <= 8000:
        raise SystemExit("角色设定长度必须为 1–8000 个字符")
    persona_id = uid()
    with store.connect(True) as db:
        db.execute("INSERT INTO personas VALUES(?,?,?,?,0)", (persona_id, user["id"], name, core))
    _print_json(store.owned("personas", persona_id, user["id"]))
    print("角色已创建；创建会话时选择该 persona_id 即可使用。")


def command_list_personas(args):
    settings = _settings()
    store = _store(settings)
    user = _resolve_user(store, args.user)
    rows = store.rows("SELECT id,name,revision FROM personas WHERE user_id=? ORDER BY rowid", (user["id"],))
    _print_json({"user": user, "personas": rows})


def _image_updates(args):
    provider = "flux" if args.provider == "flux" else "mock"
    updates = {"IMAGE_PROVIDER": provider}
    if args.device:
        updates["IMAGE_DEVICE"] = args.device
    if args.dtype:
        updates["IMAGE_DTYPE"] = args.dtype
    file_values = _env_file_values()
    device = updates.get("IMAGE_DEVICE") or file_values.get("IMAGE_DEVICE", "cuda")
    dtype = updates.get("IMAGE_DTYPE") or file_values.get("IMAGE_DTYPE", "bf16")
    if provider == "flux" and device == "cpu" and dtype == "fp16":
        raise SystemExit("纯 CPU FLUX 不支持 fp16；请使用 bf16 或 fp32。")
    return updates


def _voice_updates(args):
    provider = "local" if args.provider == "local" else "mock"
    updates = {"VOICE_PROVIDER": provider}
    if args.asr_device:
        updates["VOICE_ASR_DEVICE"] = args.asr_device
    if args.tts_device:
        updates["VOICE_TTS_DEVICE"] = args.tts_device
    if args.reference:
        updates["VOICE_REFERENCE_ENABLED"] = "1"
    return updates


def _env_file_values(path=None):
    """读取 .env 中的原始键值，不导入到当前进程环境。"""
    path = Path(path or ENV_PATH)
    values = {}
    if not path.exists():
        return values
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or "=" not in stripped:
            continue
        if stripped.startswith("export "):
            stripped = stripped[len("export "):].lstrip()
        key, _, value = stripped.partition("=")
        values[key.strip()] = value.strip().strip('"').strip("'")
    return values


def command_image(args):
    if args.action == "status":
        ensure_env_file()
        settings = _settings()
        _print_json({
            "image_provider": settings.image_provider,
            "image_device": settings.image_device,
            "image_dtype": settings.image_dtype,
            "image_model_path": str(settings.image_model_path) if settings.image_model_path else "",
            "image_python_executable": str(settings.image_python) if settings.image_python else "",
            "image_timeout_seconds": settings.image_timeout,
        })
        return
    path = ensure_env_file()
    if args.action == "off":
        updates = {"IMAGE_PROVIDER": "disabled"}
        note = "图像生成已关闭"
    else:
        updates = _image_updates(args)
        note = f"图像生成已开启（provider={updates['IMAGE_PROVIDER']}）"
    _warn_terminal_overrides(updates)
    update_env_file(updates, path)
    _sync_process_env(updates)
    _print_json({key: value for key, value in updates.items()})
    print(f"{note}，配置已写入 {path}；重启服务器后生效。")


def command_voice(args):
    if args.action == "status":
        ensure_env_file()
        settings = _settings()
        _print_json({
            "voice_provider": settings.voice_provider,
            "voice_asr_device": settings.voice_asr_device,
            "voice_tts_device": settings.voice_tts_device,
            "voice_reference_enabled": settings.voice_reference_enabled,
            "voice_python_executable": str(settings.voice_python) if settings.voice_python else "",
            "voice_timeout_seconds": settings.voice_timeout,
        })
        return
    path = ensure_env_file()
    if args.action == "off":
        updates = {"VOICE_PROVIDER": "disabled"}
        note = "语音功能已关闭"
    else:
        updates = _voice_updates(args)
        note = f"语音功能已开启（provider={updates['VOICE_PROVIDER']}）"
    _warn_terminal_overrides(updates)
    update_env_file(updates, path)
    _sync_process_env(updates)
    _print_json({key: value for key, value in updates.items()})
    print(f"{note}，配置已写入 {path}；重启服务器后生效。")


def set_voice_reference(enabled):
    path = ensure_env_file()
    updates = {"VOICE_REFERENCE_ENABLED": "1" if enabled else "0"}
    _warn_terminal_overrides(updates)
    update_env_file(updates, path)
    _sync_process_env(updates)
    return updates, path


def command_voice_reference(args):
    if args.reference_action == "status":
        settings = _settings()
        _print_json({"voice_reference_enabled": settings.voice_reference_enabled})
        return
    enabled = args.reference_action == "on"
    updates, path = set_voice_reference(enabled)
    _print_json(updates)
    print(f"授权参考声音已{'启用' if enabled else '关闭'}，配置已写入 {path}；重启服务器后生效。")


def _hf_snapshot_download(**kwargs):
    try:
        from huggingface_hub import snapshot_download
    except ImportError:
        raise SystemExit(
            "缺少 huggingface_hub，无法下载模型权重。\n"
            "请安装对应可选依赖，例如：python -m pip install huggingface_hub"
        ) from None
    try:
        return snapshot_download(**kwargs)
    except Exception as exc:
        repo = kwargs.get("repo_id", "")
        raise SystemExit(f"下载 {repo} 失败：{type(exc).__name__}: {exc}") from None


def download_image_model(settings, revision=None):
    """Download FLUX weights without loading the pipeline or requiring CUDA."""
    from solvera_server.image_worker import MODEL_ID
    if settings.image_model_path:
        target = Path(settings.image_model_path)
        if target.exists() and not target.is_dir():
            raise SystemExit(f"IMAGE_MODEL_PATH 不是目录：{target}")
        target.parent.mkdir(parents=True, exist_ok=True)
        kwargs = {"repo_id": MODEL_ID, "local_dir": str(target)}
        destination = target
    else:
        destination = settings.image_cache_dir or settings.data_dir / ".cache" / "flux"
        destination.mkdir(parents=True, exist_ok=True)
        kwargs = {"repo_id": MODEL_ID, "cache_dir": str(destination)}
    if revision:
        kwargs["revision"] = revision
    snapshot = _hf_snapshot_download(**kwargs)
    return {"status": "downloaded", "repo": MODEL_ID,
            "destination": str(destination), "snapshot": str(snapshot)}


def download_voice_models(settings, model="both", revision=None):
    """Download voice snapshots into the exact local directories the worker expects."""
    from solvera_server.voice_worker import ASR_MODEL, TTS_MODEL
    targets = []
    if model in ("asr", "both"):
        targets.append(("asr", ASR_MODEL, settings.voice_asr_path or
                        settings.data_dir / ".cache" / "voice-models" / "faster-whisper-large-v3-turbo-ct2"))
    if model in ("tts", "both"):
        targets.append(("tts", TTS_MODEL, settings.voice_tts_path or
                        settings.data_dir / ".cache" / "voice-models" / "OmniVoice"))
    results = []
    for name, repo, path in targets:
        target = Path(path)
        if target.exists() and not target.is_dir():
            raise SystemExit(f"{name.upper()} 模型路径不是目录：{target}")
        target.parent.mkdir(parents=True, exist_ok=True)
        kwargs = {"repo_id": repo, "local_dir": str(target)}
        if revision:
            kwargs["revision"] = revision
        snapshot = _hf_snapshot_download(**kwargs)
        results.append({"model": name, "repo": repo,
                        "destination": str(target), "snapshot": str(snapshot)})
    return {"status": "downloaded", "models": results}


def warm_memory_gate(settings):
    """Download missing BGE files and build the local gate reference cache."""
    from solvera_server.memory_gate import MODEL_NAME, MemoryGate
    gate = MemoryGate(ROOT / "solvera_server" / "memory_gate.json",
                      settings.gate_cache_dir or settings.data_dir / ".cache" / "memory-embeddings")
    try:
        gate.warm()
    except Exception as exc:
        raise SystemExit(f"BGE 记忆门控下载/预热失败：{exc}") from None
    return {"status": "ready", "model": MODEL_NAME, "cache_dir": str(gate.cache_dir)}


def warm_image_model(settings, *, download=False, timeout=7200):
    """Download (when requested) and load the FLUX checkpoint in a worker process."""
    import asyncio
    from dataclasses import replace
    from solvera_server.images import ImageProcess
    from solvera_server.storage import DomainError
    if not 0 < timeout <= 86400:
        raise SystemExit("FLUX 预热超时必须为 1–86400 秒")
    downloaded = bool(download)
    if download:
        download_image_model(settings)
    allow_download = bool(settings.image_allow_download) and not download

    async def warm():
        backend = ImageProcess(replace(settings, image_provider="flux", image_allow_download=allow_download))
        try:
            await asyncio.wait_for(backend.request({"op": "warm"}), timeout)
        finally:
            await backend.close()

    try:
        asyncio.run(warm())
    except (DomainError, TimeoutError) as exc:
        code = exc.code if isinstance(exc, DomainError) else "image_generation_timeout"
        prefix = "FLUX 权重已下载，但加载检查失败" if downloaded else "FLUX 模型预热失败"
        raise SystemExit(f"{prefix}：{code}") from None
    return {"status": "ready", "model": "FLUX.2-klein-4B", "device": settings.image_device,
            "dtype": settings.image_dtype, "downloaded": downloaded, "download_allowed": allow_download}


def warm_voice_models(settings, model="both", *, download=False):
    """Optionally download, then verify/load local voice snapshots."""
    import asyncio
    from dataclasses import replace
    from solvera_server.storage import DomainError
    from solvera_server.voice import VoiceProcess
    downloaded = bool(download)
    if download:
        download_voice_models(settings, model)
    names = ("asr", "tts") if model == "both" else (model,)

    async def warm():
        backend = VoiceProcess(replace(settings, voice_provider="local"))
        try:
            for name in names:
                await asyncio.wait_for(backend.request({"op": "warm_" + name}), settings.voice_timeout)
        finally:
            await backend.close()

    try:
        asyncio.run(warm())
    except (DomainError, TimeoutError) as exc:
        code = exc.code if isinstance(exc, DomainError) else "voice_timeout"
        prefix = "语音权重已下载，但加载检查失败" if downloaded else "语音模型检查/加载失败"
        raise SystemExit(f"{prefix}：{code}") from None
    return {"status": "ready", "model": model, "downloaded": downloaded,
            "note": "已完成本地模型检查；运行中的服务不会自动下载权重"}


def command_warm_memory_gate(args):
    _print_json(warm_memory_gate(_settings(validate=False)))


def command_download_image_model(args):
    _print_json(download_image_model(_settings(validate=False), revision=args.revision))


def command_download_voice_models(args):
    _print_json(download_voice_models(_settings(validate=False), model=args.model, revision=args.revision))


def command_warm_image_model(args):
    _print_json(warm_image_model(_settings(validate=False), download=args.download, timeout=args.timeout))


def command_warm_voice_models(args):
    _print_json(warm_voice_models(_settings(validate=False), args.model, download=args.download))


def command_check(args):
    settings = _settings()
    _print_json({
        "env_file": str(ENV_PATH),
        "database": str(settings.data_dir / "agent.sqlite3"),
        "model_provider": settings.provider,
        "model_key_configured": bool(settings.api_key),
        "image_provider": settings.image_provider,
        "image_device": settings.image_device,
        "image_dtype": settings.image_dtype,
        "voice_provider": settings.voice_provider,
        "voice_reference_enabled": settings.voice_reference_enabled,
        "single_process_required": True,
    })


def _check_server_preflight(settings, host, port):
    """Fail early with actionable messages instead of a bare Uvicorn exit code."""
    lock = DataLock(settings.data_dir)
    try:
        lock.acquire()
    except RuntimeError:
        raise SystemExit(
            f"数据目录已被另一个服务器进程占用：{settings.data_dir}\n"
            "同一 data 目录只允许一个 HTTP 服务进程；请先停止正在运行的服务。"
        ) from None
    except OSError as exc:
        raise SystemExit(f"无法锁定数据目录 {settings.data_dir}：{exc}") from None
    finally:
        lock.close()
    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    probe = socket.socket(family, socket.SOCK_STREAM)
    try:
        if os.name == "nt" and hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        else:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        probe.bind((host, port))
    except OSError as exc:
        if exc.errno in (errno.EADDRINUSE, getattr(errno, "WSAEADDRINUSE", -1)):
            raise SystemExit(
                f"端口已被占用：{host}:{port}\n"
                "请停止占用该端口的程序，或在 .env 中修改 SERVER_PORT / 使用 --port。"
            ) from None
        raise SystemExit(f"无法监听 {host}:{port}：{exc}") from None
    finally:
        probe.close()


class _UvicornErrorCapture(logging.Handler):
    def __init__(self):
        super().__init__(level=logging.ERROR)
        self.messages = []

    def emit(self, record):
        if record.exc_info and record.exc_info[1] is not None:
            exc = record.exc_info[1]
            text = f"{type(exc).__name__}: {exc}"
            self.messages.append((True, text))
        else:
            self.messages.append((False, record.getMessage()))

    def detail(self):
        with_exception = [text for has_exception, text in self.messages if has_exception]
        if with_exception:
            return with_exception[-1]
        if self.messages:
            return self.messages[-1][1]
        return "Uvicorn 未完成启动，且未返回具体错误。"


def _run_uvicorn(host, port):
    try:
        import uvicorn
    except ImportError:
        raise SystemExit("缺少 uvicorn，请先执行：python -m pip install -r requirements.txt") from None
    capture = _UvicornErrorCapture()
    logger = logging.getLogger("uvicorn.error")
    server = None
    try:
        config = uvicorn.Config(
            "solvera_server.api:create_app", factory=True, host=host, port=port,
            workers=1, timeout_graceful_shutdown=10,
        )
        logger.addHandler(capture)
        config.load()
        server = uvicorn.Server(config)
        try:
            server.run()
        except KeyboardInterrupt:
            pass
    except SystemExit as exc:
        if exc.code not in (None, 0):
            raise SystemExit(f"服务器启动失败：{capture.detail()}") from None
        raise
    except Exception as exc:
        raise SystemExit(f"服务器启动失败：{type(exc).__name__}: {exc}") from None
    finally:
        logger.removeHandler(capture)
    if server is not None and not server.started:
        raise SystemExit(f"服务器启动失败：{capture.detail()}")


def command_serve(args):
    ensure_env_file()
    settings = _settings()
    host = args.host or os.getenv("SERVER_HOST") or "127.0.0.1"
    try:
        port = int(args.port if args.port is not None else (os.getenv("SERVER_PORT") or "8000"))
    except ValueError:
        raise SystemExit("SERVER_PORT / --port 必须是整数") from None
    if not 1 <= port <= 65535:
        raise SystemExit("端口必须为 1–65535")
    if not host or any(char.isspace() for char in host) or any(char in host for char in "/?#") or "://" in host:
        raise SystemExit("主机名或 IP 地址格式无效")
    _check_server_preflight(settings, host, port)
    if args.create_user:
        _create_user(settings, args.create_user)
    print(f"Solvera Agent 服务：http://{host}:{port}  （Ctrl+C 停止）")
    _run_uvicorn(host, port)


def build_parser():
    parser = argparse.ArgumentParser(
        prog="solvera.py",
        description="Solvera 本机管理：账号、角色、图像/语音开关、模型下载和服务器启动。不带子命令会打开交互式 TUI。",
        epilog=(
            "示例：\n"
            "  python solvera.py                       # 打开交互式 TUI\n"
            "  python solvera.py create-user alice\n"
            "  python solvera.py create-persona alice 小满 --core '你是温和的助手。'\n"
            "  python solvera.py image on --provider flux --device cpu --dtype bf16\n"
            "  python solvera.py voice on --provider local --tts-device cpu\n"
            "  python solvera.py voice reference on\n"
            "  python solvera.py download-image-model\n"
            "  python solvera.py download-voice-models --model both\n"
            "  python solvera.py warm-image-model --download\n"
            "  python solvera.py serve --create-user alice"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    commands = parser.add_subparsers(dest="command")

    tui = commands.add_parser("tui", help="打开交互式 TUI 管理界面")
    tui.set_defaults(handler=None)

    create_user = commands.add_parser("create-user", help="创建账号或为已有账号签发新 token")
    create_user.add_argument("name", help="用户名（1–100 字符）")
    create_user.set_defaults(handler=command_create_user)

    list_users = commands.add_parser("list-users", help="列出本机账号")
    list_users.set_defaults(handler=command_list_users)

    create_persona = commands.add_parser("create-persona", help="为账号创建人格/角色")
    create_persona.add_argument("user", help="用户名或 user_id")
    create_persona.add_argument("name", help="角色名（1–100 字符）")
    core = create_persona.add_mutually_exclusive_group()
    core.add_argument("--core", help="角色设定；省略时使用默认设定")
    core.add_argument("--core-file", help="从 UTF-8 文本文件读取角色设定")
    create_persona.set_defaults(handler=command_create_persona)

    list_personas = commands.add_parser("list-personas", help="列出账号的角色")
    list_personas.add_argument("user", help="用户名或 user_id")
    list_personas.set_defaults(handler=command_list_personas)

    image = commands.add_parser("image", help="查看或开关图像生成")
    image_commands = image.add_subparsers(dest="action", required=True)
    image_on = image_commands.add_parser("on", help="开启图像生成（默认 flux）")
    image_on.add_argument("--provider", choices=("flux", "mock"), default="flux",
                          help="flux=真实 FLUX；mock=离线模拟 PNG")
    image_on.add_argument("--device", choices=("cpu", "cuda"), help="设置 IMAGE_DEVICE")
    image_on.add_argument("--dtype", choices=("bf16", "fp16", "fp32"), help="设置 IMAGE_DTYPE")
    image_on.set_defaults(handler=command_image)
    image_off = image_commands.add_parser("off", help="关闭图像生成")
    image_off.set_defaults(handler=command_image)
    image_status = image_commands.add_parser("status", help="显示当前图像配置")
    image_status.set_defaults(handler=command_image)

    voice = commands.add_parser("voice", help="查看或开关语音生成")
    voice_commands = voice.add_subparsers(dest="action", required=True)
    voice_on = voice_commands.add_parser("on", help="开启语音功能（默认 local）")
    voice_on.add_argument("--provider", choices=("local", "mock"), default="local",
                          help="local=真实本地模型；mock=固定测试转写/音调")
    voice_on.add_argument("--asr-device", choices=("cpu", "cuda"), help="设置 VOICE_ASR_DEVICE")
    voice_on.add_argument("--tts-device", choices=("cpu", "cuda"), help="设置 VOICE_TTS_DEVICE")
    voice_on.add_argument("--reference", action="store_true", help="同时启用授权参考声音")
    voice_on.set_defaults(handler=command_voice)
    voice_off = voice_commands.add_parser("off", help="关闭语音功能")
    voice_off.set_defaults(handler=command_voice)
    voice_status = voice_commands.add_parser("status", help="显示当前语音配置")
    voice_status.set_defaults(handler=command_voice)
    reference = voice_commands.add_parser("reference", help="启用或关闭授权参考声音")
    reference_commands = reference.add_subparsers(dest="reference_action", required=True)
    reference_on = reference_commands.add_parser("on", help="启用 VOICE_REFERENCE_ENABLED")
    reference_on.set_defaults(handler=command_voice_reference)
    reference_off = reference_commands.add_parser("off", help="关闭 VOICE_REFERENCE_ENABLED")
    reference_off.set_defaults(handler=command_voice_reference)
    reference_status = reference_commands.add_parser("status", help="查看参考声音开关")
    reference_status.set_defaults(handler=command_voice_reference)

    warm_memory = commands.add_parser("warm-memory-gate", help="下载/预热 BGE 记忆门控模型")
    warm_memory.set_defaults(handler=command_warm_memory_gate)
    download_image = commands.add_parser("download-image-model", help="只下载 FLUX 权重，不加载模型")
    download_image.add_argument("--revision", help="Hugging Face revision / 分支")
    download_image.set_defaults(handler=command_download_image_model)
    warm_image = commands.add_parser("warm-image-model", help="下载并检查 FLUX 图像模型")
    warm_image.add_argument("--download", action="store_true", help="允许从网络下载缺失权重")
    warm_image.add_argument("--timeout", type=float, default=7200, help="最长等待秒数（1–86400）")
    warm_image.set_defaults(handler=command_warm_image_model)
    download_voice = commands.add_parser("download-voice-models", help="从 Hugging Face 下载语音模型权重")
    download_voice.add_argument("--model", choices=("asr", "tts", "both"), default="both")
    download_voice.add_argument("--revision", help="Hugging Face revision / 分支")
    download_voice.set_defaults(handler=command_download_voice_models)
    warm_voice = commands.add_parser("warm-voice-models", help="检查/加载本地语音模型")
    warm_voice.add_argument("--model", choices=("asr", "tts", "both"), default="both")
    warm_voice.add_argument("--download", action="store_true", help="下载缺失权重后再检查")
    warm_voice.set_defaults(handler=command_warm_voice_models)

    serve = commands.add_parser("serve", help="按 .env 配置启动单进程服务器")
    serve.add_argument("--host", help="监听地址；默认读取 SERVER_HOST 或 127.0.0.1")
    serve.add_argument("--port", type=int, help="监听端口；默认读取 SERVER_PORT 或 8000")
    serve.add_argument("--create-user", metavar="NAME", help="启动前创建账号并打印 token")
    serve.set_defaults(handler=command_serve)

    check = commands.add_parser("check", help="显示有效配置摘要")
    check.set_defaults(handler=command_check)
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command in (None, "tui"):
        if not (sys.stdin.isatty() and sys.stdout.isatty()):
            if args.command is None:
                parser.print_help()
                return
            raise SystemExit("TUI 需要可交互的终端；可改用 solvera.py 的子命令。")
        from solvera_tui import run as run_tui
        run_tui()
        return
    args.handler(args)


if __name__ == "__main__":
    main()
