# Solvera Agent Server v0.6.0 — 项目结构与代码边界

更新日期：2026-12-01。本文面向开发与维护者，说明每个目录、模块、运行数据和功能修改涉及的位置。部署配置、完整接口、手动测试和故障排查见 [README.md](README.md)。

本项目只有一个 HTTP 服务进程和一个 HTTP 监听端口（默认 8000）。图像生成（CPU/CUDA）和语音功能分别由无网络监听的独立推理子进程执行。网页是服务器附带的静态测试客户端，可以换成其他前端或完全不打开。其他 Agent 使用同一 URL 与用户 token 调用 API。

## 整体目录

以下为有实际运行或维护意义的目录；省略 Python 缓存和临时测试数据。

```text
agent_server/
├── solvera_server/                  服务端 Python 包
│   ├── __init__.py                  版本
│   ├── __main__.py                  本机管理 CLI
│   ├── config.py                    读取 .env、校验、数据目录锁
│   ├── schemas.py                   Pydantic 请求模型
│   ├── api.py                       FastAPI / HTTP / SSE / 认证
│   ├── runtime.py                   Run 调度与模型工具循环
│   ├── models.py                    LLM、embedding、模拟网关
│   ├── storage.py                   SQLite、持久任务与授权数据
│   ├── memory.py                    记忆读写与旧算法适配
│   ├── adaptive_memory.py           默认演化记忆算法
│   ├── memory_gate.py               BGE / 规则门控
│   ├── memory_gate.json             门控正反例、主题、保留规则
│   ├── summary_memory.py            上一版摘要对照
│   ├── ADAPTIVE_MEMORY_RULES.md
│   ├── MEMORY_GATE_RULES.md
│   ├── MEMORY_RULES.md
│   ├── tools.py                     服务器固定工具注册表、设备协议
│   ├── skills/                      Agent 使用工具的可信说明
│   │   ├── basic-assistance/SKILL.md
│   │   ├── memory-awareness/SKILL.md
│   │   ├── coding-delegation/SKILL.md
│   │   └── image-generation/SKILL.md
│   ├── images.py                    图像任务服务
│   ├── image_worker.py              FLUX CPU/CUDA 或 mock 推理
│   ├── voice.py                     语音服务与人格音色管理
│   ├── voice_worker.py              Faster Whisper / OmniVoice 推理
│   ├── client.py                    可供外部项目使用的 HTTP SDK
│   └── static/                      网页测试客户端（不是模型层）
│       ├── index.html
│       ├── image_client.js
│       ├── voice_client.js
│       ├── voice-test.html          旧独立页，仅历史参考
│       ├── memory-gate-report.html
│       └── memory-group-replay.html
├── solvera_memory/                   原记忆算法库（对照研究）
│   ├── core.py
│   ├── text.py
│   ├── cli.py
│   ├── __init__.py
│   └── __main__.py
├── examples/                        客户端示例
│   ├── client.py
│   ├── image_client.py
│   ├── voice_client.py
│   └── device_worker.py
├── scripts/                         模型准备与独立测试
│   ├── prepare_voice_models.py
│   ├── evaluate_adaptive_memory.py
│   ├── smoke_http.py
│   ├── smoke_voice.py
│   ├── smoke_image_cpu.py
│   └── smoke_web_voice.mjs
├── tests/                           自动回归测试
│   ├── test_server.py
│   ├── test_adaptive.py
│   ├── test_summary.py
│   ├── test_images.py
│   ├── test_voice.py
│   ├── test_client.py
│   ├── test_manage.py
│   ├── test_algorithm_core.py
│   ├── test_algorithm_text.py
│   ├── test_algorithm_cli.py
│   └── fixtures/memory_gate_eval.json
├── .env.example                     配置模板
├── requirements.txt                 核心 HTTP 依赖
├── requirements-memory.txt          可选本地 BGE
├── requirements-image.txt           可选 FLUX
├── requirements-voice.txt           可选语音
├── pyproject.toml                   Python 包与资源配置
├── solvera.py                       统一本机管理 CLI（账号、角色、图像/语音开关、启动）
├── solvera_tui.py                   零依赖交互式终端管理界面
├── start.cmd                        Windows 双击/命令行入口
├── start_server.ps1                 PowerShell 环境与服务器启动
├── Dockerfile
├── compose.yaml
├── Caddyfile
├── .dockerignore / .gitignore
├── README.md
└── PROJECT_LAYOUT.md
```

