/* Voice controls for the primary chat page. The server owns every model,
 * account, conversation and persona; this script only sends HTTP requests. */
let voiceEnabled = false, voiceReferenceEnabled = false, voiceReferencePresent = false;
let voicePersonaId = "", voiceLastRun = "", voiceAudioURL = null, voiceEpoch = 0;

function voiceMessage(text, error = false) {
  $("voiceStatus").textContent = text;
  $("voiceStatus").className = error ? "error" : "muted";
}

function syncVoiceControls() {
  const available = !!token && voiceEnabled && !busy;
  const refAvailable = available && voiceReferenceEnabled;
  const refFile = !!$("voiceReferenceFile").files[0];
  const consent = $("voiceConsent").checked;
  $("voiceFile").disabled = !available || !cid;
  $("voiceLanguage").disabled = !available || !cid;
  $("voiceTranscribe").disabled = !available || !cid || !$("voiceFile").files.length;
  $("voiceSend").disabled = $("voiceTranscribe").disabled;
  $("voiceReply").disabled = !available || !cid || !voiceLastRun;
  for (const id of ["voicePreset", "voiceSpeed", "voiceTestText", "voiceTestPreset"]) $(id).disabled = !available;
  $("voiceSavePreset").disabled = !available || !voicePersonaId;
  for (const id of ["voiceReferenceFile", "voiceReferenceText", "voiceConsent"]) $(id).disabled = !refAvailable;
  $("voiceImitate").disabled = !refAvailable || !refFile || !consent;
  $("voiceBindReference").disabled = $("voiceImitate").disabled || !voicePersonaId;
  // A stored reference can always be removed, even when its feature is turned off.
  $("voiceDeleteReference").disabled = busy || !token || !voicePersonaId || !voiceReferencePresent;
}

function clearVoiceAudio() {
  if (voiceAudioURL) URL.revokeObjectURL(voiceAudioURL);
  voiceAudioURL = null;
  $("voiceAudio").pause();
  $("voiceAudio").removeAttribute("src");
  $("voiceAudio").load();
  $("voiceDownload").removeAttribute("href");
  $("voiceDownload").hidden = true;
}

function resetVoiceConversation() {
  voiceEpoch++;
  voicePersonaId = "";
  voiceLastRun = "";
  voiceReferencePresent = false;
  clearVoiceAudio();
  $("voiceFile").value = "";
  $("voiceReferenceFile").value = "";
  $("voiceReferenceText").value = "";
  $("voiceConsent").checked = false;
  $("voiceTestText").value = "";
  $("voicePreset").value = "female";
  $("voiceSpeed").value = "1";
  $("voicePersona").textContent = "请选择会话以管理其绑定人格的声音。";
  $("voiceReferenceStatus").textContent = "";
  voiceMessage("");
  syncVoiceControls();
}

function resetVoiceView() {
  voiceEnabled = false;
  voiceReferenceEnabled = false;
  resetVoiceConversation();
  $("voiceCapability").textContent = "连接账号后查看语音能力。";
}

async function loadVoiceCapabilities() {
  const cap = await api("/voice/capabilities");
  voiceEnabled = cap.enabled;
  voiceReferenceEnabled = cap.reference_enabled === true;
  $("voiceCapability").textContent = !cap.enabled
    ? "语音未启用，请在服务器设置 VOICE_PROVIDER=local。"
    : cap.mock
      ? "模拟语音测试模式（并非真实识别或合成）。"
      : `Faster Whisper (${cap.asr_device}) · OmniVoice (${cap.tts_device}) · ${voiceReferenceEnabled ? "授权参考音色已启用" : "仅预设音色"}`;
  syncVoiceControls();
}

function markVoiceReply(rid) {
  if (rid && rid !== voiceLastRun) {
    clearVoiceAudio();
    voiceLastRun = rid;
    syncVoiceControls();
  }
}

