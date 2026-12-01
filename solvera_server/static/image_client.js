/* Browser-only image test client. All model jobs and files are served by the same API. */
let imageEnabled = false, imageSubmitting = false, imageTimer = null, imageContext = "", imageEpoch = 0;
let imagePendingRequest = null;
const imageCards = new Map();
const activeImage = new Set(["queued", "running"]);
const imageLabels = {queued:"排队中",running:"生成中",completed:"已生成",failed:"失败",cancelled:"已取消",interrupted:"已中断"};

function syncImageControls() {
  $("imageTool").disabled = busy || !imageEnabled;
  $("imageGenerate").disabled = busy || imageSubmitting || !imageEnabled || !cid;
  for (const id of ["imagePrompt","imageWidth","imageHeight","imageSeed"]) $(id).disabled = busy || imageSubmitting || !imageEnabled;
}
function resetImageView() {
  imageEpoch++; imageContext = ""; clearTimeout(imageTimer); imageTimer = null; imagePendingRequest = null;
  for (const card of imageCards.values()) if (card.url) URL.revokeObjectURL(card.url);
  imageCards.clear(); $("imageGallery").replaceChildren(); $("imageStatus").textContent = "";
  syncImageControls();
}
async function loadImageCapabilities() {
  const capability = await api("/images/capabilities");
  imageEnabled = capability.enabled;
  $("imageTool").checked = false;
  if (capability.recommended_dimension) {
    $("imageWidth").value = String(capability.recommended_dimension);
    $("imageHeight").value = String(capability.recommended_dimension);
  }
  $("imageCapability").textContent = capability.enabled
    ? `${capability.model} · ${capability.mock ? "模拟 PNG 测试模式" : (capability.device === "cpu" ? "CPU 真实推理（建议从 256×256 开始）" : "CUDA 真实推理")} · ${capability.dtype || ""} · ${capability.steps} 步 · 图片任务与文本聊天独立排队。`
    : "图像生成未启用。请在服务端 .env 设置 IMAGE_PROVIDER=flux 或 mock。";
  syncImageControls();
}
function imageStatus(text) { $("imageStatus").textContent = text; }
function makeImageCard(job) {
  const node = document.createElement("div"); node.className = "image-job";
  const title = document.createElement("strong"), meta = document.createElement("div"), prompt = document.createElement("div");
  meta.className = "image-meta"; prompt.className = "image-prompt";
  const picture = document.createElement("img"); picture.hidden = true; picture.alt = "服务器生成的图片";
  const download = document.createElement("a"); download.hidden = true; download.textContent = "下载 PNG"; download.download = `image-${job.id}.png`;
  const cancel = document.createElement("button"); cancel.className = "secondary"; cancel.textContent = "取消图片任务";
  cancel.onclick = async () => { try { await api(`/images/${encodeURIComponent(job.id)}/cancel`, {method:"POST"}); await refreshImages(); } catch(e) { imageStatus(e.message); } };
  node.append(title, meta, prompt, picture, download, cancel);
  const card = {node,title,meta,prompt,picture,download,cancel,url:null,loading:false};
  imageCards.set(job.id,card); return card;
}
async function loadImageFile(card, job, epoch, auth) {
  if (card.url || card.loading) return;
  card.loading = true;
  try {
    const response = await fetch(`/images/${encodeURIComponent(job.id)}/file`, {headers:{Authorization:"Bearer " + auth}});
    if (!response.ok || !(response.headers.get("content-type") || "").startsWith("image/png")) throw Error("读取图片失败");
    const blob = await response.blob();
    if (epoch !== imageEpoch || auth !== token || !imageCards.has(job.id)) return;
    card.url = URL.createObjectURL(blob); card.picture.src = card.url; card.picture.hidden = false;
    card.download.href = card.url; card.download.hidden = false;
  } catch (error) { if (epoch === imageEpoch) imageStatus(error.message); }
  finally { card.loading = false; }
}
async function refreshImages() {
  clearTimeout(imageTimer);
  if (!cid || !token) { resetImageView(); return; }
  if (imageContext !== cid) { resetImageView(); imageContext = cid; }
  const conversation = cid, epoch = imageEpoch, auth = token;
  syncImageControls();
  try {
    const jobs = await api(`/conversations/${encodeURIComponent(conversation)}/images`);
    if (epoch !== imageEpoch || conversation !== cid || auth !== token) return;
    const ids = new Set(jobs.map(j=>j.id));
    for (const [id,card] of imageCards) if (!ids.has(id)) { if(card.url) URL.revokeObjectURL(card.url); imageCards.delete(id); }
    const nodes = []; let pending = 0;
    for (const job of jobs) {
      const card = imageCards.get(job.id) || makeImageCard(job);
      card.title.textContent = (imageLabels[job.status] || job.status) + (job.mock ? " · 模拟图" : " · FLUX");
      card.meta.textContent = `${job.width}×${job.height} · seed ${job.seed}` + (job.generation_seconds !== null ? ` · ${(job.generation_seconds).toFixed(2)} 秒` : "") + (job.error ? ` · ${job.error}` : "");
      card.prompt.textContent = job.prompt;
      card.cancel.hidden = !activeImage.has(job.status);
      card.cancel.disabled = busy;
      if (activeImage.has(job.status)) pending++;
      if (job.status === "completed") void loadImageFile(card,job,epoch,auth);
      nodes.push(card.node);
    }
    $("imageGallery").replaceChildren(...nodes);
    imageStatus(`${jobs.length} 个图片任务${pending ? `，${pending} 个等待/生成中` : ""}`);
    if (pending && imageEnabled) imageTimer = setTimeout(()=>void refreshImages(), 1000);
  } catch(error) { if(epoch===imageEpoch) { imageStatus(error.message); if(imageEnabled) imageTimer=setTimeout(()=>void refreshImages(),2000); } }
}
$("imageGenerate").onclick = async () => {
  if (!imageEnabled || !cid || imageSubmitting || busy) return;
  const values = {prompt:$("imagePrompt").value.trim(), width:Number($("imageWidth").value), height:Number($("imageHeight").value), seed:$("imageSeed").value===""?null:Number($("imageSeed").value)};
  if (!values.prompt) { imageStatus("请输入图片描述"); return; }
  const fingerprint = JSON.stringify([cid,values]);
  if (!imagePendingRequest || imagePendingRequest.fingerprint !== fingerprint) imagePendingRequest = {fingerprint,id:crypto.randomUUID?crypto.randomUUID():String(Date.now())+"-"+Math.random().toString(16).slice(2)};
  imageSubmitting = true; syncImageControls();
  try {
    await api(`/conversations/${encodeURIComponent(cid)}/images`,{method:"POST",body:{...values,request_id:imagePendingRequest.id}});
    imagePendingRequest = null;
    await refreshImages();
  } catch(error) { imageStatus(error.message); }
  finally { imageSubmitting = false; syncImageControls(); }
};
syncImageControls();
window.addEventListener("beforeunload", resetImageView);
