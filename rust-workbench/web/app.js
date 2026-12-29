(() => {
  "use strict";

  const $ = id => document.getElementById(id);
  const dom = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = String(text);
    return n;
  };
  const add = (node, ...children) => { children.filter(Boolean).forEach(c => node.appendChild(c)); return node; };
  const replace = (node, ...children) => node.replaceChildren(...children.filter(Boolean));
  const idKey = id => String(id);
  const LABELS = {
    queued: ["排队中", "neutral"], pending: ["待处理", "pending"], running: ["执行中", "running"],
    done: ["已完成", "done"], completed: ["已完成", "done"], failed: ["失败", "failed"],
    stopped: ["已停止", "failed"], cancelled: ["已取消", "failed"], canceled: ["已取消", "failed"],
    blocked: ["阻塞", "pending"], ready: ["待执行", "neutral"], waiting: ["等待", "pending"],
    waiting_approval: ["等待审批", "pending"], awaiting_approval: ["等待审批", "pending"],
    approved: ["已批准", "done"], denied: ["已拒绝", "failed"], rejected: ["已拒绝", "failed"],
    todo: ["待开始", "neutral"], active: ["进行中", "running"], paused: ["已暂停", "pending"]
  };
  const stateLabel = value => {
    const key = String(value).toLowerCase();
    return Object.prototype.hasOwnProperty.call(LABELS, key) ? LABELS[key] : [String(value || "未知"), "neutral"];
  };
  const badge = value => { const [label, cls] = stateLabel(value); return dom("span", "badge " + cls, label); };
  const isDone = value => ["done", "completed"].includes(String(value).toLowerCase());
  const isRunning = value => String(value).toLowerCase() === "running";
  const needsDecision = value => ["pending", "queued", "waiting", "requested", "waiting_approval", "awaiting_approval"].includes(String(value).toLowerCase());
  const blank = message => dom("p", "empty", message);
  const list = rows => Array.isArray(rows) ? rows : [];
  let snapshot = null, selected = null, busy = false, connected = false, writing = false;
  let lastRendered = "", timer = null;
  let connectionFailed = false, instanceInvalidated = false;
  let teamDraft = null, teamBase = null, teamBaseVersion = null, milestoneDraft = null;
  const STEPS = { plan: "计划", work: "执行", review: "复核", summary: "汇总", chat: "问答", revision: "修订" };
  const openJobs = new Set();
  function uncertain(message) { const error = new Error(message); error.uncertain = true; return error; }

  // Use a fixed, small command allowlist. Native mode never sends HTTP requests
  // or falls back to a browser transport when the IPC bridge fails.
  const COMMANDS = Object.freeze({
    "/api/state": "state",
    "/api/goals": "create_goal",
    "/api/demo/run": "run_demo",
    "/api/approvals": "decide_approval",
    "/api/team": "configure_team",
    "/api/milestones": "edit_milestone",
    "/api/execution": "execution_command"
  });
  const native = window.__TAURI__ !== undefined ||
    window.location?.protocol === "tauri:" || window.location?.hostname === "tauri.localhost";
  // Durable request identity only; private task content stays in memory.
  const CLIENT_KEY="awb-request-client-v1";
  const RECEIPT_ROUTES=Object.freeze({"/api/goals":"goal_create","/api/demo/run":"demo_run",
    "/api/approvals":"approval","/api/team":"team_configure","/api/milestones":"milestone_edit","/api/execution":"execution_command"});
  async function payloadDigest(value){
    const canonical=item=>Array.isArray(item)?item.map(canonical):
      item&&typeof item==="object"?Object.fromEntries(Object.keys(item).sort().map(k=>[k,canonical(item[k])])):item;
    const digest=new Uint8Array(await window.crypto.subtle.digest("SHA-256",new TextEncoder().encode(JSON.stringify(canonical(value)))));
    return Array.from(digest,b=>b.toString(16).padStart(2,"0")).join("");
  }
  let client=null,pendingPayload=null,pendingSuccess=null,clientStorageError=false;
  let clientReady=false, clientLease=null, copiedPending=false, recoveryOnly=false, pageClosed=false;
  const clientStorage=()=>native?window.localStorage:window.sessionStorage;
  function randomClientId(){
    const bytes=new Uint8Array(16);window.crypto.getRandomValues(bytes);
    return Array.from(bytes,b=>b.toString(16).padStart(2,"0")).join("");
  }
  // Every new document gets a fresh identity for NEW mutations. A browser
  // can copy sessionStorage and delay startup until its original closes;
  // therefore even a currently unowned clean identity is never inherited.
  // Web Locks are needed only to fence recovery of a persisted pending ID:
  // an old owner may still have the exact request in RAM.
  async function acquireIdentity(id){
    if(native)return {id,release:()=>{}};
    if(!navigator.locks||typeof navigator.locks.request!=="function")
      throw uncertain("此浏览器不支持安全的标签页身份隔离。请使用支持 Web Locks 的浏览器，写入已阻止。");
    const controller=new AbortController();
    return new Promise((resolve,reject)=>{
      const timer=setTimeout(()=>controller.abort(),1000);
      navigator.locks.request("awb-request-owner:"+id,{signal:controller.signal},lock=>{
        clearTimeout(timer);
        if(!lock){resolve(null);return;}
        if(pageClosed){resolve(null);return;}
        return new Promise(release=>resolve({id,release}));
      }).catch(error=>{
        clearTimeout(timer);
        if(error?.name==="AbortError")resolve(null);
        else reject(error);
      });
    });
  }
  function useLease(lease){
    if(clientLease)clientLease.release();
    clientLease=lease;
  }
  function saveClient(next){
    if(!clientLease||clientLease.id!==next.id||pageClosed)throw uncertain("本标签页已失去请求身份，保留待确认记录并停止写入。");
    try{clientStorage().setItem(CLIENT_KEY,JSON.stringify(next));client=next;}
    catch(_){clientStorageError=true;throw uncertain("无法可靠保存请求编号，已停止写入。");}
  }
  async function newIdentity(){
    const id=randomClientId(),lease=await acquireIdentity(id);
    if(!lease)throw uncertain("无法取得独立的请求身份，写入已阻止。");
    useLease(lease);
    saveClient({id,next:1,pending:null});
    pendingPayload=null;pendingSuccess=null;copiedPending=false;recoveryOnly=false;clientReady=true;
  }
  async function initClient(){
    try{
      const raw=clientStorage().getItem(CLIENT_KEY);
      if(raw===null){await newIdentity();return;}
      const v=JSON.parse(raw);
      if(!v||!/^[0-9a-f]{32}$/.test(v.id)||!Number.isSafeInteger(v.next)||v.next<1||
        (v.pending!==null&&(!v.pending||v.pending.seq!==v.next||!Object.hasOwn(RECEIPT_ROUTES,v.pending.path)||
          !/^[0-9a-f]{32}$/.test(v.pending.instance)||!/^[0-9a-f]{64}$/.test(v.pending.digest)||
          (v.pending.collision!==undefined&&v.pending.collision!==true))))throw new Error("invalid request state");
      if(v.pending===null){await newIdentity();return;}
      // An inherited pending identity is recovery-only forever in this
      // document, regardless of whether its original owner still lives.
      // No raw request survives navigation. Never use this identity for a
      // freshly clicked mutation, even after verifying its old receipt.
      recoveryOnly=true;client=v;
      const lease=await acquireIdentity(v.id);
      if(lease){useLease(lease);clientReady=true;return;}
      copiedPending=true;
    }catch(_){clientStorageError=true;}
  }
  const clientInit=initClient();
  function blockedWrite(){return !clientReady||clientStorageError||copiedPending||recoveryOnly||!!client?.pending||pageClosed;}
  async function beginRequest(path,payload){
    if(!clientReady||clientStorageError||!clientLease||!client||recoveryOnly||client.next>=Number.MAX_SAFE_INTEGER||pageClosed)
      throw uncertain("本地请求编号不可用，写入已阻止。");
    if(client.pending)throw uncertain("上次请求尚未确认，请刷新核对回执。");
    // Local preflight before saving a pending ID: the actual host still
    // enforces its own byte bound for untrusted or external callers.
    const limit=path==="/api/team"?1536*1024:32*1024;
    if(new TextEncoder().encode(JSON.stringify(payload)).length>limit)
      throw serviceError(413,"请求内容超过本地大小上限。",true);
    const pending={seq:client.next,path,instance:snapshot.workspace_instance,digest:await payloadDigest(payload)};
    saveClient({...client,pending});pendingPayload=payload;return pending;
  }
  function clearUncommitted(){
    // Consume the local ID even though a definite business rejection did not
    // consume it in the server ledger. Any new click gets a new sequence;
    // never automatically re-send or silently repurpose an old request.
    saveClient({id:client.id,next:client.pending.seq+1,pending:null});
    pendingPayload=null;pendingSuccess=null;
  }
  async function abandonPending(message){
    if(!window.confirm(message))return false;
    await newIdentity();
    notify("已放弃旧待确认请求并取得独立身份，没有重新执行它。");
    return true;
  }
  function verifyReceipt(r){
    if(!client?.pending||!r||r.client_id!==client.id||r.request_seq!==client.pending.seq||typeof r.replayed!=="boolean"||
      (client.pending.path==="/api/goals"?(!Number.isSafeInteger(r.created_goal_id)||r.created_goal_id<1):r.created_goal_id!==null))
      throw uncertain("无法确认本地请求回执，已阻止继续写入。");
  }
  async function acceptReceipt(r,data){
    verifyReceipt(r);
    if(client.pending.collision)throw uncertain("请求身份存在旧回执冲突，请人工核对后放弃旧请求。");
    if(r.created_goal_id!==null&&!data.goals.some(g=>g.id===r.created_goal_id))throw uncertain("提交回执中的目标尚未出现在当前状态，请继续刷新核对。");
    if(recoveryOnly){await newIdentity();return;}
    saveClient({id:client.id,next:client.pending.seq+1,pending:null});pendingPayload=null;pendingSuccess=null;
  }
  function markUnexpectedReplay(receipt){
    verifyReceipt(receipt);
    if(receipt.replayed){
      saveClient({...client,pending:{...client.pending,collision:true}});
      pendingPayload=null;pendingSuccess=null;
      throw uncertain("首次提交收到旧回执，不能认定本次新操作成功。请人工核对后刷新。");
    }
  }
  function serviceError(status, message, definitiveRejection=false) {
    const err = new Error(message);
    err.status = status;
    err.definitiveRejection=definitiveRejection===true;
    return err;
  }
  function resultError(value) {
    return value && typeof value.error === "string" && Number.isInteger(value.status) &&
      value.status >= 400 && value.status <= 599 ? serviceError(value.status,value.error,value.definitive_rejection) : null;
  }
  async function nativeRequest(path, payload, token) {
    const core = window.__TAURI__?.core;
    if (!core || typeof core.invoke !== "function") throw uncertain("原生 IPC 接口未就绪，请重新打开桌面工作台。");
    let handle;
    try {
      const args = path === "/api/state" ? {} : { payload: JSON.stringify(payload),workspaceInstance:snapshot.workspace_instance,clientId:client.id,requestSeq:token.seq };
      // The Rust host validates each fixed command and its strictly typed JSON.
      const response = await Promise.race([
        Promise.resolve().then(() => core.invoke(COMMANDS[path], args)),
        new Promise((_, reject) => {
          handle = setTimeout(() => reject(uncertain("本地操作超时，可能仍在执行。请先刷新状态核对结果。")), 15000);
        })
      ]);
      const returned = resultError(response);
      if (returned) throw returned;
      return response;
    } catch (value) {
      const expected = resultError(value);
      if (expected) throw expected;
      if (value instanceof Error && (value.status || value.uncertain)) throw value;
      const message = typeof value === "string" ? value : value?.message;
      throw uncertain("原生 IPC 调用未确认" + (message ? "：" + message : "。") + " 请刷新状态核对。");
    } finally {
      if (handle !== undefined) clearTimeout(handle);
    }
  }
  async function httpRequest(path, payload, token) {
    // Browser preview talks only to the same-origin local Rust HTTP server.
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 15000);
    try {
      const options = { headers: { Accept: "application/json" }, cache: "no-store", signal: controller.signal, credentials: "same-origin" };
      if (payload !== undefined) {
        options.method = "POST";
        options.headers["Content-Type"]="application/json";
        options.headers["X-Workbench-Instance"]=snapshot.workspace_instance;
        options.headers["X-Workbench-Client"]=client.id;
        options.headers["X-Workbench-Request-Seq"]=String(token.seq);
        options.body = JSON.stringify(payload);
      }
      const response = await fetch(path, options);
      let data;
      try { data = await response.json(); }
      catch (_) { throw uncertain("服务返回了无法读取的响应（HTTP " + response.status + "）。"); }
      if (!response.ok || (data && typeof data.error === "string" && !Array.isArray(data.goals))) {
        throw serviceError(response.status,data && typeof data.error === "string" ? data.error : "请求失败（HTTP "+response.status+"）。", data?.definitive_rejection);
      }
      return data;
    } catch (err) {
      if (err.name === "AbortError") throw uncertain("请求超时。操作可能已到达本地服务，请先刷新状态再试。");
      if (err instanceof TypeError) throw uncertain("无法连接本地 Rust 服务。请检查程序是否仍在运行。");
      throw err;
    } finally { clearTimeout(timeout); }
  }
  async function request(path,payload,explicitRetry=false,onSuccess=null){
    if(!Object.hasOwn(COMMANDS,path))throw new Error("不支持的本地操作。");
    const readOnly=path==="/api/state";
    if(readOnly?payload!==undefined:!payload||typeof payload!=="object"||Array.isArray(payload))throw new Error("本地操作参数不正确。");
    if(!readOnly&&(!snapshot||!connected||instanceInvalidated||!clientReady||recoveryOnly||pageClosed))throw uncertain("当前工作区未重新确认，写入已阻止。");
    let token;
    if(!readOnly){
      if(path==="/api/goals"&&!explicitRetry)payload={...payload,expected_team_version:snapshot.team_version};
      token=explicitRetry?client?.pending:await beginRequest(path,payload);
      if(!token||token.path!==path||token.instance!==snapshot.workspace_instance||(explicitRetry&&payload!==pendingPayload))
        throw uncertain("只能重新提交当前工作区内原封不动的待确认操作。");
      if(!explicitRetry)pendingSuccess=onSuccess;
    }
    let data;
    try{data=await(native?nativeRequest(path,payload,token):httpRequest(path,payload,token));}
    catch(err){
      if(!readOnly&&token&&err.definitiveRejection===true)clearUncommitted();
      throw err;
    }
    let validated;
    try{validated=validate(data);}catch(err){throw uncertain(err.message);}
    if(snapshot&&snapshot.workspace_instance!==validated.workspace_instance){
      instanceInvalidated=true;setConnection(false);
      throw uncertain("工作区已重启或切换。请先保存草稿内容，再重新加载此页面核对新工作区。写入已阻止。");
    }
    if(!readOnly){
      if(!explicitRetry)markUnexpectedReplay(validated.mutation_receipt);
      await acceptReceipt(validated.mutation_receipt,validated);
    }
    return validated;
  }
  async function receiptLookup(){
    if(!snapshot||!client?.pending)throw uncertain("没有待确认请求。");
    const args={workspaceInstance:snapshot.workspace_instance,clientId:client.id,requestSeq:client.pending.seq};
    const controller=new AbortController();let timeout,data;
    try{
      const lookup=async()=>{
        if(native){
          const core=window.__TAURI__?.core;
          if(!core||typeof core.invoke!=="function")throw uncertain("原生回执接口未就绪。");
          const result=await core.invoke("mutation_receipt",args),expected=resultError(result);
          if(expected)throw expected;return result;
        }
        const path="/api/mutation-receipt?client_id="+encodeURIComponent(client.id)+"&request_seq="+client.pending.seq;
        const response=await fetch(path,{headers:{Accept:"application/json","X-Workbench-Instance":snapshot.workspace_instance},
          cache:"no-store",credentials:"same-origin",signal:controller.signal});
        const result=await response.json();
        if(!response.ok)throw serviceError(response.status,result?.error||"查询回执失败。",result?.definitive_rejection);return result;
      };
      data=await Promise.race([lookup(),new Promise((_,reject)=>{timeout=setTimeout(()=>{controller.abort();reject(uncertain("查询回执超时，请刷新核对。"));},15000);})]);
    }catch(v){throw resultError(v)||(v instanceof Error?v:uncertain("无法查询待确认请求的回执。"));}
    finally{if(timeout!==undefined)clearTimeout(timeout);}
    if(!data||!["applied","unknown","expired"].includes(data.status))throw uncertain("回执查询格式不正确。");
    return data;
  }
  async function reconcilePending(silent){
    if(copiedPending){
      if(!silent&&await abandonPending("另一个标签页仍持有这个未确认请求。请先在原标签页核对，不会从此页重发。确认将此页改为独立客户端？"))return true;
      notify("另一个标签页持有待确认请求。本页仅供查看；点击刷新可在核对后取得独立身份。",true);return true;
    }
    if(!client?.pending)return false;
    const r=await receiptLookup();
    if(client.pending.collision){
      if(!silent&&await abandonPending("首次提交意外收到旧回执。请先核对工作区，不能将旧成果视为新操作。确认放弃这个冲突请求并取得新的身份？"))return true;
      notify("旧回执身份冲突，不能自动认定成功。请核对后点击刷新。",true);return true;
    }
    if(r.status==="applied"){
      if(r.route!==RECEIPT_ROUTES[client.pending.path]||r.request_sha256!==client.pending.digest){
        if(!silent&&await abandonPending("回执与原请求内容不符。请先核对工作区。确认放弃此冲突请求并取得独立客户端编号？"))return true;
        notify("回执与原请求内容不符。不会自动重试；请核对后点击刷新。",true);return true;
      }
      verifyReceipt(r.receipt);const completed=pendingSuccess;
      const data=await request("/api/state"),goalId=r.receipt.created_goal_id;
      await acceptReceipt(r.receipt,data);
      const preferred=completed?completed({...data,mutation_receipt:r.receipt}):goalId;
      accept(data,preferred??selected);notify("上次请求已提交；回执已核对，没有重复执行。");return true;
    }
    if(!silent&&r.status==="unknown"&&!recoveryOnly&&pendingPayload&&client.pending.instance===snapshot.workspace_instance){
      if(window.confirm("还未查到提交回执。是否使用相同请求编号和原参数重试？不会重复执行已提交操作。")){
        const completed=pendingSuccess,data=await request(client.pending.path,pendingPayload,true);
        accept(data,(completed?completed(data):data.mutation_receipt?.created_goal_id)??selected);
        notify("同一请求回执已确认。");return true;
      }
    }
    if(!silent&&await abandonPending("无法完整核验旧请求，或你未选择原号重试。请先核对本工作区是否已有对应成果。确认放弃旧请求并创建新客户端编号？"))return true;
    notify(r.status==="expired"?"旧回执已超出保留窗口，不会重新执行。请手动核对。":"尚未确认上次请求；其他写入暂时停止，点击刷新核对回执。",true);
    return true;
  }

  function validate(data) {
    if(!data||typeof data.workspace_instance!=="string"||!/^[0-9a-f]{32}$/.test(data.workspace_instance)||
      !Number.isInteger(data.team_version)||data.team_version<0||data.team_version>0xffffffff||
      !["goals","team","events","approvals"].every(k=>Array.isArray(data[k]))){
      throw new Error("本地服务返回的状态格式不兼容。");
    }
    const validId = x => typeof x === "number" && Number.isFinite(x) || typeof x === "string" && x !== "";
    for (const g of data.goals) {
      if (!g || !validId(g.id) || typeof g.title !== "string" || !Array.isArray(g.jobs)) {
        throw new Error("目标状态格式不兼容。");
      }
      for (const j of g.jobs) {
        if (!j || !validId(j.id) || typeof j.title !== "string" || !Array.isArray(j.depends) || !j.depends.every(validId)) {
          throw new Error("任务依赖格式不兼容。");
        }
      }
      if(g.execution!==undefined&&g.execution!==null){
        const e=g.execution;
        if(!e||!Number.isSafeInteger(e.lastCommandId)||e.lastCommandId<0||typeof e.started!=="boolean"||
          typeof e.paused!=="boolean"||!Number.isInteger(e.capacity)||e.capacity<1||e.capacity>8||
          !Array.isArray(e.jobs)||e.jobs.some(j=>!j||!validId(j.id)||typeof j.title!=="string"||
          !Array.isArray(j.depends)||!j.depends.every(validId)||!Number.isInteger(j.attempt)||j.attempt<0||
          !["queued","running","done","stopped","failed"].includes(j.state)))throw new Error("分步执行状态格式不兼容。");
      }
    }
    if (data.approvals.some(a => !a || !validId(a.id) || typeof a.title !== "string") ||
        data.team.some(m => !m || typeof m.name !== "string") ||
        data.events.some(e => !e || typeof e.message !== "string")) {
      throw new Error("团队、审批或事件记录格式不兼容。");
    }
    if (data.team_config && (!Array.isArray(data.team_config.members) || data.team_config.members.some(m => !m || typeof m.name !== "string"))) {
      throw new Error("团队配置格式不兼容。");
    }
    if (data.schedule && (!Number.isInteger(data.schedule.version) || !Array.isArray(data.schedule.items) ||
        !Array.isArray(data.schedule.history) || data.schedule.items.some(m => !m || !validId(m.id) || !Array.isArray(m.depends) || typeof m.name !== "string"))) {
      throw new Error("项目计划格式不兼容。");
    }
    return data;
  }

  function current() {
    return snapshot && snapshot.goals.find(g => idKey(g.id) === selected);
  }
  function setConnection(ok) {
    connected = ok;
    const n = $("connection");
    n.className = "connection " + (ok ? "connected" : "offline");
    n.textContent = ok ? (native ? "本地桌面已连接" : "本地服务已连接") : "连接中断";
  }
  function notify(message, error = false) {
    const n = $("notice");
    n.textContent = message || "";
    n.className = "notice" + (error ? " error" : "");
    n.hidden = !message;
    n.setAttribute("role", error ? "alert" : "status");
  }
  function lockControls() {
    $("refresh").disabled = busy;
    $("create-goal").disabled = busy || !connected || blockedWrite() || ($("goal-mode").value === "group" && !$("goal-group").value);
    document.querySelectorAll("[data-mutate]").forEach(el => {
      el.disabled = busy || !connected || blockedWrite() || el.dataset.fixedDisabled === "true";
    });
    $("edit-team").disabled = busy || !connected || blockedWrite() || !getTeam();
    $("save-team").disabled = busy || !connected || blockedWrite() || !teamDraft || teamConflict();
    $("add-milestone").disabled = busy || !connected || blockedWrite() || !getSchedule() || !!milestoneDraft;
    $("save-milestone").disabled = busy || !connected || blockedWrite() || !milestoneDraft || milestoneConflict();
    ["team-form", "milestone-form", "goal-form"].forEach(id => {
      $(id).querySelectorAll("input,select,textarea,button:not([data-mutate])").forEach(el => {
        if (el.id !== "create-goal") el.disabled = writing || blockedWrite() || el.dataset.fixedDisabled === "true";
      });
    });
  }
  function setBusy(value) { busy = value; lockControls(); }
  function accept(data, preferred = null) {
    snapshot = data;
    if (preferred !== null && data.goals.some(g => idKey(g.id) === idKey(preferred))) {
      selected = idKey(preferred);
    }
    if (!current()) selected = data.goals.length ? idKey(data.goals[data.goals.length - 1].id) : null;
    setConnection(true);
    render();
  }
  async function refresh(silent = false) {
    if (busy) return;
    if(instanceInvalidated){
      if(!silent&&window.confirm("服务实例已更换。重新加载将丢弃未保存的表单草稿，并读取新工作区。确认重新加载？"))window.location.reload();
      return;
    }
    setBusy(true);
    try {
      await clientInit;
      accept(await request("/api/state"));
      if(clientStorageError){notify("本地请求编号存储不可用，写入已阻止。",true);return;}
      if(await reconcilePending(silent))return;

      if (!silent) notify("已刷新工作台状态。");
      else if (connectionFailed) notify("本地连接已恢复，请核对当前操作状态。");
      connectionFailed = false;
    } catch (err) {
      connectionFailed = true;
      setConnection(false);
      notify((snapshot ? "当前显示上一次读取的状态。": "") + err.message, true);
      render();
    } finally { setBusy(false); }
  }
  async function mutate(path, payload, success, after) {
    if (busy || !connected || blockedWrite()) return;
    writing = true;
    setBusy(true);
    try {
      const previous = snapshot;
      const completed=after?data=>after(data,previous):null;
      const data=await request(path,payload,false,completed);
      const preferred=completed?completed(data):selected;
      accept(data, preferred);
      notify(success);
    } catch (err) {
      if(!err.definitiveRejection){connectionFailed=true;setConnection(false);}
      notify(err.message+(err.definitiveRejection?" 此操作未提交，可核对状态后选择其他操作。":" 可刷新核对服务端状态。"),true);
    } finally { writing = false; setBusy(false); }
  }
  function action(label, cls, handler, disabled = false) {
    const n = dom("button", "btn " + (cls || ""), label);
    n.type = "button";
    n.dataset.mutate = "true";
    if (disabled) n.dataset.fixedDisabled = "true";
    n.disabled = busy || !connected || blockedWrite() || disabled;
    n.addEventListener("click", handler);
    return n;
  }

  const executionFor=goal=>goal?.execution??null;
  const jobsFor=goal=>executionFor(goal)?.jobs??list(goal?.jobs);
  const executionVersion=goal=>executionFor(goal)?.lastCommandId??0;
  const allJobsDone=goal=>jobsFor(goal).length>0&&jobsFor(goal).every(j=>isDone(j.state));
  function executionCapacity(goal){return executionFor(goal)?.capacity??goal?.team_snapshot?.parallelism??2;}
  function readyJobs(goal){
    const jobs=jobsFor(goal),byId=new Map(jobs.map(j=>[idKey(j.id),j]));
    return jobs.filter(j=>j.state==="queued"&&j.depends.every(id=>byId.has(idKey(id))&&isDone(byId.get(idKey(id)).state)));
  }
  function claimSlots(goal){
    const local=executionCapacity(goal)-jobsFor(goal).filter(j=>isRunning(j.state)).length;
    const globalLimit=snapshot?.team_config?.parallelism??2;
    const globalRunning=list(snapshot?.goals).flatMap(jobsFor).filter(j=>isRunning(j.state)).length;
    return Math.max(0,Math.min(local,globalLimit-globalRunning));
  }
  function canExecute(goal,command,jobId){
    if(!goal||executionVersion(goal)>=Number.MAX_SAFE_INTEGER)return false;
    const e=executionFor(goal),jobs=jobsFor(goal);
    if(command==="start")return !e&&goal.status==="queued"&&jobs.length>0&&jobs.every(j=>j.state==="queued");
    if(!e||!e.started||allJobsDone(goal))return false;
    switch(command){
      case "claim":return !e.paused&&readyJobs(goal).length>0&&claimSlots(goal)>0;
      case "pause":return !e.paused;
      case "resume":return e.paused;
      case "finish":case "stop":case "retry":{
        const j=jobs.find(row=>idKey(row.id)===idKey(jobId));if(!j)return false;
        if(command==="finish")return j.state==="running"&&Number.isInteger(j.attempt)&&j.attempt>0;
        if(command==="stop")return j.state==="queued"||j.state==="running";
        return ["stopped","failed"].includes(j.state)&&j.attempt<0xffffffff;
      }
      default:return false;
    }
  }
  async function executionCommand(goal,command,jobId){
    if(busy||!connected||blockedWrite()||!canExecute(goal,command,jobId))return;
    writing=true;setBusy(true);const observedVersion=executionVersion(goal);
    const observedClaims=Math.min(readyJobs(goal).length,claimSlots(goal));
    const observedJob=jobsFor(goal).find(j=>idKey(j.id)===idKey(jobId));
    let gotFreshState=false;
    try{
      const fresh=await request("/api/state");gotFreshState=true;
      const latest=fresh.goals.find(g=>idKey(g.id)===idKey(goal.id));
      const latestJob=jobsFor(latest).find(j=>idKey(j.id)===idKey(jobId));accept(fresh,selected);
      if(!latest||executionVersion(latest)!==observedVersion||!!executionFor(latest)!==!!executionFor(goal)||latest.status!==goal.status||
        (observedJob&&(!latestJob||latestJob.state!==observedJob.state||latestJob.attempt!==observedJob.attempt))||
        (command==="claim"&&observedClaims!==Math.min(readyJobs(latest).length,claimSlots(latest)))||!canExecute(latest,command,jobId)){
        notify("执行状态已经变化。已刷新当前状态，请核对后重新选择操作。",true);return;
      }
      const payload={goal_id:latest.id,command_id:observedVersion+1,action:command};
      if(["finish","stop","retry"].includes(command))payload.job_id=latestJob.id;
      if(command==="finish")payload.attempt=latestJob.attempt;
      const data=await request("/api/execution",payload);
      accept(data,selected);
      const committed=executionFor(data.goals.find(g=>idKey(g.id)===idKey(latest.id)))?.events?.find(e=>e.id===payload.command_id);
      if(command==="claim"&&committed?.kind?.kind==="claimed"&&Array.isArray(committed.kind.leases)){
        notify("本次实际领取 "+committed.kind.leases.length+" 项任务，已同步持久状态。");
      }else notify("本地分步执行状态已同步。");
    }catch(err){
      if(!gotFreshState||!err.definitiveRejection){connectionFailed=true;setConnection(false);}
      notify(err.message+(err.definitiveRejection?" 此指令未提交，可核对后选择其他操作。":" 未自动重试任何指令；请刷新核对执行状态。"),true);
    }finally{writing=false;setBusy(false);}
  }
  function executionAction(goal,command,label,cls,jobId){
    const b=action(label,cls,()=>executionCommand(goal,command,jobId),!canExecute(goal,command,jobId));
    b.dataset.executionAction=command;b.dataset.executionGoalId=String(goal.id);
    if(jobId!==undefined){b.dataset.executionJobId=String(jobId);const j=jobsFor(goal).find(j=>idKey(j.id)===idKey(jobId));b.setAttribute("aria-label",label+"：任务 #"+jobId+(j?" · "+j.title:""));}
    return b;
  }
  function displayExecution(goal){
    const e=executionFor(goal),panel=dom("section","execution-panel");
    panel.dataset.executionGoalId=String(goal.id);panel.dataset.commandId=String(executionVersion(goal));
    panel.dataset.executionStatus=e?(allJobsDone(goal)?"done":e.paused?"paused":goal.status):"not_started";
    add(panel,add(dom("div","execution-heading"),dom("h3","","分步执行"),dom("span","badge neutral","仅本地合成")));
    if(!e){
      add(panel,dom("p","muted",allJobsDone(goal)?"此目标已一键完成，不能再重复执行。":"逐步领取就绪任务并手动确认合成完成。保存执行进度，不调用任何模型或外部工具。"),
        add(dom("div","actions"),executionAction(goal,"start","开始分步执行","")));
      return panel;
    }
    const jobs=jobsFor(goal),running=jobs.filter(j=>isRunning(j.state)).length,ready=readyJobs(goal).length,slots=claimSlots(goal);
    add(panel,add(dom("div","execution-meta"),badge(allJobsDone(goal)?"done":e.paused?"paused":goal.status),
      dom("span","","本目标运行中 "+running+" / "+executionCapacity(goal)),dom("span","","就绪 "+ready),dom("span","","已记录指令 #"+e.lastCommandId)));
    add(panel,dom("p","muted",allJobsDone(goal)?"全部合成任务已完成，可在审批中心验收。":
      e.paused?"已暂停领取新任务。运行中的合成任务仍可完成或停止；也可以重试已停止的任务。":"领取下一批就绪任务后，分别在任务卡中完成合成执行；不会自动调用模型。"));
    if(!allJobsDone(goal)){
      add(panel,add(dom("div","actions"),executionAction(goal,"claim","领取就绪任务（当前预计 "+(e.paused?0:Math.min(ready,slots))+"）","primary"),
        e.paused?executionAction(goal,"resume","恢复领取",""):executionAction(goal,"pause","暂停领取","")));
      if(!e.paused&&!running&&!ready)add(panel,dom("p","execution-hint","当前没有可领取任务。检查失败、停止或未满足的依赖；按需重试任务。"));
      if(!e.paused&&ready>0&&slots<=0)add(panel,dom("p","execution-hint","并发容量已用完。等待其他合成任务完成或停止后再领取。"));
    }
    return panel;
  }
  function displayMetrics() {
    const goals = snapshot ? snapshot.goals : [];
    const jobs=goals.flatMap(jobsFor);
    const pending = snapshot ? snapshot.approvals.filter(a => needsDecision(a.status)).length : 0;
    const metrics = [
      ["目标", goals.length, "工作项总数"],
      ["执行中任务", jobs.filter(j => isRunning(j.state)).length, "全部目标"],
      ["已完成任务", jobs.filter(j => isDone(j.state)).length, "全部目标"],
      ["待审批", pending, "等待人工决定"]
    ];
    replace($("metrics"), ...metrics.map(([label, number, caption]) =>
      add(dom("article", "metric"), dom("span", "label", label), dom("strong", "number", snapshot ? number : "—"), dom("span", "caption", caption))));
  }
  function displayGoals() {
    const rows = snapshot ? snapshot.goals : [];
    $("goal-count").textContent = snapshot ? rows.length : "—";
    if (!rows.length) { replace($("goal-list"), dom("p", "muted", snapshot ? "暂无目标" : "等待读取本地状态")); return; }
    const nodes = rows.map(g => {
      const n = add(dom("button", "goal-button"), dom("strong", "", g.title), badge(g.status));
      n.type = "button";
      n.dataset.goalId = idKey(g.id);
      if (selected === idKey(g.id)) n.setAttribute("aria-current", "true");
      n.addEventListener("click", () => {
        if (selected === idKey(g.id)) return;
        selected = idKey(g.id);
        render();
        const target = Array.from($("goal-list").querySelectorAll("button")).find(b => b.dataset.goalId === selected);
        if (target) target.focus();
      });
      return n;
    });
    replace($("goal-list"), ...nodes);
  }
  function displayGoal(goal) {
    const section = $("goal-summary");
    if (!goal) {
      replace(section, dom("p", "eyebrow", "CURRENT GOAL"), dom("h2", "", "今天想让团队完成什么？"),
        dom("p", "muted", snapshot ? "从左侧或上方新建目标，然后开始本地演示协作。" : "等待连接本地服务；连接后可新建目标。"));
      return;
    }
    const jobs=jobsFor(goal);
    const done = jobs.filter(j => isDone(j.state)).length;
    const count = jobs.length;
    const running = isRunning(goal.status);
    const progress = dom("progress", "progress");
    progress.value = done; progress.max = count || 1;
    progress.setAttribute("aria-label", "当前目标任务完成进度");
    const terminal = isDone(goal.status);
    const runnable=!executionFor(goal)&&String(goal.status).toLowerCase()==="queued";
    const run = action(executionFor(goal)?"已启用分步执行":running ? "演示执行中" : terminal ? "演示已完成" : runnable ? "开始本地演示" : "当前不可运行", "primary", () => {
      mutate("/api/demo/run", { goal_id: goal.id }, "演示运行已提交。");
    }, !runnable);
    const approval = snapshot.approvals.find(a => a.goal_id !== undefined && idKey(a.goal_id) === selected);
    const reviewInfo = approval ? add(dom("p", "muted"), dom("span", "", "验收状态："), badge(approval.status)) : null;
    const mode = goal.dispatch_mode ?? goal.dispatchMode ?? goal.mode;
    const captured = goal.team_snapshot ?? goal.teamSnapshot;
    const dispatch = mode ? dom("p", "muted", "派工方式：" + ({ leader: "负责人本地规则派工", all: "全队执行", group: "指定小组 · " + (goal.group || "—") }[mode] || String(mode))) : null;
    const teamInfo = captured ? dom("p", "muted", "保存的团队：" + (captured.name || "—") + " · " + list(captured.members).length + " 人 · 并发 " + (captured.parallelism ?? "—") + " · 负责人 " + (captured.lead || "—")) : null;
    replace(section, dom("p", "eyebrow", "CURRENT GOAL"),
      add(dom("div", "heading"), dom("h2", "current-title", goal.title), badge(goal.status)),
      dom("p", "muted", "目标 #" + goal.id + " · 本地固定模板，不调用真实模型"),
      add(dom("div", "progress-line"), dom("span", "", "已完成任务"), dom("strong", "", done + " / " + count)),
      progress, dispatch, teamInfo, reviewInfo, add(dom("div", "actions"), run), displayExecution(goal));
  }

  // Kahn-style layering. Cyclic or missing dependencies remain visible as unresolved
  // rather than presenting a misleading execution order.
  function arrange(jobs) {
    const all = new Map(jobs.map(j => [idKey(j.id), j]));
    const left = jobs.slice(), placed = new Set(), layers = [];
    while (left.length) {
      const layer = left.filter(j => j.depends.every(d => all.has(idKey(d)) && placed.has(idKey(d))));
      if (!layer.length) break;
      layers.push(layer);
      const keys = new Set(layer.map(j => idKey(j.id)));
      for (let i = left.length - 1; i >= 0; i--) if (keys.has(idKey(left[i].id))) left.splice(i, 1);
      keys.forEach(k => placed.add(k));
    }
    return { layers, unresolved: left };
  }
  function taskCard(j, goal) {
    const [_, tone] = stateLabel(j.state);
    const card = dom("article", "job " + tone);
    const dep = j.depends.length ? j.depends.map(id => "#" + id).join("、") : "无";
    add(card, add(dom("div", "job-top"), dom("span", "job-id", "任务 #" + j.id + (j.step ? " · " + (Object.hasOwn(STEPS, j.step) ? STEPS[j.step] : j.step) : "")), badge(j.state)),
      dom("h3", "", j.title), add(dom("p", "dependency"), dom("strong", "", "依赖："), dom("span", "", dep)));
    if (j.owner) add(card, dom("p", "dependency", "成员：" + j.owner));
    if (Number.isInteger(j.attempt)) add(card, dom("p", "dependency", "执行次数：" + j.attempt));
    if (j.error) add(card, dom("p", "error-text", j.error));
    if(executionFor(goal)&&!allJobsDone(goal)){
      const operations=[];
      if(j.state==="running")operations.push(executionAction(goal,"finish","完成演示任务","primary",j.id));
      if(["queued","running"].includes(j.state))operations.push(executionAction(goal,"stop","停止任务","danger",j.id));
      if(["stopped","failed"].includes(j.state))operations.push(executionAction(goal,"retry","重试任务","",j.id));
      if(operations.length)add(card,add(dom("div","actions execution-job-actions"),...operations));
    }
    if (j.output) {
      const details = add(dom("details"), dom("summary", "", "查看任务产出"), dom("pre", "", j.output));
      const key = idKey(goal.id) + ":" + idKey(j.id);
      details.open = openJobs.has(key);
      details.addEventListener("toggle", () => {
        if (!details.isConnected) return;
        if (details.open) openJobs.add(key); else openJobs.delete(key);
      });
      add(card, details);
    }
    return card;
  }
  function displayWorkflow(goal) {
    const jobs=jobsFor(goal);
    $("job-count").textContent = jobs.length + " 项任务";
    if (!jobs.length) { replace($("workflow-body"), blank(goal ? "暂无任务。启动本地演示后查看自动派工。" : "选择目标后查看任务与依赖。")); return; }
    const { layers, unresolved } = arrange(jobs);
    const lane = (title, rows) => add(dom("section", "stage"), dom("div", "stage-label", title),
      add(dom("div", "stage-jobs"), ...rows.map(j => taskCard(j, goal))));
    const stages = add(dom("div", "stages"), ...layers.map((layer,i) => lane("阶段 " + (i + 1), layer)));
    if (unresolved.length) add(stages, lane("未解析依赖", unresolved));
    replace($("workflow-body"), dom("p", "muted dag-intro", "按依赖层级排列任务，每张任务卡标出前置任务编号。"), stages,
      unresolved.length ? dom("p", "dag-warning", "部分任务存在缺失、循环或未解析依赖。暂不将它们归入执行顺序。") : null);
  }
  const getTeam = () => snapshot && snapshot.team_config;
  const getSchedule = () => snapshot && snapshot.schedule;
  const copyMember = m => ({
    name: String(m.name ?? ""), role: String(m.role ?? ""), prompt: String(m.prompt ?? ""),
    provider: "demo", model: "", readBrief: false, reviewer: String(m.reviewer ?? ""), group: String(m.group ?? "")
  });
  function copyTeam(c) {
    return { name: String(c.name ?? ""), lead: String(c.lead ?? ""), members: list(c.members).map(copyMember), parallelism: Number(c.parallelism ?? 2) };
  }
  const teamSignature = t => JSON.stringify(copyTeam(t));
  const teamVersion = () => Number.isInteger(snapshot?.team_version) ? snapshot.team_version : null;
  const teamConflict = () => !!teamDraft && (!getTeam() || teamSignature(getTeam()) !== teamBase ||
    (teamBaseVersion !== null && teamVersion() !== teamBaseVersion));
  const milestoneConflict = () => !!milestoneDraft && (!getSchedule() || getSchedule().version !== milestoneDraft.version);

  function option(value, label) {
    const n = dom("option", "", label);
    n.value = String(value);
    return n;
  }
  function fillSelect(select, choices, value) {
    replace(select, ...choices.map(([v, label]) => option(v, label)));
    select.value = String(value ?? "");
    if (select.value === "" && choices.length && !choices.some(([v]) => String(v) === "")) {
      select.value = String(choices[0][0]);
    }
  }
  function groupControls() {
    const members = list(getTeam()?.members);
    const groups = Array.from(new Set(members.map(m => m.group).filter(g => typeof g === "string" && g.trim())));
    const group = $("goal-group"), previous = group.value;
    const key = JSON.stringify(groups);
    if (key !== group.dataset.groups) {
      group.dataset.groups = key;
      fillSelect(group, [["", groups.length ? "请选择小组" : "尚无已保存小组"], ...groups.map(g => [g,g])], previous);
    }
    const show = $("goal-mode").value === "group";
    $("goal-group-label").hidden = !show;
    group.hidden = !show;
    group.required = show;
  }
  function editableField(label, value, max, onInput, textarea = false) {
    const input = dom(textarea ? "textarea" : "input");
    if (textarea) input.rows = 3;
    else { input.type = "text"; input.autocomplete = "off"; }
    input.maxLength = max; input.value = value;
    input.addEventListener("input", () => onInput(input.value));
    return { input, field: add(dom("label", textarea ? "span-all" : ""), dom("span","",label), input) };
  }
  function teamWarning() {
    const note = $("team-form-note");
    note.textContent = teamConflict() ? "另一窗口已更改团队。草稿仍保留；请确认后重新读取已保存配置，避免覆盖。" : "每队最多 64 人，成员名不能重复、含空格或 @；复核者不能为本人。";
    note.classList.toggle("conflict", teamConflict());
  }
  function refreshTeamChoices() {
    if (!teamDraft) return;
    const members = teamDraft.members.map(m => m.name.trim()).filter(Boolean);
    const names = Array.from(new Set(members));
    const lead = $("team-lead");
    const leadOptions = names.map(n => [n,n]);
    if (teamDraft.lead && !names.includes(teamDraft.lead)) leadOptions.unshift([teamDraft.lead, teamDraft.lead + "（名称不匹配）"]);
    fillSelect(lead, [["","请选择负责人"], ...leadOptions], teamDraft.lead);
    $("member-editor-list").querySelectorAll("[data-reviewer-index]").forEach(select => {
      const index = Number(select.dataset.reviewerIndex), m = teamDraft.members[index];
      const choices = names.filter(n => n !== m.name).map(n => [n,n]);
      if (m.reviewer && !choices.some(([n]) => n === m.reviewer)) choices.unshift([m.reviewer, m.reviewer + "（不可用，请调整）"]);
      fillSelect(select, [["","不指定复核者"], ...choices], m.reviewer);
    });
    $("member-draft-count").textContent = teamDraft.members.length + " / 64";
    $("add-member").dataset.fixedDisabled = String(teamDraft.members.length >= 64);
    teamWarning();
  }
  function renderTeamMembers() {
    if (!teamDraft) return;
    replace($("member-editor-list"), ...teamDraft.members.map((m,i) => {
      const card = dom("article", "edit-member");
      const remove = dom("button","btn compact danger","移除此成员");
      remove.type = "button"; remove.dataset.fixedDisabled = String(teamDraft.members.length <= 1);
      remove.addEventListener("click", () => {
        if (teamDraft.members.length <= 1 || writing) return;
        const name = m.name;
        teamDraft.members.splice(i,1);
        if (!teamDraft.members.some(x => x.name === name)) {
          if (teamDraft.lead === name) teamDraft.lead = teamDraft.members[0].name;
          teamDraft.members.forEach(x => { if (x.reviewer === name) x.reviewer = ""; });
        }
        renderTeamMembers();
      });
      const name = editableField("名称", m.name, 20, v => { m.name = v; });
      name.input.required = true;
      let originalName = m.name;
      name.input.addEventListener("change", () => {
        if (originalName && originalName !== m.name && !teamDraft.members.some(x => x !== m && x.name === originalName)) {
          if (teamDraft.lead === originalName) teamDraft.lead = m.name;
          teamDraft.members.forEach(x => { if (x.reviewer === originalName) x.reviewer = m.name; });
        }
        originalName = m.name;
        refreshTeamChoices();
      });
      const role = editableField("职责（选填）", m.role, 100, v => { m.role = v; });
      const group = editableField("小组（选填）", m.group, 24, v => { m.group = v; });
      const prompt = editableField("提示词（选填）", m.prompt, 3000, v => { m.prompt = v; }, true);
      const reviewer = dom("select");
      reviewer.dataset.reviewerIndex = i;
      reviewer.setAttribute("aria-label", "复核者");
      reviewer.addEventListener("change", () => { m.reviewer = reviewer.value; });
      add(card, add(dom("div","edit-member-heading"), dom("h3","","成员 " + (i+1)), remove),
        add(dom("div","fields member-fields"), name.field, role.field, group.field,
          add(dom("label"),dom("span","","复核者"), reviewer), prompt.field),
        dom("p","muted","模型调用：本地 Demo · 不读取资料"));
      return card;
    }));
    refreshTeamChoices(); lockControls();
  }
  function loadTeamDraft() {
    const c = getTeam();
    if (!c) return;
    teamDraft = copyTeam(c);
    teamBase = teamSignature(c);
    teamBaseVersion = teamVersion();
    $("team-name").value = teamDraft.name;
    $("team-parallelism").value = String(teamDraft.parallelism);
    renderTeamMembers();
  }
  function showTeamEditor() {
    if (!teamDraft) loadTeamDraft();
    if (!teamDraft) return;
    $("team-editor").hidden = false;
    $("team-editor-title").focus();
    teamWarning();
  }
  function teamPayload() {
    if (!teamDraft) throw new Error("请先读取团队配置。");
    const value = copyTeam(teamDraft);
    value.name = value.name.trim();
    if (!value.name || value.name.length > 40 || !Number.isInteger(value.parallelism) || value.parallelism < 1 || value.parallelism > 8) throw new Error("请填写团队名称与 1–8 的并发数。");
    if (value.members.length < 1 || value.members.length > 64) throw new Error("每队需要 1–64 名成员。");
    const names = new Set(), folded = new Set();
    for (const m of value.members) {
      if (!m.name || m.name.length > 20 || /[\s@\u0000-\u001f\u007f]/u.test(m.name)) throw new Error("成员名称长度 1–20，不得包含空格、@ 或控制字符。");
      if (folded.has(m.name.toUpperCase())) throw new Error("成员名称不能重复：" + m.name);
      folded.add(m.name.toUpperCase()); names.add(m.name);
      m.group = m.group.trim();
    }
    if (!names.has(value.lead)) throw new Error("请从已填写成员中选择负责人。");
    for (const m of value.members) {
      if (m.reviewer && (m.reviewer === m.name || !names.has(m.reviewer))) throw new Error("请调整 " + m.name + " 的复核者。");
    }
    return value;
  }

  function displayTeam() {
    const cfg = getTeam();
    const rows = cfg ? cfg.members : snapshot ? snapshot.team : [];
    $("team-count").textContent = snapshot ? rows.length : "—";
    $("team-summary").textContent = cfg ? cfg.name + " · 负责人 " + cfg.lead + " · 并发 " + cfg.parallelism : "";
    if (!rows.length) { replace($("team-list"), blank(snapshot ? "当前没有成员。" : "等待读取团队状态。")); return; }
    replace($("team-list"), ...rows.map(member => {
      const provider = String(member.provider || "未配置");
      return add(dom("article", "member"), dom("div", "avatar", Array.from(member.name)[0] || "·"),
        add(dom("div", "member-copy"), dom("h3", "", member.name), dom("p", "", member.role || "未设置职责"),
          member.group ? dom("p", "", "小组：" + member.group) : null,
          member.reviewer ? dom("p", "", "复核：" + member.reviewer) : null,
          dom("span", "badge neutral", provider.toLowerCase() === "demo" ? "本地演示" : provider)));
    }));
  }

  function openMilestone(item = null) {
    if (milestoneDraft || writing || !getSchedule()) return;
    milestoneDraft = { id: item?.id ?? 0, version: getSchedule().version };
    $("milestone-editor-title").textContent = item ? "编辑里程碑 #" + item.id : "新建里程碑";
    $("ms-name").value = item?.name ?? "";
    $("ms-owner").value = item?.owner ?? "";
    $("ms-due").value = item?.due ?? "";
    $("ms-state").value = item?.state ?? "todo";
    $("ms-evidence").value = item?.evidence ?? "";
    $("ms-blocker").value = item?.blocker ?? "";
    fillSelect($("ms-goal"), [["","无关联目标"], ...snapshot.goals.map(g => [String(g.id), "#" + g.id + " " + g.title])], item?.goalId ?? "");
    const included = new Set(list(item?.depends).map(String));
    const available = getSchedule().items.filter(m => m.id !== item?.id);
    replace($("ms-deps"), ...available.map(m => {
      const cb = dom("input"); cb.type = "checkbox"; cb.value = String(m.id); cb.checked = included.has(String(m.id));
      return add(dom("label","dependency-choice"), cb, dom("span","", "#" + m.id + " " + m.name));
    }));
    if (!available.length) replace($("ms-deps"), dom("p","muted","没有其他里程碑。"));
    $("milestone-editor").hidden = false;
    displayMilestones(); milestoneWarning(); lockControls();
    $("milestone-editor-title").focus();
  }
  function closeMilestone() {
    milestoneDraft = null;
    $("milestone-editor").hidden = true;
    displayMilestones(); lockControls();
  }
  function milestoneWarning() {
    const note = $("milestone-form-note");
    const conflict = milestoneConflict();
    note.textContent = conflict ? "计划版本已改变。草稿仍保留，请核对最新计划；关闭并重新编辑可基于最新版本提交。" :
      "完成时需要具体验收依据；阻塞时需要原因。系统检查依赖环和前置事项，并记录改期影响。";
    note.classList.toggle("conflict",conflict);
  }
  function milestonePayload() {
    if (!milestoneDraft || milestoneConflict()) throw new Error("计划版本已改变，请核对后重新编辑。");
    const value = id => $(id).value.trim();
    const state = value("ms-state"), name = value("ms-name"), evidence = value("ms-evidence"), blocker = value("ms-blocker");
    if (!name) throw new Error("请填写里程碑名称。");
    if (state === "done" && ["","待确认","无","-"].includes(evidence)) throw new Error("完成时请填写具体验收依据。");
    if (state === "blocked" && !blocker) throw new Error("请填写阻塞原因。");
    return { expected_version: milestoneDraft.version, action:"upsert", item: {
      id:milestoneDraft.id, name, owner:value("ms-owner"), due:value("ms-due"), state, evidence, blocker,
      depends:Array.from($("ms-deps").querySelectorAll("input:checked"), cb => Number(cb.value)),
      goalId:value("ms-goal"), sourceJob:0, sourceRow:0, recheck:false
    }};
  }
  function displayMilestones() {
    const s = getSchedule();
    if (!s) {
      $("schedule-summary").textContent = "当前服务尚未提供项目计划。";
      replace($("milestone-list"), blank("无法读取计划。")); replace($("schedule-history-list"));
      return;
    }
    $("schedule-summary").textContent = s.items.length + " 项 · " + s.items.filter(m=>m.state==="done").length + " 已完成 · 版本 " + s.version;
    const byId = new Map(s.items.map(m => [String(m.id),m.name]));
    replace($("milestone-list"), ...s.items.map(m => {
      const edit = action("编辑", "", () => openMilestone(m), !!milestoneDraft || !!m.sourceJob);
      const remove = action("移除", "danger", () => {
        if (!window.confirm("移除里程碑「" + m.name + "」？")) return;
        mutate("/api/milestones",{ expected_version:s.version, action:"remove", id:m.id },"里程碑已移除。");
      }, !!milestoneDraft);
      const details = [
        "负责人：" + (m.owner || "未指定"),
        "截止：" + (m.due || "未指定"),
        "前置：" + (list(m.depends).map(id => "#" + id + " " + (byId.get(String(id)) || "未知")).join("；") || "无"),
        m.goalId ? "关联目标 #" + m.goalId : ""
      ].filter(Boolean);
      return add(dom("article","milestone"),
        add(dom("div","milestone-heading"),dom("h3","","#" + m.id + " " + m.name),
          add(dom("div","milestone-badges"),badge(m.state),m.recheck ? dom("span","badge pending","需要复核") : null)),
        add(dom("div","milestone-meta"), ...details.map(t => dom("span","",t))),
        m.evidence ? dom("p","milestone-detail","验收依据：" + m.evidence) : null,
        m.blocker ? dom("p","milestone-detail","阻塞原因：" + m.blocker) : null,
        m.sourceJob ? dom("p","muted","来源资料关联项；本地手动编辑不可用。") : null,
        add(dom("div","actions"),edit,remove));
    }));
    if (!s.items.length) replace($("milestone-list"),blank("还没有里程碑。可新建事项、设置负责人和前置依赖。"));
    const history = s.history.slice().reverse();
    replace($("schedule-history-list"), ...history.map(h => add(dom("article","history-row"),dom("span","muted","#" + h.id),dom("p","",h.description || ""))));
    if (!history.length) replace($("schedule-history-list"),dom("p","muted","暂无变更。"));
  }
  function displayApprovals() {
    const rows = snapshot ? snapshot.approvals : [];
    $("approval-count").textContent = snapshot ? rows.filter(a => needsDecision(a.status)).length : "—";
    if (!rows.length) { replace($("approval-list"), blank(snapshot ? "暂无审批记录。" : "等待读取审批状态。")); return; }
    const ordered = rows.slice().sort((a,b) => Number(needsDecision(b.status)) - Number(needsDecision(a.status)));
    replace($("approval-list"), ...ordered.map(approval => {
      const card = add(dom("article", "approval"),
        add(dom("div", "approval-head"), dom("h3", "", approval.title), badge(approval.status)),
        dom("p", "muted", "审批 #" + approval.id));
      if (needsDecision(approval.status)) {
        const choose = decision => mutate("/api/approvals", { id: approval.id, decision }, decision === "approve" ? "审批决定已记录：批准。" : "审批决定已记录：拒绝。");
        const approve = action("批准", "primary", () => choose("approve"));
        const deny = action("拒绝", "danger", () => choose("deny"));
        approve.setAttribute("aria-label", "批准：" + approval.title);
        deny.setAttribute("aria-label", "拒绝：" + approval.title);
        add(card, add(dom("div", "actions"), approve, deny));
      }
      return card;
    }));
  }
  function displayEvents() {
    const rows = snapshot ? snapshot.events : [];
    $("event-count").textContent=rows.length+" 条记录"+(snapshot?.events_discarded>0?"（已省略 "+snapshot.events_discarded+" 条较早事件，当前从 #"+(rows[0]?.seq??"—")+" 开始）":"");
    if (!rows.length) { replace($("event-list"), blank(snapshot ? "暂无记录。执行操作后将在这里显示。" : "等待读取事件记录。")); return; }
    const newest = rows.slice().reverse();
    const items = newest.map(e => add(dom("li", "event"),
      dom("span", "event-seq", "#" + (e.seq ?? "—")),
      add(dom("div"), dom("div", "kind", e.kind || "事件"), dom("p", "", e.message))));
    replace($("event-list"), add(dom("ol", "events-list"), ...items));
  }
  function render() {
    // Avoid destroying users' open output panels and keyboard focus during unchanged polls.
    const fingerprint = JSON.stringify([snapshot, selected]);
    if (fingerprint === lastRendered) { lockControls(); return; }
    lastRendered = fingerprint;
    const goal = current();
    displayMetrics(); displayGoals(); displayGoal(goal); displayWorkflow(goal);
    groupControls();
    displayTeam(); displayMilestones(); displayApprovals(); displayEvents();
    if (teamDraft) teamWarning();
    if (milestoneDraft) milestoneWarning();
    lockControls();
  }


  // Controlled-run v1 is a separate, native-only facade. No fallback to the
  // synthetic goal/demo commands, no arbitrary IPC, no execution on a poll.
  const RUN_COMMANDS = Object.freeze({
    status: "workbench_run_status", start: "workbench_run_start",
    cancel: "workbench_run_cancel", decide: "workbench_run_decide"
  });
  const RUN_ACTIONS = ["start_worker", "handoff", "accept", "request_changes", "cancel"];
  const RUN_STATES = ["queued", "running", "succeeded", "failed", "cancelled", "unknown"];
  const RUN_PHASES = [...RUN_STATES, "awaiting_handoff", "awaiting_acceptance", "accepted", "changes_requested"];
  const RUN_LABELS = {
    succeeded: ["已完成", "done"], unknown: ["状态未知", "pending"],
    awaiting_handoff: ["等待交接", "pending"], awaiting_acceptance: ["等待验收", "pending"],
    accepted: ["验收通过", "done"], changes_requested: ["要求修改", "pending"]
  };
  const RUN_PENDING_KEY = "awb-controlled-run-pending-v1";
  const runIdValid = v => typeof v === "string" && /^[0-9a-f]{32}$/.test(v);
  const digestValid = v => typeof v === "string" && /^[0-9a-f]{64}$/.test(v);
  const revisionValid = v => typeof v === "string" && /^[A-Za-z0-9._:-]{1,96}$/.test(v);
  const boundedText = (v, max) => typeof v === "string" && new TextEncoder().encode(v).length <= max;
  const validBrief = v => boundedText(v,1024) && !!v.trim() && !/[\x00-\x08\x0b-\x1f\x7f-\x9f\uD800-\uDFFF]/u.test(v);
  const textOrNull = (v, max) => v === null || boundedText(v,max);
  const enumList = (v, values) => Array.isArray(v) && v.length <= values.length &&
    v.every(x => values.includes(x)) && new Set(v).size === v.length;
  let runState = null, lastRunState = null, runReading = false, runSending = false;
  let runEpoch = 0, runReadAgain = false, runFingerprint = "", runPending = null, runStorageError = false;
  let runFeedback = "";
  let runMessage = native ? "正在确认桌面运行能力。未确认前不会发送任务。" : "当前为浏览器离线演示；受控运行仅通过支持该能力的原生桌面接口开放。";
  function runStageValid(v) {
    return v === null || (v && typeof v === "object" && runIdValid(v.id) &&
      RUN_STATES.includes(v.state) && textOrNull(v.output,8192) &&
      (v.artifactDigest === null || digestValid(v.artifactDigest)));
  }
  function validateRunState(v) {
    if (!v || v.version !== 1 || !revisionValid(v.revision) ||
      !["unavailable","synthetic","local_cli"].includes(v.mode) ||
      !enumList(v.supportedRoles,["worker","reviewer"]) || !enumList(v.allowedActions,RUN_ACTIONS) ||
      !textOrNull(v.reason,8192) || (v.run !== null && (!v.run || !runIdValid(v.run.id) ||
      !validBrief(v.run.brief) || !RUN_PHASES.includes(v.run.phase) ||
      !runStageValid(v.run.worker) || !runStageValid(v.run.reviewer) || !textOrNull(v.run.note,8192))) ||
      (v.mode === "unavailable" && (v.run !== null || v.allowedActions.length || v.supportedRoles.length))) {
      throw new Error("unsupported controlled-run response");
    }
    return v;
  }
  function readPendingRun() {
    if (!native) return;
    try {
      const raw = window.localStorage.getItem(RUN_PENDING_KEY);
      if (raw === null) return;
      const v = JSON.parse(raw);
      if (!v || !runIdValid(v.requestId) || !revisionValid(v.expectedRevision) ||
        !RUN_ACTIONS.includes(v.action)) throw new Error("invalid run request metadata");
      runPending = v;
    } catch (_) { runStorageError = true; }
  }
  function savePendingRun(v) {
    // Only the request identity and revision survive navigation, never brief or artifacts.
    try {
      if (v === null) window.localStorage.removeItem(RUN_PENDING_KEY);
      else window.localStorage.setItem(RUN_PENDING_KEY,JSON.stringify(v));
      runPending = v;
    } catch (_) { runStorageError = true; throw new Error("run request marker unavailable"); }
  }
  async function invokeRunAction(method, request) {
    const core = window.__TAURI__?.core;
    if (!native || typeof core?.invoke !== "function" || !Object.hasOwn(RUN_COMMANDS,method)) throw new Error("no controlled-run IPC");
    let timeout;
    try {
      return validateRunState(await Promise.race([
        Promise.resolve().then(() => core.invoke(RUN_COMMANDS[method],{request:{version:1,...request}})),
        new Promise((_, reject) => { timeout = setTimeout(() => reject(new Error("run IPC timeout")),8000); })
      ]));
    } finally { clearTimeout(timeout); }
  }
  function runAllowed(action) {
    if (!native || pageClosed || runStorageError || runPending || runSending || !runState ||
      runState.mode === "unavailable" || !runState.allowedActions.includes(action)) return false;
    const r = runState.run;
    const hasWorker = runState.supportedRoles.includes("worker");
    const hasReviewer = runState.supportedRoles.includes("reviewer");
    const proof = stage => stage?.state === "succeeded" && digestValid(stage.artifactDigest) && stage.output !== null;
    if (action === "start_worker") return hasWorker && hasReviewer && (!r || ["accepted","changes_requested","cancelled","failed"].includes(r.phase));
    if (action === "handoff") return hasWorker && hasReviewer && r?.phase === "awaiting_handoff" && proof(r.worker) && r.reviewer === null;
    if (action === "accept" || action === "request_changes")
      return hasWorker && hasReviewer && r?.phase === "awaiting_acceptance" && proof(r.worker) && proof(r.reviewer);
    return action === "cancel" && !!r && ["queued","running","awaiting_handoff","awaiting_acceptance"].includes(r.phase);
  }
  const setText = (id,v) => { const el = $(id); if (el.textContent !== v) el.textContent = v; };
  function runBadge(id,state,fallback) {
    const row = RUN_LABELS[state] || (state ? stateLabel(state) : [fallback,"neutral"]);
    setText(id,row[0]); $(id).className = "badge " + row[1];
  }
  function renderRun() {
    const displayed = runState || lastRunState;
    const r = displayed?.run;
    const mode = runState?.mode;
    const label = mode === "local_cli" ? "本机 CLI" : mode === "synthetic" ? "合成预览 · 非真实" : mode === "unavailable" ? "尚未开放" : "不可用";
    setText("run-mode",label); $("run-mode").className = "badge " + (mode === "local_cli" ? "running" : "neutral");
    let message = runMessage;
    if (runState) {
      if (mode === "unavailable") message = runState.reason === "runtime_not_connected" ?
        "本版本尚未连接受控运行后端。只能使用下方离线演示，不会派发真实任务。" : "后端未开放运行能力。" + (runState.reason ? " " + runState.reason : "");
      if (mode === "synthetic") message = "当前后端仅支持合成运行，不会调用外部 Agent，也不代表真实协作验收通过。";
      if (mode === "local_cli") message = "运行将使用本机已授权的 CLI，可能消耗该 Agent 的额度。启动、交接前请确认。";
    }
    if (runSending) message = "正在取得原生后端回执。不是任务已完成；无需重复点击。";
    else if (runStorageError) message = "无法可靠保存本地请求身份。所有受控写操作已停用，可核对状态。";
    else if (runPending) message = "上一操作结果尚未确认，不会自动重发。请核对当前后端状态。" +
      (runState && runState.mode !== "unavailable" && runPending.expectedRevision !== runState.revision ? " 状态版本已变化；核对后可手动解锁新操作。" : " 尚不能安全解锁新操作。");
    else if (runState?.run?.phase === "unknown") message = "执行结果未知。不会自动重跑；请核对原生状态。";
    else if (runFeedback) message = runFeedback + " " + message;
    if (displayed && !runState) message += " 下方为最后一次读取记录，可能已过时。";
    setText("run-message",message);
    $("run-message").className = "run-message" + (!runState || runPending || runStorageError || r?.phase === "unknown" ? " warning" : "");
    const fingerprint = JSON.stringify(displayed);
    if (fingerprint !== runFingerprint) {
      runFingerprint = fingerprint;
      $("run-current").hidden = !r;
      runBadge("run-worker-step",r?.worker?.state,"待派工");
      runBadge("run-reviewer-step",r?.reviewer?.state,"待交接");
      runBadge("run-acceptance-step",["awaiting_acceptance","accepted","changes_requested"].includes(r?.phase) ? r.phase : null,"待验收");
      runBadge("run-phase",r?.phase,"—");
      if (r?.phase === "succeeded") setText("run-phase","执行成功 · 未验收");
      setText("run-current-brief",r?.brief ?? "");
      setText("run-current-note",r?.note ?? ""); $("run-current-note").hidden = !r?.note;
      const showArtifact = (stage,name) => {
        if (!stage) return null;
        // Artifact text is data, not HTML, and is never used as execution input.
        const [label, cls] = RUN_LABELS[stage.state] || stateLabel(stage.state);
        const article = add(dom("article","run-artifact"),add(dom("div","run-current-header"),dom("h3","",name),dom("span","badge " + cls,label)));
        if (stage.artifactDigest !== null) add(article,dom("p","muted","SHA-256 " + stage.artifactDigest));
        if (stage.output !== null) {
          const output = dom("pre","",stage.output);
          output.setAttribute("tabindex","0");
          output.setAttribute("aria-label",name + "内容");
          add(article,output);
        }
        else add(article,dom("p","muted","暂无输出。"));
        return article;
      };
      const artifacts = [showArtifact(r?.worker,"Worker · 执行产物"),showArtifact(r?.reviewer,"Reviewer · 审查产物")].filter(Boolean);
      replace($("run-artifacts"),...(artifacts.length ? artifacts : [blank("暂无产物。")]));
    }
    $("run-refresh").disabled = !native || runReading || pageClosed;
    $("run-brief").disabled = !runAllowed("start_worker");
    $("run-start").disabled = $("run-brief").disabled || !validBrief($("run-brief").value.trim());
    [["handoff","run-handoff"],["accept","run-accept"],["request_changes","run-changes"],["cancel","run-cancel"]]
      .forEach(([action,id]) => { $(id).disabled = !runAllowed(action); });
    const mayAcknowledge = !!runPending && !!runState && !runSending && !runStorageError &&
      runState.mode !== "unavailable" && runState.revision !== runPending.expectedRevision;
    $("run-acknowledge").hidden = !mayAcknowledge;
    $("run-acknowledge").disabled = !mayAcknowledge;
  }
  async function refreshRun() {
    if (!native || pageClosed) return;
    if (runSending || runReading) { runReadAgain = true; return; }
    runReading = true; runReadAgain = false;
    const epoch = runEpoch;
    renderRun();
    try {
      const state = await invokeRunAction("status",{});
      if (epoch === runEpoch && !pageClosed) runState = lastRunState = state;
    } catch (_) {
      if (epoch === runEpoch && !pageClosed) {
        runState = null; runMessage = "尚未取得有效的受控运行状态。写操作已停用，请核对状态或重新打开桌面工作台。";
      }
    } finally {
      runReading = false;
      if (!pageClosed) { renderRun(); if (runReadAgain) refreshRun(); }
    }
  }
  async function sendRun(action) {
    const brief = $("run-brief").value.trim();
    if (!runAllowed(action) || (action === "start_worker" && !validBrief(brief))) return;
    const state = runState, r = state.run;
    if (state.mode === "local_cli" && ["start_worker","handoff"].includes(action) &&
      !window.confirm("确认将任务交给本机 CLI？可能消耗 Agent 额度。")) return;
    // A confirmation dialog is synchronous; nevertheless recheck the exact snapshot.
    if (runState !== state || !runAllowed(action)) return;
    let request;
    try { request = {requestId:randomClientId(),expectedRevision:state.revision}; }
    catch (_) { runStorageError = true; renderRun(); return; }
    let method;
    if (action === "start_worker") { method = "start"; Object.assign(request,{role:"worker",brief}); }
    else if (action === "cancel") { method = "cancel"; Object.assign(request,{runId:r.id}); }
    else {
      method = "decide";
      Object.assign(request,{runId:r.id,decision:action,workerArtifact:r.worker.artifactDigest,
        reviewerArtifact:action === "handoff" ? null : r.reviewer.artifactDigest});
    }
    try { savePendingRun({requestId:request.requestId,expectedRevision:request.expectedRevision,action}); }
    catch (_) { renderRun(); return; }
    ++runEpoch; runSending = true; runFeedback = ""; renderRun();
    try {
      const current = await invokeRunAction(method,request);
      if (current.revision === state.revision) throw new Error("run revision not advanced");
      if (!pageClosed) {
        // Render only the host's returned state, not a success synthesized from the click.
        runState = lastRunState = current;
        savePendingRun(null);
        if (action === "start_worker" && $("run-brief").value.trim() === brief) $("run-brief").value = "";
      }
    } catch (error) {
      // v1 facade guarantees these four typed rejections happen before any
      // dispatch/mutation. Conflict/unknown/transport/timeout do not prove it.
      if (!pageClosed && ["unavailable","invalid_request","stale_revision","action_not_allowed"].includes(error?.code)) {
        try { savePendingRun(null); runFeedback = "本次请求被后端明确拒绝，未执行。已重新读取状态。"; } catch (_) {}
      }
      runState = null;
      runMessage = "受控运行请求未确认，不会自动重发。";
    } finally {
      runSending = false;
      if (!pageClosed) { renderRun(); refreshRun(); }
    }
  }
  readPendingRun();
  $("run-form").addEventListener("submit",event => {event.preventDefault(); sendRun("start_worker");});
  $("run-brief").addEventListener("input",renderRun);
  $("run-refresh").addEventListener("click",refreshRun);
  [["handoff","run-handoff"],["accept","run-accept"],["request_changes","run-changes"],["cancel","run-cancel"]]
    .forEach(([action,id]) => $(id).addEventListener("click",() => sendRun(action)));
  $("run-acknowledge").addEventListener("click",() => {
    if ($("run-acknowledge").disabled || !runPending || !runState) return;
    if (!window.confirm("已核对当前运行状态？旧请求不会重发；仅允许新的明确操作。")) return;
    try { savePendingRun(null); } catch (_) {}
    renderRun();
  });
  renderRun();
  if (native) refreshRun();

  $("goal-form").addEventListener("submit", event => {
    event.preventDefault();
    const input = $("goal-title");
    const title = input.value.trim();
    if (!title || !connected || busy) return;
    const mode = $("goal-mode").value;
    const group = $("goal-group").value;
    if (mode === "group" && !group) { notify("请选择已保存的小组。", true); return; }
    const payload = getTeam() ? { title, mode, ...(mode === "group" ? { group } : {}) } : { title };
    mutate("/api/goals",payload,"目标已创建。",data=>{
      const createdId=data.mutation_receipt?.created_goal_id;
      if(input.value.trim()===title)input.value="";
      return Number.isSafeInteger(createdId)&&data.goals.some(g=>g.id===createdId)?createdId:selected;
    });
  });
  $("goal-mode").addEventListener("change", () => { groupControls(); lockControls(); });
  $("goal-group").addEventListener("change", lockControls);
  $("edit-team").addEventListener("click", showTeamEditor);
  $("team-name").addEventListener("input", () => { if (teamDraft) teamDraft.name = $("team-name").value; });
  $("team-lead").addEventListener("change", () => { if (teamDraft) teamDraft.lead = $("team-lead").value; });
  $("team-parallelism").addEventListener("input", () => { if (teamDraft) teamDraft.parallelism = Number($("team-parallelism").value); });
  $("add-member").addEventListener("click", () => {
    if (!teamDraft || teamDraft.members.length >= 64 || writing) return;
    let n = 1;
    const names = new Set(teamDraft.members.map(m => m.name));
    while (names.has("成员" + String(n).padStart(2,"0"))) n++;
    teamDraft.members.push(copyMember({ name: "成员" + String(n).padStart(2,"0") }));
    renderTeamMembers();
  });
  $("close-team").addEventListener("click", () => {
    if (!writing) { $("team-editor").hidden = true; $("edit-team").focus(); }
  });
  $("reset-team").addEventListener("click", () => {
    if (writing) return;
    if (teamDraft && JSON.stringify(teamDraft) !== teamBase && !window.confirm("放弃当前未保存的团队草稿，重新读取已保存配置？")) return;
    if (connected) { loadTeamDraft(); teamWarning(); }
  });
  $("team-form").addEventListener("submit", event => {
    event.preventDefault();
    if (!connected || busy || !teamDraft) return;
    if (teamConflict()) { notify("团队配置已改变，请先核对。", true); return; }
    let team;
    try { team = teamPayload(); }
    catch (err) { notify(err.message, true); return; }
    const payload = {team, ...(teamBaseVersion !== null ? {expected_version:teamBaseVersion} : {})};
    mutate("/api/team", payload, "团队已保存，新建目标将使用新的配置。", () => {
      teamDraft = null; teamBase = null; teamBaseVersion = null;
      $("team-editor").hidden = true;
      return selected;
    });
  });
  $("add-milestone").addEventListener("click", () => openMilestone());
  $("close-milestone").addEventListener("click", () => {
    if (!writing && milestoneDraft && window.confirm("关闭编辑并放弃当前里程碑草稿？")) closeMilestone();
  });
  $("milestone-form").addEventListener("submit", event => {
    event.preventDefault();
    if (!connected || busy || !milestoneDraft) return;
    let payload;
    try { payload = milestonePayload(); }
    catch (err) { notify(err.message,true); return; }
    mutate("/api/milestones", payload, "里程碑已保存。", () => {
      closeMilestone(); return selected;
    });
  });
  $("refresh").addEventListener("click", () => refresh());
  render();
  refresh(true);
  // Only refresh while the tab is active. Never re-submit any mutation.
  timer = setInterval(() => {
    if (!document.hidden) {
      if (!busy) refresh(true);
      if (native) refreshRun();
    }
  }, 8000);
  window.addEventListener("pagehide",()=>{
    pageClosed=true;clientReady=false;clearInterval(timer);
    if(clientLease){clientLease.release();clientLease=null;}
  },{once:true});
  window.addEventListener("pageshow",event=>{if(event.persisted)window.location.reload();});
})();
