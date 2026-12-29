// Synthetic browser lifecycle regression: execute the complete production app.js unchanged.
// No browser, network, real server, or production source edits.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createHash, webcrypto } from "node:crypto";
import vm from "node:vm";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here=path.dirname(fileURLToPath(import.meta.url));
const key="awb-request-client-v1";
const instance="1".repeat(32);
let randomCounter=0;
const crypto={
  subtle:webcrypto.subtle,
  getRandomValues(target){
    // Deterministic origin-wide unique fixture IDs, not production randomness.
    const n=++randomCounter;
    target.fill(0);
    new DataView(target.buffer,target.byteOffset,target.byteLength).setUint32(target.length-4,n);
    return target;
  }
};
class Storage{
  constructor(from=null,fail=false){this.map=new Map(from?.map??[]);this.fail=fail;}
  getItem(k){if(this.fail)throw Error("fixture storage failure");return this.map.get(k)??null;}
  setItem(k,v){if(this.fail)throw Error("fixture storage failure");this.map.set(k,String(v));}
  removeItem(k){if(this.fail)throw Error("fixture storage failure");this.map.delete(k);}
  clear(){if(this.fail)throw Error("fixture storage failure");this.map.clear();}
  clone(){return new Storage(this);}
  record(){return JSON.parse(this.getItem(key));}
}
// Model origin-wide exclusive locks. Release follows callback-promise settlement;
// abort removes queued requests, and every duplicated document owns distinct storage.
class Locks{
  constructor(){this.busy=new Set();this.waiting=new Map();}
  request(name,opts,callback){
    if(typeof opts==="function"){callback=opts;opts={};}
    opts??={};
    return new Promise((resolve,reject)=>{
      const queue=this.waiting.get(name)??[];
      this.waiting.set(name,queue);
      const request={callback,resolve,reject,opts,started:false};
      const abort=()=>{
        if(request.started)return;
        const i=queue.indexOf(request);
        if(i>=0)queue.splice(i,1);
        reject(new DOMException("Aborted","AbortError"));this.pump(name);
      };
      request.cleanup=()=>opts.signal?.removeEventListener("abort",abort);
      if(opts.signal?.aborted){abort();return;}
      if(opts.ifAvailable&&this.busy.has(name)){
        Promise.resolve().then(()=>callback(null)).then(resolve,reject);return;
      }
      opts.signal?.addEventListener("abort",abort,{once:true});
      queue.push(request);
      this.pump(name);
    });
  }
  pump(name){
    if(this.busy.has(name))return;
    const request=this.waiting.get(name)?.shift();
    if(!request)return;
    request.started=true;request.cleanup();
    this.busy.add(name);
    Promise.resolve().then(()=>request.callback({name,mode:"exclusive"}))
      .then(request.resolve,request.reject).finally(()=>{this.busy.delete(name);this.pump(name);});
  }
  async settled(){for(let i=0;i<8;i++)await Promise.resolve();}
}
function canonical(x){
  return Array.isArray(x)?x.map(canonical):
    x&&typeof x==="object"?Object.fromEntries(Object.keys(x).sort().map(k=>[k,canonical(x[k])])):x;
}
function sha(value){return createHash("sha256").update(JSON.stringify(canonical(value))).digest("hex");}
function clone(x){return JSON.parse(JSON.stringify(x));}
class Ledger{
  constructor(){this.rows=new Map();this.goals=[];this.posts=[];this.drop=false;this.receiptUnknownOnce=false;this.lastReceipt=null;}
  state(){return clone({workspace_instance:instance,team_version:1,goals:this.goals,approvals:[],events:[],team:[]});}
  reply(status,data){return {status,ok:status>=200&&status<300,json:async()=>clone(data)};}
  async fetch(url,opts={}){
    if((opts.method??"GET")==="GET"){
      if(url==="/api/state")return this.reply(200,this.state());
      const query=new URL(url,"https://fixture.invalid");
      assert.equal(query.pathname,"/api/mutation-receipt");assert.equal(opts.headers["X-Workbench-Instance"],instance);
      if(this.receiptUnknownOnce){this.receiptUnknownOnce=false;return this.reply(200,{status:"unknown"});}
      const row=this.rows.get(query.searchParams.get("client_id")+":"+query.searchParams.get("request_seq"));
      return this.reply(200,row?{status:"applied",route:"goal_create",request_sha256:row.digest,receipt:clone(row.receipt)}:{status:"unknown"});
    }
    assert.equal(url,"/api/goals");assert.equal(opts.method,"POST");
    const id=opts.headers["X-Workbench-Client"],seq=Number(opts.headers["X-Workbench-Request-Seq"]);
    assert.match(id,/^[0-9a-f]{32}$/);assert(Number.isSafeInteger(seq)&&seq>0);
    assert.equal(opts.headers["X-Workbench-Instance"],instance);
    const body=JSON.parse(opts.body),digest=sha(body),requestKey=id+":"+seq;
    this.posts.push({id,seq,digest});
    const existing=this.rows.get(requestKey);
    if(existing){
      if(existing.digest!==digest)return this.reply(409,{error:"fixture conflict",definitive_rejection:false});
      this.lastReceipt={...existing.receipt,replayed:true};
      return this.reply(200,{...this.state(),mutation_receipt:this.lastReceipt});
    }
    if(this.drop==="before"){this.drop=false;throw new TypeError("simulated lost send");}
    const goal={id:this.goals.length+1,title:body.title,jobs:[]};
    this.goals.push(goal);
    const receipt={client_id:id,request_seq:seq,created_goal_id:goal.id,replayed:false};
    this.rows.set(requestKey,{digest,receipt});
    if(this.drop){this.drop=false;throw new TypeError("simulated lost committed response");}
    this.lastReceipt=receipt;
    return this.reply(200,{...this.state(),mutation_receipt:receipt});
  }
}
// Small DOM facade, not an HTML/browser renderer. The app runs as-is, including
// startup, render, silent polling and actual registered form/page event
// listeners. Fail on unrecognized static element IDs/unsupported selectors
// rather than silently inventing an alternate implementation of app logic.
class Element {
  constructor(tag,id=""){
    this.tagName=tag.toUpperCase();this.id=id;this.value="";this.children=[];
    this.dataset={};this.className="";this.textContent="";this.disabled=false;
    this.hidden=false;this.attributes=new Map();this.events=new Map();
    this.classList={toggle:(name,on)=>{const names=new Set(this.className.split(/\s+/).filter(Boolean));if(on??!names.has(name))names.add(name);else names.delete(name);this.className=[...names].join(" ");}};
  }
  appendChild(node){this.children.push(node);return node;}
  replaceChildren(...nodes){this.children=nodes;}
  setAttribute(k,v){this.attributes.set(k,String(v));}
  addEventListener(name,fn){this.events.set(name,fn);}
  focus(){}
  get isConnected(){return true;}
  querySelectorAll(selector){return matching(this.children.flatMap(descendants),selector);}
  fire(name){const fn=this.events.get(name);assert.equal(typeof fn,"function","Required real UI listener missing: "+this.id+"/"+name);return fn({preventDefault(){},target:this});}
}
function descendants(el){return [el,...el.children.flatMap(descendants)];}
function matching(nodes,selector){
  if(selector==="[data-mutate]")return nodes.filter(e=>e.dataset.mutate!==undefined);
  if(selector==="button")return nodes.filter(e=>e.tagName==="BUTTON");
  if(selector==="input,select,textarea,button:not([data-mutate])")
    return nodes.filter(e=>["INPUT","SELECT","TEXTAREA"].includes(e.tagName)||(e.tagName==="BUTTON"&&e.dataset.mutate===undefined));
  throw Error("Unimplemented DOM fixture selector: "+selector);
}
function domFromHtml(html){
  const ids=new Map();
  for(const m of html.matchAll(/<([a-zA-Z][a-zA-Z0-9-]*)\b[^>]*\bid="([^"]+)"[^>]*>/g)){
    assert(!ids.has(m[2]),"Duplicate HTML fixture ID: "+m[2]);ids.set(m[2],new Element(m[1],m[2]));
  }
  const get=id=>{assert(ids.has(id),"Production element missing from HTML: "+id);return ids.get(id);};
  get("goal-mode").value="all";
  get("create-goal").disabled=true;
  get("goal-form").replaceChildren(get("goal-title"),get("goal-mode"),get("goal-group"),get("create-goal"));
  return {hidden:false,getElementById:get,createElement:tag=>new Element(tag),querySelectorAll:selector=>matching([...new Set([...ids.values()].flatMap(descendants))],selector)};
}
async function until(check,message){
  const deadline=Date.now()+5000;
  while(!check()){
    if(Date.now()>deadline)throw Error(message);
    await new Promise(r=>setTimeout(r,2));
  }
}
async function documentFor(source,storage,locks,server,{noLocks=false,confirm=false}={}){
  const events=new Map(),document=domFromHtml(html);
  const get=document.getElementById;
  let poll;
  const window={
    location:{protocol:"http:",hostname:"127.0.0.1",reload:()=>{}},
    sessionStorage:storage,localStorage:new Storage(),crypto,
    confirm:()=>confirm,
    addEventListener(name,callback){events.set(name,callback);}
  };
  const context=vm.createContext({
    window,navigator:noLocks?{}:{locks},document,TextEncoder,AbortController,TypeError,
    setTimeout,clearTimeout,setInterval:fn=>{poll=fn;return 1;},clearInterval:()=>{poll=null;},
    fetch:server.fetch.bind(server)
  });
  vm.runInContext(source,context,{filename:"production-app.js",timeout:2000});
  const idle=()=>until(()=>!get("refresh").disabled,"Real UI operation did not settle");
  await idle();
  // The initial silent poll must have read state, even when recovery is blocked.
  assert.match(get("connection").textContent,/^(本地服务已连接|连接中断)$/);
  return {
    storage,state:()=>({blocked:get("create-goal").disabled}),
    api:{
      async create(title){
        if(get("create-goal").disabled)throw Error("fixture attempted blocked write");
        get("goal-title").value=title;server.lastReceipt=null;
        get("goal-form").fire("submit");await idle();
        if(get("notice").className.includes("error"))throw Error("expected failed UI operation");
        assert.equal(get("goal-title").value,"","Successful create did not clear input");
        assert(server.lastReceipt,"Real form handler did not obtain mutation response");
        return server.lastReceipt;
      },
      async reconcile(silent){
        if(silent){assert.equal(typeof poll,"function");poll();}
        else await get("refresh").fire("click");
        await idle();
      },
    },
    close:async()=>{events.get("pagehide")?.({persisted:false});await locks.settled();}
  };
}
async function sequentialClone(code){
  const locks=new Locks(),server=new Ledger(),aStorage=new Storage();
  const a=await documentFor(code,aStorage,locks,server);
  const bSaved=aStorage.clone(); // Duplicate clean identity BEFORE A advances.
  const a0=aStorage.record();
  const first=await a.api.create("identical synthetic goal");
  assert.equal(first.replayed,false);assert.equal(first.client_id,a0.id);
  assert.equal(aStorage.record().next,a0.next+1);
  await a.close(); // Release live lock BEFORE B boots.
  const b=await documentFor(code,bSaved,locks,server);
  const bBefore=bSaved.record();
  try{
    assert.equal(b.state().blocked,false);
    const second=await b.api.create("identical synthetic goal");
    return {sameId:bBefore.id===a0.id,sameSeq:bBefore.next===a0.next,replayed:second.replayed,goalCount:server.goals.length,posts:server.posts.length};
  } finally {await b.close();}
}
async function liveCleanClone(code){
  const locks=new Locks(),server=new Ledger(),aStorage=new Storage();
  const a=await documentFor(code,aStorage,locks,server);
  const b=await documentFor(code,aStorage.clone(),locks,server);
  try{
    assert.notEqual(aStorage.record().id,b.storage.record().id);
    assert.equal((await a.api.create("same")).replayed,false);
    assert.equal((await b.api.create("same")).replayed,false);
    assert.equal(server.goals.length,2);
  }finally{await b.close();await a.close();}
}
async function pendingReloadAndFork(code){
  const locks=new Locks(),server=new Ledger(),saved=new Storage();
  const original=await documentFor(code,saved,locks,server);
  server.drop=true;
  await assert.rejects(original.api.create("synthetic uncertain original"));
  const pending=saved.record();
  assert(pending.pending);assert.equal(server.goals.length,1);
  assert(!saved.getItem(key).includes("synthetic uncertain original")&&!saved.getItem(key).includes("payload"));
  const copied=saved.clone();
  const simultaneous=await documentFor(code,copied,locks,server,{confirm:true});
  assert(simultaneous.state().blocked);
  await simultaneous.api.reconcile(true);
  assert.equal(server.posts.length,1,"Copied pending auto-posted");
  await simultaneous.api.reconcile(false);
  assert.equal(simultaneous.state().blocked,false,"Explicit fork did not unlock");
  assert.notEqual(copied.record().id,pending.id,"Explicit fork kept uncertain identity");
  assert.equal((await simultaneous.api.create("synthetic fork")).replayed,false);
  await simultaneous.close();
  const stalePending=saved.clone();
  await original.close();
  const before=server.posts.length;
  const reloaded=await documentFor(code,stalePending,locks,server);
  assert.equal(server.posts.length,before,"Initial pending recovery auto-posted");
  await reloaded.api.reconcile(true);
  assert.equal(server.posts.length,before,"Reloaded pending auto-posted");
  assert.equal(reloaded.state().blocked,false,"Applied durable receipt did not reconcile");
  assert.notEqual(stalePending.record().id,pending.id,"Recovered pending identity reused for new operations");
  const anotherSaved=saved.clone();
  const a=await reloaded.api.create("synthetic independent intent");
  assert.equal(a.replayed,false);
  await reloaded.close();
  const beforeAnother=server.posts.length;
  const another=await documentFor(code,anotherSaved,locks,server);
  assert.equal(server.posts.length,beforeAnother,"Sequential pending clone auto-posted");
  await another.api.reconcile(true);
  const b=await another.api.create("synthetic independent intent");
  assert.equal(b.replayed,false,"Sequential pending clone reused a new-intent request ID");
  assert.equal(server.goals.filter(g=>g.title==="synthetic independent intent").length,2);
  await another.close();
}
async function sameDocumentExplicitRetry(code){
  for(const lost of ["before","after"]){
    const locks=new Locks(),server=new Ledger(),saved=new Storage();
    const a=await documentFor(code,saved,locks,server,{confirm:true});
    server.drop=lost==="before"?"before":true;
    await assert.rejects(a.api.create("synthetic uncertain send"));
    assert(a.state().blocked);const before=saved.record();
    // Model a response/receipt timing race: the lookup did not observe a
    // committed result yet; explicit same-document retry sees it.
    if(lost==="after")server.receiptUnknownOnce=true;
    await a.api.reconcile(false);
    assert.equal(server.posts.length,2);
    assert.equal(server.goals.length,1);
    assert.deepEqual(server.posts[1],server.posts[0],"Explicit retry changed exact request");
    assert.equal(saved.record().id,before.id);
    assert.equal(saved.record().next,before.next+1);
    assert.equal(a.state().blocked,false);
    await a.close();
  }
}
async function unknownPendingReload(code){
  const locks=new Locks(),server=new Ledger(),saved=new Storage();
  const initial=await documentFor(code,saved,locks,server);
  server.drop="before";
  await assert.rejects(initial.api.create("unknown before navigation"));
  const original=saved.record();
  assert(original.pending);
  await initial.close();
  const before=server.posts.length;
  const next=await documentFor(code,saved,locks,server,{confirm:true});
  assert.equal(server.posts.length,before,"Initial unresolved recovery auto-posted");
  await next.api.reconcile(true);
  assert(next.state().blocked);
  assert.equal(server.posts.length,1,"Reload sent old metadata-only request");
  await next.api.reconcile(false);
  assert.equal(next.state().blocked,false);
  assert.notEqual(saved.record().id,original.id);
  assert.equal(server.posts.length,1,"Explicit abandon re-sent old operation");
  assert.equal((await next.api.create("new independent click")).replayed,false);
  assert.equal(server.goals.length,1);
  await next.close();
}
async function unexpectedFirstReplayIsNotSuccess(code){
  const locks=new Locks(),server=new Ledger(),saved=new Storage();
  const doc=await documentFor(code,saved,locks,server,{confirm:true});
  const initial=saved.record();
  // Artificial ledger collision even with a new random ID. A first-click
  // replay must remain unconfirmed rather than silently show an older goal.
  const title="synthetic prior identical intent";
  server.goals.push({id:1,title,jobs:[]});
  server.rows.set(initial.id+":"+initial.next,{
    digest:sha({title,expected_team_version:1}),
    receipt:{client_id:initial.id,request_seq:initial.next,created_goal_id:1,replayed:false}
  });
  await assert.rejects(doc.api.create(title));
  assert.equal(saved.record().pending.collision,true);
  assert(doc.state().blocked);
  await doc.api.reconcile(true);
  assert.equal(saved.record().pending.collision,true);
  assert(doc.state().blocked);
  assert.equal(server.posts.length,1);
  await doc.api.reconcile(false);
  assert.notEqual(saved.record().id,initial.id);
  assert.equal(server.posts.length,1,"Manual abandon unexpectedly resent");
  assert.equal(doc.state().blocked,false);
  assert.equal((await doc.api.create(title)).replayed,false);
  assert.equal(server.goals.length,2);
  await doc.close();
}
async function noWriteWithoutStorageOrLocks(code){
  for(const [storage,noLocks] of [[new Storage(null,true),false],[new Storage(),true]]){
    const locks=new Locks(),server=new Ledger();
    const tab=await documentFor(code,storage,locks,server,{noLocks});
    assert(tab.state().blocked);
    await assert.rejects(tab.api.create("must not send"));
    assert.equal(server.posts.length,0);
    await tab.close();
  }
}

