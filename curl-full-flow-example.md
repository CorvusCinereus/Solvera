# Solvera 全流程 curl 示例

本文对应 **Solvera Python Agent Server v0.6.0**，演示从创建用户、创建会话、文本对话，到图片生成、语音识别/合成、设备 Coding 委托的完整 HTTP 调用流程。

- 默认服务地址：`http://127.0.0.1:8000`
- 普通用户接口统一使用：`Authorization: Bearer <用户 token>`
- 示例以 Linux/macOS 的 Bash 为主；Windows PowerShell 请使用 `curl.exe`，并注意 JSON 引号规则。
- 下文大量使用 `jq` 解析 JSON；没有安装时可以去掉 `| jq ...`，手动复制返回字段。
- 启动后的 `/docs`、`/redoc`、`/openapi.json` 是请求格式的最终来源。

> **重要：服务端没有公开的“注册用户”HTTP 接口。**
> 创建用户、签发 token 只能在本机通过管理 CLI 完成。其余步骤全部走 HTTP + curl。

---

## 目录

- [0. 启动服务并检查健康状态](#0-启动服务并检查健康状态)
- [1. 创建用户并拿到 token](#1-创建用户并拿到-token本机-cli不是-http)
- [2. 验证身份与获取人格](#2-验证身份与获取人格)
- [3. 创建项目（可选）](#3-创建项目可选仅-codingwork-会话需要)
- [4. 创建会话](#4-创建会话)
- [5. 文本对话](#5-文本对话)
- [6. 记忆查看与手动添加](#6-记忆查看与手动添加)
- [7. 图片生成](#7-图片生成)
- [8. 语音](#8-语音)
- [9. 设备与 Coding 委托（可选）](#9-设备与-coding-委托可选)
- [10. 取消、删除与导出](#10-取消删除与导出)
- [11. 常用查询接口汇总](#11-常用查询接口汇总)
- [12. 关键注意事项](#12-关键注意事项)
- [13. 最小可复制流程](#13-最小可复制流程)
- [14. 常见错误与排查](#14-常见错误与排查)

---

## 0. 启动服务并检查健康状态

```bash
cd /path/to/Solvera_server

# 建议先用 mock 模式验证全流程，不消耗真实模型额度
MODEL_PROVIDER=mock \
IMAGE_PROVIDER=mock \
VOICE_PROVIDER=mock \
VOICE_REFERENCE_ENABLED=1 \
.venv/bin/python -m uvicorn solvera_server.api:create_app \
  --factory --host 127.0.0.1 --port 8000 --workers 1
```

另开一个终端：

```bash
export BASE="http://127.0.0.1:8000"

curl -sS "$BASE/health" | jq .
```

返回示例：

```json
{
  "status": "ok",
  "version": "0.6.0",
  "default_memory": "adaptive",
  "image_provider": "mock",
  "image_device": null,
  "voice_provider": "mock",
  "voice_reference_enabled": true
}
```

说明：

- 健康检查只说明服务进程正常，不代表真实 FLUX/语音模型已经加载。
- 模型通常在首次实际请求时按需加载。
- 同一 SQLite 数据目录只允许一个 HTTP 服务进程，使用 `--workers 1`。
- 真实 FLUX、真实语音、真实 LLM 的启动配置见 README。

---

## 1. 创建用户并拿到 token（本机 CLI，不是 HTTP）

```bash
.venv/bin/python -m solvera_server create-user alice
```

输出类似：

```json
{
  "user_id": "32位十六进制ID",
  "token_id": "32位十六进制ID",
  "token": "服务端只显示一次的Bearer令牌"
}
```

把 token 保存到环境变量：

```bash
export TOKEN="粘贴上一步输出的 token"
```

说明：

- 同一个用户名再次执行 `create-user`，只会**新增一个 token**，不会重置人格和记忆。
- token 原文只显示这一次，数据库只保存哈希。
- 查看用户：`.venv/bin/python -m solvera_server list-users`
- 撤销 token：`.venv/bin/python -m solvera_server revoke-token <token_id>`
- 用户 token、设备 token、LLM API Key 是三种不同凭据，不要混用。

验证 token：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/me" | jq .
```

返回：

```json
{
  "id": "用户ID",
  "name": "alice",
  "created": 1764...
}
```

查看当前账号的 token 列表（不返回 token 原文）：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/tokens" | jq .
```

---

## 2. 验证身份与获取人格

每个新用户会自动创建「温和」「直接」两个人格。

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/personas" | jq .
```

取第一个人格 ID：

```bash
export PERSONA_ID=$(
  curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/personas" \
  | jq -r '.[0].id'
)

echo "$PERSONA_ID"
```

也可以新建人格：

```bash
curl -sS -X POST "$BASE/personas" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "curl 测试人格",
    "core": "你是一个简洁、友好、尊重边界的助手。"
  }' | jq .
```

编辑人格需要携带当前版本号：

```bash
curl -sS -X PATCH "$BASE/personas/$PERSONA_ID" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"name\": \"curl 测试人格\",
    \"core\": \"你是简洁、友好、尊重边界的助手。\",
    \"expected_revision\": 0
  }" | jq .
```

查看关系绑定：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/bindings" | jq .
```

---

## 3. 创建项目（可选，仅 coding/work 会话需要）

陪伴会话 `purpose=companion` 不允许关联项目；`coding` 和 `work` 必须关联当前账号下的项目。

```bash
export PROJECT_ID=$(
  curl -sS -X POST "$BASE/projects" \
    -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/json" \
    -d '{"name":"curl 测试项目"}' \
  | jq -r '.id'
)

echo "$PROJECT_ID"
```

查看项目：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/projects" | jq .
```

---

## 4. 创建会话

### 4.1 陪伴会话

```bash
export CID=$(
  curl -sS -X POST "$BASE/conversations" \
    -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/json" \
    -d "{
      \"persona_id\": \"$PERSONA_ID\",
      \"purpose\": \"companion\",
      \"title\": \"curl 全流程测试\"
    }" \
  | jq -r '.id'
)

echo "$CID"
```

返回示例：

```json
{
  "id": "会话ID",
  "user_id": "用户ID",
  "persona_id": "人格ID",
  "binding_id": "关系绑定ID",
  "project_id": null,
  "purpose": "companion",
  "title": "curl 全流程测试",
  "created": 1764...,
  "deleted": 0
}
```

### 4.2 工作/Coding 会话（可选）

```bash
export CID_WORK=$(
  curl -sS -X POST "$BASE/conversations" \
    -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/json" \
    -d "{
      \"persona_id\": \"$PERSONA_ID\",
      \"purpose\": \"work\",
      \"project_id\": \"$PROJECT_ID\",
      \"title\": \"curl 工作会话\"
    }" \
  | jq -r '.id'
)
```

查看会话列表：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/conversations?limit=20&offset=0" | jq .
```

说明：

- 会话创建后，身份绑定不由后续消息请求重新指定。
- 当前没有“切换会话人格”的 PATCH；切换人格应创建或选择另一人格的会话。
- `coding`/`work` 必须提供本人项目 ID；`companion` 不能带项目 ID。

---

## 5. 文本对话

### 5.1 提交 Run

`request_id` 由客户端生成，1–100 字符。**同一个逻辑请求重试时必须复用同一个 request_id**；相同 ID 但内容不同会返回 409。

```bash
export REQ_ID="$(uuidgen | tr -d '-')"
# 没有 uuidgen 时可用：
# export REQ_ID="req-$(date +%s%N)"

curl -sS -X POST "$BASE/conversations/$CID/runs" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"request_id\": \"$REQ_ID\",
    \"text\": \"你好，请用一句话介绍你自己。\",
    \"context_mode\": \"selective\",
    \"algorithm\": \"adaptive\",
    \"top_k\": 8,
    \"recent_turns\": null,
    \"allowed_tools\": [\"calculator\", \"current_time\", \"memory_search\"]
  }" | tee run.json | jq .

export RID=$(jq -r '.id' run.json)
echo "$RID"
```

返回 `202 Accepted`，body 是 run 行，包含：

```json
{
  "id": "run ID",
  "status": "queued",
  "conversation_id": "会话ID",
  "input": {
    "request_id": "...",
    "text": "你好，请用一句话介绍你自己。",
    "context_mode": "selective",
    "algorithm": "adaptive",
    "top_k": 8,
    "recent_turns": null,
    "allowed_tools": ["calculator", "current_time", "memory_search"],
    "device_id": null
  },
  "diagnostics": {},
  "usage": {}
}
```

RunCreate 字段说明：

| 字段 | 必填 / 默认 | 说明 |
| --- | --- | --- |
| `request_id` | 必填 | 1–100 字符，客户端生成，幂等键 |
| `text` | 必填 | 1–16000 字符 |
| `context_mode` | `selective` | `selective` 选择性记忆；`full` 同范围全历史对照 |
| `algorithm` | `adaptive` | `adaptive` / `summary` / `hybrid` / `keyword` / `embedding` |
| `top_k` | `8` | 1–20，主要用于原算法检索 |
| `recent_turns` | `null` | `null` 或 0–20；0 表示不带当前会话此前轮次 |
| `allowed_tools` | 三个默认工具 | 最多 5 项；可加 `delegate_coding`、`generate_image` |
| `device_id` | `null` | 使用 `delegate_coding` 时必须指定本人设备 |

默认工具：

- `calculator`：有界算术
- `current_time`：当前时间
- `memory_search`：同范围记忆检索

### 5.2 实时接收 SSE

```bash
curl -N -H "Authorization: Bearer $TOKEN" \
  "$BASE/runs/$RID/events"
```

`-N` 用于关闭 curl 缓冲，便于实时看到事件。

输出示例：

```text
id: 1
event: queued
data: {"run_id":"..."}

id: 2
event: started
data: {"run_id":"..."}

id: 3
event: memory
data: {"selected_ids":[],"gate":"..."}

id: 4
event: model_step
data: {"step":0,"request_bytes":1234}

id: 5
event: delta
data: {"text":"你好"}

id: 6
event: delta
data: {"text":"，我是"}

id: 7
event: done
data: {...}
```

常见事件类型：

`queued`、`started`、`memory`、`model_step`、`delta`、`tool_started`、`tool_result`、`device_task`、`image_task`、`done`、`failed`。

断线恢复：

```bash
# 从第 12 个事件之后继续
curl -N -H "Authorization: Bearer $TOKEN" \
  "$BASE/runs/$RID/events?after=12"

# 或者使用 Last-Event-ID
curl -N -H "Authorization: Bearer $TOKEN" \
  -H "Last-Event-ID: 12" \
  "$BASE/runs/$RID/events"
```

> 关闭 SSE 只结束订阅，后台任务继续执行。真正取消要调用 `/runs/{rid}/cancel`。

### 5.3 轮询 Run 最终结果

如果不想用 SSE，可以轮询：

```bash
while :; do
  RUN=$(curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID")
  STATUS=$(echo "$RUN" | jq -r '.status')
  echo "status=$STATUS"

  case "$STATUS" in
    completed|failed|cancelled|interrupted) break ;;
  esac

  sleep 1
done

echo "$RUN" | jq '{
  status,
  answer,
  response_model,
  usage,
  error,
  images
}'
```

终态：

- `completed`：完成
- `failed`：失败
- `cancelled`：被取消
- `interrupted`：服务重启导致中断
- `queued` / `running`：仍在执行

读取完整回答：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID" | jq -r '.answer'
```

### 5.4 读取会话消息历史

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/conversations/$CID/messages?after=0&limit=100" | jq .
```

`after` 是消息序号，不是时间；可用最后一条的 `seq` 继续增量读取。

### 5.5 再发一轮，验证上下文

```bash
export REQ_ID2="$(uuidgen | tr -d '-')"

curl -sS -X POST "$BASE/conversations/$CID/runs" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"request_id\": \"$REQ_ID2\",
    \"text\": \"请记住：我喜欢无糖拿铁。\",
    \"context_mode\": \"selective\",
    \"algorithm\": \"adaptive\",
    \"recent_turns\": 20,
    \"allowed_tools\": [\"memory_search\"]
  }" | jq .
```

### 5.6 取消 Run

```bash
curl -sS -X POST "$BASE/runs/$RID/cancel" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

已写入的部分回答会保留。

---

## 6. 记忆查看与手动添加

查看当前会话可见的演化记忆：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/memories?conversation_id=$CID&limit=100" | jq .
```

查看保留策略：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/memory/policy" | jq .
```

查看原始存储视图：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/memories?conversation_id=$CID&view=stored&limit=100" | jq .
```

手动添加一条 user 范围偏好：

```bash
curl -sS -X POST "$BASE/memories" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"conversation_id\": \"$CID\",
    \"content\": \"用户长期偏好无糖拿铁\",
    \"scope\": \"user\",
    \"kind\": \"preference\",
    \"topic\": \"饮食\"
  }" | jq .
```

`scope`：

- `user`：本账号不同人格共享
- `persona`：只在相同关系绑定中使用（默认）
- `project`：只在当前人格的当前项目中使用

`kind`：

`note`、`event`、`plan`、`mood`、`question`、`preference`、`profile`、`instruction`

停用/启用记忆：

```bash
curl -sS -X PATCH "$BASE/memories/$MEMORY_ID/active" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"active": false}' | jq .
```

删除记忆：

```bash
curl -sS -X DELETE "$BASE/memories/$MEMORY_ID" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

查看记忆任务：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/memory-jobs?limit=100" | jq .
```

重试失败的记忆任务：

```bash
curl -sS -X POST "$BASE/memory-jobs/$JOB_ID/retry" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

导出当前账号数据：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/export" -o export.json

jq 'keys' export.json
```

> 删除记忆、删除会话、解除参考声音绑定改变的是活动记录和未来行为，不等于历史审计、SQLite WAL、备份、已生成文件或已发送给 LLM 的内容全部物理擦除。

---

## 7. 图片生成

### 7.1 查看图像能力

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/images/capabilities" | jq .
```

示例：

```json
{
  "enabled": true,
  "provider": "mock",
  "model": "mock-image-fixture",
  "device": null,
  "dtype": null,
  "recommended_dimension": 1024,
  "steps": 4,
  "guidance_scale": 1.0,
  "min_dimension": 256,
  "max_dimension": 1024,
  "dimension_multiple": 64,
  "queue_limit": 32,
  "mock": true
}
```

> 真实 CPU FLUX 时 `recommended_dimension` 为 256，首次建议用 256×256。

### 7.2 提交图片任务

宽高必须是 256–1024、64 的倍数；`seed` 可为 `null` 或 0–4294967295。

```bash
export IMG_REQ="img-$(uuidgen | tr -d '-')"

curl -sS -X POST "$BASE/conversations/$CID/images" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"request_id\": \"$IMG_REQ\",
    \"prompt\": \"A cute corgi in a flower garden, soft watercolor illustration\",
    \"width\": 256,
    \"height\": 256,
    \"seed\": 0
  }" | tee image.json | jq .

export IID=$(jq -r '.id' image.json)
echo "$IID"
```

返回 `202`，任务状态为 `queued`。

### 7.3 轮询图片状态

```bash
while :; do
  IMG=$(curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/images/$IID")
  STATUS=$(echo "$IMG" | jq -r '.status')
  echo "image status=$STATUS"

  case "$STATUS" in
    completed|failed|cancelled|interrupted) break ;;
  esac

  sleep 1
done

echo "$IMG" | jq '{
  id,
  status,
  provider,
  model,
  width,
  height,
  seed,
  error,
  generation_seconds,
  file_url
}'
```

状态值：

`queued`、`running`、`completed`、`failed`、`cancelled`、`interrupted`

### 7.4 下载 PNG

只有 `completed` 才能下载：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/images/$IID/file" \
  -o test-image.png

file test-image.png
```

### 7.5 取消图片任务

```bash
curl -sS -X POST "$BASE/images/$IID/cancel" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

### 7.6 查看某会话的图片任务列表

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/conversations/$CID/images?limit=100&offset=0" | jq .
```

### 7.7 让聊天 Agent 调用图片工具

需要服务端启用图像，并在本轮 `allowed_tools` 中加入 `generate_image`：

```bash
export REQ_IMG_CHAT="$(uuidgen | tr -d '-')"

curl -sS -X POST "$BASE/conversations/$CID/runs" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"request_id\": \"$REQ_IMG_CHAT\",
    \"text\": \"请画一张黄色小狗在花园里的插画。\",
    \"context_mode\": \"selective\",
    \"algorithm\": \"adaptive\",
    \"allowed_tools\": [\"generate_image\"]
  }" | jq .
```

注意：这只是**授权模型使用工具**，模型不一定真的选择调用。任务完成后：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID" \
  | jq '.images'
```

`images` 中会列出关联的图片任务，再用 `/images/{iid}` 轮询和下载。

> mock 模式生成的是带 `MOCK` 标记的彩色测试 PNG，不是真实 FLUX 画质。

---

## 8. 语音

### 8.1 查看语音能力

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/voice/capabilities" | jq .
```

示例字段：

```json
{
  "enabled": true,
  "provider": "mock",
  "mock": true,
  "input_format": "16-bit PCM WAV, mono/stereo, 8000-48000 Hz",
  "output_format": "audio/wav",
  "max_input_seconds": 60,
  "max_speech_chars": 1000,
  "voices": ["female", "male", "female_low", "male_low", "female_high", "male_high"],
  "reference_enabled": true,
  "reference_consent_required": true,
  "min_reference_seconds": 2,
  "max_reference_seconds": 15
}
```

### 8.2 独立语音转写（不写入聊天）

必须是真正的 16-bit PCM WAV，不能只是把 MP3 改后缀。

```bash
curl -sS --max-time 360 \
  -X POST "$BASE/voice/transcribe?language=zh" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: audio/wav" \
  --data-binary @input.wav | jq .
```

返回：

```json
{
  "text": "识别出的文字",
  "language": "zh",
  "duration_seconds": 3.2
}
```

### 8.3 语音直接发起 Agent Run

一次上传 WAV，服务器先转写，再复用普通 Run 流程。

```bash
export VOICE_REQ="voice-$(uuidgen | tr -d '-')"

curl -sS --max-time 360 \
  -X POST "$BASE/conversations/$CID/voice-runs?request_id=$VOICE_REQ&language=zh" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: audio/wav" \
  --data-binary @input.wav \
  | tee voice-run.json | jq .

export VRID=$(jq -r '.id' voice-run.json)
echo "$VRID"
```

返回 `202`，并带 `transcript`：

```json
{
  "id": "run ID",
  "status": "queued",
  "input": {
    "text": "转写后的用户消息"
  },
  "transcript": "转写后的用户消息"
}
```

后续与普通 Run 完全一样：

```bash
curl -N -H "Authorization: Bearer $TOKEN" \
  "$BASE/runs/$VRID/events"

curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/runs/$VRID" | jq '{status,answer}'
```

`voice-runs` 还支持查询参数：

- `request_id`：必填，幂等键
- `language`：默认 `zh`
- `algorithm`：默认 `adaptive`
- `context_mode`：默认 `selective`

### 8.4 合成语音（独立测试，不读人格绑定）

```bash
curl -sS --max-time 360 \
  -X POST "$BASE/voice/synthesize" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "text": "你好，这是 Solvera 的语音合成测试。",
    "voice": "female",
    "speed": 1.0
  }' \
  -o test-speech.wav
```

查看响应头：

```bash
curl -sS --max-time 360 -D - \
  -X POST "$BASE/voice/synthesize" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"text":"你好，这是语音测试。","voice":"female","speed":1.0}' \
  -o test-speech.wav
```

关注：

- `Content-Type: audio/wav`
- `X-Speech-Truncated: false`
- `X-Voice-Provider: mock/local`
- `X-Voice-Mode: preset/reference`

### 8.5 朗读某个已完成 Run 的回答

```bash
curl -sS --max-time 360 \
  -X POST "$BASE/runs/$RID/speech" \
  -H "Authorization: Bearer $TOKEN" \
  -o reply.wav
```

要求该 Run 已经是 `completed` 且有文本，否则返回 `409 run_not_finished` 或 `422 voice_no_text`。

### 8.6 设置人格音色预设

```bash
curl -sS -X PATCH "$BASE/personas/$PERSONA_ID/voice" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "voice": "female",
    "speed": 1.0
  }' | jq .

curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/personas/$PERSONA_ID/voice" | jq .
```

可选音色：

`female`、`male`、`female_low`、`male_low`、`female_high`、`male_high`

`speed` 范围 0.75–1.5。

### 8.7 授权参考声音：一次性模仿

`reference_audio` 是 WAV 的 Base64 字符串，`consent` 必须为 `true`。

```bash
base64 -w0 ref.wav > ref.b64

jq -n --rawfile b64 ref.b64 '{
  reference_audio: $b64,
  reference_text: "参考录音里实际说出的文字",
  consent: true,
  text: "这是用参考声音合成的新句子。",
  speed: 1.0
}' > imitate.json

curl -sS --max-time 360 \
  -X POST "$BASE/voice/imitate" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  --data-binary @imitate.json \
  -o imitated.wav
```

macOS 的 base64 可用：

```bash
base64 -i ref.wav -o ref.b64
```

### 8.8 绑定参考声音到当前人格

```bash
jq -n --rawfile b64 ref.b64 '{
  reference_audio: $b64,
  reference_text: "参考录音里实际说出的文字",
  consent: true
}' > reference.json

curl -sS --max-time 360 \
  -X POST "$BASE/personas/$PERSONA_ID/voice/reference" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  --data-binary @reference.json | jq .
```

查看绑定状态：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/personas/$PERSONA_ID/voice/reference" | jq .
```

解除绑定：

```bash
curl -sS -X DELETE "$BASE/personas/$PERSONA_ID/voice/reference" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

绑定后，`POST /runs/{rid}/speech` 会优先使用该人格的参考声音；否则使用预设音色。

> 参考音频只接受本人、明确授权或有权使用的合成声音样本，不得用于冒充他人。参考音频不会作为内容发送给 LLM。

---

## 9. 设备与 Coding 委托（可选）

### 9.1 注册设备

```bash
curl -sS -X POST "$BASE/devices" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"name":"本机 Coding 测试设备"}' \
  | tee device.json | jq .

export DEVICE_ID=$(jq -r '.id' device.json)
export DEVICE_TOKEN=$(jq -r '.device_token' device.json)
```

`device_token` 只显示一次，且与用户 token 不同。

查看设备：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/devices" | jq .
```

### 9.2 提交允许 Coding 委托的 Run

```bash
curl -sS -X POST "$BASE/conversations/$CID_WORK/runs" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{
    \"request_id\": \"$(uuidgen | tr -d '-')\",
    \"text\": \"请调用桌面执行器，检查测试项目的 Python 版本并返回结果。\",
    \"context_mode\": \"selective\",
    \"algorithm\": \"adaptive\",
    \"allowed_tools\": [\"delegate_coding\"],
    \"device_id\": \"$DEVICE_ID\"
  }" | jq .
```

### 9.3 启动本机连接器

```bash
AGENT_DEVICE_TOKEN="$DEVICE_TOKEN" \
.venv/bin/python examples/device_worker.py \
  --server "$BASE" \
  --workspace "/path/to/your/project"
```

设备侧认领任务、心跳、回传结果由连接器完成。注意：

- `delegate_coding` 必须显式加入 `allowed_tools`
- `device_id` 必须属于当前账号
- 实际执行环境和工作目录由桌面端控制
- 测试时优先使用无副作用任务

---

## 10. 取消、删除与导出

取消未完成的 Run：

```bash
curl -sS -X POST "$BASE/runs/$RID/cancel" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

取消未完成的图片任务：

```bash
curl -sS -X POST "$BASE/images/$IID/cancel" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

逻辑删除会话：

```bash
curl -sS -X DELETE "$BASE/conversations/$CID" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

删除后该会话上下文不再可用，未完成任务会被取消，但历史审计和已生成文件不保证物理擦除。

导出账号数据：

```bash
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/export" -o export.json
```

撤销自己的某个 token：

```bash
curl -sS -X DELETE "$BASE/tokens/$TOKEN_ID" \
  -H "Authorization: Bearer $TOKEN" | jq .
```

---

## 11. 常用查询接口汇总

```bash
# 健康检查（无需 token）
curl -sS "$BASE/health"

# 当前用户
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/me"

# 当前账号的 token 列表（不返回 token 原文）
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/tokens"

# 人格
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/personas"

# 关系绑定
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/bindings"

# 项目
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/projects"

# 会话
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/conversations?limit=100&offset=0"

# 会话消息
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/conversations/$CID/messages?after=0&limit=100"

# Run 状态
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID"

# Run SSE
curl -N -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID/events"

# 记忆
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/memories?conversation_id=$CID&limit=100"

# 记忆策略
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/memory/policy"

# 记忆任务
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/memory-jobs?limit=100"

# Skill 列表
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/skills"

# 设备
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/devices"

# 图片能力
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/images/capabilities"

# 会话图片任务
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/conversations/$CID/images?limit=100&offset=0"

# 语音能力
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/voice/capabilities"

# 导出账号数据
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/export" -o export.json
```

---

## 12. 关键注意事项

1. **用户创建只能走 CLI**

   ```bash
   .venv/bin/python -m solvera_server create-user alice
   ```

   没有 `POST /users` 或公开注册接口。

2. **`request_id` 是幂等键**

   同一个逻辑请求重试时复用同一个 `request_id`；相同 ID 不同内容返回 `409 idempotency_conflict`。断线时不要不断生成新 ID 重发。

3. **一个会话同时只允许一个排队/运行中的 Run**

   并发提交会返回 `409 conversation_busy`。

4. **202 只代表已入队**

   Run 和图片任务的实际失败会写入任务状态与 `error` 字段，不会把已经返回的 202 改成错误响应。

5. **图片尺寸限制**

   256–1024，必须是 64 的倍数；`seed` 为 `null` 或 0–4294967295。

6. **语音必须是真正的 PCM WAV**

   16-bit PCM、8–48 kHz、单/双声道、最长 60 秒、最多 12 MiB。不能只改后缀。

7. **参考声音需要明确授权**

   `consent: true`；参考音频 2–15 秒；只使用本人、明确授权或有权使用的合成声音。

8. **公网不要用明文 HTTP**

   token、聊天和音频都应通过 HTTPS 传输。

9. **OpenAPI 是最终字段来源**

   ```bash
   curl -sS "$BASE/openapi.json" | jq .
   ```

   或浏览器打开 `http://127.0.0.1:8000/docs`。

10. **mock 模式只验证流程**

    mock 图像是彩色测试方格，mock 语音是固定测试转写/短音调，mock LLM 不代表真实语义能力。

11. **真实模型失败不会自动伪装成 mock**

    模型缺失、设备不可用、内存不足会返回明确错误。

12. **删除不等于物理擦除**

    删除记忆、会话、参考声音绑定改变活动记录和未来行为，不保证历史审计、备份、已发送内容全部物理删除。

---

## 13. 最小可复制流程

如果只想快速跑通“创建用户 → 会话 → 文本 → 图片 → 语音”，按下面顺序执行即可：

```bash
export BASE="http://127.0.0.1:8000"

# 1. 本机创建用户，手动复制 token
.venv/bin/python -m solvera_server create-user alice
export TOKEN="粘贴 token"

# 2. 选择人格
export PERSONA_ID=$(curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/personas" | jq -r '.[0].id')

# 3. 创建会话
export CID=$(curl -sS -X POST "$BASE/conversations" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d "{\"persona_id\":\"$PERSONA_ID\",\"purpose\":\"companion\",\"title\":\"全流程测试\"}" \
  | jq -r '.id')

# 4. 文本对话
export RID=$(curl -sS -X POST "$BASE/conversations/$CID/runs" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d "{\"request_id\":\"$(uuidgen | tr -d '-')\",\"text\":\"你好，请介绍你自己。\",\"algorithm\":\"adaptive\",\"context_mode\":\"selective\"}" \
  | jq -r '.id')

curl -N -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID/events"

# 5. 图片
export IID=$(curl -sS -X POST "$BASE/conversations/$CID/images" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d "{\"request_id\":\"img-$(uuidgen | tr -d '-')\",\"prompt\":\"A cute corgi, watercolor\",\"width\":256,\"height\":256,\"seed\":0}" \
  | jq -r '.id')

# 轮询到 completed 后下载
while :; do
  STATUS=$(curl -sS -H "Authorization: Bearer $TOKEN" \
    "$BASE/images/$IID" | jq -r '.status')
  echo "image status=$STATUS"
  case "$STATUS" in
    completed|failed|cancelled|interrupted) break ;;
  esac
  sleep 1
done

curl -sS -H "Authorization: Bearer $TOKEN" \
  "$BASE/images/$IID/file" -o test-image.png

# 6. 语音转写（需要 input.wav）
curl -sS --max-time 360 -X POST "$BASE/voice/transcribe?language=zh" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: audio/wav" \
  --data-binary @input.wav | jq .

# 7. 语音合成
curl -sS --max-time 360 -X POST "$BASE/voice/synthesize" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"text":"你好，这是语音测试。","voice":"female","speed":1.0}' \
  -o test-speech.wav
```

---

## 14. 常见错误与排查

| HTTP 状态 / 错误 | 含义 | 处理 |
| --- | --- | --- |
| `401 unauthorized` | token 缺失、错误、被撤销，或把设备 token / LLM Key 当用户 token | 使用 `create-user` 返回的用户 token |
| `404 not_found` | 资源不存在或不属于当前账号 | 检查 ID 与账号 |
| `409 idempotency_conflict` | 复用了 `request_id` 但请求内容变了 | 相同逻辑请求复用 ID，不同请求换新 ID |
| `409 conversation_busy` | 该会话已有排队/运行中的 Run | 等待当前 Run 结束 |
| `409 image_idempotency_conflict` | 复用了图片 `request_id` 但参数变了 | 换新 `request_id` 或恢复原参数 |
| `409 run_not_finished` | Run 还没完成就请求朗读 | 等待 `completed` |
| `409 image_not_ready` | 图片还没完成就下载 | 轮询到 `completed` |
| `422 invalid_request` | 字段校验失败 | 查看 `fields`，核对类型、长度、枚举 |
| `422 voice_no_text` | Run 没有可朗读文本 | 检查回答内容 |
| `413 request_too_large` | 请求体超过限制 | 普通 JSON 通常 ≤1 MiB；WAV ≤12 MiB |
| `415 voice_requires_wav` | 语音上传不是 WAV 媒体类型 | 使用 `Content-Type: audio/wav` |
| `422 invalid_wav` | 不是合法 16-bit PCM WAV | 转换音频格式，不能只改后缀 |
| `429 rate_limit` | 用户每分钟提交过多 | 降低频率 |
| `429 queue_limit` | 用户待处理 Run 过多 | 等待已有任务完成 |
| `429 image_user_queue_limit` | 用户图片任务过多 | 等待或取消未完成任务 |
| `429 image_rate_limit` | 图片提交过快 | 降低频率 |
| `503 image_generation_disabled` | 图像功能未启用 | 配置 `IMAGE_PROVIDER=mock` 或 `flux` |
| `503 voice_disabled` | 语音功能未启用 | 配置 `VOICE_PROVIDER=mock` 或 `local` |
| `503 voice_reference_disabled` | 参考声音未启用 | 设置 `VOICE_REFERENCE_ENABLED=1` |
| `503 model_key_not_configured` | openai 模式没有有效 Key | 配置模型 Key，或临时用 `MODEL_PROVIDER=mock` |
| `502 model 请求失败` | 模型协议/接口错误 | 核对 `LLM_BASE_URL`、模型名、Key、网络、`LLM_EXTRA_BODY` |
| `504 image_generation_timeout` | 图片生成超时 | 提高 `IMAGE_TIMEOUT_SECONDS`，CPU 建议 1800 |
| `504 voice_timeout` | 语音处理超时 | 提高 `VOICE_TIMEOUT_SECONDS`，CPU 建议 300 |

通用排查顺序：

```bash
# 1. 服务是否正常
curl -sS "$BASE/health" | jq .

# 2. 配置是否生效
.venv/bin/python -m solvera_server check

# 3. 查看 OpenAPI 确认字段
curl -sS "$BASE/openapi.json" | jq .

# 4. 查看 Run / 图片任务的 error 字段
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/runs/$RID" | jq '{status,error}'
curl -sS -H "Authorization: Bearer $TOKEN" "$BASE/images/$IID" | jq '{status,error}'
```

> `/health` 返回 `ok` 只代表服务进程正常，不代表可选模型已经加载或真实推理一定成功。