运行后还会出现 `.env`、`.venv`、`.venv-image`、`.venv-voice`、`data/`、`.tmp/` 等目录/文件；它们是本机配置、模型环境和数据，不是需要集成到新 Agent 客户端的源码。

## 分层与调用关系

```text
客户端：网页 / 桌面 Agent / 外部 Python SDK / HTTP
                    │  Bearer token + JSON / WAV / SSE
                    ▼
           api.py 统一 FastAPI 入口
             ├── config.py / schemas.py         配置与请求校验
             ├── runtime.py                     文本 Run
             │     ├── adaptive_memory.py / memory_gate.py
             │     ├── summary_memory.py / memory.py / solvera_memory/
             │     ├── models.py                LLM / embedding 网关
             │     └── tools.py / skills/       本地工具与设备委托
             ├── images.py                      持久图片任务
             │     └── image_worker.py          私有 JSON lines → PNG
             ├── voice.py                       语音操作
             │     └── voice_worker.py          私有 JSON lines → 文本/WAV
             └── storage.py                     SQLite、归属、状态与审计
```

分层原则：

- 核心所有权、人格、记忆、工具授权、模型调用、推理文件路径由服务器确定。
- 浏览器与 SDK 只持有普通用户 token，不持有 LLM Key，不直接访问数据库或模型权重。
- 图片与语音 worker 由服务器控制 stdin/stdout 和生命周期，不是独立开放的网络服务。
- Coding 连接器在授权的客户端设备上执行、由本机操作人决定是否接受任务；服务器不会将模型输出直接当作系统 Shell 命令。

## 服务端代码

| 文件或目录 | 职责 |
| --- | --- |
| `solvera_server/__init__.py` | 服务版本标识，与 pyproject.toml、健康接口保持一致 |
| `solvera_server/__main__.py` | create-user、list-users、revoke-token、check、BGE/FLUX/语音模型预热命令 |
| `solvera_server/config.py` | Settings.from_env()、路径解析、参数校验和 DataLock；将环境变量默认值整理为服务配置 |
| `solvera_server/schemas.py` | Pydantic 请求 schema：会话、Run、记忆、图像、语音、人格音色、参考声音、设备 |
| `solvera_server/api.py` | create_app() 构造服务、认证、请求体限额、CORS、错误映射、HTTP/SSE、模型服务的 API 路由 |
| `solvera_server/runtime.py` | Run 队列、异步 worker、上下文构造、LLM 与工具循环、增量持久化和成功后记忆提交 |
| `solvera_server/models.py` | ModelGateway（OpenAI 兼容 Chat Completions/SSE）、EmbeddingGateway（旧向量算法）、MockModel（离线测试） |
| `solvera_server/images.py` | 图像任务入队、权限、生命周期管理、子进程调度和 PNG 文件读取 |
| `solvera_server/image_worker.py` | FLUX.2-klein-4B 本地 CPU/CUDA 推理（保留 4 步，按设备选择 BF16/FP32/FP16 与 Offload）及纯模拟 PNG 生成 |
| `solvera_server/voice.py` | WAV 验证、语音限流、授权参考声音及人格音色、语音子进程调度和临时文件管理 |
| `solvera_server/voice_worker.py` | Faster Whisper ASR、OmniVoice TTS 及参考音色的本地离线推理 |
| `solvera_server/storage.py` | SQLite 建表、兼容升级、账号/人格/项目归属、任务认领与幂等、消息/摘要/重复确认、重启恢复 |
| `solvera_server/memory.py` | 有范围的记忆存取、启停和删除、旧实验算法适配 |
| `solvera_server/adaptive_memory.py` | 新默认记忆：本地召回、按需提炼、遗忘投影、强化、兴趣组、提交验证 |
| `solvera_server/memory_gate.py` | BGE 句向量与规则门控、关键词回退、缓存 |
| `solvera_server/memory_gate.json` | 附件的正反例、主题别名和保留周期 |
| `solvera_server/ADAPTIVE_MEMORY_RULES.md` | 新模型提炼提示和范围规则 |
| `solvera_server/MEMORY_GATE_RULES.md` | 门控功能的说明和维护约定 |
| `solvera_server/summary_memory.py`, `MEMORY_RULES.md` | 0.2 版模型选择摘要实验 |
| `solvera_memory/core.py` | 更早的关键词/向量/混合权重记忆算法与评分逻辑 |
| `solvera_memory/text.py` | 旧算法文本处理、关键词与匹配 |
| `solvera_memory/cli.py`、`__main__.py` | 原算法的独立实验 CLI，不作为 HTTP 服务启动入口 |
| `solvera_server/tools.py` | 受限算术/时间、记忆搜索、图片入队、设备任务认领/租约/回传；只执行本轮允许的工具 |
| `solvera_server/skills/*/SKILL.md` | basic-assistance、memory-awareness、coding-delegation、image-generation 的可信使用说明，不是可执行代码 |

