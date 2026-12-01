/* Browser integration smoke test using an isolated mock account and Edge.
 * No user audio, model API key, or production database is used. */
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, openSync, closeSync, rmSync, existsSync } from "node:fs";
import path from "node:path";
import net from "node:net";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const tmpRoot = path.join(root, ".tmp");
mkdirSync(tmpRoot, {recursive:true});
const temp = mkdtempSync(path.join(tmpRoot, "voice-browser-"));
const python = path.join(root, ".venv", "Scripts", "python.exe");
const edge = "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const env = {...process.env, AGENT_DATA_DIR:path.join(temp,"data"), MODEL_PROVIDER:"mock",
  MEMORY_GATE_MODE:"keyword", MEMORY_EXTRACTION:"rules", IMAGE_PROVIDER:"mock", IMAGE_PYTHON_EXECUTABLE:"",
  VOICE_PROVIDER:"mock", VOICE_PYTHON_EXECUTABLE:"", VOICE_REFERENCE_ENABLED:"1",
  EMBEDDING_BASE_URL:"", EMBEDDING_MODEL:"", EMBEDDING_API_KEY:"", LLM_API_KEY:"", LLM_EXTRA_BODY:"{}",
  PYTHONUTF8:"1", PYTHONDONTWRITEBYTECODE:"1"};
const delay = ms => new Promise(resolve => setTimeout(resolve,ms));
let server, browser, ws, log;

async function freePort(){
  const socket = net.createServer();
  await new Promise(resolve=>socket.listen(0,"127.0.0.1",resolve));
  const port = socket.address().port;
  await new Promise(resolve=>socket.close(resolve));
  return port;
}
async function ready(url){
  for(let i=0;i<100;i++){
    try{const result=await fetch(url); if(result.ok)return result;}catch{}
    await delay(100);
  }
  throw Error("Endpoint did not become ready");
}

