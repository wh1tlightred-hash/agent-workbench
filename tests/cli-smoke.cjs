// Synthetic Node entry points. Hide the actual machine's CLI installs and user data from the worker.
const fs=require("node:fs"), path=require("node:path"), os=require("node:os");
const assert=require("node:assert/strict");
const {spawn}=require("node:child_process");
const {createInterface}=require("node:readline");
if(process.platform!=="linux") throw Error("Run this isolated PATH fixture on Linux.");
const root=fs.mkdtempSync(path.join(os.tmpdir(),"aw-cli-"));
const dotnet=process.env.PATH.split(':').map(d=>path.resolve(d,'dotnet')).find(fs.existsSync);
const fixture=path.join(root,"node_modules/npm/bin");
fs.mkdirSync(fixture,{recursive:true});
fs.symlinkSync(process.execPath,path.join(root,"node"));
fs.writeFileSync(path.join(fixture,"npm-cli.js"),String.raw`
const fs=require("node:fs"),path=require("node:path"),assert=require("node:assert/strict");
const args=process.argv.slice(2);
assert.deepEqual(args.slice(0,3),["install","--prefix",process.cwd()]);
assert.ok(args.includes("--ignore-scripts"));
const entry=({"workbuddy-cli@1.5.0":"workbuddy-cli/bin/workbuddy.mjs",
  "@deepseek-ai/dsh@0.3.0-rc.5":"@deepseek-ai/dsh/lib/bin.js"})[args.at(-1)];
const target=path.join(process.cwd(),"node_modules",entry);
fs.mkdirSync(path.dirname(target),{recursive:true});
fs.copyFileSync(path.join(process.env.HOME,"agent.js"),target);
`);
fs.writeFileSync(path.join(root,"agent.js"),String.raw`
(async()=>{
  const assert=(await import("node:assert")).strict;
  const args=process.argv.slice(2);
  const wb=process.argv[1].endsWith('workbuddy.mjs');
  if(wb&&args.join()==="login")return;
  let input="";
  process.stdin.setEncoding("utf8");
  for await(const chunk of process.stdin)input+=chunk;
  assert.ok(input.startsWith("你是"));
  if(input.includes("请只回答 OK"))assert.ok(!input.includes("private"));
  if(wb){
    assert.deepEqual(args.slice(0,3),["--print","--json","--session-id"]);
    assert.match(args[3],/^wb_[a-f0-9]{32}$/);
    assert.equal(args[4],"--model");
    assert.equal(process.env.DEEPSEEK_API_KEY,undefined);
    if(args[5]==="fail")return console.log('{"ok":false,"error":"hidden"}');
    assert.equal(args[5],"test model");
    console.log(JSON.stringify({ok:true,data:{text:"answer "+args[3],reasoning:"hidden"}}));
  }else{
    assert.deepEqual(args,["headless","--permission-mode","read-only","--approval-policy","never","-"]);
    assert.equal(process.env.DEEPSEEK_API_KEY,"unit-test-key");
    process.stderr.write("hidden");
    console.log("dsh answer");
  }
})().catch(()=>process.exitCode=2);
`);
const proc=spawn(dotnet,[path.join(__dirname,"Workbench.Specs/bin/Release/net10.0/Workbench.Specs.dll"),"--bridge"],
 {stdio:["pipe","pipe","inherit"],env:{HOME:root,TMPDIR:root,XDG_DATA_HOME:root,PATH:root,DOTNET_ROOT:path.dirname(dotnet),
   LANG:"C.UTF-8",DOTNET_NOLOGO:"1"}});
const lines=createInterface({input:proc.stdout})[Symbol.asyncIterator]();
let projectId;
async function send(action,more={}){
  proc.stdin.write(JSON.stringify({action,projectId,...more})+"\n");
  return receive();
}
async function receive(){
  const {value}=await lines.next();
  assert(value);
  assert(!/unit-test-key|hidden/.test(value));
  const reply=JSON.parse(value);
  assert(!reply.error,reply.error);
  return reply;
}
const timer=setTimeout(()=>proc.kill(),20000);
(async()=>{
  try{
    let r=await send("init");
    projectId=r.projects[0].id;
    assert(r.canInstall);
    for(const service of ["deepSeekHarness","workBuddy"]){
      assert.equal(r.programs[service],false);
      r=await send("install",{service});
      assert.ok(r.connection.success,r.connection.message);
      assert.ok(r.programs[service]);
    }
    r=await send("login",{service:"workBuddy"});
    assert(r.connection.success);
    r=await send("connect",{service:"workBuddy",model:"fail"});
    assert(!r.connection.success);
    assert.deepEqual(r.projects[0].allowed,[]);
    r=await send("connect",{service:"workBuddy",model:"test model"});
    assert(r.connection.success,r.connection.message);
    r=await send("connect",{service:"deepSeekHarness",key:"unit-test-key"});
    assert(r.connection.success,r.connection.message);
    assert(r.projects[0].hasDshKey);
    const team=r.projects[0].team;
    team.members.forEach((m,i)=>Object.assign(m,{provider:i?"workBuddy":"deepSeekHarness",role:"",prompt:"private",
        reviewer:"",model:i?"test model":"",group:i?"协作组":""}));
    await send("team",{team});
    r=await send("goal",{text:"private",group:"协作组"});
    while(!r.projects[0].goals[0].jobs.every(j=>j.state==="done")){
      const jobs=r.projects[0].goals[0].jobs;
      assert(!jobs.some(j=>j.state==="failed"),JSON.stringify(jobs));
      r=await receive();
    }
    const [a,b,c]=r.projects[0].goals[0].jobs;
    assert.match(a.output,/^answer wb_/);
    assert.notEqual(a.output,b.output);
    assert.equal(c.output,"dsh answer");
    r=await send("settings",{allowed:[],apiBase:r.projects[0].apiBase});
    assert(!r.projects[0].hasDshKey);
    r=await send("connect",{service:"deepSeekHarness"});
    assert(!r.connection.success);
    console.log("PASS simulated npm setup and login, dsh key isolation, WorkBuddy CLI arguments and sessions, proof before authorization, scoped revocation");
  }finally{
    clearTimeout(timer);
    proc.stdin.end();
    if(proc.exitCode===null)await new Promise(r=>proc.on("exit",r));
    fs.rmSync(root,{force:true,recursive:true});
  }
})().catch(e=>{console.error(e);process.exitCode=1});