## 典型业务流程

### 文本对话和选择性记忆

1. 客户端使用用户 token 选择人格并创建会话，`storage.py` 确保 persona_id、project_id、binding_id 属于正确账号。
2. `api.py` 的 POST /conversations/{cid}/runs 验证 RunCreate，持久化幂等任务、用户原文与待填充的助手消息，返回 run_id。
3. `runtime.py` 的异步 worker 认领任务，根据 context_mode/algorithm 构造上下文。默认 adaptive 先由 `memory_gate.py` 进行门控、`adaptive_memory.py` 进行本地召回；有需要时使用 `ADAPTIVE_MEMORY_RULES.md` 提炼摘要。
4. `models.py` 调用配置的 LLM 接口流式生成；若模型请求获准工具，`tools.py` 执行受控操作并返回结果。
5. `storage.py` 逐段保存文本事件。回答成功后提交有效的新记忆/重复确认，失败或取消保持正确终态。
6. 客户端 GET /runs/{rid}/events 接收或恢复 SSE，GET /runs/{rid} 读取最终回复和诊断；GET /memories 提供当前范围内的演化记忆。

默认长期记忆与备选算法的位置不要混淆：

| 算法选项 | 主要文件 | 用途 |
| --- | --- | --- |
| adaptive（默认） | `adaptive_memory.py`、`memory_gate.py`、`ADAPTIVE_MEMORY_RULES.md` | BGE/规则门控、相关摘要召回、按需提炼、遗忘阶段、重复强化、兴趣推断 |
| summary | `summary_memory.py`、`MEMORY_RULES.md` | 上一版由模型选取全局摘要的实验对照 |
| hybrid / keyword / embedding | `memory.py`、`solvera_memory/core.py`、`solvera_memory/text.py` | 早期词/向量/混合评分、用户反馈与权重实验 |
| full（context_mode） | `runtime.py` | 同范围全部历史原文对照，不是新的记忆模型 |

### CPU/CUDA 生图

```text
浏览器或 SDK
    ├─ POST /conversations/{cid}/images              独立生图
    └─ Run → tools.py / generate_image               Agent 工具委托
                     ↓
images.py → image_jobs（SQLite）→ 单独图片 worker
                     ↓
image_worker.py → Flux2KleinPipeline / mock_png → 临时 PNG
                     ↓
图片服务校验并发布 data/images/<用户ID>/<任务ID>.png
                     ↓
GET /images/{id} / file → 前端轮询、预览、下载
```

`images.py` 负责所有权、排队、限流、幂等、取消、超时、恢复与文件验证；`image_worker.py` 负责模型加载、CPU/CUDA 设备选择、精度、随机 seed 与实际推理。配置设备来自 `config.py` 的 IMAGE_DEVICE/IMAGE_DTYPE 等字段，父进程只通过受控命令行将配置 전달给子进程。修改设备或模型推理时不应把 PyTorch import 到核心 api.py。

### 语音对话、参考声音与人格绑定

