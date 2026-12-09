# Solvera Agent Server · 管理控制台（Rust）

基于 [Slint](https://slint.dev) 的 Solvera Python Agent Server 桌面管理界面。
界面位于 `ui/`，后端由 Rust 实现于 `src/`。

服务器默认位于可执行文件同级的 `agent_server/` 子目录，可在部署页更改。工具不下载
服务器源码；部署只用该目录根目录下的 `uv` 创建 `.venv`、安装依赖、写入 `.env` 并
启动服务。模型下载集中在一个 TUI 风格的「模型终端」里，也可以随发布包预置权重。

![总览](docs/overview-light.png)

深色是另一套完整主题：

![总览 · 深色](docs/overview-dark.png)

部署页把服务器目录、uv 环境、组件、模型接口、初始账号、逐步状态和日志放在同一屏：

![部署](docs/deploy.png)

顶部命令栏的「模型终端」集中提供 FLUX、ASR/TTS、BGE 权重的下载/预热。它不画进度条，
按终端方式连续输出命令、Hugging Face 日志和最终状态，可随时取消：

![模型终端](docs/model-terminal.png)

## 构建与运行

依赖：

- Rust 1.85+（edition 2024）
- Slint 1.19（由 Cargo 获取）
- 运行后端需要可执行文件旁的 `agent_server/`（含 `solvera.py`、`uv`、
  `requirements*.txt` 和 `.env.example`；Windows 为 `uv.exe`）
- 文件与目录选择使用 `rfd`；Linux 优先走 XDG 桌面门户，门户不可用时回退 `zenity`

```sh
cargo build
cargo run
```

运行布局：

```text
target/debug/
  solvera-server-tool
  agent_server/          # 随包预置；部署页可改选其它目录
    solvera.py
    uv                   # Windows 为 uv.exe
    requirements*.txt
    .env.example
```

部署页默认指向可执行文件旁的 `agent_server/`。部署会在该目录内创建或复用
`.venv/`，写入 `.env` 和 `.solvera-console.json`；部署本身不会改动源码、`data/`
或模型权重。模型下载是独立操作，只会写入模型目录。

## 功能范围

| 模块 | 界面提供 |
| --- | --- |
| 总览 | 服务在线状态、端口/版本/运行时长/数据目录、部署管线、账号与模型读数、最近记录、运行日志抽屉 |
| 部署 | 使用预置的 `agent_server/`；随包 `uv` 检测；用 `uv venv .venv --python 3.12` 创建环境；按勾选安装记忆/图像/语音依赖；模型接口；初始账号；自动部署、取消、验证；逐步状态与实时日志 |
| 账号 | 账号列表、创建账号、管理账号、为已有账号签发新令牌、会话内以密码格式显示并复制令牌 |
| 角色 | 按账号查看角色、创建角色、从 UTF-8 文件读取设定、复制角色 ID |
| 图像 | FLUX / MOCK / 关闭；CPU/CUDA；BF16/FP16/FP32；CPU+FP16 校验；显示 FLUX 权重状态 |
| 语音 | 本地 / MOCK / 关闭；ASR/TTS 设备；授权参考声音；显示 ASR/TTS 权重状态 |
| 模型终端 | FLUX、ASR/TTS、BGE 权重的下载/预热；终端式连续输出、取消与完成后状态刷新 |
| 配置 | 模型接口、服务地址、数据目录、有效配置读取、保存 `.env`、深浅与减少动效 |

## Rust 后端结构

```text
src/
  main.rs          窗口入口、总览定时器、日志刷新定时器
  backend.rs       AppState 回调绑定、页面/主题设置、业务异步入口、模型终端、总览组装
  ui_sink.rs       后台线程安全写 AppState；日志批处理与脱敏
  cli.rs           solvera.py 命令封装、JSON 解析、状态映射、流式长任务
  deploy.rs        七步部署状态机、manifest、.env 写入
  server.rs        serve 进程、/health 探测、启动/停止/运行时长
  process.rs       子进程、进程组、取消与超时、逐行输出
  model_scanner.rs 预置 FLUX/ASR/TTS/BGE 权重的只读检测
  http.rs          最小 HTTP GET，用于 /health
  env_file.rs      .env 保留式读写（注释、顺序、export、CRLF）
  settings.rs      settings.json（页面、部署表单、主题、服务器目录）
  desktop.rs       剪贴板、打开 URL/目录、rfd 文件选择、读取文本
  json_util.rs     JSON 混合输出提取与字段读取
  net.rs           端口校验与可用性检测
  util.rs          时间、文本、脱敏、路径与可执行文件工具
```

界面与后端只通过 `ui/state.slint` 的 `AppState` 通信。回调都在 UI 线程触发，
耗时操作交给受管理的后台线程，结果经 `UiSink` 投递回 UI 线程；只有 UI 线程读写
Slint 属性。退出时先取消部署、停止本程序启动的服务，再 join 所有后台线程。

## 部署流程

自动部署固定七步：

| 步骤 | 做什么 |
| --- | --- |
| 01 检查系统环境 | 检查 `solvera.py`、可执行的 `uv`、`requirements.txt`、`.env.example`、目录写权限和端口 |
| 02 创建虚拟环境 | `uv venv .venv --python 3.12`；解释器已存在时跳过 |
| 03 安装核心依赖 | `uv pip install -r requirements.txt` |
| 04 安装可选组件 | 按勾选安装 `requirements-memory.txt`、`requirements-images.txt`、`requirements-voice.txt` |
| 05 写入 .env | 以 `.env.example` 为底保留式写入；API Key 只写不读 |
| 06 验证部署 | `.venv` 里的 `python solvera.py check` 通过后写入 manifest |
| 07 启动服务 | 可选；按需创建初始账号并启动 `solvera.py serve`，等待 `/health` 响应 |

部署不会自动下载模型权重；缺失只影响对应功能，不会让核心部署失败。权重下载集中在
顶部「模型终端」，对应命令：

- 「FLUX 权重」→ `python solvera.py download-image-model`
- 「语音 ASR / TTS / 全部」→ `python solvera.py download-voice-models --model asr|tts|both`
- 「BGE 门控」→ `python solvera.py warm-memory-gate`

下载使用服务器 `.venv` 中的 `huggingface_hub`，遵循 `HF_TOKEN` / `HF_ENDPOINT`；
FLUX 完整权重约十几 GB，语音模型约数 GB。下载任务在后台运行，可随时取消；
只准备权重，不加载模型、不改变 `.env`。BGE 下载会同时生成本地参考缓存。

## 后端约定

- **秘密**：令牌只存在于内存；API Key 写入 `.env` 后立即清空表单；日志进入
  `UiSink` 时统一脱敏；设置文件从不保存令牌或密钥；POSIX 上 `.env` 和
  `settings.json` 写成 `0600`。
- **进程**：子进程单独成组；停止顺序是 `SIGINT` → 等待 10 秒 → `SIGTERM` → 强杀。
  只停止本程序启动的 `serve`，外部启动的服务只读健康状态。
- **写入范围**：部署只在 `agent_server/` 内创建或更新 `.venv/`、`.env`、
  `.solvera-console.json`；不删除源码、`data/` 或模型权重。
- **设置路径**：Linux `$XDG_CONFIG_HOME/solvera-console/`（默认
  `~/.config/solvera-console/`）；Windows `%APPDATA%\SolveraConsole\`；
  macOS `~/Library/Application Support/SolveraConsole/`。
- **健康检查**：总览每 2 秒重算；服务在线时同时探测 `/health`；启动最多等待 60 秒。

## 开发预览

界面可以脱离 Rust 后端用 `slint-viewer` 直接查看，`ui/preview.slint` 内置了示例数据：

```sh
# 整窗预览（空状态）
slint-viewer --project-root slint-project.json ui/app-window.slint

# 带示例数据
slint-viewer --project-root slint-project.json \
  --load-data ui/preview.json ui/preview.slint

# 只做编译检查
slint-viewer --check --project-root slint-project.json ui/app-window.slint
```

开发时也可以使用 Slint live preview：

```sh
SLINT_LIVE_PREVIEW=1 cargo run --features slint/live-preview
```

## 测试

```sh
cargo test
```

测试覆盖 JSON 提取、`.env` 保留式写入、设置读写、日志脱敏、CLI 输出解析、
流式进度输出、七步部署流水线（使用临时假 server）以及 `serve` 进程的
启动/健康检查/停止。

## 目录

```text
ui/                 Slint 界面
src/                Rust 后端
docs/               界面截图
slint-project.json  预览器项目配置
```

界面使用了 Saira 字体（Copyright 2020 The Saira Project Authors，SIL OFL 1.1），
许可证见 `ui/fonts/Saira-OFL.txt`。没有使用任何游戏官方素材。