function applyVoiceReferenceStatus(data) {
  voiceReferencePresent = data.has_reference === true;
  $("voiceReferenceStatus").textContent = voiceReferencePresent
    ? `本会话人格已有 ${Number(data.duration_seconds).toFixed(1)} 秒参考音频 · ${data.active ? "回复将使用参考音色" : "已停用，仍可解除绑定"}`
    : "本会话人格尚未绑定参考声音。";
  syncVoiceControls();
}

async function refreshVoicePersona() {
  const conversation = conversationRows.find(row => row.id === cid);
  if (!conversation || !token) { syncVoiceControls(); return; }
  const auth = token, epoch = voiceEpoch, current = cid, pid = conversation.persona_id;
  const path = "/personas/" + encodeURIComponent(pid) + "/voice";
  const [preset, reference] = await Promise.all([api(path), api(path + "/reference")]);
  if (epoch !== voiceEpoch || auth !== token || current !== cid) return;
  voicePersonaId = pid;
  const option = Array.from($("personas").options).find(item => item.value === pid);
  $("voicePersona").textContent = "当前会话人格：" + (option?.textContent || pid);
  $("voicePreset").value = preset.voice;
  $("voiceSpeed").value = String(preset.speed);
  applyVoiceReferenceStatus(reference);
}

async function voiceAction(fn) {
  if (busy) return false;
  setBusy(true);
  // Unlike an Agent Run, these requests have no run cancel endpoint.
  $("cancel").disabled = true;
  try {
    await fn();
    return true;
  } catch (error) {
    voiceMessage(error.message, true);
    return false;
  } finally {
    setBusy(false);
  }
}

async function voiceRequest(path, options = {}) {
  const response = await fetch(path, {
    ...options, headers: {Authorization: "Bearer " + token, ...options.headers}
  });
  if (!response.ok) {
    let code;
    try { const result = await response.json(); code = result.error || result.detail; } catch {}
    throw Error(typeof code === "string" ? code : "HTTP " + response.status);
  }
  return response;
}

async function transcribeVoice() {
  if (!voiceEnabled || !cid) throw Error("请先连接账号并选择会话。");
  const file = $("voiceFile").files[0];
  if (!file) throw Error("请上传 WAV 文件。");
  if (file.size > 12 * 1024 * 1024) throw Error("音频不能超过 12 MiB。");
  voiceMessage("正在语音识别…");
  const response = await voiceRequest("/voice/transcribe?language=" + encodeURIComponent($("voiceLanguage").value), {
    method: "POST", headers: {"Content-Type": "audio/wav"}, body: file
  });
  const result = await response.json();
  $("prompt").value = result.text;
  voiceMessage(result.mock ? "模拟转写已填入输入框。" : "识别完成，文字已填入聊天输入框。");
}

async function playVoiceResponse(response) {
  if (!(response.headers.get("content-type") || "").startsWith("audio/wav")) throw Error("服务器未返回 WAV。");
  const audio = await response.blob();
  if (!audio.size || audio.size > 12 * 1024 * 1024) throw Error("音频大小无效。");
  clearVoiceAudio();
  voiceAudioURL = URL.createObjectURL(audio);
  $("voiceAudio").src = voiceAudioURL;
  $("voiceDownload").href = voiceAudioURL;
  $("voiceDownload").hidden = false;
  const mocked = response.headers.get("X-Voice-Provider") === "mock";
  const reference = response.headers.get("X-Voice-Mode") === "reference";
  $("voiceDownload").download = reference ? "solvera-synthetic-reference-speech.wav" : "solvera-synthetic-speech.wav";
  const truncated = response.headers.get("X-Speech-Truncated") === "true";
  voiceMessage((mocked ? "模拟测试音" : reference ? "参考音色合成语音" : "预设音色合成语音") + "已生成，点击播放或下载。" + (truncated ? "（仅朗读前 1000 字）" : ""));
}

function voiceTestText() {
  const text = $("voiceTestText").value.trim();
  if (!text) throw Error("请输入要合成的文字。");
  return text;
}

function referenceBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(Error("读取参考音频失败。"));
    reader.onload = () => resolve(String(reader.result).split(",", 2)[1]);
    reader.readAsDataURL(file);
  });
}