```text
主页面语音 WAV ── /voice/transcribe ── Faster Whisper ── 文字
                                                        ↓
                                         原文本 Run / 人格 / 记忆 / LLM
                                                        ↓
                                    /runs/{rid}/speech → 读取当前会话人格声线
                                                        ↓
                               voice.py / voice_worker.py → OmniVoice → WAV
```

外部 SDK 还可以使用 /conversations/{cid}/voice-runs 一次上传音频，转写后返回 Run ID；主网页先转写至原输入框，再复用普通发送逻辑，以保留所有本轮工具与记忆设置。独立 /voice/synthesize 与 /voice/imitate 不创建文本对话。

参考声音绑定流程由 `schemas.py` 接收严格 consent、Base64 WAV 等参数，`voice.py` 验证授权、2–15 秒 PCM WAV、容量和人格所属账号。单次合成只使用临时 WAV；显式绑定写入 persona_voice_references，朗读回复时优先使用该人格的已授权参考音色，解绑恢复 persona_voices 预设。模型推理在 `voice_worker.py` 中，输入所有路径由服务端生成；不接受客户端本地路径，不将录音上传到 LLM。

语音操作使用服务内单 worker 和同步 HTTP 响应，有队列/超时限制但没有独立持久语音任务表；语音 Run 中的文字对话仍按普通 Run 进行持久化。

### Coding 与本地设备

```text
用户 Run → tools.py / delegate_coding → device_tasks
        → examples/device_worker.py 使用设备 token 认领/心跳
        → 本机操作人确认、处理测试任务并回传实际结果
        → Agent runtime 获得工具结果，继续回答
```

固定的工具注册表在 `tools.py`，设备连接器在外部用户机器。创建/认领/回传路由在 `api.py`。不得由模型选择本机命令、工作目录或权限设置；需要实际自动化执行时由用户在本机明确配置受控 harness 和审批流程。

## 网页对话测试端

所有网页源文件均在 `solvera_server/static/`：

- `index.html`：v0.6.0 统一多模态测试页面，HTML/CSS/JavaScript，调用服务器 HTTP 与 SSE。显示账号、人格、会话、文本聊天、语音输入/播放/音色、图像、模型结果、本轮记忆门控、主题分组、事件阶段和强化次数。**无模型 API Key、SQLite 或记忆算法。**
- `image_client.js`：网页上的图片提交、状态轮询、取消及授权 PNG 加载；通过 `/test-client/images.js` 返回。无图像模型运算。
- `voice_client.js`：主聊天页的语音上传、识别后发送、音频播放、预设音色和授权参考声音控件；经 `/test-client/voice.js` 返回。旧 `/voice-test` 地址跳转到主页面 `#voice`，原 `voice-test.html` 仅保留作历史参考。
- `memory-gate-report.html`：附件原始百条模拟评测交互报告。
- `memory-group-replay.html`：附件原始主题归组、去重、兴趣推断交互回放。

运行 `start.cmd` 后访问 `http://127.0.0.1:8000/` 即可测试；不需要另启 Streamlit，也不需要第二个端口。两个报告通过 `/memory-lab/gate-report` 和 `/memory-lab/group-replay` 打开。

服务器的 `api.py` 中 `GET /`、两个记忆报告路由、`/test-client/images.js`、`/test-client/voice.js` 和 `/voice-test` 只负责返回页面/脚本或重定向；其余接口都是普通 Agent 客户端也可调用的服务。若未来替换整个测试前端，可以替换 static 文件及这些页面/脚本路由，保留其他 API。

### 页面状态与常见修改

- `index.html` 内的 `token`、`cid`、`runId`、`busy`、`lastCursor`、`conversationRows` 是当前网页运行状态，不是持久服务器对象；页面刷新后身份令牌需重新输入。
- `api()` 处理 JSON，`readEvents()` 处理 SSE 增量；图片/语音脚本使用带同一用户 token 的 fetch 取得二进制 PNG/WAV。
- `syncImageControls()` 根据 busy、imageSubmitting、imageEnabled、cid 控制提交按钮。用户必须选择已有会话或新建会话；勾选 imageTool 只是授予当轮 Agent 调用 generate_image 权限。
- `syncVoiceControls()` 根据能力、会话、授权勾选、参考录音、最近完成 Run 状态更新控件；换账号/切会话调用 resetVoiceView()/resetVoiceConversation() 清理音频 URL、参考输入及绑定显示状态。
- `voice-test.html` 是旧页面文件，不是当前服务主入口。改变语音界面应修改 index.html 和 voice_client.js，旧 /voice-test 路由仍由 api.py 307 重定向至 /#voice。

