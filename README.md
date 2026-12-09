# Solvera 桌面端

Solvera 是一个用 [Slint](https://slint.dev) 编写的桌面客户端，连接独立的 Solvera Python Agent 服务端。
它负责对话界面、会话管理与本地设置；模型、记忆、工具、图片和语音能力仍由服务端执行。

界面采用终末地风格([endfield-ui-skill](https://github.com/hhikr/endfield-ui-skill))

![主界面](docs/screenshots/main.png)

## 功能

- 流式文本对话：发送后立即显示用户消息，回复内容随服务端事件逐步渲染；断线后通过任务轮询恢复最终回答。
- 对话显示：用户消息是浅灰纸条加一道墨色左边线，助手消息是白纸细线；每条消息带真实序号，流式回答显示方块等待指示。
- 聊天媒体：
  - 服务端为聊天生成的图片会直接显示在对话中，带排队、生成、失败或完成状态；完成后可预览并以 PNG 下载。
  - 输入框旁的“生图”按钮可以把当前文字作为提示词提交独立文生图任务，尺寸使用设置页中的默认值。
  - 助手回复下方提供“朗读语音”按钮，由服务端按当前角色的音色或授权参考声音合成 WAV 并播放；也可以在设置中启用新回复自动朗读。
- 会话管理：按角色列出会话，新建、切换和删除会话，并加载历史消息。
- 设置页面：
  - 基础：字体大小（12–32 px，同时作用于正文、按钮和设置窗口）、深色主题和减少动态效果。字体大小点击保存后写入；主题和动效切换后立即保存。
  - 角色：列出服务端角色，编辑名称与设定，或新建角色。服务端预置的演示角色不会显示。每个角色可以选择多张本地图片作为头像（支持 PNG、JPEG、SVG 和 GIF，GIF 动图会播放），启动时随机显示其中一张；未设置时显示内置的默认图片。角色页还可以保存该角色的服务器音色预设和语速，并导入 2–15 秒、16-bit PCM WAV 作为参考声音，用于服务端语音合成。
  - 图片：显示服务端图片生成能力，设置独立生图的默认宽高（256–1024，64 的倍数），并控制聊天 Agent 是否可以在本轮调用 `generate_image`。
  - 语音：显示服务端语音生成能力，设置默认音色、语速和“回答完成后自动朗读”。
  - 服务器：服务器地址、用户令牌、连接测试、当前用户账号与配置路径。
- 图片模型、语音模型、设备和队列上限仍由服务端 `.env` 配置；桌面端只保存请求默认值和展示服务端实际能力。
- 首次启动或找不到配置时，弹出开始窗口，用于添加用户：输入服务器地址和用户令牌，用户名会自动从服务器读取。连接成功后自动保存账号，并选择该用户下的第一个角色、建立第一个会话；如果该用户还没有角色，会打开设置的角色页让用户创建。
- 设置中的用户令牌以密码形式显示，旁边的“复制”按钮可以把完整令牌复制到剪贴板。
- 本地配置使用 SQLite 保存，重启后自动恢复服务器、令牌、字体、深色主题、动态效果偏好、角色和当前会话。

## 界面

设计变量集中在 `ui/theme.slint`，通用控件在 `ui/components/`。

- **颜色**：浅色主题使用纸面 `#F4F4F2`、面板 `#FFFFFF`、墨色 `#161616`；深色主题使用 `#191919` / `#222222` / `#EDEDED`。
- **强调色**：唯一的酸性黄 `#FFFA00` 主要用于当前位置、可操作内容和醒目提醒，并且只做填充。
- **形状**：没有圆角、阴影和渐变；切角主要用于按钮等可点击控件。
- **字体**：拉丁字母和数字使用随包提供的 Saira，中文指定 Noto Sans CJK SC，缺失时由系统字体回退。字号由设置中的字体大小按比例派生。
- **主题**：顶部命令栏在深浅两套主题下都保持深色；设置的“基础”页和命令栏都可以切换主题。
- **窗口**：关闭系统边框，顶部命令栏同时作为自定义标题栏；左侧空白可拖动窗口，右侧的最小化、最大化/还原和关闭按钮使用 `ui/assets/window-*.svg`，窗口四边保留 6px 的缩放区。
- **侧栏**：拖动改变宽度时，角色画框保持正方形，头像随画框等比缩放。
- **动效**：短促、机械；开启“减少动态效果”后，过渡和循环指示的时长归零。

![自定义标题栏与窗口按钮](docs/screenshots/window-chrome.png)

### 截图

| 浅色主题 | 深色主题 |
| --- | --- |
| ![浅色主题](docs/screenshots/main.png) | ![深色主题](docs/screenshots/main-dark.png) |

| 聊天图片与语音 | 首次启动 |
| --- | --- |
| ![聊天中的图片与语音](docs/screenshots/chat-media.png) | ![首次启动](docs/screenshots/first-run.png) |

设置页面：

![设置页面](docs/screenshots/settings.png)
![图片生成设置](docs/screenshots/settings-image.png)
![语音生成设置](docs/screenshots/settings-voice.png)
![角色语音导入](docs/screenshots/settings-character-voice.png)

## 构建与运行

### 依赖

- Rust stable（项目使用 2024 edition 和较新的 let-chains 语法，建议使用最新稳定版）。
- Slint 1.19，由 Cargo 自动获取。
- Linux 上播放服务端合成的语音需要 ALSA 开发库：

  ```sh
  # Debian / Ubuntu
  sudo apt install libasound2-dev

  # Fedora
  sudo dnf install alsa-lib-devel

  # Arch
  sudo pacman -S alsa-lib
  ```

没有可用音频设备时仍可使用文字和图片功能，朗读会失败并提示原因；缺少 ALSA 开发库时无法构建，请先安装上面的依赖。

### 运行

```sh
cargo build
cargo run
```

发布构建：

```sh
cargo build --release
```

运行前需要有一个可访问的 Solvera 服务端。首次启动时填写服务器地址和 `create-user` 输出中的 `token` 字段（不是 `token_id`；令牌原文只显示一次）。连接后用户名会从服务器读取；客户端会自动选择该用户下的第一个角色，如果还没有角色，请在设置中创建。

如果暂时不添加用户，可以选择“稍后设置”，之后在“设置 → 服务器/角色”中完成配置。如果提示 `401`，说明令牌无效或已被撤销：用同一个用户名再次执行 `create-user` 签发新令牌，再填入新的 `token`。客户端会自动去掉粘贴进来的 `Bearer ` 前缀和引号。

### 实时预览

开发界面时使用 Slint live preview，修改 `.slint` 后保存即可在运行中的窗口里看到更新，不需要重新编译：

```sh
SLINT_LIVE_PREVIEW=1 cargo run --features slint/live-preview
```

如果重命名了 Rust 侧使用的属性或回调，需要重新构建。实时预览只用于开发，不要把它带进发布构建。

## 本地配置

配置目录为操作系统应用数据目录下的 `Solvera`：

- Windows：`%APPDATA%\Solvera\config.sqlite3`
- Linux：`~/.local/share/Solvera/config.sqlite3`
- macOS：`~/Library/Application Support/Solvera/config.sqlite3`

开发或测试时可以用环境变量覆盖：

```sh
SOLVERA_CONFIG_DIR=/tmp/solvera-config cargo run
```

数据库包含三张表：

- `settings`：服务器、令牌、字体、深色主题、减少动态效果、当前角色/会话、图片尺寸、生图授权、默认音色与自动朗读。
- `personas`：角色缓存。
- `persona_images`：角色头像的本地图片路径。

头像图片只保存路径，原始文件仍由用户管理；导入的角色参考 WAV 由服务端保存，桌面端不额外复制。

令牌只保存在本机。模型密钥只存在于服务端 `.env`，客户端不会读取或写入。用户令牌以明文写入本机 SQLite，请确保配置目录的访问权限受控。

## 聊天图片与语音

图片和语音都由服务端执行，桌面端只负责提交请求、显示结果和播放音频。使用前请确认服务端的 `IMAGE_PROVIDER`、`VOICE_PROVIDER` 已启用；桌面端设置页会显示 `/images/capabilities` 和 `/voice/capabilities` 返回的实际能力。

- **聊天生图**：在“设置 → 图片”勾选允许 Agent 生图后，聊天请求会带上 `generate_image` 工具。服务端把图片任务与当前 Run 关联，客户端轮询任务状态，完成后显示 PNG 并提供下载。
- **独立生图**：输入框旁的“生图”按钮调用 `POST /conversations/{id}/images`，使用设置中的默认宽高。任务完成后同样出现在对话中；图片按生成时间插入聊天记录，重新打开会话后仍位于当时前后消息之间，而不是集中在最下方。
- **语音回复**：助手回复完成后可以点击“朗读语音”，客户端调用 `POST /runs/{id}/speech`，由服务端按会话角色当前绑定的预设或参考声音合成 WAV；播放使用本机默认音频设备。
- **角色参考声音**：在“设置 → 角色”选择 2–15 秒、16-bit PCM WAV，勾选授权确认后调用 `POST /personas/{id}/voice/reference`。参考声音由服务端保存并优先于预设音色；解除绑定调用对应的 `DELETE`。服务端未启用 `VOICE_REFERENCE_ENABLED` 时只能保存普通音色预设；此时“选择 WAV…”按钮会保持禁用，角色页会显示原因，可在服务端启用并重启后点“刷新能力”重新读取。

音频播放需要系统可用的默认音频设备；没有音频设备时，聊天和图片功能仍可正常使用，只会提示播放失败。

## 目录结构

```text
src/
  api/           HTTP、SSE、图片、语音与设备能力
  chat.rs        聊天发送、流式事件与消息状态
  session.rs     会话、角色与本地缓存
  media.rs       图片下载、语音播放
  config.rs      SQLite 配置读写
  settings.rs    设置页回调
  first_run.rs   首次连接流程
  avatar.rs      头像解码与 GIF 动画
  state.rs       运行时状态
  voice_settings.rs 语音设置
  lib.rs         初始化 Slint 组件与全局状态
  main.rs        程序入口
ui/
  app-window.slint       主窗口、拖动条、消息框
  chat_page.slint        对话页与消息气泡
  character_page.slint   角色、会话列表
  setting_page.slint     设置页
  first_run.slint        首次启动卡片
  theme.slint            颜色、字号、尺寸与动效变量
  types.slint            共享枚举与结构
  store.slint            Rust 侧读写的全局状态
  components/            按钮、输入、标签、对话框、命令栏、窗口按钮等
  fonts/                 Saira 字体与 OFL 许可证
docs/screenshots/        README 截图
```

## 开发检查

```sh
cargo check
cargo test
slint-viewer --check .
```

修改单个 `.slint` 文件后可以格式化并检查：

```sh
slint-lsp format -i ui/chat_page.slint
slint-viewer --check ui/app-window.slint
```

## 许可

GPL-3.0-only。版权信息见各源文件头部的 SPDX 声明。

随包提供的 Saira 字体按 SIL Open Font License 1.1 分发，许可证见 `ui/fonts/Saira-OFL.txt`。