try{
  if(!existsSync(edge))throw Error("Microsoft Edge headless executable not found");
  const credentials=execFileSync(python,["-m","solvera_server","create-user","voice-browser-test"],
    {cwd:root,env,windowsHide:true,encoding:"utf8"});
  const token=JSON.parse(credentials.slice(0,credentials.indexOf("\nSave this token"))).token;
  const port=await freePort(), debug=await freePort();
  log=openSync(path.join(temp,"server.log"),"w");
  server=spawn(python,["-m","uvicorn","solvera_server.api:create_app","--factory","--host","127.0.0.1","--port",String(port)],
    {cwd:root,env,windowsHide:true,stdio:["ignore",log,log]});
  await ready(`http://127.0.0.1:${port}/health`);
  browser=spawn(edge,["--headless=new","--disable-gpu","--no-first-run","--no-default-browser-check",
    `--user-data-dir=${path.join(temp,"browser")}`,`--remote-debugging-port=${debug}`,"--remote-debugging-address=127.0.0.1",
    `http://127.0.0.1:${port}/voice-test`],{windowsHide:true,stdio:"ignore"});
  const pages=await (await ready(`http://127.0.0.1:${debug}/json/list`)).json();
  ws=new WebSocket(pages.find(p=>p.type==="page").webSocketDebuggerUrl);
  await new Promise((resolve,reject)=>{ws.onopen=resolve;ws.onerror=reject});
  let ident=0;
  const pending=new Map(), errors=[];
  ws.onmessage=event=>{
    const value=JSON.parse(event.data);
    if(value.id&&pending.has(value.id)){
      const item=pending.get(value.id);
      pending.delete(value.id);clearTimeout(item.timer);
      if(value.error)item.reject(Error(value.error.message));else item.resolve(value.result);
    }else if(value.method==="Runtime.exceptionThrown") errors.push(value.params.exceptionDetails.text);
  };
  function command(method,params={}){
    return new Promise((resolve,reject)=>{
      const id=++ident;
      const timer=setTimeout(()=>{pending.delete(id);reject(Error("CDP timeout"));},10000);
      pending.set(id,{resolve,reject,timer});ws.send(JSON.stringify({id,method,params}));
    });
  }
  async function evaluate(expression){
    const result=await command("Runtime.evaluate",{expression,awaitPromise:true,returnByValue:true});
    if(result.exceptionDetails)throw Error("Browser evaluation failed");
    return result.result.value;
  }
  async function until(expression){
    for(let i=0;i<200;i++){if(await evaluate(expression))return;await delay(100);}
    throw Error("UI condition timed out: "+expression);
  }
  await command("Runtime.enable");await command("Page.enable");
  await until('location.pathname==="/"&&location.hash==="#voice"&&document.getElementById("voiceFile")!==null');
  await evaluate(`$("token").value=${JSON.stringify(token)};$("connect").click()`);
  await until('voiceEnabled&&voiceReferenceEnabled&&!$("voiceTestPreset").disabled');
  await evaluate('$("newChat").click()');
  await until('cid!==""&&voicePersonaId!==""');
  // Produce a valid, silent PCM WAV fixture within the browser. Mock ASR uses
  // a fixed transcript, so no recording of a person is needed.
  await evaluate(`window.selectTestWav=(id)=>{
    const data=new ArrayBuffer(44+96000), view=new DataView(data);
    function word(offset,text){for(let i=0;i<text.length;i++)view.setUint8(offset+i,text.charCodeAt(i))}
    word(0,"RIFF");view.setUint32(4,data.byteLength-8,true);word(8,"WAVE");
    word(12,"fmt ");view.setUint32(16,16,true);view.setUint16(20,1,true);view.setUint16(22,1,true);
    view.setUint32(24,16000,true);view.setUint32(28,32000,true);view.setUint16(32,2,true);view.setUint16(34,16,true);
    word(36,"data");view.setUint32(40,data.byteLength-44,true);
    const list=new DataTransfer();list.items.add(new File([data],"synthetic-fixture.wav",{type:"audio/wav"}));
    $(id).files=list.files;$(id).dispatchEvent(new Event("change",{bubbles:true}));
  };selectTestWav("voiceFile");$("voiceTranscribe").click()`);
  await until('!busy&&$("prompt").value.includes("模拟语音测试")');
  await evaluate('$("voiceSend").click()');
  await until('!busy&&voiceLastRun!==""&&!$("voiceReply").disabled');
  await evaluate('$("voiceReply").click()');
  await until('!busy&&$("voiceAudio").src.startsWith("blob:")&&!$("voiceDownload").hidden');
  await evaluate('$("voice").querySelector("details").open=true;$("voiceTestText").value="合成测试";selectTestWav("voiceReferenceFile")');
  if(!await evaluate('$("voiceImitate").disabled'))throw Error("Consent required UI failed");
  await evaluate('$("voiceConsent").checked=true;$("voiceConsent").dispatchEvent(new Event("change"));$("voiceImitate").click()');
  await until('!busy&&$("voiceDownload").download.includes("reference")');
  if(await evaluate("voiceReferencePresent"))throw Error("One-shot reference was unexpectedly persisted");
  await evaluate('$("voiceBindReference").click()');
  await until('!busy&&voiceReferencePresent&&!$("voiceDeleteReference").disabled');
  await evaluate('$("voiceReply").click()');
  await until('!busy&&$("voiceDownload").download.includes("reference")');
  await evaluate('window.confirm=()=>true;$("voiceDeleteReference").click()');
  await until('!busy&&!voiceReferencePresent&&$("voiceDownload").hidden');
  await evaluate('$("voiceReply").click()');
  await until('!busy&&$("voiceDownload").download==="solvera-synthetic-speech.wav"');
  const previous=await evaluate("cid");
  await evaluate('$("newChat").click()');
  await until(`cid!==${JSON.stringify(previous)}&&voicePersonaId!==""&&$("voiceDownload").hidden`);
  if(errors.length)throw Error("Browser JavaScript exception");
  console.log(JSON.stringify({browser_smoke:"passed",browser:"Microsoft Edge headless",provider:"mock",checks:[
    "legacy-redirect-to-unified-page","login","voice-transcription-to-text","voice-to-normal-chat","reply-audio",
    "reference-consent-control","one-shot-not-stored","persona-reference-binding","bound-reply","remove-binding","conversation-audio-reset"]}));
  try{await command("Browser.close");}catch{}
}finally{
  if(ws)ws.close();
  if(browser&&browser.exitCode===null)browser.kill();
  if(server&&server.exitCode===null){
    try{execFileSync("taskkill",["/PID",String(server.pid),"/T","/F"],{windowsHide:true,stdio:"ignore"});}catch{server.kill();}
  }
  await delay(1200);
  if(log!==undefined)closeSync(log);
  if(!path.resolve(temp).startsWith(path.resolve(tmpRoot)+path.sep))throw Error("Unsafe cleanup location");
  rmSync(temp,{recursive:true,force:true,maxRetries:10,retryDelay:200});
}