async function referencePayload() {
  if (!voiceReferenceEnabled) throw Error("参考声音功能未启用。");
  if (!$("voiceConsent").checked) throw Error("请确认拥有参考音频的授权。");
  const file = $("voiceReferenceFile").files[0];
  if (!file) throw Error("请选择参考 WAV 文件。");
  if (file.size > 3 * 1024 * 1024) throw Error("参考音频不能超过 3 MiB。");
  return {reference_audio: await referenceBase64(file), reference_text: $("voiceReferenceText").value.trim(), consent: true};
}

$("voiceFile").onchange = syncVoiceControls;
$("voiceReferenceFile").onchange = () => { $("voiceConsent").checked = false; $("voiceReferenceText").value = ""; syncVoiceControls(); };
$("voiceConsent").onchange = syncVoiceControls;
$("voiceTranscribe").onclick = () => void voiceAction(transcribeVoice);
$("voiceSend").onclick = async () => {
  if (await voiceAction(transcribeVoice)) $("send").click();
};
$("voiceReply").onclick = () => void voiceAction(async () => {
  if (!voiceLastRun) throw Error("当前会话尚无完成的回答。");
  voiceMessage("正在朗读当前会话的最近一次回复…");
  await playVoiceResponse(await voiceRequest("/runs/" + encodeURIComponent(voiceLastRun) + "/speech", {method: "POST"}));
});
$("voiceSavePreset").onclick = () => void voiceAction(async () => {
  if (!voicePersonaId) throw Error("请先选择会话。");
  await api("/personas/" + encodeURIComponent(voicePersonaId) + "/voice", {method: "PATCH", body: {
    voice: $("voicePreset").value, speed: Number($("voiceSpeed").value)
  }});
  voiceMessage(voiceReferencePresent ? "已保存预设和语速；参考音色绑定仍优先用于回复。" : "已保存当前会话人格的音色预设。");
});
$("voiceTestPreset").onclick = () => void voiceAction(async () => {
  voiceMessage("正在合成预设音色…");
  await playVoiceResponse(await voiceRequest("/voice/synthesize", {method: "POST", headers: {"Content-Type": "application/json"},
    body: JSON.stringify({text: voiceTestText(), voice: $("voicePreset").value, speed: Number($("voiceSpeed").value)})}));
});
$("voiceImitate").onclick = () => void voiceAction(async () => {
  const text = voiceTestText();
  voiceMessage("正在使用授权参考音频合成，不保存该参考录音…");
  const reference = await referencePayload();
  await playVoiceResponse(await voiceRequest("/voice/imitate", {method: "POST", headers: {"Content-Type": "application/json"},
    body: JSON.stringify({...reference, text, speed: Number($("voiceSpeed").value)})}));
});
$("voiceBindReference").onclick = () => void voiceAction(async () => {
  if (!voicePersonaId) throw Error("请先选择会话。");
  voiceMessage("正在绑定当前会话人格的参考声音…");
  const reference = await referencePayload();
  const data = await api("/personas/" + encodeURIComponent(voicePersonaId) + "/voice/reference", {method: "POST", body: reference});
  applyVoiceReferenceStatus(data);
  $("voiceConsent").checked = false;
  voiceMessage("绑定成功；以后朗读该人格的回复时将使用已绑定的参考音色。");
});
$("voiceDeleteReference").onclick = () => void voiceAction(async () => {
  if (!voicePersonaId || !voiceReferencePresent) return;
  if (!confirm("解除当前人格的声音绑定并删除服务器中保存的参考音频？")) return;
  const data = await api("/personas/" + encodeURIComponent(voicePersonaId) + "/voice/reference", {method: "DELETE"});
  clearVoiceAudio();
  applyVoiceReferenceStatus(data);
  voiceMessage("已解除声音绑定；后续回复将恢复预设音色。");
});
syncVoiceControls();
window.addEventListener("pagehide", clearVoiceAudio);