### API 对应实现入口

| 功能 | 主要接口前缀 | 实现文件与数据 |
| --- | --- | --- |
| 健康、认证、账号 | /health、/me、/tokens | api.py、storage.py |
| 人格/关系/项目/会话 | /personas、/bindings、/projects、/conversations | api.py、schemas.py、storage.py |
| 对话与事件 | /conversations/{cid}/runs、/runs/{rid} | api.py、runtime.py、models.py、storage.py |
| 记忆 | /memories、/memory/policy、/memory-jobs、/runs/{rid}/feedback | memory.py、adaptive_memory.py、memory_gate.py、summary_memory.py |
| 图像 | /images、/conversations/{cid}/images | images.py、image_worker.py、schemas.py、image_jobs |
| 语音 | /voice、/conversations/{cid}/voice-runs、/runs/{rid}/speech、/personas/{pid}/voice | voice.py、voice_worker.py、schemas.py、persona_voices、persona_voice_references |
| 工具/设备 | /skills、/devices、/device/tasks | tools.py、skills/、storage.py、examples/device_worker.py |
| 审计导出 | /export | api.py、storage.py；不返回密钥与原始参考音频 |

注意所有路由声明统一位于 api.py；该表所列文件为对应业务处理层。接口字段、参数、状态、请求示例见 README 与服务运行时 /docs。

## 其他 Agent 的客户端代码和验证脚本

- `solvera_server/client.py`：可复制/安装到其他 Python 项目的 HTTP 客户端 SDK，只依赖 HTTPX；不运行服务器核心。外部项目用 `AgentClient(url, user_token)` 建立会话、提交请求、读取回复。
- `examples/client.py`：用 SDK 发送请求的命令行客户端。
- `examples/image_client.py`：通过同一端口提交、等待和下载图片，不需要本地 GPU。
- `examples/voice_client.py`：通过同一端口提交语音、获取 Agent 回复并保存 WAV。
- `scripts/prepare_voice_models.py`：从 VoiceStudio 压缩包提取推荐模型的固定完整快照。
- `examples/device_worker.py`：在用户设备上运行的授权 Coding 任务连接器。
- `tests/`：服务端和 SDK 自动测试；`tests/fixtures/` 是附件的合成评测样例。
- `scripts/smoke_http.py`：实际启动一次临时 HTTP 服务并测试跨客户端记忆。
- `scripts/smoke_voice.py`：使用真实语音模型和模拟 LLM 进行隔离的中文语音端到端推理测试。
- `scripts/smoke_image_cpu.py`：本地随机小型 FLUX 模型的真实 CPU 推理路径测试，不下载完整预训练权重。
- `scripts/smoke_web_voice.mjs`：隔离的 Edge 浏览器统一聊天/语音/参考音色绑定测试。
- `scripts/evaluate_adaptive_memory.py`：用附件百条样例评估新版服务器的门控（模拟提炼，不调用真实大模型）。

### 自动测试与对应模块

| 文件 | 覆盖范围 |
| --- | --- |
| `tests/test_server.py` | API、权限、会话、Run、SSE、工具循环、幂等、取消、重启、设备等核心服务 |
| `tests/test_adaptive.py` | 默认门控、按需提炼、演化阶段、重复确认、范围及兴趣归组 |
| `tests/test_summary.py` | 上一版全局摘要算法及当前窗口原文/跨窗口摘要隔离 |
| `tests/test_algorithm_core.py` | 旧权重评分逻辑 |
| `tests/test_algorithm_text.py` | 旧文本、关键词和匹配逻辑 |
| `tests/test_algorithm_cli.py` | 原算法独立 CLI |
| `tests/test_images.py` | HTTP 图像任务、队列、取消、PNG、CPU/GPU worker 策略 |
| `tests/test_voice.py` | 语音 Run、范围、PCM 校验、参考声音授权、人格绑定和解绑、SDK 音频格式 |
| `tests/test_client.py` | Python SDK 请求重试、幂等、事件恢复、持久回答 |
| `tests/test_manage.py` | 统一 CLI/TUI 的账号/角色创建、`.env` 开关、参考声音、模型下载路径与预热命令、菜单导航和 CPU FLUX 精度校验 |
| `tests/fixtures/memory_gate_eval.json` | 合成记忆门控评测样例 |