// Run the entire production app against the same DOM fixture, but mock only
// the native controlled-run v1 IPC. This is not a native/real-CLI test.
async function controlledRunMock(code) {
  const R="a".repeat(32), W="b".repeat(32), V="c".repeat(32);
  const WD="d".repeat(64), VD="e".repeat(64), key="awb-controlled-run-pending-v1";
  const stage=(id,state,output=null,artifactDigest=null)=>({id,state,output,artifactDigest});
  const run=(phase,worker=null,reviewer=null)=>({id:R,brief:"中文简报",phase,worker,reviewer,note:null});
  const state=(revision,mode="local_cli",run=null,allowedActions=[])=>({version:1,revision,mode,run,allowedActions,
    supportedRoles:mode==="unavailable"?[]:["worker","reviewer"],reason:mode==="unavailable"?"runtime_not_connected":null});
  const unavailable=state("v1.offline","unavailable"), ready=state("1","local_cli",null,["start_worker"]);
  const running=state("2","local_cli",run("running",stage(W,"running")),["cancel"]);
  const worker=stage(W,"succeeded","<img src=x onerror=alert(1)>",WD);
  const handoff=state("4","local_cli",run("awaiting_handoff",worker),["handoff","cancel"]);
  const reviewing=state("5","local_cli",run("running",worker,stage(V,"running")),["cancel"]);
  const reviewer=stage(V,"succeeded","复核通过",VD);
  const awaiting=state("6","local_cli",run("awaiting_acceptance",worker,reviewer),["accept","request_changes"]);
  const accepted=state("7","local_cli",run("accepted",worker,reviewer),["start_worker"]);
  const storage=new Storage(), calls=[];
  let current=unavailable, response=null, rejection=null, confirmation=true, missing=false;
  async function nativeDoc() {
    const document=domFromHtml(html), events=new Map(), get=document.getElementById;
    let tick;
    const window={
      location:{protocol:"https:",hostname:"tauri.localhost",reload(){}},localStorage:storage,sessionStorage:new Storage(),crypto,
      confirm:()=>confirmation,addEventListener(n,f){events.set(n,f);},
      __TAURI__:{core:{async invoke(cmd,args) {
        if(cmd==="state")return {workspace_instance:instance,team_version:1,goals:[],approvals:[],events:[],team:[]};
        if(cmd==="workbench_run_status"){
          assert.deepEqual(clone(args),{request:{version:1}});
          if(missing)throw Error("not allowed");
          return clone(current);
        }
        assert(["workbench_run_start","workbench_run_cancel","workbench_run_decide"].includes(cmd),cmd);
        calls.push({cmd,args:clone(args)});
        if(response){current=response;response=null;}
        if(rejection){const code=rejection;rejection=null;throw {code};}
        return clone(current);
      }}}
    };
    vm.runInContext(code,vm.createContext({window,document,navigator:{},TextEncoder,AbortController,TypeError,
      setTimeout,clearTimeout,setInterval:f=>{tick=f;return 1;},clearInterval:()=>{tick=null;},
      fetch(){throw Error("unexpected HTTP")}}),{filename:"production-app.js",timeout:2000});
    await until(()=>!get("run-refresh").disabled&&!get("refresh").disabled,"Native UI did not settle");
    const refresh=async()=>{await get("run-refresh").fire("click");await until(()=>!get("run-refresh").disabled,"read pending");};
    const set=async value=>{current=value;await refresh();};
    const click=async(id,n)=>{get("run-"+id).fire(id==="form"?"submit":"click");await until(()=>calls.length===n&&!get("run-refresh").disabled,"typed write did not settle");};
    const input=value=>{get("run-brief").value=value;get("run-brief").fire("input");};
    const disabled=()=>{for(const id of ["start","handoff","accept","changes","cancel"])assert(get("run-"+id).disabled,id);};
    return {get,refresh,set,click,input,disabled,poll:()=>tick(),close:()=>events.get("pagehide")?.({persisted:false})};
  }
  let d=await nativeDoc();
  try {
    assert.equal(d.get("run-mode").textContent,"尚未开放");
    d.disabled(); d.get("run-form").fire("submit");assert.equal(calls.length,0);
    missing=true;await d.refresh();d.disabled();missing=false;
    await d.set({...ready,allowedActions:["start_worker","extra"]});d.disabled();
    await d.set({...ready,mode:"synthetic"});assert.match(d.get("run-mode").textContent,/非真实/);
    await d.set(ready);d.input("汉".repeat(400));assert(d.get("run-start").disabled);
    d.input("中文简报");assert(!d.get("run-start").disabled);
    confirmation=false;d.get("run-form").fire("submit");assert.equal(calls.length,0);confirmation=true;
    response=running;await d.click("form",1);assert(!d.get("run-cancel").disabled);
    const exact=(index,command,expected)=>{
      const c=calls[index];assert.equal(c.cmd,"workbench_run_"+command);
      const {requestId,...rest}=c.args.request;assert.match(requestId,/^[0-9a-f]{32}$/);
      assert.deepEqual(rest,{version:1,...expected});return requestId;
    };
    const first=exact(0,"start",{expectedRevision:"1",role:"worker",brief:"中文简报"});
    await d.set(state("3","local_cli",run("awaiting_handoff",stage(W,"succeeded","无摘要")),["handoff"]));
    assert(d.get("run-handoff").disabled);
    await d.set({...handoff,run:run("awaiting_handoff",stage(W,"succeeded",null,WD))});assert(d.get("run-handoff").disabled);
    await d.set({...handoff,supportedRoles:["worker"]});assert(d.get("run-handoff").disabled);
    await d.set(handoff);assert(!d.get("run-handoff").disabled);
    assert(descendants(d.get("run-artifacts")).some(e=>e.tagName==="PRE"&&e.textContent===worker.output));
    assert(!descendants(d.get("run-artifacts")).some(e=>e.tagName==="IMG"));
    response=reviewing;await d.click("handoff",2);
    const second=exact(1,"decide",{expectedRevision:"4",decision:"handoff",runId:R,workerArtifact:WD,reviewerArtifact:null});
    assert(d.get("run-accept").disabled);
    await d.set(awaiting);assert(!d.get("run-accept").disabled);
    response=accepted;await d.click("accept",3);
    const third=exact(2,"decide",{expectedRevision:"6",decision:"accept",runId:R,workerArtifact:WD,reviewerArtifact:VD});
    assert.equal(new Set([first,second,third]).size,3);
    assert.equal(d.get("run-phase").textContent,"验收通过");assert.equal(storage.getItem(key),null);
    await d.set(running);
    response=state("8","local_cli",run("cancelled",stage(W,"cancelled")),["start_worker"]);
    await d.click("cancel",4);exact(3,"cancel",{expectedRevision:"2",runId:R});
    await d.set(ready);d.input("中文简报");rejection="action_not_allowed";
    await d.click("form",5);assert.equal(storage.getItem(key),null);assert(!d.get("run-start").disabled);
    rejection="state_unknown";await d.click("form",6);d.disabled();
    assert.deepEqual(Object.keys(JSON.parse(storage.getItem(key))).sort(),["action","expectedRevision","requestId"]);
    assert(d.get("run-acknowledge").hidden);
    d.close();d=await nativeDoc();d.disabled();d.poll();
    await until(()=>!d.get("run-refresh").disabled,"poll did not settle");assert.equal(calls.length,6);
    await d.set(running);assert(!d.get("run-acknowledge").hidden);
    d.disabled();d.get("run-acknowledge").fire("click");
    assert(!d.get("run-cancel").disabled);assert.equal(calls.length,6);assert.equal(storage.getItem(key),null);
  }finally{d.close();}
  console.log("PASS: controlled-run v1 actual app.js / mock DOM+IPC: disabled, proof/revision gates, consent, UTF-8, exact approval & cancel, typed rejection, unknown reload no resend");
}
const mode=process.argv[2]??"--repaired";
const source=process.argv[3]??path.join(here,"../web/app.js");
const html=readFileSync(process.argv[4]??path.join(path.dirname(source),"index.html"),"utf8");
const code=readFileSync(source,"utf8");
if(mode==="--controlled-run"){await controlledRunMock(code);process.exit(0);}
const r=await sequentialClone(code);
if(mode==="--expect-vulnerable"){
  assert.deepEqual(r,{sameId:true,sameSeq:true,replayed:true,goalCount:1,posts:2});
  console.log("REPRODUCED: sequential cloned tab reused C/N, second same-body POST replayed first goal; only 1 goal");
}else{
  assert.equal(r.sameId,false,"Sequential clean clone inherited a prior document's identity");
  assert.equal(r.replayed,false,"Sequential clone incorrectly replayed a distinct create");
  assert.equal(r.goalCount,2,"Sequential clone lost a distinct create");
  assert.equal(r.posts,2);
  await liveCleanClone(code);
  await pendingReloadAndFork(code);
  await sameDocumentExplicitRetry(code);
  await unknownPendingReload(code);
  await unexpectedFirstReplayIsNotSuccess(code);
  await noWriteWithoutStorageOrLocks(code);
  console.log("PASS: sequential + live clean clones, pending reload/clone isolation, exact explicit retry + replay, unresolved inherited pending, unexpected initial replay quarantine, no automatic mutation, fail-closed storage/locks");
}
