# Solvera Python Agent Server · v0.6.0

Solvera 是面向陪伴、Coding 与日常工作的独立 Python Agent 服务端。目标是让 Agent 从第一次交流逐步形成稳定的人格关系与选择性长期记忆，并将大语言模型、记忆算法、工具、图像生成、语音识别和语音合成统一封装成可供其他应用调用的服务。

当前版本为 **v0.6.0**（2026-12-01 更新文档）。后端基于 FastAPI、SQLite、HTTP/SSE 和 Python 3.12 (建议使用该版本，过高版本如3.15部分依赖无法安装)。所有对外能力共用一个 HTTP 监听端口（默认 8000），FLUX 图像和语音模型分别运行在不另开 HTTP 端口的受控子进程。浏览器只是用于开发和验证服务的客户端，并非 Agent 核心；可替换为桌面客户端、移动应用或其他前端。

### 目录

- [已实现的范围](#已实现的范围)
- [本地环境现状](#本地环境现状)
- [Windows 快速启动](#windows-快速启动)
- [统一管理 CLI](#统一管理-cli)
- [一个端口供整个 Agent 系统调用](#一个端口供整个-agent-系统调用)
- [无付费调用的演示模式](#无付费调用的演示模式)
- [配置参数总表](#配置参数总表)
- [Linux、Docker 与 HTTPS](#linux-本机启动)
- [Agent 请求、事件、人格与记忆](#请求与-agent-循环)
- [事件、恢复与取消](#事件恢复与取消)
- [人格、记忆和数据边界](#人格记忆和数据边界)
- [桌面执行器 / Coding](#桌面执行器)
- [FLUX 图像生成](#flux2-klein-4b-图像生成)
- [语音识别、合成与人格声音](#语音模型和统一测试台)
- [HTTP API 总览与调用示例](#http-api-总览与调用示例)
- [Python SDK 与命令行客户端](#python-客户端)
- [数据存储与项目结构](#数据存储与项目结构)
- [完整功能测试和验收](#完整功能测试和验收)
- [常见问题与故障定位](#常见问题与故障定位)
- [后续建设计划与限制](#后续建设计划与限制)

**代码分类见 [PROJECT_LAYOUT.md](PROJECT_LAYOUT.md)**：服务器核心是 `solvera_server/*.py` 和 `solvera_memory/`；网页对话测试代码是 `solvera_server/static/`；外部 Agent 通过 `solvera_server/client.py` 调用 API。无需另启 Streamlit。

本项目使用自己的 `data/agent.sqlite3`，不会改动精简聊天的数据库。算法运行文件随本项目一并提供，不依赖原工作目录或中文文件夹布局。模型权重、用户数据库、运行环境与密钥不应随源码包发布。

## 已实现的范围

| 模块 | 实现 |
| --- | --- |
| 身份 | 多用户、不透明 Bearer 令牌、仅保存令牌哈希、撤销令牌；通过本机管理命令创建账号 |
| 人格 | 自定义人格、带版本编辑、持久关系绑定、编辑人格保留共同状态 |
| 会话 | 按账号/人格/项目隔离，每个聊天保存完整原文，默认只带当前聊天原文 |
| 模型 | OpenAI 兼容 Chat Completions HTTP/SSE 网关，真实流式输出和工具调用片段组装 |
| 图像 | 可选本地 FLUX.2-klein-4B，4 步文生图，独立 CPU/CUDA 工作进程、持久队列、PNG 文件与账号授权；明确标记的模拟模式 |
| 语音 | Faster Whisper 转写、OmniVoice 朗读、音色预设、授权参考声音和人格音色绑定，统一聊天测试页 |
| Agent 运行时 | 允许工具清单、模型/工具循环、步数/时间/输出/请求预算 |
| 任务 | 提交去重、持久队列、并发上限、每账号限流、取消、逐段回复落库 |
| 流式接口 | SSE 事件落库、游标重放，客户端断线不取消任务 |
| 记忆 | 默认本地门控和选取（BGE/关键词回退），结构化事件、计划、情绪、提问与属性；阶段淡化、重复强化、兴趣推断、日期、地点、证据与范围管理 |
| 写入 | 通过门控才调用提炼模型，知识提问可本地记录；回答成功后同一事务写入摘要、提及次数；失败不重复调用提炼模型 |
| Skill | 标准 SKILL.md 的 name/description 和按授权装载的正文；工具由可信 Python 注册表实现 |
| 工具 | 有界算术、时间、同范围记忆检索、桌面 Coding 委托 |
| 设备 | 独立设备令牌、原子认领、租约/心跳、结果去重，桌面执行器示例 |
| 运维 | 单进程锁、健康检查、Docker/Compose、可选 Caddy HTTPS、API 文档 |

这是单机可运行实现。SQLite 每个数据目录只允许一个 HTTP 服务进程；进程内有多个异步任务 worker，图像及语音分别使用独立推理进程。未实现分布式多实例协调、PostgreSQL、第三方登录/密码找回、计费系统、主动通知、实时麦克风音频流、视频交互或视觉理解。语音功能当前是 WAV 上传、单轮识别和合成，不是全双工实时通话。声音预设及参考声音不用于生物识别或账号认证。

## 本地环境现状

以下是 2026-12-01 对当前 Windows 工作目录的检查结果，描述这台开发机而非所有部署环境。模型权重完整性检查不等于每次推理都能成功。

| 部分 | 当前开发环境 |
| --- | --- |
| 核心服务 | v0.6.0，`.venv` 已存在，使用 Python 3.12 |
| FLUX | `.venv-image` CPU PyTorch 已安装；默认 FLUX 缓存包含完整快照，四个 Safetensors 权重文件的声明长度和实际长度一致 |
| 真实生图 | 本地任务库中有已完成的 `provider=flux` 任务，其 256×256 PNG 实际存在、文件头和长度匹配；该次记录推理约 68.7 秒，不含首次模型加载，不是通用性能承诺。历史任务不单独保存 device 字段 |
| 语音 | `.venv-voice` 已存在；Faster Whisper Large V3 Turbo CT2 和 OmniVoice 两个模型的必要文件已存在，已通过真实 CPU 推理及参考声音闭环测试 |
| BGE 门控 | 默认缓存目录尚未准备或未在当前配置下找到；使用真实 BGE 前需预热，否则支持明确的关键词回退 |
| 本次配置检查 | 文件配置为 FLUX / CPU / BF16；语音处于 disabled。启动终端环境变量可能覆盖它，实际服务状态以 /health 为准 |
| 硬件 | 约 32 GB 系统内存；CPU FLUX 和语音进程同时驻留可能内存不足。优先分别测试 |

当前配置会随 `.env` 和启动终端的环境变量改变；源码版本、模型文件存在、功能配置启用和真实推理可用是四个不同概念。可用以下命令检查有效配置（不输出模型密钥）：

```powershell
cd D:\study\Bot\agent_server
.\.venv\Scripts\python.exe -m solvera_server check
```

正在运行的服务器以 [健康接口](http://127.0.0.1:8000/health) 为准，其中包含 version、image_provider、image_device、voice_provider、voice_reference_enabled；配置变更需要重启。服务健康不代表所有可选模型已加载，模型通常在首次实际请求时按需加载。

## Windows 快速启动

要求 Python 3.12 或更新版本；基本服务只需 CPU、Python 和可用磁盘，真实 LLM 模式还需配置可访问的模型接口。可选模型有各自的 Python 环境；不要为了测试图片、语音而把 CUDA 和所有深度学习依赖安装进核心 `.venv`。

### 第一次启动与令牌

在本目录执行（已有 `.env` 时不要覆盖它，避免丢失密钥、模型路径及其他用户配置）：

```powershell
cd D:\study\Bot\agent_server
if (-not (Test-Path .env)) { Copy-Item .env.example .env }
notepad .env
```

在 `.env` 中填写服务器自己的模型接口配置。默认示例使用 DeepSeek 兼容接口，`LLM_BASE_URL` 是访问 Chat Completions 的基础 URL（服务会追加 `/chat/completions`，因此不要重复填写该后缀），模型名必须是该提供商实际可用的名称。其他提供商若不支持 thinking 字段，将 `LLM_EXTRA_BODY` 改为 `{}`。

```dotenv
MODEL_PROVIDER=openai
LLM_BASE_URL=https://api.deepseek.com
LLM_MODEL=deepseek-v4-pro
LLM_API_KEY=在这里填写你自己的有效密钥
LLM_EXTRA_BODY={"thinking":{"type":"disabled"}}
```

以上仅为配置示例，不能将占位文本当作有效密钥；没有真实模型 Key 时请使用下方 `mock` 模式。不要把模型 Key 填入网页，也不要提交包含密钥的 `.env`。

然后启动并创建你的账号：

```powershell
.\start.cmd -CreateUser alice
```

首次启动会创建 `.venv`（如不存在）并安装核心依赖（如缺失），终端会输出该账号的 `token`，请私下保存。访问 [统一聊天测试台](http://127.0.0.1:8000/)，将用户 token 填入页面顶部连接账号，再选择人格、新建会话并发送消息。已有 token 的日常启动只需 `.\start_server.ps1` 或 `.\start.cmd`，无需每次创建用户。

- `start_server.ps1`：适合 PowerShell，直接启动服务，可通过 `-Port`、`-BindHost`、`-CreateUser`、`-Test` 调整。
- `start.cmd`：Windows 启动包装，可以双击或在终端运行。
- 已经运行的服务应先在其启动终端按 Ctrl+C 停止，再启动新版本；避免多个进程使用同一 data 目录。
- `python-dotenv` 不覆盖已经存在的进程环境变量。例如上一次在同一窗口执行的 `$env:IMAGE_PROVIDER="mock"` 会覆盖 `.env` 的 flux 设置；使用新的 PowerShell 窗口或显式重新赋值。

### 推荐启动方式（当前开发机）

执行以下各组命令前，均需先进入项目目录；不同模式建议使用独立 PowerShell 窗口。要测试同一套记忆，继续使用同一个用户 token 与数据目录。

**模式 A：验证完整业务链路，不消耗真实 LLM 额度、不加载大模型。** 使用模拟 LLM、模拟图像与模拟语音测试账号、记忆、工具、网页和 API：

```powershell
$env:MODEL_PROVIDER="mock"
$env:MEMORY_GATE_MODE="keyword"
$env:IMAGE_PROVIDER="mock"
$env:VOICE_PROVIDER="mock"
$env:VOICE_REFERENCE_ENABLED="1"
.\start_server.ps1 -CreateUser test-all
```

模拟图像为彩色方格 PNG，模拟语音为固定测试转写/短音调，模拟 LLM 不代表真实语义能力。真实模型验证请用模式 B、C。

**模式 B：真实聊天（需有效 LLM Key）和真实语音，图像先关闭或使用 mock。** 现有本机模型和语音环境已准备：

```powershell
$env:MODEL_PROVIDER="openai"
$env:VOICE_PROVIDER="local"
$env:VOICE_PYTHON_EXECUTABLE=".venv-voice/Scripts/python.exe"
$env:VOICE_ASR_DEVICE="cpu"
$env:VOICE_TTS_DEVICE="cpu"
$env:VOICE_TIMEOUT_SECONDS="300"
$env:VOICE_REFERENCE_ENABLED="1"
$env:IMAGE_PROVIDER="mock"
.\start_server.ps1
```

如果只测试真实语音而没有模型 Key，把 `MODEL_PROVIDER` 改成 `mock`。独立语音转写、音色测试和独立生图不需要调用 LLM；通过 Agent 聊天生成回答则取决于模型接口。

**模式 C：真实 CPU FLUX 生图，先关闭语音以释放 RAM。** 使用新的启动终端：

```powershell
$env:IMAGE_PROVIDER="flux"
$env:IMAGE_DEVICE="cpu"
$env:IMAGE_DTYPE="bf16"
$env:IMAGE_CPU_OFFLOAD="0"
$env:IMAGE_CPU_THREADS="4"
$env:IMAGE_PYTHON_EXECUTABLE=".venv-image/Scripts/python.exe"
$env:IMAGE_ALLOW_DOWNLOAD="0"
$env:IMAGE_TIMEOUT_SECONDS="1800"
$env:VOICE_PROVIDER="disabled"
.\start_server.ps1
```

确认登录**并选择已有会话或新建会话**后，在网页 FLUX 区域输入提示词并提交；首次从 256×256 开始。当前本地 FLUX 权重已存在，无需反复下载；如果迁移到新机器，按下文模型部署步骤准备。

### BGE 门控预热

服务器默认 `MEMORY_GATE_MODE=bge`。Windows 启动脚本会检查并安装附加的 FastEmbed 依赖；首次句向量匹配需要公共模型文件。普通请求默认只读本地缓存，因此首次部署请先预热并在预热完成后启动/重启服务：

```powershell
.\.venv\Scripts\python.exe -m pip install -r requirements-memory.txt
.\.venv\Scripts\python.exe -m solvera_server warm-memory-gate
```

缓存位于 `AGENT_DATA_DIR/.cache/memory-embeddings/`，可用 `MEMORY_GATE_CACHE_DIR` 另指定路径。依赖/模型无法使用或单次门控超时会明确回退关键词；也可设 `MEMORY_GATE_MODE=keyword` 主动使用轻量模式。若明确希望服务器首次请求自动下载，可设 `MEMORY_GATE_ALLOW_DOWNLOAD=1`。`MODEL_PROVIDER=mock` 默认用离线关键词门控、模拟提炼和回答，不下载模型。

### 账号管理

增加账号或给同一账号签发新令牌可运行：

```powershell
.\.venv\Scripts\python.exe -m solvera_server create-user bob
.\.venv\Scripts\python.exe -m solvera_server list-users
.\.venv\Scripts\python.exe -m solvera_server revoke-token 需要撤销的token_id
```

`create-user` 对同一用户名只增加新令牌，不重置其人格和记忆。令牌不在网页持久保存，也不放在 URL 中。模型 Key 与用户令牌是不同凭据，模型 Key 不发送给浏览器。

也可以使用下方[统一管理 CLI](#统一管理-cli)完成同样的操作，并附带角色创建、图像/语音开关和服务器启动。

## 统一管理 CLI

根目录的 `solvera.py` 汇总常用本机操作，读写与服务器相同的 `AGENT_DATA_DIR` 和 `.env`。直接运行且不带子命令时，会打开一个无额外依赖的交互式 TUI 菜单：

```powershell
.\.venv\Scripts\python.exe solvera.py
# 或显式打开
.\.venv\Scripts\python.exe solvera.py tui
```

```bash
.venv/bin/python solvera.py
```

TUI 包含账号、角色、图像生成、语音生成、模型下载/预热、启动服务器和配置查看；使用 ↑/↓ 或 j/k 移动，Enter 确认，数字键快速选择，q/Esc 返回或退出。需要脚本化或远程执行时，继续使用下方子命令。

Windows 命令行帮助：

```powershell
.\.venv\Scripts\python.exe solvera.py --help
```

Linux/macOS 使用：

```bash
.venv/bin/python solvera.py --help
```

激活虚拟环境后也可以直接写 `python solvera.py ...`。

### 账号与角色

```powershell
# 创建账号；终端会输出 token，请私下保存
.\.venv\Scripts\python.exe solvera.py create-user alice
.\.venv\Scripts\python.exe solvera.py list-users

# 为 alice 添加角色；省略 --core 时使用通用默认设定
.\.venv\Scripts\python.exe solvera.py create-persona alice 小满 --core "你是温和、简洁的陪伴助手。"
.\.venv\Scripts\python.exe solvera.py create-persona alice 工程师 --core-file persona.txt
.\.venv\Scripts\python.exe solvera.py list-personas alice
```

`create-user` 对已有用户名只追加新 token，不重置人格和记忆。新账号自动带有「温和」「直接」两个示例人格；`create-persona` 用于添加自己的角色，`--core-file` 适合较长的设定文本。账号名和 `user_id` 都可以作为 `create-persona` / `list-personas` 的账号参数。角色直接写入同一个 SQLite，不需要先启动服务器；服务器已运行时创建后刷新网页即可看到。

### 图像与语音开关

```powershell
# 真实 FLUX（默认）与纯 CPU 配置
.\.venv\Scripts\python.exe solvera.py image on --provider flux --device cpu --dtype bf16
# 不加载模型的模拟图像
.\.venv\Scripts\python.exe solvera.py image on --provider mock
.\.venv\Scripts\python.exe solvera.py image status
.\.venv\Scripts\python.exe solvera.py image off

# 真实本地语音（默认）
.\.venv\Scripts\python.exe solvera.py voice on --provider local --asr-device cpu --tts-device cpu
.\.venv\Scripts\python.exe solvera.py voice on --provider mock
.\.venv\Scripts\python.exe solvera.py voice status
.\.venv\Scripts\python.exe solvera.py voice off

# 授权参考声音（VOICE_REFERENCE_ENABLED）
.\.venv\Scripts\python.exe solvera.py voice reference on
.\.venv\Scripts\python.exe solvera.py voice reference off
.\.venv\Scripts\python.exe solvera.py voice reference status
```

这些命令只修改 `.env` 中的 provider 及相关设备值，不会安装可选依赖、下载模型权重或立即加载模型，需重启服务器后生效。`on` 默认选择 `flux` / `local`；缺少对应环境或权重时，服务端会明确报错，不会自动退回 mock。需要演示模式时显式使用 `--provider mock`。`voice on --reference` 可同时把 `VOICE_REFERENCE_ENABLED` 设为 `1`；之后使用 `voice reference off` 关闭。若启动终端已有同名环境变量，它会覆盖 `.env`，脚本会打印警告；请取消该变量或换一个终端。

### 下载/预热模型权重

```powershell
# BGE 记忆门控：缺少时下载公共模型并生成本地参考缓存
.\.venv\Scripts\python.exe solvera.py warm-memory-gate

# FLUX 图像：只下载权重，不加载模型，不要求 CUDA 可用
.\.venv\Scripts\python.exe solvera.py download-image-model

# 下载后实际加载检查；CPU 环境先在 .env 设置 IMAGE_DEVICE=cpu
.\.venv\Scripts\python.exe solvera.py warm-image-model --download --timeout 7200

# 已有缓存时只检查本地 FLUX，不联网下载
.\.venv\Scripts\python.exe solvera.py warm-image-model

# 语音模型：从 Hugging Face 下载到默认本地快照目录
.\.venv\Scripts\python.exe solvera.py download-voice-models --model both

# 下载后实际加载检查（也可只用 --download 下载）
.\.venv\Scripts\python.exe solvera.py warm-voice-models --model both --download
```

TUI 的「模型下载/预热」菜单提供同样的下载和检查入口。默认下载位置：

- FLUX：`IMAGE_CACHE_DIR` 或 `AGENT_DATA_DIR/.cache/flux`；若设置了 `IMAGE_MODEL_PATH`，则直接下载到该目录。
- 语音 ASR：`VOICE_ASR_MODEL_PATH` 或 `AGENT_DATA_DIR/.cache/voice-models/faster-whisper-large-v3-turbo-ct2`。
- 语音 TTS：`VOICE_TTS_MODEL_PATH` 或 `AGENT_DATA_DIR/.cache/voice-models/OmniVoice`。

下载使用 `huggingface_hub.snapshot_download`，支持 `HF_TOKEN`（私有/受限仓库或提高限流配额）和 `HF_ENDPOINT`（镜像地址）。如果提示缺少 `huggingface_hub`，先执行 `python -m pip install huggingface_hub`。模型体积较大，FLUX 完整权重约十几 GB，语音模型约数 GB；请确保磁盘空间和网络稳定。模型预热会实际加载大模型，期间可能占用较多内存，耗时也可能很长；建议先停止正在运行的服务。`warm-image-model --download` / `warm-voice-models --download` 会先下载再加载；只想准备权重时使用不带加载的 `download-*` 命令。语音权重也可以继续使用 `scripts/prepare_voice_models.py` 从本地归档提取。

语音/图像 worker 加载本地权重时默认设置 `USE_HUB_KERNELS=NO`，避免 Transformers 在本地模型已完整时仍尝试下载可选的远程 hub kernels。这个环境变量只影响额外的内核加速下载，不影响模型权重或正常推理。

### 启动服务器与检查配置

```powershell
.\.venv\Scripts\python.exe solvera.py serve
.\.venv\Scripts\python.exe solvera.py serve --host 0.0.0.0 --port 8000
.\.venv\Scripts\python.exe solvera.py serve --create-user alice
.\.venv\Scripts\python.exe solvera.py check
```

`serve` 等价于单进程 Uvicorn 启动，默认读取 `.env` 的 `SERVER_HOST` / `SERVER_PORT`，命令行 `--host` / `--port` 优先；`--create-user` 会在启动前创建账号并打印 token。按 Ctrl+C 停止。它不会像 `start_server.ps1` 一样自动创建 `.venv` 或安装依赖，首次使用仍应先按上文安装核心依赖。启动前会检查 data 目录单进程锁和端口占用；失败时会在 TUI 或终端显示具体原因（例如端口已被占用、同一数据目录已有服务运行），而不是只返回退出码。不要在同一 data 目录同时启动第二份服务。

## 一个端口供整个 Agent 系统调用

默认 `127.0.0.1:8000`。如果 Agent 桌面端、其他程序或其他电脑需要连接这台服务器，在服务器上执行：

```powershell
.\start.cmd -BindHost 0.0.0.0 -Port 8000 -CreateUser alice
```

之后各个客户端只需设置 `http://服务器实际IP:8000`（同一台机器使用 `http://127.0.0.1:8000`）和对应用户 token。所有接口，包括会话、模型、记忆、工具、任务状态、SSE 与测试台，均共用这一监听端口。`SERVER_HOST`、`SERVER_PORT` 可改在 `.env` 中配置；启动参数优先。公网建议使用下文 HTTPS 代理，避免通过公网明文发送 token。此命令不会安装或打开防火墙规则。

```text
桌面 Agent / 前端 / 工作系统 / 浏览器
                  │ HTTP + SSE（同一个端口）
                  ▼
            Solvera Agent Server
               ├─ 人格、会话、身份
               ├─ 本地召回 + 门控 → 按需模型提炼
               ├─ 回答 + 工具执行 → 模型 / 授权设备
               ├─ 图像任务 → FLUX CPU/CUDA 子进程 → PNG
               ├─ 语音任务 → Faster Whisper / OmniVoice 子进程 → 文字或 WAV
               └─ SQLite: 原文、摘要、任务
```

## 无付费调用的演示模式

可以在 `.env` 设置 `MODEL_PROVIDER=mock`，或在启动前设置同名环境变量。模拟模式会明确显示“模拟模型”，用于测试账号、接口、记忆与计算器，不代表真实模型能力。

```powershell
$env:MODEL_PROVIDER = 'mock'
.\start.cmd -CreateUser demo
```

真实模型模式不会在缺少 Key 时伪造回答，会返回 `model_key_not_configured`。

## 配置参数总表

配置模板为 [`.env.example`](.env.example)，实际配置在不随源码分发的 `.env`。对同一参数，启动进程已经设置的环境变量优先于 `.env`；相对路径以服务器项目根目录为基准。布尔开关使用 `0/1`（也接受 true/yes）。修改后重启服务；不要将账号令牌、LLM Key、embedding Key 或参考音频写入公开文档。

### 基础服务与大模型

| 环境变量 | 默认值或模板值 | 说明 |
| --- | --- | --- |
| `AGENT_DATA_DIR` | `./data` | SQLite、生成图片、默认模型缓存所在目录；迁移时可指定绝对路径 |
| `SERVER_HOST` | `127.0.0.1` | Windows 启动脚本监听地址；显式 LAN 访问可设 0.0.0.0 |
| `SERVER_PORT` | `8000` | Windows 启动脚本监听端口（1–65535） |
| `MODEL_PROVIDER` | `openai` | openai（OpenAI 兼容接口）或 mock（离线模拟） |
| `LLM_BASE_URL` | `https://api.deepseek.com` | Chat Completions 基础 URL，不含 /chat/completions |
| `LLM_MODEL` | `deepseek-v4-pro` | 接口实际支持的模型 ID；不代表 Key 有效或模型已授权 |
| `LLM_API_KEY` | 空 | 服务端模型密钥，仅 openai 模式需要 |
| `LLM_EXTRA_BODY` | 模板：`{"thinking":{"type":"disabled"}}`；变量未设置为 `{}` | 附加请求 JSON 对象，不可覆盖 model、messages、stream、tools、tool_choice、max_tokens |
| `MAX_WORKERS` | `2` | 单一 HTTP 服务进程内的异步 Agent Run worker 数，不是 Uvicorn 进程数 |
| `RUN_TIMEOUT_SECONDS` | `180` | Agent Run 总执行超时，秒 |
| `MODEL_TIMEOUT_SECONDS` | `60` | 单次大模型请求超时配置，秒 |
| `MAX_MODEL_STEPS` | `6` | 最大模型/工具循环次数 |
| `MAX_OUTPUT_TOKENS` | `4096` | 单次模型回答输出 token 上限 |
| `MAX_CONTEXT_BYTES` | `128000` | 构造模型上下文的字节预算 |
| `USER_REQUESTS_PER_MINUTE` | `30` | 每用户每分钟 Agent Run 提交限额 |
| `MAX_PENDING_PER_USER` | `10` | 每用户待处理 Run 上限 |
| `CORS_ORIGINS` | 空 | 允许跨源请求的精确 Origin，以逗号分隔；同源网页不需配置 |
| `AGENT_DOMAIN` | 空 | Docker Compose HTTPS profile 的 Caddy 域名 |

`SERVER_HOST` 与 `SERVER_PORT` 由 Windows 启动脚本和 Compose 配置读取；直接使用 uvicorn 时请在命令行传入 --host 和 --port。无论核心 worker 数是多少，同一 SQLite data 目录只能运行一个 HTTP 服务进程（--workers 1）。

### 选择性记忆和向量服务

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `MEMORY_EXTRACTION` | `rules` | rules/model 对应原算法的提炼路径；off 禁用新记忆自动写入 |
| `MEMORY_GATE_MODE` | `bge` | adaptive 本地 BGE 门控或 keyword 关键词门控 |
| `MEMORY_GATE_TIMEOUT_SECONDS` | `20` | 单次 BGE 判定超时，异常/超时回退规则 |
| `MEMORY_GATE_ALLOW_DOWNLOAD` | `0` | 是否允许服务请求期间下载 BGE；正常建议离线使用 |
| `MEMORY_GATE_CACHE_DIR` | 空 | 默认 data/.cache/memory-embeddings |
| `MEMORY_BUDGET_BYTES` | `20000` | 记忆候选内容字节预算 |
| `MAX_MEMORY_CANDIDATES` | `1000` | 记忆候选数量上限 |
| `EMBEDDING_BASE_URL` | 空 | 原 hybrid/embedding 算法可选独立向量接口基础 URL |
| `EMBEDDING_MODEL` | 空 | 实际可用的 embedding 模型 ID |
| `EMBEDDING_API_KEY` | 空 | 向量接口密钥；三个 EMBEDDING 参数齐全时才启用该网关 |

### 图像生成（FLUX）

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `IMAGE_PROVIDER` | `disabled` | disabled / mock / flux |
| `IMAGE_DEVICE` | `cuda` | cpu 或 cuda；仅 flux 使用推理设备 |
| `IMAGE_DTYPE` | `bf16` | bf16/fp16/fp32；纯 CPU flux 不允许 fp16 |
| `IMAGE_CPU_THREADS` | `4` | CPU 推理线程数（1–128） |
| `IMAGE_CPU_OFFLOAD` | `1` | CUDA 模式将部分组件暂时驻留 CPU 以节省显存；纯 CPU 模式跳过 |
| `IMAGE_PYTHON_EXECUTABLE` | 空 | 独立工作进程 Python 路径；空值使用核心 Python |
| `IMAGE_MODEL_PATH` | 空 | 完整本地 Diffusers 模型目录，空时用官方仓库 ID |
| `IMAGE_CACHE_DIR` | 空 | 默认 data/.cache/flux |
| `IMAGE_ALLOW_DOWNLOAD` | `0` | 普通推理是否允许下载缺失文件，建议只在明确需要时开启 |
| `IMAGE_TIMEOUT_SECONDS` | `300` | 单个生成任务超时，含首次模型加载；CPU 建议按需提高，例如 1800 |
| `IMAGE_MAX_PENDING_PER_USER` | `3` | 每用户排队/运行的图像任务上限 |
| `IMAGE_QUEUE_LIMIT` | `32` | 全局排队/运行图像任务上限 |
| `IMAGE_REQUESTS_PER_MINUTE` | `6` | 每用户每分钟图像任务限额 |

### 语音（Faster Whisper / OmniVoice）

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `VOICE_PROVIDER` | `disabled` | disabled / mock / local |
| `VOICE_PYTHON_EXECUTABLE` | 空 | 独立语音 worker 的 Python 路径 |
| `VOICE_ASR_MODEL_PATH` | 空 | 默认 data/.cache/voice-models/faster-whisper-large-v3-turbo-ct2 |
| `VOICE_TTS_MODEL_PATH` | 空 | 默认 data/.cache/voice-models/OmniVoice |
| `VOICE_ASR_DEVICE` | `cpu` | cpu（INT8）或 cuda（FP16） |
| `VOICE_TTS_DEVICE` | `cuda` | cpu（FP32）或 cuda（FP16）；本机 CPU 环境务必设 cpu |
| `VOICE_TIMEOUT_SECONDS` | `180` | 单次语音 worker 操作超时，秒；CPU 建议 300 |
| `VOICE_QUEUE_LIMIT` | `4` | 全局排队/运行语音操作上限；每账号同时最多一个 |
| `VOICE_REQUESTS_PER_MINUTE` | `12` | 每用户每分钟语音操作限额 |
| `VOICE_REFERENCE_ENABLED` | `0` | 是否允许授权参考声音合成及绑定；每次新样本仍需 consent=true |

图像与语音 worker 的依赖、模型目录和设备独立。仅启用功能不会证明运行环境完整；真实模型缺失、设备不可用、内存不足时返回明确错误，不会自动伪造结果或切换 mock。

## Linux 本机启动

```bash
python3.12 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
.venv/bin/python -m pip install -r requirements-memory.txt
test -f .env || cp .env.example .env
# 编辑 .env
.venv/bin/python -m solvera_server create-user alice
.venv/bin/python -m uvicorn solvera_server.api:create_app --factory --host 127.0.0.1 --port 8000 --workers 1 --timeout-graceful-shutdown 10
```

也可以使用统一管理 CLI，例如 `.venv/bin/python solvera.py check` 与 `.venv/bin/python solvera.py serve`；两者读取同一 `.env` 和数据目录。

`AGENT_DATA_DIR` 可以改为绝对路径。后台管理命令和服务必须使用相同的数据目录。启动检查用 `python -m solvera_server check`。Linux 的可选解释器路径使用 `.venv-image/bin/python` 与 `.venv-voice/bin/python`，不要照搬 Windows 的 Scripts/python.exe。

## Docker 与 HTTPS

先创建并配置 `.env`。现有 Dockerfile 只安装核心与记忆依赖，默认适用于文字 Agent 和 mock 模式；如果本机 `.env` 有 Windows 专用的解释器、模型或缓存路径，容器环境要将其清空或改为容器内真实路径。本示例先使用 `IMAGE_PROVIDER=disabled`、`VOICE_PROVIDER=disabled`，或显式切换 mock；真实本地 FLUX/语音容器尚未包含可选推理依赖、模型卷及 GPU 映射，需要在部署环境另配。

然后执行：

```bash
docker compose build
docker compose run --rm agent python -m solvera_server create-user alice
docker compose up -d agent
```

数据存入 `agent-data` 卷，应用容器使用非 root 用户。默认仅发布宿主机 `127.0.0.1:8000`。不要用 `docker compose down -v` 删除需要保留的数据卷。

公网使用时，把域名解析到服务器、开放 80/443，并在 `.env` 填写 `AGENT_DOMAIN`：

```bash
docker compose --profile https up -d
```

附带 Caddy 配置将 HTTPS 转发到服务，并即时刷新流式响应。TLS 原理与部署方式参考 [FastAPI 官方说明](https://fastapi.tiangolo.com/deployment/https/)，代理参数参考 [Caddy reverse_proxy 文档](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)，profile 的启用方式参考 [Docker Compose 文档](https://docs.docker.com/compose/how-tos/profiles/)。Docker 镜像构建和真实域名签发需要在你的部署环境中验证，本次本机验证没有启动 Docker 或签发公网证书。

## 请求与 Agent 循环

创建会话时指定该账号自己的 persona_id，以及可选项目；编程/工作用途必须关联本账号项目。会话创建后身份绑定不由消息请求重新指定。

`POST /conversations/{id}/runs` 返回 202 和 run id。请求示例：

```json
{
  "request_id": "客户端生成的唯一请求编号",
  "text": "计算 (2+3)*4",
  "context_mode": "selective",
  "algorithm": "adaptive",
  "top_k": 8,
  "recent_turns": null,
  "allowed_tools": ["calculator", "current_time", "memory_search"]
}
```

客户端不能指定 user_id、模型 Key、服务器地址、原始记忆快照或最终权重。同一账号重复提交相同 request_id 和内容会返回原任务；相同编号不同内容返回 409。一个会话同时只允许一项排队或运行任务。

默认请求只需 `request_id` 和 `text`。先本地召回和门控；通过门控才进行一次非流式摘要提炼，再进行流式回答。知识提问可本地直接记录；过渡词直接跳过。使用工具时可能有额外回答循环。`GET /runs/{id}` 返回任务状态、`answer`、模型名和诊断（`gate`、正负分数、`extraction_called`、召回、新增、强化）；`GET /runs/{id}/events` 用于实时增量。各客户端可共享或恢复同一个 `conversation_id`。

服务器从数据库恢复状态，装载被授权工具对应的 Skill，并执行有限模型/工具循环。工具结果回传模型后才可能产生最终回答。工具清单外的调用不会执行；计算器使用受限 AST，不使用 eval。

编程委托默认不在允许清单中，需显式允许 delegate_coding 并选择本人设备。实际执行环境与本机工作目录由桌面端控制。

模型输出逐段写入 messages/events；流被截断或达到长度限制时保留部分内容并标为失败，不冒充完整回答。实际模型名只保存接口返回值；usage 只有接口提供时才有数据，不编造费用。

## 事件、恢复与取消

用 Bearer 用户 token 请求 `GET /runs/{id}/events`，通过 `after` 或 `Last-Event-ID` 指定已收到的事件序号。浏览器测试台使用 fetch 读取 SSE，因此可以发送 Authorization 请求头。

事件包括 queued、started、memory、model_step、delta、tool_started、tool_result、device_task、image_task、done、failed。所有权检查同样适用于事件重放和任务查询。

- 关闭网页或断开 SSE 只结束订阅，后台任务继续。
- 显式取消调用 `POST /runs/{id}/cancel`，已有部分回答保留。
- 服务重启后，未开始的 queued 任务继续；已在调用模型的 running 任务标记 interrupted，**不自动重新收费调用模型**。
- 摘要保存失败可重试已验证的计划，不再次调用提炼模型。旧算法的规则任务可以重启恢复；中断的旧模型提炼任务标为失败，由用户显式重试，最多尝试 3 次。
- 设备执行任务租约过期会失败，不自动再次执行可能有副作用的 Coding。

默认最多 6 次回答模型循环、每次输出上限 4096 token、180 秒任务时限、128000 字节上下文预算、20000 字节摘要候选预算、每用户每分钟 30 次提交、最多 10 项待处理任务；均在 `.env.example` 中配置。字节预算并不是精确 token 计数，也不是硬性金额预算。

## 人格、记忆和数据边界

每个用户默认有两个测试人格，也可以通过接口新增/编辑。编辑核心提示需提交 expected_revision，关系绑定与完成任务计数不会因此清空。

- user 记忆可在本账号不同人格中共享。
- persona 记忆只在相同关系绑定中使用。
- project 记忆默认只供当前人格在该项目中使用；陪伴上下文不读取项目记录。
- 账号、人格和项目范围在候选限制、模型选取及向量调用之前过滤。
- 默认 `algorithm=adaptive`，`recent_turns=null` 表示当前聊天全部原文；可填写 0–20 轮以限制回复上下文。记忆提炼独立参考同一会话最近最多 3 轮的完成消息来理解指代，即使回复历史设为 0。其他聊天只有选中摘要进入回复。显式 `context_mode=full` 是旧算法同范围全历史研究对照。
- 新摘要只从本轮用户原文提炼；回答前规划，回答完成后写入，不先当成自己的历史召回。

### 演化记忆的存储与选取（默认）

附件 `memory_gate.json` 的 115 条正反例、主题别名与保留周期已集成，`memory_gate.py` 使用整句/前缀和 BGE `BAAI/bge-small-zh-v1.5` 最大正负例余弦分数（正例≥0.45、差值≥0.015），在实际运行前使用服务器作用域与敏感内容保护。`adaptive_memory.py` 根据关键词、主题和日期在本地召回，不额外请求模型做选取。仅在门控通过时读取 `ADAPTIVE_MEMORY_RULES.md` 请求提炼；本地知识提问不调用摘要接口。提炼失败仍保留本地召回，并在诊断说明。

记忆库的 `memory_mentions` 表按记忆 ID、用户原文 ID 唯一记录再次确认；同一个来源不会重复强化。事件以首次记录或最后一次确认时间为起点，未来计划至少从计划日开始，完整细节保留 7 天，之后保留日期与地点/主题至 21 天，再仅地点/主题至 45 天，随后从默认召回移出。每次新增确认使阶段长度乘数增加 0.5，最多 3 倍。这是读取时投影，原文和原始摘要未物理删除。`memory_search` 工具在 adaptive 模式也使用同样投影，不会回读已淡化细节。相同已知日期、相同范围事件去重；重复确认必须有新的用户原文，模型 `repeat_of` 还需通过范围、日期、位置和摘要相似度核对。

同主题的有效问题与事件每 3 条形成一次“可能感兴趣”推断；使用主题别名、来源 ID 与内容去重，在账号和各记忆范围中分别计算。明确喜好或反感覆盖推断；可识别的同一目标明确反向偏好会将旧记录标为 superseded，保留审计数据。推断是动态生成的虚拟条目，不能作为真实用户陈述或直接编辑；停用其支持记录或事件淡化过期会改变推断。其他外部资料、助手猜测与单次问题不直接成为用户事实。

`GET /memories?conversation_id=...` 默认显示演化后的可见库（含 `memory_stage`、`mention_count`、`retention_multiplier`、`interest_progress` 和虚拟兴趣）。`view=stored` 是旧实验原始数据查看模式，`/export` 包含账号自己的原始审计记录；两者不是默认召回源。`GET /memory/policy` 可读取保留配置。网页同时展示本轮门控、是否调用摘要、召回、新增/强化、主题进度、事件阶段，并链接附件两份原始**离线模拟报告** `/memory-lab/gate-report` 和 `/memory-lab/group-replay`（公开合成示例，不含用户数据）。

### 上一版摘要对照

数据库始终是一个 `data/agent.sqlite3`。`messages` 保存完整对话原文；`memories` 保存摘要记录和兼容旧算法的状态。`global_memories` 是同一数据库内的结构化 SQL 只读视图，可直接查询 `kind, topic, summary, event_date, evidence, source_message_id, active`，另外保留账号、人格绑定、项目、来源会话等字段。它不是第二份记忆库。旧服务器的原有 `memories` 条目可照常读取为 `note`。

| 字段 | 示例 |
| --- | --- |
| kind | `event`（生活事件） / `plan` / `mood` / `question` / `preference` / `profile` / `instruction` / `note` |
| topic | 饮食 |
| summary | 用户吃了牛肉 |
| event_date | `2026-11-24`（只在事件中保存，无法确定日期时留空） |
| evidence | 我昨天吃了牛肉 |
| scope | `user`（共享）、`persona`（相处记忆）、`project`（项目内） |
| source_message_id、active | 用户原文来源和启用状态 |

显式请求 `algorithm=summary` 时使用上一版模型选取：根据词语、主题和近期性准备最多 32 条相关摘要、12 条近期事件与 16 条近期记录；模型根据 `solvera_server/MEMORY_RULES.md` 一次输出选中 ID 和新摘要。后端验证 ID、证据与北京时间日期，回答成功后提交。这个实验模式不应用新事件投影；旧权重检索和全历史模式也作为对照保留。模型语义提炼仍可能有误，原文证据提供核对依据。

例如一个窗口说“我昨天吃了牛肉”，另一窗口询问“昨天吃了什么”，默认从同一账号的日期匹配事件中选取摘要；不能把牛肉事件推断为长期偏好。相处经历和项目记录不会自动共享给其他人格或项目。若把摘要停用，可通过 `PATCH /memories/{id}/active`（`{"active": false}`）控制召回；`GET /memories?conversation_id=...&include_disabled=true` 还能检查停用项。重新启用不会恢复已经删除的项目。手动添加可通过 `POST /memories` 提供 `kind`、`topic`、`event_date`、`content` 等字段。

### 原算法对照（可选）

`algorithm=hybrid|keyword|embedding` 继续运行原有权重检索算法。对应 `MEMORY_EXTRACTION=rules|model` 分别用明确陈述规则或旧模型提炼；`MEMORY_EXTRACTION=off` 关闭所有模式的新记忆写入。默认 adaptive 模式无需配置独立向量 API，BGE 在服务器本地运行。

手动记忆可以携带 emotional_valence、arousal、unresolved 和 expires_in_seconds。情感标签来自显式输入，不是经过验证的心理评估。查询支持 top-k 与混合/纯关键词/纯语义模式。未配置向量时混合模式明确退回词重合；纯语义模式会拒绝启动该任务。

在 `.env` 配置独立 EMBEDDING_BASE_URL、EMBEDDING_MODEL、EMBEDDING_API_KEY 后使用真实向量，并缓存同一模型签名的记忆向量。未使用伪向量冒充语义。候选数量限制会在诊断中报告；当前没有大规模向量索引，适合单机原型规模。

`POST /runs/{id}/feedback` 只用于旧算法选择性检索，评价本轮实际使用且仍有效的记忆；每条每轮只应用一次，改变注意力词权。摘要模式通过停用或删除条目管理记忆。

删除长期记忆时会保存最小来源屏蔽标识，阻止原提炼任务复活；其来源用户消息与同轮助手文本不再进入未来上下文。历史原文、审计事件和已经发送给模型服务的内容并未被宣称全部擦除。删除会话也是逻辑删除；完整物理删除、备份清理与数据保留期限需要后续另行实现。

## 桌面执行器

服务器内置以下工具（每轮按 `allowed_tools` 独立授权）：

| 工具名 | 用途 | 调用限制 |
| --- | --- | --- |
| `calculator` | 有界数字算术 | 受限 AST，不执行任意 Python |
| `current_time` | 获取当前时间 | 支持 UTC、Asia/Shanghai |
| `memory_search` | 追加本地记忆检索 | 不突破用户、人格、项目或演化范围 |
| `delegate_coding` | 向用户授权设备提交工作任务 | 必须在本轮允许且选择属于该账号的 device_id |
| `generate_image` | 提交文生图任务 | 必须启用生图并在本轮允许 |

Skill 与工具是不同概念：Skill 的正文从服务器自身的 `solvera_server/skills/*/SKILL.md` 加载，描述如何使用获准工具；工具真正的执行由 `tools.py` 固定的 Python 注册表控制。

服务端提供真实的设备任务协议，但不内置 Codex/OpenCode 本体：

1. 通过用户 token 调用 POST /devices 创建设备，保存返回的 device_token。
2. 设备 token 只能认领/心跳/回传本设备任务，不能查询普通用户接口。
3. 桌面端运行 `examples/device_worker.py`，将设备 token 放在 AGENT_DEVICE_TOKEN 环境变量中。

可以在浏览器 [Swagger API 文档](http://127.0.0.1:8000/docs) 点击 Authorize，填入用户 token，再展开 POST /devices 提交此 JSON（设备名称可自定义）：

```json
{"name":"本机 Coding 测试设备"}
```

返回 `id`、`name` 与一次性显示的 `device_token`。保存 token 后，在另一终端使用：

```powershell
$env:AGENT_DEVICE_TOKEN = '你的设备token'
.\.venv\Scripts\python.exe examples\device_worker.py --server http://127.0.0.1:8000 --workspace 'D:\你的项目'
```

默认由操作人在本机处理任务并输入实际结果。若使用 --command-file，该文件是你在本机配置的 JSON argv 数组，任务通过 {task} 参数传递给本地 harness，shell=False。服务器不能选择可执行程序、工作目录或权限参数。执行前需要本机操作人确认；执行时有心跳、输出大小和时间限制，取消时终止由连接器启动的进程。

网页连接或刷新账号以加载设备列表。新建编程/工作会话时先创建并选择项目；勾选「允许委托编程任务」，选择已注册设备，在聊天框请求「请调用桌面执行器，检查测试项目的 Python 版本并返回结果」。若实际 LLM 发出委托工具调用，连接器会认领任务并等待本地确认，默认手动完成任务后录入真实结果；服务器继续生成回答。测试时优先使用无副作用任务，不要给连接器任意执行、管理员权限或不相关工作目录。

本地 CLI 的安装、模型认证、仓库访问和权限参数仍由你配置并验证。参考连接器不等同于已经验证所有 CLI 或操作系统的完整集成。

## FLUX.2-klein-4B 图像生成

原生图示例已封装在 `solvera_server/image_worker.py`，使用 `Flux2KleinPipeline`、4 步、guidance scale 1.0 和固定/随机种子；支持 CPU 或 CUDA、BF16/FP32（CPU）以及 CUDA BF16/FP16/FP32。提供文生图；暂未暴露参考图上传、图像编辑或图像理解接口。[官方模型卡](https://huggingface.co/black-forest-labs/FLUX.2-klein-4B)

### 不消耗 GPU 的测试模式

在 `.env` 设置 `IMAGE_PROVIDER=mock` 并启动服务器，或临时在 PowerShell 执行：

```powershell
$env:MODEL_PROVIDER = 'mock'
$env:IMAGE_PROVIDER = 'mock'
.\start.cmd -CreateUser demo
```

测试页面 `http://127.0.0.1:8000/` 中登录并新建会话，在「FLUX 图像生成」区域输入描述、尺寸和 seed，点击提交。模拟模式会产生包含 `MOCK` 标记的确定性彩色测试 PNG，并明确显示“模拟图”，用来验证队列、文件与网页；这不是实际 FLUX 创作结果。

### 启用真正的本地 GPU 模型

默认 `IMAGE_PROVIDER=disabled`，未启用时普通 Agent 不加载或下载 FLUX。推荐 GPU 节点使用单独的 Python 虚拟环境，以避免 CUDA 和 BGE/聊天依赖相互影响。以 Windows 为例：

```powershell
py -3.12 -m venv .venv-image
nvidia-smi
# CUDA 12.8 兼容的 NVIDIA 驱动示例；其他环境需选择匹配的官方 wheel
.\.venv-image\Scripts\python.exe -m pip install torch==2.8.0 --index-url https://download.pytorch.org/whl/cu128
.\.venv-image\Scripts\python.exe -m pip install -r requirements-image.txt
.\.venv-image\Scripts\python.exe -c "import torch; print(torch.cuda.is_available()); print(torch.cuda.is_bf16_supported() if torch.cuda.is_available() else False)"
```

PyTorch 的 CUDA 安装命令请用 [PyTorch 官方安装页面](https://pytorch.org/get-started/locally/) 按部署环境选择。完整 Diffusers 权重约 16 GB，官方给出的优化推理显存约 13 GB；实际显存、系统 RAM 和首轮耗时因显卡与 Offload 配置而异。源码包不含模型权重和 CUDA 依赖。

在服务器 `.env` 填写：

```dotenv
IMAGE_PROVIDER=flux
IMAGE_PYTHON_EXECUTABLE=.venv-image/Scripts/python.exe
IMAGE_MODEL_PATH=
IMAGE_CACHE_DIR=
IMAGE_ALLOW_DOWNLOAD=0
IMAGE_CPU_OFFLOAD=1
IMAGE_DEVICE=cuda
IMAGE_DTYPE=bf16
IMAGE_TIMEOUT_SECONDS=300
```

Linux 将 `IMAGE_PYTHON_EXECUTABLE` 改成 `.venv-image/bin/python`。如果将可选依赖直接装在服务器 `.venv`，则无需配置独立 Python executable。

`IMAGE_MODEL_PATH` 可指向已有的完整 Diffusers 模型目录（含 `model_index.json`、text_encoder、vae、transformer 等），不能指向单个 safetensors 文件。留空则使用官方仓库；缓存默认 `AGENT_DATA_DIR/.cache/flux`，可通过 `IMAGE_CACHE_DIR` 指向已存在的 Hugging Face hub 缓存。本次整合未硬编码原示例的镜像或 D 盘路径。首次下载和检查模型可执行：

```powershell
.\.venv\Scripts\python.exe -m solvera_server warm-image-model --download
```

建议在启动服务之前预热，避免同一张显卡上同时加载两个模型。该命令显式允许下载公共权重，加载 GPU 模型以检查环境，然后关闭检查进程。也可不加 `--download` 只检查已有模型。运行服务时默认使用本地缓存，第一次真实生成才会加载模型，后续任务复用同一个 GPU 进程；失败不会伪造生成。`IMAGE_TIMEOUT_SECONDS` 包括初次模型加载时间。附带 Docker 配置仍用于普通 Agent 和模拟图像；真实 GPU 容器部署需要另行配置 NVIDIA Container Toolkit、CUDA 版 PyTorch 和设备映射，不在本次已验证范围。

### 启用纯 CPU 真实生图

`IMAGE_PROVIDER=flux` 时可以选择 `IMAGE_DEVICE=cpu`。CPU 模式使用 CPU 随机数生成器和 CPU 推理，跳过 CUDA 检测、同步与 GPU Offload，不回退为 mock。当前本机的 `.venv-image` 已安装 CPU PyTorch 和 Diffusers；迁移时可重新安装：

```powershell
py -3.12 -m venv .venv-image
.\.venv-image\Scripts\python.exe -m pip install torch==2.8.0 --index-url https://download.pytorch.org/whl/cpu
.\.venv-image\Scripts\python.exe -m pip install -r requirements-image.txt
```

在 `.env` 配置设备和依赖：

```dotenv
IMAGE_PROVIDER=flux
IMAGE_DEVICE=cpu
IMAGE_PYTHON_EXECUTABLE=.venv-image/Scripts/python.exe
IMAGE_CPU_OFFLOAD=0
IMAGE_CPU_THREADS=4
IMAGE_DTYPE=bf16
IMAGE_TIMEOUT_SECONDS=1800
IMAGE_ALLOW_DOWNLOAD=0
```

CPU 可使用 `bf16` 或 `fp32`，纯 CPU `fp16` 不支持。BF16 更省内存，但若 CPU 不支持原生 BF16 指令，实际可能很慢或不兼容；FP32 兼容性通常较好但需要更多 RAM。完整 FLUX 权重体积较大，峰值 RAM 和速度因设备、精度、图片尺寸而异，不建议在内存不足的电脑上强行测试。CPU 模式网页默认选择 256×256。

模型未准备时先不要提交生图任务。默认缓存的完整快照结构如下：

```text
data/.cache/flux/
└── models--black-forest-labs--FLUX.2-klein-4B/
    ├── blobs/
    ├── refs/
    └── snapshots/<revision>/
        ├── model_index.json
        ├── scheduler/
        ├── text_encoder/
        ├── tokenizer/
        ├── transformer/
        └── vae/
```

该开发机已存在上述完整快照。通常让 `IMAGE_MODEL_PATH` 为空即可从默认缓存解析；如果缓存版本解析失败，可将 `IMAGE_MODEL_PATH` 指向实际包含 model_index.json 的 snapshot 子目录，而不是外层 ZIP、blobs 或某个单权重文件。

优先先停止已运行的服务再离线预热，以免图片和语音 worker 重复占用内存：

```powershell
.\.venv\Scripts\python.exe -m solvera_server warm-image-model --timeout 1800
```

只有新部署或确认缓存缺失时，才显式允许下载大型权重：

```powershell
.\.venv\Scripts\python.exe -m solvera_server warm-image-model --download --timeout 7200
```

注意 `warm-image-model --download` 会在允许时下载并加载完整模型；这不是仅检查依赖的命令。预热完成后检查工作进程会关闭，正式服务器仍在首次推理时加载。使用真实 Diffusers 和随机初始化的小型 FLUX checkpoint 的 CPU 测试已通过 BF16 与 FP32 两种模式；该小模型不用于真实画质或性能测试。当前正式 FLUX 缓存已有完整权重及一条已完成真实图片记录，完整模型的峰值 RAM、并发、其他尺寸及不同硬件性能仍需分别评估。

### 网页直接生图与 Agent 调用

1. 确认 `GET /health` 的 image_provider 为 flux，CPU 模式 image_device 为 cpu。
2. 在主网页连接用户 token，然后**选择一个已有会话或新建会话**。图片任务必须绑定会话；未选择会话时「提交图像任务」按钮为灰色，这是正常保护。
3. 在「FLUX 图像生成」填写英文或自然语言提示词，例如 `An adorable golden retriever, soft watercolor illustration`，CPU 首次用 256×256，seed 可留空或设 0。
4. 点击「提交图像任务」。观察「排队中」「生成中」「已生成 · FLUX」「失败」或「取消」状态；生成成功才加载 PNG 预览及下载链接。
5. 如果由普通聊天间接生图，勾选「允许本轮聊天 Agent 提交图片任务」，在聊天框明确请求生成图片。勾选只是授权模型使用工具，不会自动提交直接生图任务，也不能保证所有 LLM 都选择调用工具。

展示「已生成 · 模拟图」表示生成的是 mock 测试方格，不是模型失败后回退。已完成的历史 mock 图不会因切换 provider 自动变成真实图片。查看新任务的 provider 与 mock 字段确认。

### 同一端口的图像接口

所有接口使用普通用户 Bearer token，绑定已有的 `conversation_id`：

| 接口 | 功能 |
| --- | --- |
| `GET /images/capabilities` | 获取 enabled、provider、model、device、dtype、recommended_dimension、尺寸限制和 mock；配置不等于模型已加载 |
| `POST /conversations/{cid}/images` | 提交文生图；返回 202 和任务 ID |
| `GET /conversations/{cid}/images` | 恢复本会话图片任务列表 |
| `GET /images/{iid}` | 读取 queued/running/completed/failed/cancelled/interrupted 状态 |
| `GET /images/{iid}/file` | 仅已完成、当前账号拥有且会话未删除的图片，返回 PNG 二进制 |
| `POST /images/{iid}/cancel` | 取消未完成图片任务 |

请求体示例：

```json
{"request_id":"draw-one","prompt":"A dog in a flower garden.","width":256,"height":256,"seed":0}
```

宽高限制为 256–1024、64 的倍数（请求字段是整数）；seed 为 0–4294967295 或 null，空值随机并在入队时固定。相同账号与 `request_id`、相同参数返回原任务，参数改变返回 409。每用户与全局队列有独立上限、限流和生成超时；只有一个图片工作进程，其他聊天继续运行。重启后未开始的任务可以恢复（provider 不变）；已开始而不确定结果的任务标记 interrupted，避免自动重复消耗资源。普通运行失败/取消会取消其未完成的关联图片；已完成图片仍作为已有结果保留。删除会话后图片不可访问，原文件与元数据按审计保留，不等于物理擦除。generation_seconds 为生成阶段时间，不包含首次加载。

对话端允许 `generate_image` 工具后，可以通过文本让 Agent 调度图片：

```python
reply = agent.chat(conversation_id, "画一张黄色小狗在花园中的插画", allowed_tools=["generate_image"])
for task in reply.images:
    result = agent.wait_image(task["id"], timeout=2100)  # CPU 适当延长
    if result["status"] == "completed":
        from pathlib import Path
        Path("dog.png").write_bytes(agent.download_image(task["id"]))
```

工具调用返回入队状态及图片 ID，文本回答可以提前完成；服务器的 `image_task` SSE 事件、`GET /runs/{id}` 的 `images` 字段与图片状态接口用于客户端显示真实任务状态。只有 `completed` 和实际文件才是图片生成完成的依据。网页的 `static/image_client.js` 负责提交、轮询与显示 PNG，并不执行模型。

生成文件放在 `data/images/<用户ID>/<任务ID>.png`；`image_jobs` 表存储状态、提示词、分辨率、seed、模型配置和耗时。文件地址只由服务器生成；客户端不能传本地路径或指定任意模型。调用者无须安装 PyTorch，只需 `AgentClient`/HTTP。还附有 `examples/image_client.py` 命令行示例。

## 语音模型和统一测试台

同一端口内提供语音识别、语音输入的 Agent Run、文字合成和朗读回复。ASR 使用 [Faster Whisper Large V3 Turbo CT2](https://huggingface.co/deepdml/faster-whisper-large-v3-turbo-ct2)，TTS 使用 [OmniVoice](https://huggingface.co/k2-fsa/OmniVoice)。输入语音经过识别后成为真正的用户消息，原有上下文、人格、选择性记忆、LLM 和聊天记录均照常运行；独立识别与 TTS 不写入聊天记录。参考声音是单独的可选功能，只接受本人、明确授权或有权使用的合成声音样本，不得用于冒充他人。OmniVoice 预训练权重以 CC-BY-NC 授权，商用前必须获得适当授权。

### 模型文件与运行环境

VoiceStudio 的原压缩包中存在重复缓存和不完整默认版本。以下命令仅取固定的两个有效模型快照（约 4.56 GiB），解压时检查 CRC 和文件大小，不下载模型、不覆盖已有异常文件、不修改原始 ZIP。已经解压时会复用同长度文件。

```powershell
cd D:\study\Bot\agent_server
.\.venv\Scripts\python.exe scripts\prepare_voice_models.py --archive E:\viocestudio\hf_cache.zip
```

解压位置默认是 `data/.cache/voice-models/`，包括 `faster-whisper-large-v3-turbo-ct2/` 和 `OmniVoice/`。若迁移服务器，将这两个目录复制到实际服务器的相应数据目录，或以 `VOICE_ASR_MODEL_PATH` 和 `VOICE_TTS_MODEL_PATH` 指定。不能将 ZIP 文件本身作为模型路径。

使用单独的虚拟环境，避免影响核心服务器依赖与 FLUX。无 NVIDIA GPU 可使用 CPU（合成可能较慢）：

```powershell
py -3.12 -m venv .venv-voice
.\.venv-voice\Scripts\python.exe -m pip install torch==2.8.0 torchaudio==2.8.0 --index-url https://download.pytorch.org/whl/cpu
.\.venv-voice\Scripts\python.exe -m pip install -r requirements-voice.txt
```

若有兼容的 NVIDIA 显卡，按 [PyTorch 安装指南](https://pytorch.org/get-started/locally/) 选择对应的 CUDA 版 torch/torchaudio（例如匹配的 2.8.0/cu128），并将 TTS device 设置为 cuda。ASR 默认 CPU INT8，若使用 CUDA，需另外确保 CTranslate2 的 CUDA/cuDNN DLL 或共享库可用。FLUX 和 TTS 同时常驻 GPU 会竞争显存；显存不足时选择 CPU TTS 或不同时启用。Linux 将 venv 可执行路径换成 `.venv-voice/bin/python`。

在现有 `.env` 中添加或更新（保留之前的模型 Key、记忆和 FLUX 配置）：

```dotenv
VOICE_PROVIDER=local
VOICE_PYTHON_EXECUTABLE=.venv-voice/Scripts/python.exe
VOICE_ASR_DEVICE=cpu
VOICE_TTS_DEVICE=cpu
VOICE_TIMEOUT_SECONDS=300
VOICE_REFERENCE_ENABLED=1
```

模型路径留空时读取默认缓存。CUDA 环境可将 `VOICE_TTS_DEVICE` 设置为 `cuda`。CPU 首次加载/生成可能很慢，按实际设备调整超时。默认 `VOICE_PROVIDER=disabled`；`mock` 是无需权重的固定中文测试转写和短音调，不是真实语音。服务运行时不自动下载权重；可用 `solvera.py download-voice-models` 显式下载，或按上述归档流程准备。

启动前可以分别检查实际加载情况：

```powershell
.\.venv\Scripts\python.exe -m solvera_server warm-voice-models --model asr
.\.venv\Scripts\python.exe -m solvera_server warm-voice-models --model tts
.\start_server.ps1
```

也可以运行 `.\.venv\Scripts\python.exe scripts\smoke_voice.py`：它使用真实本地语音模型生成一句短中文、转录为文本并提交完整 Agent Run，但用模拟 LLM 与隔离的临时数据库，不消耗大模型 API 额度或写入正式用户历史。

打开 `http://127.0.0.1:8000/`，输入原有用户令牌，选择或创建会话。在主页面「语音交互」中上传 WAV、识别、语音发送、朗读最新回复，或展开「音色设计与参考声音测试」生成测试语音、保存音色预设。旧地址 `/voice-test` 自动跳转到同一个页面的 `#voice` 区域。所有聊天、读音、图片与记忆功能使用同一账号、会话和端口。

### 授权参考声音

在主页面展开「音色设计与参考声音测试」，选中参考 WAV 文件（2–15 秒，16-bit PCM、8–48 kHz、单声道或双声道，最多 3 MiB），填入录音原文，或留空让本地 Faster Whisper 转写；确认拥有授权后，可以选择：

- 「一次性声音模仿」：用参考音频合成测试文字，参考音频只存在于处理时的临时文件，不写入聊天、记忆或数据库；
- 「绑定到当前会话人格」：将参考音频与转写保存在当前账号的人格中，以后该人格的回复按参考声音朗读。预设与语速仍可保存，绑定生效时参考声音优先；不同人格独立保存；
- 「解除声音绑定」：删除活动绑定记录，之后的朗读恢复预设声音。历史已生成的音频、SQLite 日志和备份不保证被物理擦除。

模型不会使用声音模仿来识别用户身份。服务端根据用户令牌查找人格，不接受客户端指定本地文件路径；参考音频不会作为内容发送给 LLM。生成语音明确标注为合成语音；不得用于未经授权模仿或冒充他人。关闭 `VOICE_REFERENCE_ENABLED` 后不能新增或使用参考绑定，但仍可删除先前保存的绑定。

离线使用系统生成的合成参考声音测试整个流程：

```powershell
.\.venv\Scripts\python.exe scripts\smoke_voice.py --reference
```

### HTTP 接口

全部需要原有用户 Bearer 令牌，健康检查与测试网页除外。

| 方法和路径 | 输入 / 结果 |
| --- | --- |
| GET /voice/capabilities | 语音配置、模型、格式限制、音色枚举 |
| POST /voice/transcribe?language=zh | 请求体直接放 WAV 二进制，Content-Type: audio/wav；返回 text、language、duration_seconds |
| POST /conversations/{cid}/voice-runs?request_id=…&language=zh | WAV 请求体；返回 202、原有 run ID 以及 transcript，支持 algorithm 和 context_mode 查询参数 |
| GET /runs/{rid} 与 GET /runs/{rid}/events | 沿用现有状态查询及 SSE，获取 Agent 文本回答 |
| POST /runs/{rid}/speech | 朗读已完成运行的回答；采用其会话人格的音色和语速，返回 WAV |
| POST /voice/synthesize | JSON: text（最多 1000 字符）、voice、speed；返回 WAV |
| GET /personas/{pid}/voice | 读取人格音色预设 |
| PATCH /personas/{pid}/voice | JSON: voice、speed；保存人格专属音色配置（不影响记忆隔离） |
| POST /voice/imitate | JSON: reference_audio（WAV Base64）、reference_text（可空）、consent（必须 true）、text、speed；一次性参考声音合成 |
| GET /personas/{pid}/voice/reference | 读取当前账号人格的参考音色状态，不返回原始录音 |
| POST /personas/{pid}/voice/reference | JSON: reference_audio、reference_text、consent；授权保存/更新人格参考音色 |
| DELETE /personas/{pid}/voice/reference | 删除人格参考音色绑定，恢复预设 |

输入支持 16-bit PCM WAV、单/双声道、8–48 kHz、最长 60 秒、最多 12 MiB。language 可为 zh、en、auto 等语言代码。输出为 WAV；长回答默认朗读前 1000 字符，`X-Speech-Truncated: true` 表示截断，`X-Voice-Mode` 标明 preset 或 reference。除明确授权并绑定的人格参考音频外，音频只作为处理期间的临时文件；聊天记录保存文字转写与回答。重试 voice-runs 应使用相同 request_id、原始音频和查询参数，服务端对音频内容哈希与参数幂等去重。语音预设和参考音色均不承诺每次生成的声纹完全相同。

预设枚举：female、male、female_low、male_low、female_high、male_high；语速 speed 范围 0.75–1.5，默认 1.0。合成文字最多 1000 字符；输出 WAV 受 180 秒和 12 MiB 安全上限限制。raw WAV 必须是真正的 16 位 PCM 音频，不能只把 MP3、M4A 或 WebM 改成 .wav 后缀。语言代码还必须在实际 ASR 模型支持范围内。

`/runs/{rid}/speech` 根据会话当时绑定的人格读取当前音色配置，只朗读已完成且有文本的 Run；启用参考绑定时参考声音优先，否则使用预设。`/voice/synthesize` 是独立预设音色测试，不读取人格绑定。`/voice/imitate` 是授权单次合成，不自动保存音色。

主网页的「语音发送」实际先调用 `/voice/transcribe`，将识别文字填入原有输入框并复用普通 text Run，因此保留本轮已有的算法、历史轮数、工具、设备设置。直接 `/voice-runs` API 则为方便外部客户端，一次传入 WAV，由服务器转写再入队；当前它接受 language、request_id、algorithm、context_mode 查询参数，其他 Run 设置使用默认值。两种方式的文本均进入同一套聊天、人格与记忆流程，不将参考录音作为 LLM 消息。

```python
from pathlib import Path
from solvera_server.client import AgentClient

with AgentClient("http://127.0.0.1:8000", user_token) as agent:
    transcript, reply, speech = agent.voice_chat(conversation_id, Path("input.wav").read_bytes())
    print(transcript, reply.text)
    if speech:
        Path("reply.wav").write_bytes(speech.wav)
```

需要用户确认识别文字或启用自定义工具时，可先调用 `agent.transcribe`，再将确认后的文字传给原有 `agent.chat`，最后调用 `agent.synthesize_reply`。示例脚本见 `examples/voice_client.py`。

## HTTP API 总览与调用示例

服务根地址为 `http://127.0.0.1:8000`（部署后换成真实 URL）。启动后的 [OpenAPI 文档](http://127.0.0.1:8000/docs) 与 [openapi.json](http://127.0.0.1:8000/openapi.json) 是请求格式的程序化来源。以下路径均相对根地址。

### 认证与错误约定

- 普通用户 API 统一使用 `Authorization: Bearer <用户 token>`；服务器根据 token 得出 user_id，客户端不能替他人指定身份。
- 只有 `/device/tasks/*` 使用设备 token，claim 后还需独立 claim_token；设备 token 不可查询用户聊天/记忆 API。
- 健康检查、静态测试页面及公开离线评测报告不要求 token；模型 Key 仅在服务器端使用。
- JSON 请求使用 Content-Type: application/json，WAV 上传使用 audio/wav 或 audio/x-wav。原始 WAV 音频不是 JSON 字符串；参考声音接口要求 Base64 JSON。
- 普通 HTTP JSON 请求体通常最多 1 MiB；原始语音上传最多 12 MiB；授权参考声音 JSON 有单独的约 4 MiB Base64 加 64 KiB 限制。不要尝试用这些端点上传任意文件。

| HTTP 状态 | 含义 |
| --- | --- |
| 200 / 201 / 202 | 成功读取、成功创建、已接受排队任务 |
| 400 | 请求语义不合法，如项目未配置、缺少 embedding 网关 |
| 401 | 用户/设备令牌缺失或无效 |
| 404 | 资源不存在或不属于当前账号/设备 |
| 409 | 幂等冲突、会话忙、版本冲突、任务尚未完成等 |
| 413 / 415 / 422 | 请求超限、媒体类型不支持、字段/音频校验失败 |
| 429 | 用户限流或待处理队列达到上限 |
| 502 / 503 / 504 | 模型协议错误、功能未启用/模型不可用、推理超时 |

领域错误通常为 `{"error":"错误代码"}`，请求字段校验为 `{"error":"invalid_request","fields":[...]}`。请求体超限等框架错误可能返回 detail。对于已入队图片或 Run，后端执行失败写在任务状态及 error 字段中，而不是把先前的 202 改为错误响应。

### 公共页面与健康

| 方法与路径 | 作用 |
| --- | --- |
| GET /health | 版本、默认记忆算法、图片/语音 provider 及配置状态 |
| GET / | 统一聊天、记忆、图片和语音测试台 |
| GET /voice-test | 307 跳转至主页面 /#voice（旧链接兼容） |
| GET /test-client/images.js | 主页面图像交互脚本 |
| GET /test-client/voice.js | 主页面语音交互脚本 |
| GET /memory-lab/gate-report | 附件原始门控合成评测报告 |
| GET /memory-lab/group-replay | 附件原始归组演化回放 |
| GET /docs、/redoc、/openapi.json | 接口说明（FastAPI） |

### 身份、人格、项目与会话

| 方法与路径 | 请求参数 / 作用 |
| --- | --- |
| GET /me | 当前 token 对应的用户 |
| GET /tokens | 本账号 token_id、创建时间及撤销状态（不返回 token 原文） |
| DELETE /tokens/{token_id} | 撤销自己的指定令牌 |
| GET /personas | 人格列表 |
| POST /personas | JSON: name（1–100 字符）、core（1–8000 字符）；201 |
| PATCH /personas/{pid} | JSON: name、core、expected_revision；乐观版本检查 |
| GET /bindings | 本账号已建立的人格关系绑定及 completed_runs |
| GET /projects | 本账号工作/编程项目 |
| POST /projects | JSON: name（1–200 字符）；201 |
| GET /conversations | limit 默认 100、最大 200；offset 默认 0 |
| POST /conversations | JSON: persona_id、purpose、project_id、title；201 |
| DELETE /conversations/{cid} | 逻辑删除会话并阻止其上下文、取消未完成任务 |
| GET /conversations/{cid}/messages | after（消息 seq）、limit（默认 100、最大 500） |

会话 purpose 为 companion/coding/work（默认 companion）。coding/work 必须提供当前账号自己的 project_id；companion 不允许关联项目。当前实现没有会话转移人格的 PATCH；切换人格应创建或选择属于另一人格的会话。用户创建账号及签发新 token 通过本机管理 CLI，不提供公开注册接口。

### Agent Run、事件与工具

| 方法与路径 | 请求参数 / 作用 |
| --- | --- |
| POST /conversations/{cid}/runs | RunCreate JSON；202，返回 run 行及 id |
| GET /runs/{rid} | canonical answer、状态、input、diagnostics、usage、images 等 |
| GET /runs/{rid}/events | SSE；after 查询参数或 Last-Event-ID 请求头恢复 |
| POST /runs/{rid}/cancel | 取消未完成 Run；保留已经写入的文本 |
| GET /skills | 服务器工具 Skill 的 name/description 列表 |

RunCreate 字段完整定义：

| 字段 | 必填 / 默认 | 约束及说明 |
| --- | --- | --- |
| request_id | 必填 | 1–100 字符，客户端生成；重试同一逻辑请求时保持不变 |
| text | 必填 | 1–16000 字符 |
| context_mode | selective | selective 选择性记忆 / full 同范围原文历史对照 |
| algorithm | adaptive | adaptive / summary / hybrid / keyword / embedding |
| top_k | 8 | 1–20；主要用于原算法检索 |
| recent_turns | null | null 或 0–20；0 时不带当前会话此前轮次 |
| allowed_tools | calculator, current_time, memory_search | 至多五项；可添加 delegate_coding、generate_image |
| device_id | null | 允许 Coding 委托时选择自己的设备 |

Run 终态为 completed、failed、cancelled、interrupted；queued/running 表示仍可等待。不要在 SSE 中断时不断生成新 request_id 重发；应复用已有请求 ID 或已知的 run_id，再从最后一个完整接收的事件 ID 恢复。

### 记忆与导出

| 方法与路径 | 请求参数 / 作用 |
| --- | --- |
| GET /memory/policy | 当前 adaptive 门控、保留周期及兴趣归组参数 |
| GET /memories | 必须传 conversation_id；limit 默认 100、最大 200；include_disabled=false；view=adaptive/stored |
| POST /memories | JSON 手动添加摘要；201 |
| PATCH /memories/{mid}/active | JSON: {"active":true/false} |
| DELETE /memories/{mid} | 删除选择性记忆并屏蔽来源进入未来上下文 |
| POST /runs/{rid}/feedback | JSON: memory_id、label=helpful/irrelevant；用于旧检索算法 |
| GET /memory-jobs | 本账号提炼/写入任务列表，limit 默认 100、最大 200 |
| POST /memory-jobs/{jid}/retry | 显式重试允许重试的失败任务，最多 3 次；屏蔽来源不可重试 |
| GET /export | 当前账号数据及审计记录 JSON；含人格参考音频的元数据，不包含原始参考 WAV 或密钥 |

手动添加记忆的最小 JSON 示例：

```json
{
  "conversation_id": "实际会话ID",
  "content": "用户长期偏好无糖拿铁",
  "scope": "user",
  "kind": "preference",
  "topic": "饮食"
}
```

scope 为 user/persona/project（默认 persona）；kind 为 note/event/plan/mood/question/preference/profile/instruction（默认 note）；content 1–4000 字符、topic 1–24 字符。可选 keywords（最多 30 项）、pinned、event_date（YYYY-MM-DD 或 null）、location（最多 80 字符）、emotional_valence（-1–1）、arousal（0–1）、unresolved、expires_in_seconds（1–31536000 或 null）。前端编辑/添加属于当前会话可见范围，跨范围共享必须明确。

### 图像与语音

所有图像 API（capabilities、提交、列表、状态、下载、取消）见 [同一端口的图像接口](#同一端口的图像接口)。图片提交为 202 后后台执行。语音 API（capabilities、转写、语音 Run、合成、参考音色、人格音色/绑定、朗读回复）见 [语音 HTTP 接口](#http-接口)。语音识别及合成操作同步返回其结果；语音 Run 在转写完成后返回 202，再复用同一 Run 状态/事件路由。

### 设备协议

| 方法与路径 | 使用的凭据 | 作用 |
| --- | --- | --- |
| GET /devices | 用户 token | 列出已注册设备 |
| POST /devices | 用户 token | JSON: name（1–100 字符）；创建并返回 device_token |
| POST /device/tasks/claim | 设备 token | 认领分配给自己的队列任务，返回任务及 claim_token，空队列返回空结果 |
| POST /device/tasks/{tid}/heartbeat | 设备 token | JSON: claim_token；续租 |
| POST /device/tasks/{tid}/result | 设备 token | JSON: claim_token、success、result（最多 64000 字符）；回传结果 |

设备 token 与普通用户 token 不同。当前没有专用的公开设备删除/撤销 API；需将设备凭据作为严格受控的本机秘密保存，不能把它交给第三方客户端。

### PowerShell 直接调用示例

无需 SDK，先使用用户令牌选择人格、创建会话、提交 Run，再订阅 SSE。下面仅使用测试账号，实际使用请设置自己的 token：

```powershell
$base = "http://127.0.0.1:8000"
$token = "你的用户token"
$headers = @{Authorization = "Bearer $token"}

$personas = Invoke-RestMethod "$base/personas" -Headers $headers
$conv = Invoke-RestMethod "$base/conversations" -Method Post -Headers $headers -ContentType "application/json" -Body (@{
    persona_id = $personas[0].id
    purpose = "companion"
    title = "API测试"
} | ConvertTo-Json)
$requestId = [guid]::NewGuid().ToString("N")
$run = Invoke-RestMethod "$base/conversations/$($conv.id)/runs" -Method Post -Headers $headers -ContentType "application/json" -Body (@{
    request_id = $requestId
    text = "你好，我喜欢无糖拿铁。"
    algorithm = "adaptive"
    context_mode = "selective"
} | ConvertTo-Json)

# 流式接收；断线后可加 ?after=最后完整事件ID
curl.exe -N -H "Authorization: Bearer $token" "$base/runs/$($run.id)/events"
Invoke-RestMethod "$base/runs/$($run.id)" -Headers $headers
Invoke-RestMethod "$base/memories?conversation_id=$($conv.id)" -Headers $headers
```

独立生成 256×256 图片（需要可用 provider；复用上述会话）：

```powershell
$image = Invoke-RestMethod "$base/conversations/$($conv.id)/images" -Method Post -Headers $headers -ContentType "application/json" -Body (@{
    request_id = [guid]::NewGuid().ToString("N")
    prompt = "A cute dog in a flower garden, watercolor"
    width = 256
    height = 256
    seed = 0
} | ConvertTo-Json)
Invoke-RestMethod "$base/images/$($image.id)" -Headers $headers
# 确认 status=completed 后下载
Invoke-WebRequest "$base/images/$($image.id)/file" -Headers $headers -OutFile "test-image.png"
```

音频上传和 WAV 二进制响应的例子（服务器需启用语音；input.wav 是本人或授权测试音频）：

```powershell
curl.exe -H "Authorization: Bearer $token" -H "Content-Type: audio/wav" --data-binary "@input.wav" "$base/voice/transcribe?language=zh"
Invoke-WebRequest "$base/voice/synthesize" -Method Post -Headers $headers -ContentType "application/json" -Body (@{
    text = "你好，今天是语音功能测试。"
    voice = "female"
    speed = 1.0
} | ConvertTo-Json) -OutFile "test-speech.wav"
```

## Python 客户端

```powershell
$env:SOLVERA_USER_TOKEN = '你的用户token'
.\.venv\Scripts\python.exe examples\client.py '你好' --server http://127.0.0.1:8000
```

客户端会输出会话和任务编号；添加 --conversation 编号可继续同一会话。模型调用和记忆计算仍在服务端。接口详情见启动后的 `/docs`，健康检查为 `/health`。

其他 Python Agent 可直接使用 `solvera_server/client.py`（也可以在其环境安装本项目后导入）：

```python
import os
from solvera_server.client import AgentClient

with AgentClient(os.getenv("SOLVERA_SERVER_URL", "http://127.0.0.1:8000"),
                 os.environ["SOLVERA_USER_TOKEN"]) as agent:
    persona = agent.list_personas()[0]
    conversation_id = agent.create_conversation(persona["id"])["id"]
    reply = agent.chat(conversation_id, "我昨天吃了牛肉")
    print(reply.text)
    # 在本地保存 conversation_id，下次接着请求同一个服务端。
    reply = agent.chat(conversation_id, "昨天吃了什么？")
    print(reply.text)
```

`chat` 负责提交、SSE 订阅/断线恢复及读取最终持久化回复。实时显示文字可传入 `on_event` 回调处理 `delta`。原始 HTTP 接口无需安装 SDK：先 `GET /personas`、`POST /conversations`，再 `POST /conversations/{id}/runs` 并订阅对应任务的事件。请求头统一 `Authorization: Bearer <用户token>`。

### SDK 的独立图像任务、语音和参考绑定

继承上面的用户 token 和服务地址，在其他 Agent 项目中只安装 HTTPX/SDK 即可，不需要安装 FLUX、PyTorch 或语音模型。以下示例的请求由服务器执行；内存有限的主机请分别启用图像和语音测试，避免两类真实模型先后加载后同时驻留：

```python
import os
from pathlib import Path
from solvera_server.client import AgentClient

with AgentClient(os.getenv("SOLVERA_SERVER_URL", "http://127.0.0.1:8000"),
                 os.environ["SOLVERA_USER_TOKEN"]) as agent:
    persona = agent.list_personas()[0]
    conversation_id = agent.create_conversation(persona["id"], title="多模态测试")["id"]

    # 真实或 mock 图像，取决于服务端配置。等待超时不表示任务已取消。
    if agent.image_capabilities()["enabled"]:
        job = agent.start_image(conversation_id, "A cute dog.", width=256, height=256)
        result = agent.wait_image(job["id"], timeout=2100)
        if result["status"] == "completed":
            Path("test-image.png").write_bytes(agent.download_image(job["id"]))

    if agent.voice_capabilities()["enabled"]:
        sample = Path("input.wav").read_bytes()  # 本人或授权 WAV
        transcript = agent.transcribe(sample, timeout=360)
        reply = agent.chat(conversation_id, transcript["text"])
        if reply.status == "completed":
            speech = agent.synthesize_reply(reply.run_id, timeout=360)
            Path("reply.wav").write_bytes(speech.wav)
            print(speech.provider, speech.mode, speech.truncated)
```

参考音色可调用 `agent.imitate(text, wav, consent=True, reference_text="...")` 获取一次性合成；`agent.set_voice_reference(persona_id, wav, consent=True, reference_text="...")` 绑定，`agent.persona_voice_reference(persona_id)` 查询状态，`agent.clear_voice_reference(persona_id)` 解除绑定。仅对本人、明确授权或有权使用的合成参考录音设置 consent=True。未启用参考功能会返回错误。

### 命令行示例

在项目根目录，配置客户端令牌（不是 LLM Key）：

```powershell
$env:SOLVERA_USER_TOKEN="你的用户token"
$env:SOLVERA_SERVER_URL="http://127.0.0.1:8000"

# 普通对话
.\.venv\Scripts\python.exe examples\client.py "你好"
# 复用之前打印的会话 ID
.\.venv\Scripts\python.exe examples\client.py "你记得我吗" --conversation "会话ID"
# 独立生图，等待 CPU 推理后保存 PNG
.\.venv\Scripts\python.exe examples\image_client.py "A cute dog." --width 256 --height 256 --timeout 2100 --output output.png
# 从项目根目录以模块方式运行语音客户端；使用真实会话 ID 和已准备的 WAV
.\.venv\Scripts\python.exe -m examples.voice_client "会话ID" input.wav --output reply.wav
```

如果图像已经入队但客户端等待超时，可用 `examples/image_client.py --image-id <已有ID>` 继续等待和下载。对话客户端支持 `--request-id`、`--run-id` 与 `--after` 恢复，不需要重复创建任务。SDK 的 AgentAPIError、AgentConnectionError、AgentProtocolError 区分 API 错误、可恢复连接问题与响应格式错误；连接错误可能携带 request_id、run_id 与事件游标。

## 数据存储与项目结构

### 服务端目录、客户端目录

```text
agent_server/
├── solvera_server/          # 服务端入口、运行时、存储、模型与技能
│   ├── api.py               # FastAPI/认证/HTTP/SSE
│   ├── runtime.py           # Agent Run、LLM/工具循环、记忆提交
│   ├── memory*.py           # 可见记忆、门控（含 memory_gate.py）
│   ├── adaptive_memory.py   # 演化记忆算法
│   ├── storage.py           # SQLite 与任务状态
│   ├── images.py, image_worker.py
│   ├── voice.py, voice_worker.py
│   ├── client.py            # 外部 Python HTTP SDK（不执行服务端模型）
│   └── static/              # 浏览器测试页及其 JS；无模型 Key
├── solvera_memory/          # 原记忆算法库、研究对照和 CLI
├── examples/                # 文本、图片、语音及桌面设备示例
├── scripts/                 # 模型准备、独立冒烟测试、门控评测
├── tests/                   # 自动回归及合成评测夹具
├── requirements*.txt        # 核心与可选模型依赖
├── solvera.py               # 统一本机管理 CLI：账号、角色、开关、模型预热、check、serve
├── solvera_tui.py           # 无额外依赖的交互式终端管理界面
├── start.cmd                # Windows 启动入口
├── start_server.ps1         # Windows 配置、环境与启动脚本
├── pyproject.toml           # 包版本、依赖、静态资源
├── Dockerfile, compose.yaml, Caddyfile
├── .env.example             # 安全配置模板
├── README.md                # 本文档
└── PROJECT_LAYOUT.md        # 逐文件职责与维护导引
```

具体文件职责、调用关系和修改哪一层，请参见 [PROJECT_LAYOUT.md](PROJECT_LAYOUT.md)。

### 运行数据与数据库

| 路径或 SQL 表 | 用途 |
| --- | --- |
| `data/agent.sqlite3` | 本服务唯一 SQLite 数据库（默认；可改变 AGENT_DATA_DIR） |
| `users`、`tokens`、`devices` | 用户、普通 token 哈希和设备 token 哈希 |
| `personas`、`bindings`、`projects`、`conversations` | 人格内容/修订、关系绑定/完成次数、项目与会话归属 |
| `messages` | 用户原文、语音转写、助手增量内容及状态 |
| `runs`、`events` | 任务请求、幂等键、状态、诊断、SSE 历史 |
| `memories`、`memory_mentions`、`memory_jobs` | 长期记忆、重复确认来源及提炼任务 |
| `global_memories` | 同一数据库的结构化只读 SQL 视图，并非独立文件 |
| `vocab`、`feedback`、`blocked_sources`、`context_versions` | 原词权重、反馈、来源屏蔽和上下文版本 |
| `device_tasks` | 设备任务、租约状态和结果 |
| `image_jobs`、`data/images/<用户ID>/<任务ID>.png` | 图像任务元数据和真实 PNG |
| `persona_voices` | 每个人格的预设声音及语速 |
| `persona_voice_references` | 仅保存用户明确绑定且授权的 WAV、参考文字和元数据 |
| `data/.cache/memory-embeddings/` | 默认 BGE 门控缓存 |
| `data/.cache/flux/` | 默认 FLUX Hugging Face 缓存 |
| `data/.cache/voice-models/` | 两个语音模型的独立本地快照 |
| `data/.server.lock` | 单进程运行锁；不是运行数据清理目标 |

除授权并绑定的人格参考声音外，输入/输出 WAV 仅使用处理期间的临时文件，输出由客户端决定是否保存。兴趣推断为读取时动态结果，不代表用户明确陈述，不是另一张可直接编辑的事实表。

### 迁移、备份与安全边界

- 停止使用该数据目录的服务器后，备份整个必要的 data 目录（至少 SQLite 及其一致状态、生成图片；若需离线模型一并备份缓存），避免只复制正在写入的数据库文件。备份中可能包含个人聊天与参考声音，应加密并限制访问。
- 源码迁移需复制服务端模块、算法库、静态文件、依赖和启动脚本。虚拟环境与模型缓存可重建；不要直接跨操作系统复制 Windows venv。将新的 `AGENT_DATA_DIR`、模型/解释器路径和 `.env` 配置为目标机器实际目录。
- 记忆删除、会话删除与参考声音解绑改变活动记录和未来行为，不等于历史审计、SQLite WAL、备份、已生成文件或已发送到 LLM 的内容全部物理擦除。
- 模型 Key 保存在服务器配置；用户 token 与设备 token 分离，客户端持有自身 token。用户原文/选取摘要按需发送到配置的 LLM 接口；语音模型在本地离线处理，原始参考音频不发送给大模型。
- 不要通过公网明文 HTTP 传输 token、聊天和音频；使用 HTTPS、正确的访问控制与合适的防火墙策略。单机原型不是已完成全部安全审计的商业 SaaS。

## 完整功能测试和验收

建议先完成模式 A 的接口验证与模式 B 的真实语音/聊天测试，再进行模式 C 的真实 CPU 生图。每轮只启动一个正式服务器；自动脚本使用临时数据库，不把模拟测试记录混入正式账号。网页测试建议使用独立测试用户。

### 手动网页验收清单

1. 打开 [统一测试台](http://127.0.0.1:8000/)，填用户 token，点击「连接账号」。
2. 选择人格「温和」或「直接」，新建会话。需要测试工作/Coding 时先添加项目，再创建对应用途会话。
3. 下表按实际需要逐项测试。真实 LLM 提炼和工具调用由模型决定，验收以服务诊断、任务元数据、记忆可见范围和文件为依据，不只看模型是否说“已经记住”。

| 测试项目 | 操作 / 示例 | 检查结果 |
| --- | --- | --- |
| 登录/API | 输入正确 token、再用无效 token 测试 | 正确账号可连接；无效 token 拒绝 |
| 文本 SSE | 发送「你好，请介绍一下自己」 | 逐段回答，最终任务 completed；刷新后历史仍在 |
| 计算与时间 | 启用对应工具，问「计算 (12+8)*3」或「现在北京时间几点」 | 答案 60 或实际时间；诊断记录获准的工具调用（LLM 需实际选择） |
| 长期属性 | 发送「请记住，我喜欢无糖拿铁」 | 门控、摘要与用户偏好记录；检查记录类型和范围 |
| 跨会话 | 以相同人格新建会话，recent_turns=0，问「我喜欢喝什么」 | 召回相关摘要而不直接读取另一窗口所有原文 |
| 同账号多人格 | 直接向记忆库手动添加一条 user 偏好、另一条 persona 相处笔记，再切换人格新建会话 | user 条目共享；另一人格看不到原 persona 条目 |
| 工作项目隔离 | 创建两个项目；在其中一个 coding/work 会话添加 project 记忆 | 仅符合该项目与人格范围才可见；陪伴会话不读取它 |
| 选择性跳过 | 发纯计算、过渡词等不需要记忆的消息 | 可检查门控是否跳过及 extraction_called |
| 事件与日期 | 发送「我昨天吃了牛肉」，另一会话问「我昨天吃了什么」 | 查看事件日期、召回与证据，不把一次事件推断成偏好 |
| 重复强化 | 再次明确提及同一已知日期的事件 | 若识别为同一事件，提及次数/阶段乘数增加，不重复保存同源记录 |
| 兴趣归组 | 对同主题提出三条不同有效问题，例如 Re:0 的人物、故事地点、动画季数 | 门控与主题匹配后可产生「可能感兴趣」及证据计数 |
| 停用/删除 | 停用一条记忆后新会话问相关内容，再删除 | 不再默认召回，删除来源还会被屏蔽；历史审计仍可能存在 |
| 语音→文字 | 上传 16 位 PCM WAV，点「转为文字」 | 原输入框出现转写，可检查、编辑，不自动形成聊天记忆 |
| 语音对话/朗读 | 点击「语音发送」，等待文本答复，再点「朗读回复」 | 本会话持久化转写及回答，播放/下载 WAV |
| 音色预设 | 展开语音测试，选择女声或男声，输入短句，保存当前人格预设 | 语音生成正常；该人格后续朗读采用预设和语速 |
| 一次性参考音色 | 上传 2–15 秒本人/授权/合成参考 WAV，并确认授权；输入新朗读文字 | 输出合成语音，临时参考录音不写入数据库 |
| 人格音色绑定 | 授权绑定参考音频，朗读当前人格回答；切换另一人格；解除绑定 | 原人格绑定有效；其他人格独立；解绑之后恢复预设 |
| 独立图像 | 选择会话，mock 先验证流程，flux 再测试 256×256 | 队列状态正确、PNG 可下载；真实任务不是模拟方格 |
| Agent 生图工具 | 勾选本轮图片工具，在聊天框明确请求一幅图 | 若模型调用工具，返回图像任务 ID 和独立进度 |
| Coding 设备 | 注册并启动连接器，授权本轮编程委托，提交无副作用测试任务 | 本机操作人确认并提交结果，服务器继续回答 |
| 取消、断线恢复 | Run 运行中取消；另一次 Run 中关闭页面并重新连接 | 显式取消终止任务；单纯 SSE 断线不会自动取消 |

事件自然淡化需要经过实际时间才会发生。无需改变系统时钟，可通过自动测试验证 7/21/45 天各阶段、重复强化及来源屏蔽；离线报告不代表当前真实账号的测试结论。

### 语音测试样例

没有现成 PCM WAV 时，可先在主页面「使用预设音色朗读」输入较长短句：`你好，今天正在测试 Solvera 的识别、合成和参考声音功能。` 生成并下载一个合成 WAV，再将其用于普通语音输入（最长 60 秒）或经授权的参考样本（2–15 秒）。参考文字填写该录音实际说出的文字，测试文本填写要新生成的句子。设置授权确认后，可以一次性合成或显式绑定；不用真实第三方的声音也能验证整个流程。

### 自动化测试

```powershell
.\.venv\Scripts\python.exe -X utf8 -B -m unittest discover -s tests -v
.\.venv\Scripts\python.exe -X utf8 -B scripts\smoke_http.py
.\.venv\Scripts\python.exe scripts\smoke_voice.py --reference
.\.venv-image\Scripts\python.exe scripts\smoke_image_cpu.py --dtype bf16
.\.venv-image\Scripts\python.exe scripts\smoke_image_cpu.py --dtype fp32
node scripts\smoke_web_voice.mjs
```

| 脚本 / 命令 | 使用的模型 | 验证范围 |
| --- | --- | --- |
| unittest discover | 模拟 LLM、模型替身、临时数据库 | 原算法回归、身份/范围、记忆演化、队列、幂等、预算、重启、取消、SSE、图像和语音、授权绑定 |
| smoke_http.py | mock | 临时 Uvicorn、真实本机 HTTP 及 SDK、跨会话、任务和文件 API |
| smoke_voice.py --reference | 真实本地 ASR/TTS + mock LLM | 中文转写、预设合成、语音 Run、合成参考声音的模仿和绑定/解绑 |
| smoke_image_cpu.py | 真实 Diffusers 小型随机权重（不是正式 FLUX） | CPU 非 CUDA 的 256×256 PNG 路径，BF16/FP32 |
| smoke_web_voice.mjs | mock | 真实 Edge 浏览器统一页面、令牌、上传/转写/对话/播放、授权控件与绑定切换；需 Node.js 与 Edge |

脚本不消耗真实 LLM API 额度；真实语音和 CPU 图像 fixture 仍需实际 Python 环境及本地计算资源。运行真实语音测试前建议停止已加载完整 FLUX 的服务。自动测试不会验证真实外部提供商的可用性、API Key 是否有效或完整模型画质。

记忆门控研究评测：

```powershell
.\.venv\Scripts\python.exe scripts\evaluate_adaptive_memory.py --mode keyword --output artifacts/adaptive-evaluation.json
# 已完成 BGE 预热后可用 --mode bge 重跑
```

该脚本采用附件合成样例与模拟提炼，不消耗真实 LLM 额度。BGE 分数/差值和异常回退已进行算法验证；当前默认 BGE 缓存未找到，不能将附件的原版 88% 报告视为此服务器的实际 BGE 结果。此前关键词回退在相同 100 条模拟样例的「是否额外调用摘要」指标为 58/100，建议正式部署时完成 BGE 预热并重新评测。

### 已验证与待验证边界

| 功能 | 验证情况 |
| --- | --- |
| v0.6.0 回归测试 | 开发时 131 项全部通过；此处记录之前通过的测试，不意味着每次改配置后结果不变 |
| 单端口 HTTP 与 SDK | 真实 Uvicorn、临时账号和模拟模型，接口/SSE/图像/语音/绑定测试通过 |
| 主页面交互 | Edge 无界面浏览器测试通过；旧 /voice-test 跳转、登录、语音输入、播放、授权和绑定切换 |
| CPU 图像推理路径 | 小型随机 FLUX fixture 的 BF16、FP32 均生成有效 256×256 PNG；不代表训练模型画质 |
| 正式 FLUX 权重 | 当前本机完整权重文件已存在；任务库有已完成 flux PNG，约 68.7 秒生成阶段、尺寸 256×256；不能据此承诺任意硬件/尺寸性能 |
| 真正语音模型 | Faster Whisper 和 OmniVoice 的真实 CPU 中文识别、合成、对话、合成参考声音、人格绑定及解绑通过 |
| 正式 LLM、embedding、BGE | 需要配置实际 Key、网络与模型缓存进行环境验收；不能由模拟测试推断回答准确性 |
| GPU 正式 FLUX、GPU 语音 | 已接入配置及设备检查；需要适配实际 CUDA/显存并实机验证 |
| Docker、HTTPS、公网、多设备规模 | 已提供配置与接口，需部署验收；未验证分布式多实例 |

## 常见问题与故障定位

先访问 `/health` 确认版本/feature provider，并在服务器目录运行 `python -m solvera_server check`（使用核心 venv）。检查网页诊断、图片 job 的 error、语音接口错误；不要将健康检查的 ok 当作模型已加载。

| 现象 / 错误 | 原因 | 处理 |
| --- | --- | --- |
| 服务器没有启动 / 端口占用 / 数据目录已被服务 | 已有 Uvicorn 或错误 data 路径 | 停止原服务的终端，再从正确目录启动；同一 data 只允许 --workers 1，不要强行删除 .server.lock |
| 修改 .env 后没有生效 | 旧终端环境变量优先，或仍在旧进程 | 新 PowerShell，核对 check 与 /health 后重启；不要覆盖原 .env |
| 401 unauthorized | token 错误、被撤销，或拿 LLM Key/设备 token 当用户 token | 使用本机 create-user 返回的对应 token，区分三类凭据 |
| model_key_not_configured | openai 模式无有效 Key 配置 | 配置实际模型接口，或临时 MODEL_PROVIDER=mock；独立生图/语音不需要 LLM |
| model 请求失败 / 不支持 thinking 或模型名 | 提供商接口、权限、base URL 或 extra_body 不兼容 | 核对 URL、模型、Key、网络；非 DeepSeek 提供商试 LLM_EXTRA_BODY={} |
| 记忆没有生效 | 未提炼、范围不符、已停用/淡化，或问题不匹配 | 看 gate、extraction_called、selected、scope、日期与阶段；新建相同人格会话、recent_turns=0 对照测试 |
| BGE 不可用/超时 | 权重、运行库、默认缓存或网络缺失 | 安装 requirements-memory.txt，执行 warm-memory-gate；离线先 MEMORY_GATE_MODE=keyword |
| 图像能力显示关闭 | IMAGE_PROVIDER=disabled | 配置 mock 或 flux，按实际设备准备环境与权重 |
| **提交图像任务按钮灰色** | 未登录/未选择会话、正在聊天或提交、或图像功能未启用 | 连接账号后新建/选择会话；等待当前任务结束；复选框只是 Agent 生图工具授权 |
| 彩色棋盘格 / 已生成 · 模拟图 | IMAGE_PROVIDER=mock 或历史 mock 任务 | 用 flux 真实模式提交新任务；此前历史测试图仍保留 |
| image_cuda_unavailable | CPU PyTorch 或无可用 NVIDIA GPU，却选了 cuda | CPU 设 IMAGE_DEVICE=cpu、IMAGE_DTYPE=bf16/fp32；GPU 环境安装匹配 CUDA wheel |
| image_bf16_unsupported / image_cpu_dtype_unsupported | 设备不支持指定精度 | CUDA 按 GPU 支持选 bf16/fp16；CPU 不允许 fp16 |
| image_model_path_not_found / image_model_load_failed | 路径、模型缓存、运行依赖或可用内存问题 | 指向完整模型目录或有效缓存；离线 warm-image-model，缺权重才 --download |
| image_cpu_out_of_memory / image_cuda_out_of_memory | RAM/VRAM 不足 | 关闭已驻留模型、从 256×256 开始，检查 dtype 与系统可用内存 |
| image_generation_timeout / 长时间排队 | CPU 较慢，或队列/初次加载占用时间 | 合理提高 IMAGE_TIMEOUT_SECONDS 与客户端等待时间，不重复提交任务 |
| 找不到单独语音测试站 | v0.6 统一到主页面 | 打开 /#voice；旧 /voice-test 会自动跳转 |
| voice_disabled / voice_reference_disabled | 语音或参考声音开关未启用 | VOICE_PROVIDER=local；本人/授权参考功能再 VOICE_REFERENCE_ENABLED=1 |
| voice_cuda_unavailable / voice_*_dependencies_missing | device 配置或解释器不匹配 | 本机 CPU 设 ASR/TTS 均 cpu，配置 .venv-voice/Scripts/python.exe，检查依赖 |
| voice_asr_weights_missing / voice_tts_weights_missing | 模型目录不完整 | 检查两个本地快照；按 prepare_voice_models.py 准备，不传压缩包路径 |
| invalid_wav / voice_requires_wav / voice_no_speech | 非 PCM WAV、超长、静音或媒体类型不匹配 | 使用实际 16 位 PCM WAV（8–48 kHz、1/2 声道），有清晰可听文本，符合时长 |
| voice_reference_consent_required / voice_reference_duration_invalid | 未确认授权或参考录音不在 2–15 秒 | 只使用有合法授权的参考；确认后按要求填写原文/长度 |
| voice_timeout / 429 | 单次合成慢或用户/队列限额 | 等待当前语音任务，缩短文本，合理提高超时/检查内存 |
| 409 idempotency_conflict / image_idempotency_conflict | 重用请求 ID 但改了请求内容 | 相同请求复用 ID，不同逻辑请求用新 ID；不要在断线时无条件重发 |
| Coding 任务一直等待 | 设备未注册、连接器离线、未获授权或本机未确认 | 核对设备 token 和 device_id，启动连接器，在本机完成确认和结果提交 |

## 后续建设计划与限制

当前服务是单机 Agent 原型。升级方向可以包括实时麦克风/流式语音、异步语音任务的持久化、模型资源调度与按需卸载、账号级隐私删除和备份保留策略、跨平台部署、数据库迁移、正式图像质量/延迟评测以及经授权的人格音色优化。这些不是 v0.6 已完成的功能，外部客户端应以当前接口与 capabilities 为准。

模块位置见 [PROJECT_LAYOUT.md](PROJECT_LAYOUT.md)。`adaptive_memory.py` 与 `memory_gate.py` 是新版服务器记忆核心，`memory.py` 与 `storage.py` 是数据库读写层；`static/` 仅是网页测试和离线报告。`summary_memory.py`、`solvera_memory/` 作为旧实验对照保留。

模型流式协议参考 [Chat Completions 官方文档](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create)，服务启动/关闭使用 [FastAPI lifespan](https://fastapi.tiangolo.com/advanced/events/)。需要恢复的任务保存在数据库中，未使用仅驻留内存的后台任务来承诺持久性。