这些自动测试使用临时数据库与模拟模型，不依赖正式用户数据。0.6.0 开发验证共 131 项通过。真实模型及浏览器测试由 scripts/ 中相应 smoke 脚本提供；随机小型 FLUX checkpoint 是设备链路测试，不表示真实 pretrained 模型画质。

## 启动、部署与依赖配置

| 文件 | 用途 |
| --- | --- |
| `solvera.py` | 统一本机管理 CLI：创建账号/角色、开关图像与语音、参考声音、BGE/FLUX/语音模型下载与预热、`check` 和单进程 `serve`；与服务器共用 `.env` 和 `AGENT_DATA_DIR` |
| `solvera_tui.py` | 零依赖交互式菜单：账号、角色、图像/语音/参考声音、模型下载/预热、服务器启动和配置查看；复用 `solvera.py` 的管理动作 |
| `start.cmd` | Windows 启动包装，调用 start_server.ps1 |
| `start_server.ps1` | 定位项目根、创建/检查 .venv、缺失时安装依赖、读取 .env、创建账号或启动单 Uvicorn 进程；-Test 执行单测 |
| `.env.example` | 所有支持的配置变量和默认模板；安全示例，无真实密钥 |
| `.env` | 当前机器真实配置（运行数据，不分发），修改后重启 |
| `requirements.txt` | 核心 HTTP、SQLite 之外的 Python 依赖（SQLite 为 Python 标准库） |
| `requirements-memory.txt` | FastEmbed / NumPy / ONNX Runtime |
| `requirements-image.txt` | Diffusers、Transformers、PyTorch 等可选生图依赖 |
| `requirements-voice.txt` | Faster Whisper、OmniVoice、PyTorch、torchaudio 与音频处理依赖 |
| `pyproject.toml` | setuptools 包、版本、optional dependencies、随包发布的静态/规则/Skill 文件 |
| `Dockerfile` | 基础容器构建、非 root 运行、健康检查；默认不安装图像/语音可选依赖 |
| `compose.yaml` | 单 agent 容器、持久 data 卷、监听端口与可选 HTTPS profile |
| `Caddyfile` | HTTPS 反向代理转发与流式刷新 |
| `.gitignore`、`.dockerignore` | 排除运行环境、配置、模型及本地运行数据 |

三个 Python 运行环境可独立安装：`.venv` 是核心服务器，`.venv-image` 是 FLUX，`.venv-voice` 是 Faster Whisper/OmniVoice。模型推理解释器由 IMAGE_PYTHON_EXECUTABLE / VOICE_PYTHON_EXECUTABLE 指定，未配置时回落到核心解释器。CPU/CUDA wheel 及实际权重不能通过 Docker 或跨系统复制 Windows venv 自动适配。

## 运行数据

```text
data/                                AGENT_DATA_DIR（可配置）
├── agent.sqlite3                    SQLite 数据库
├── agent.sqlite3-wal / -shm         SQLite 运行时文件（存在时）
├── .server.lock                     单进程锁
├── images/
│   └── <user_id>/<image_id>.png      已完成的实际图片
└── .cache/
    ├── memory-embeddings/           BGE 权重与缓存
    ├── flux/
    │   └── models--black-forest-labs--FLUX.2-klein-4B/
    │       └── snapshots/<revision>/  完整 Diffusers 快照
    └── voice-models/
        ├── faster-whisper-large-v3-turbo-ct2/
        └── OmniVoice/
            └── audio_tokenizer/
```

`data/agent.sqlite3`（首次运行自动创建）是唯一运行数据库，源码没有两个独立的记忆数据库。关键表的职责如下。

