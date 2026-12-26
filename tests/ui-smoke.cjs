// Run after building Workbench.Specs in Release. Requires Playwright + Chromium.
const {chromium} = require("playwright");
const {spawn} = require("node:child_process");
const {createInterface} = require("node:readline");
const {readFileSync, mkdirSync} = require("node:fs");
const {join} = require("node:path");
const assert = require("node:assert/strict");
const root = join(__dirname, "..");
const ui = name => readFileSync(join(root, "src", "Workbench.Desktop", "UI", name),"utf8");
const html = ui("index.html").replace("/*STYLE*/", () => ui("app.css"))
  .replace("/*APP*/", () => ui("app.js").replace("<!--LOGO-->", () => ui("mark.svg")));
const screenshots = join(root, "artifacts");
mkdirSync(screenshots,{recursive:true});
(async()=>{
  const browser = await chromium.launch({executablePath:process.env.CHROMIUM || undefined, headless:true});
  const proc = spawn("dotnet", [join(__dirname,"Workbench.Specs","bin","Release","net10.0","Workbench.Specs.dll"),"--bridge"],
    {stdio:["pipe","pipe","inherit"]});
  const page = await browser.newPage({viewport:{width:1280,height:810}});
  const errors = [];
  page.on("pageerror", err => { errors.push(err.message); console.error(err.message); });
  const snap = name => page.screenshot({path:join(screenshots,name+".png")});
  const doBtn = name=>page.locator('[data-do="'+name+'"]').first();
  const act = name=>doBtn(name).click();
  const tab = name=>page.locator('[data-tab="'+name+'"]').first().click();
  const visible = str=>page.getByText(str,{exact:false}).first().waitFor({timeout:12000});
  const checkWidth = async () => assert(await page.evaluate(()=>["#content","#sidebar"].every(s=>{
      const el=document.querySelector(s);return el.scrollWidth <= el.clientWidth+1;
    })), "horizontal overflow");
  try{
    await page.exposeFunction("toHost", data=>{proc.stdin.write(JSON.stringify(data)+"\n")});
    await page.evaluate(()=>{
      window.chrome ??= {};
      window.chrome.webview={postMessage:x=>window.toHost(x), addEventListener:(_,fn)=>window.fromHost=fn};
    });
    createInterface({input:proc.stdout}).on("line",line=>{
      page.evaluate(data=>window.fromHost({data}),JSON.parse(line)).catch(err=>errors.push(err.message));
    });
    await page.setContent(html);
    await visible("今天想让团队完成什么");
    await checkWidth();
    await snap("home");
    await act("team");await visible("成员设置");await snap("team");
    await act("add");await page.fill('[data-k="name"]',"审阅");
    await page.fill('[data-k="role"]',"范围核对");await act("saveTeam");
    await visible("范围核对");
    await act("settings");await visible("API 基础地址");await act("saveSettings");
    await visible("已更新本项目");
    await act("home");
    await act("example");
    await page.evaluate(()=>window.fromHost({data:{project:pid,clips:[
      {place:"不共享.txt",text:"hidden"},
      {place:"纪要.docx 第 3 段",text:'<img onerror="alert(1)" src="x">'}
    ]}}));
    await page.locator('.clip input').last().check();
    await act("include");
    assert.match(await page.inputValue("#extraText"),/^\[S1\] 纪要/);
    await act("start");
    await visible("梳理要点");await snap("progress");
    await tab("chat");
    await page.fill("#chatText","@苏禾 风险有哪些？");await act("chat");
    await visible("已收到关于");
    await tab("board");
    await visible("查看成果");
    assert.equal(await page.locator("img").count(),0);
    await tab("result");await visible("交付成果");await act("revise");
    await page.fill("#feedback","增加核对项");await act("revision");await visible("本轮待落实");
    await act("accept");await visible("已验收");
    await page.setViewportSize({width:842,height:640});await checkWidth();
    await act("home");await checkWidth();await snap("small");
    await act("projects");await act("newProject");
    await page.fill("#pName","隔离项目");await act("create");
    await visible("隔离项目");
    assert.equal(await page.locator(".card").count(),1);
    assert.equal(await page.locator(".record").count(),0);
    assert.deepEqual(errors,[]);
    console.log("PASS desktop UI ↔ .NET worker, new project, edit team, goal, @chat, review, revision, acceptance, compact layout");
  }catch(e){
    await snap("failure");
    throw e;
  }finally{
    proc.stdin.end();
    await browser.close();
  }
})().catch(e=>{console.error(e);process.exitCode=1});