| 表 / 视图 | 业务实体 |
| --- | --- |
| users、tokens | 用户和普通令牌哈希/撤销状态 |
| personas、bindings、projects、conversations | 人格修订、同账号人格关系绑定、项目、会话归属 |
| messages、runs、events | 原始文本（包括 ASR）、任务状态、请求标识、诊断与 SSE 事件 |
| memories、memory_mentions、memory_jobs | 结构化摘要、重复提及来源、提炼/写入任务 |
| global_memories | 从 memories 投影的只读视图 |
| vocab、feedback | 原记忆权重算法与反馈 |
| blocked_sources、context_versions | 已屏蔽来源和失效/上下文版本控制 |
| devices、device_tasks | 设备 token 哈希、任务授权与租约 |
| image_jobs | 图像工作任务状态、模型/提示词、seed、尺寸、文件大小与生成耗时 |
| persona_voices | 人格预设音色与语速 |
| persona_voice_references | 用户明确绑定的授权参考 WAV 与转写；独立于记忆内容，按账号/人格隔离 |

兴趣推断是读取时计算的虚拟条目；不应在数据库中将虚拟兴趣反写为用户陈述。除人格参考绑定外，语音操作只使用临时 WAV 文件，生成的语音由客户端保存。解绑参考声音删除活动记录，但不承诺已有备份、WAL 或下载文件的物理擦除。

截至 2026-12-01，本开发目录已确认两种语音快照、FLUX 正式快照和一个真实 flux 完成的 PNG；默认 BGE 缓存仍需按实际配置准备。这些文件属于本地运行环境。迁移源码包不自动携带权重、用户数据库、图像、参考声音、`.env` 或虚拟环境；完整模型部署与数据迁移需单独处理。

## 未来修改时应定位哪些文件

| 需求 | 优先修改 | 相应验证 |
| --- | --- | --- |
| 选择性记忆门控阈值、事件阶段、兴趣归组 | memory_gate.json、memory_gate.py、adaptive_memory.py、ADAPTIVE_MEMORY_RULES.md | test_adaptive.py、evaluate_adaptive_memory.py |
| 替换大模型提供商或模型协议 | config.py、models.py、.env.example | test_server.py 的协议测试 |
| 增加/修改 HTTP 端点 | schemas.py、api.py，再实现具体 service、storage 或 runtime | 对应 API test、SDK client.py、OpenAPI 与 README |
| 修改真实设备及图像模型 | config.py、images.py、image_worker.py、requirements-image.txt | test_images.py、smoke_image_cpu.py、正式权重实机测试 |
| 修改语音模型或参考音色策略 | voice.py、voice_worker.py、schemas.py、config.py，必要时 storage.py | test_voice.py、smoke_voice.py |
| 修改聊天/记忆可视化 | static/index.html | smoke_http.py、网页冒烟 |
| 修改生图界面、图片按钮或下载 | static/image_client.js、static/index.html | test_images.py、浏览器测试 |
| 修改语音界面、参考声音按钮或播放 | static/voice_client.js、static/index.html | smoke_web_voice.mjs |
| 新增客户端语言或 SDK 功能 | solvera_server/client.py、examples/（或新客户端项目） | test_client.py、smoke_http.py |
| 新增授权工具/设备协议 | tools.py、skills/、schemas.py、api.py | test_server.py、隔离设备测试 |
| 数据库表、数据生命周期、隐私删除 | storage.py、对应 service；采用向后兼容迁移 | 从旧数据库复制到测试目录验证；不得直接重建生产库 |
| 修改启动、端口、部署方式 | start_server.ps1、start.cmd、solvera.py、solvera_tui.py、Dockerfile、compose.yaml、Caddyfile、config.py | 临时 data 目录启动、/health、本地/目标环境验证 |

开发时先确认本修改属于服务端、模型 worker、客户端还是运行配置，尽量不要跨越不相关层级。新增配置需要同时更新 config.py 与 .env.example；接口契约或数据表改变后更新 README、此结构文档与用例。服务端、SDK、网页之间共享 HTTP 契约，不要求其他 Agent 复制 SQLite 数据库和模型环境。
