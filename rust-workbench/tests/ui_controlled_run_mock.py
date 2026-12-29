#!/usr/bin/env python3
"""Actual bundled HTML / JS in Chromium; mock v1 Tauri IPC ONLY.

No genuine native host, provider, account, process execution or external network
is tested. This checks native-v1 UI contract handling, not backend acceptance.
Requires Python Playwright and a preinstalled Chromium executable.
"""
import argparse
import json
from pathlib import Path
from urllib.parse import urlsplit
from playwright.sync_api import expect, sync_playwright

WEB = Path(__file__).resolve().parents[1] / "web"
ORIGIN = "http://127.0.0.1:41893"
RUN_ID, WORK_ID, REVIEW_ID = "a"*32, "b"*32, "c"*32
WORK_HASH, REVIEW_HASH = "d"*64, "e"*64
MARKER = "awb-controlled-run-pending-v1"

MOCK = """
window.mock = {status: INITIAL, calls: [], next: null, error: null};
window.__TAURI__ = {core:{invoke: async (cmd,args) => {
  if (cmd === "state") return {workspace_instance:"1".repeat(32),team_version:1,goals:[],team:[],events:[],approvals:[]};
  if (cmd === "workbench_run_status") {
    if (window.mock.statusError) throw Error("mock missing facade");
    return structuredClone(window.mock.status);
  }
  if (!["workbench_run_start","workbench_run_cancel","workbench_run_decide"].includes(cmd)) throw Error("unexpected command");
  window.mock.calls.push({cmd,args:structuredClone(args)});
  if (window.mock.next) window.mock.status = window.mock.next;
  const error = window.mock.error;
  window.mock.next = null; window.mock.error = null;
  if (error) throw {code:error};
  return structuredClone(window.mock.status);
}}};
"""

def status(rev="v1.1", mode="local_cli", run=None, actions=None):
    return {"version":1,"revision":rev,"mode":mode,"supportedRoles":[] if mode=="unavailable" else ["worker","reviewer"],
            "run":run,"allowedActions":actions or [],
            "reason":"runtime_not_connected" if mode=="unavailable" else None}

def stage(id, state, output=None, digest=None):
    return {"id":id,"state":state,"output":output,"artifactDigest":digest}

def run(phase, worker=None, reviewer=None):
    return {"id":RUN_ID,"brief":"中文任务简报","phase":phase,"worker":worker,"reviewer":reviewer,"note":None}

def route_static(route):
    url=urlsplit(route.request.url)
    if f"{url.scheme}://{url.netloc}" != ORIGIN:
        raise AssertionError("Unexpected request "+route.request.url)
    name=url.path.lstrip("/") or "index.html"
    mime={"index.html":"text/html; charset=utf-8","app.js":"application/javascript; charset=utf-8","styles.css":"text/css; charset=utf-8"}
    if name=="api/state":
        assert route.request.method=="GET","Browser preview attempted mutation"
        route.fulfill(status=200,body=json.dumps({"workspace_instance":"1"*32,"team_version":1,
                      "goals":[],"team":[],"events":[],"approvals":[]}),content_type="application/json")
    elif name=="favicon.ico":
        route.fulfill(status=204,body="")
    elif name in mime:
        route.fulfill(status=200,body=(WEB/name).read_bytes(),content_type=mime[name])
    else:
        raise AssertionError("Unexpected local route: "+name)

def new_page(browser, initial=None, viewport=(1360,900), broken=False):
    ctx=browser.new_context(viewport={"width":viewport[0],"height":viewport[1]})
    ctx.route("**/*",route_static)
    if initial is not None:
        ctx.add_init_script(MOCK.replace("INITIAL",json.dumps(initial,ensure_ascii=False)))
        if broken:
            ctx.add_init_script("window.addEventListener('DOMContentLoaded',()=>{window.mock.statusError=true;});")
    page=ctx.new_page()
    errors=[]
    page.on("pageerror",lambda e:errors.append(str(e)))
    page.goto(ORIGIN+"/",wait_until="domcontentloaded")
    return page,ctx,errors

def btn(p,name):
    return p.locator("#run-"+name)

def assert_disabled(p):
    for id in ["start","handoff","accept","changes","cancel"]:
        expect(btn(p,id)).to_be_disabled()

def mock_state(p,value):
    p.evaluate("(s)=>window.mock.status=s",value)
    btn(p,"refresh").click()

def next_action(p,value,error=None):
    p.evaluate("([s,e])=>{window.mock.next=s;window.mock.error=e}",[value,error])

def calls(p):
    return p.evaluate("window.mock.calls")

def last_request(p,command,exact):
    value=calls(p)[-1]
    assert value["cmd"]=="workbench_run_"+command,value
    args=value["args"]
    assert set(args)=={"request"}
    req=args["request"].copy()
    request_id=req.pop("requestId")
    assert len(request_id)==32 and all(c in "0123456789abcdef" for c in request_id)
    assert req=={"version":1,**exact},req
    return request_id

def check(browser,screenshot=None):
    # Browser preview never uses the native facade, including programmatic form submit.
    p,c,errors=new_page(browser)
    expect(btn(p,"message")).to_contain_text("浏览器离线演示")
    assert_disabled(p)
    expect(btn(p,"refresh")).to_be_disabled()
    p.locator("#run-form").evaluate("(e)=>e.dispatchEvent(new Event('submit',{cancelable:true}))")
    assert not errors,errors
    c.close()

    # The actual S1 response; no fake dispatch even if JS submit is invoked.
    p,c,errors=new_page(browser,status("v1.offline","unavailable"))
    expect(btn(p,"mode")).to_have_text("尚未开放")
    expect(btn(p,"message")).to_contain_text("尚未连接")
    assert_disabled(p)
    p.locator("#run-form").evaluate("(e)=>e.dispatchEvent(new Event('submit',{cancelable:true}))")
    assert calls(p)==[]
    # Missing facade / incompatible status / unknown action must remain disabled.
    p.evaluate("window.mock.statusError=true")
    btn(p,"refresh").click()
    expect(btn(p,"mode")).to_have_text("不可用")
    assert_disabled(p)
    p.evaluate("window.mock.statusError=false")
    mock_state(p,{**status(actions=["start_worker"]),"allowedActions":["start_worker","new_action"]})
    expect(btn(p,"message")).to_contain_text("尚未取得有效")
    assert_disabled(p)
    mock_state(p,status(mode="synthetic",actions=["start_worker"]))
    expect(btn(p,"mode")).to_have_text("合成预览 · 非真实")
    assert not errors,errors
    c.close()

    # Successful typed MOCK Worker -> handoff -> Reviewer -> exact approval.
    ready=status(actions=["start_worker"])
    p,c,errors=new_page(browser,ready)
    expect(btn(p,"mode")).to_have_text("本机 CLI")
    p.locator("#run-brief").fill("汉"*400)  # 400 chars but 1200 UTF-8 bytes.
    expect(btn(p,"start")).to_be_disabled()
    p.locator("#run-brief").fill("中文任务简报")
    expect(btn(p,"start")).to_be_enabled()
    p.once("dialog",lambda d:d.dismiss())
    btn(p,"start").click()
    assert calls(p)==[]
    executing=status("v1.2",run=run("running",stage(WORK_ID,"running")),actions=["cancel"])
    next_action(p,executing)
    p.once("dialog",lambda d:d.accept())
    btn(p,"start").click()
    expect(btn(p,"phase")).to_have_text("执行中")
    start_id=last_request(p,"start",{"expectedRevision":"v1.1","role":"worker","brief":"中文任务简报"})
    expect(btn(p,"cancel")).to_be_enabled()
    expect(btn(p,"start")).to_be_disabled()
    # Contradictory missing artifact proof fails closed even if host exposes handoff.
    missing=status("v1.3",run=run("awaiting_handoff",stage(WORK_ID,"succeeded","输出",None)),actions=["handoff"])
    mock_state(p,missing)
    expect(btn(p,"phase")).to_have_text("等待交接")
    expect(btn(p,"handoff")).to_be_disabled()
    payload="<img src=x onerror=alert(1)> 只读原文"
    completed=stage(WORK_ID,"succeeded",payload,WORK_HASH)
    waiting=status("v1.4",run=run("awaiting_handoff",completed),actions=["handoff","cancel"])
    mock_state(p,waiting)
    expect(btn(p,"handoff")).to_be_enabled()
    expect(btn(p,"artifacts")).to_contain_text(payload)
    expect(btn(p,"artifacts").locator("img")).to_have_count(0)
    reviewing=status("v1.5",run=run("running",completed,stage(REVIEW_ID,"running")),actions=["cancel"])
    next_action(p,reviewing)
    p.once("dialog",lambda d:d.accept())
    btn(p,"handoff").click()
    expect(btn(p,"reviewer-step")).to_have_text("执行中")
    handoff_id=last_request(p,"decide",{"expectedRevision":"v1.4","decision":"handoff","runId":RUN_ID,"workerArtifact":WORK_HASH,"reviewerArtifact":None})
    expect(btn(p,"accept")).to_be_disabled()
    reviewed=stage(REVIEW_ID,"succeeded","独立复核通过",REVIEW_HASH)
    awaiting=status("v1.6",run=run("awaiting_acceptance",completed,reviewed),actions=["accept","request_changes"])
    mock_state(p,awaiting)
    expect(btn(p,"accept")).to_be_enabled()
    if screenshot:
        # Visibly distinguish synthetic evidence when a screenshot is requested.
        mock_state(p,{**awaiting,"mode":"synthetic"})
        expect(btn(p,"mode")).to_have_text("合成预览 · 非真实")
        p.screenshot(path=screenshot)
        mock_state(p,awaiting)
        expect(btn(p,"mode")).to_have_text("本机 CLI")
    accepted=status("v1.7",run=run("accepted",completed,reviewed),actions=["start_worker"])
    next_action(p,accepted)
    btn(p,"accept").click()
    expect(btn(p,"phase")).to_have_text("验收通过")
    accept_id=last_request(p,"decide",{"expectedRevision":"v1.6","decision":"accept","runId":RUN_ID,"workerArtifact":WORK_HASH,"reviewerArtifact":REVIEW_HASH})
    assert len({start_id,handoff_id,accept_id})==3
    assert p.evaluate("(key)=>localStorage.getItem(key)",MARKER) is None
    expect(btn(p,"artifacts")).to_contain_text("独立复核通过")
    # Fixture cancellation is a distinct typed call, not synthetic finish.
    mock_state(p,executing)
    expect(btn(p,"cancel")).to_be_enabled()
    canceled=status("v1.8",run=run("cancelled",stage(WORK_ID,"cancelled")),actions=["start_worker"])
    next_action(p,canceled)
    btn(p,"cancel").click()
    expect(btn(p,"phase")).to_have_text("已取消")
    last_request(p,"cancel",{"expectedRevision":"v1.2","runId":RUN_ID})
    assert not errors,errors
    c.close()

    # Typed pre-dispatch rejection permits a NEW user action, not a resend.
    p,c,errors=new_page(browser,ready)
    expect(btn(p,"mode")).to_have_text("本机 CLI")
    p.locator("#run-brief").fill("中文任务简报")
    next_action(p,ready,error="action_not_allowed")
    p.once("dialog",lambda d:d.accept())
    btn(p,"start").click()
    expect(btn(p,"message")).to_contain_text("明确拒绝")
    expect(btn(p,"start")).to_be_enabled()
    assert len(calls(p))==1
    # Lost/unknown response: no retry, stale status does not unlock writes; persists reload.
    next_action(p,ready,error="state_unknown")
    p.once("dialog",lambda d:d.accept())
    btn(p,"start").click()
    expect(btn(p,"message")).to_contain_text("上一操作结果尚未确认")
    assert_disabled(p)
    expect(btn(p,"acknowledge")).to_be_hidden()
    raw=p.evaluate("(key)=>localStorage.getItem(key)",MARKER)
    assert set(json.loads(raw))=={"requestId","expectedRevision","action"}
    assert len(calls(p))==2
    p.reload(wait_until="domcontentloaded")
    expect(btn(p,"message")).to_contain_text("上一操作结果尚未确认")
    assert_disabled(p)
    assert calls(p)==[]
    mock_state(p,executing)
    expect(btn(p,"acknowledge")).to_be_visible()
    assert_disabled(p)
    p.once("dialog",lambda d:d.accept())
    btn(p,"acknowledge").click()
    expect(btn(p,"cancel")).to_be_enabled()
    assert calls(p)==[]
    assert not errors,errors
    c.close()

    # Minimum supported desktop size: UI fits horizontally; key controls present.
    p,c,errors=new_page(browser,status("v1.6",run=run("awaiting_acceptance",completed,reviewed),actions=["accept","request_changes"]),viewport=(860,580))
    expect(btn(p,"accept")).to_be_enabled()
    assert p.evaluate("document.documentElement.scrollWidth <= innerWidth"),"overflow at 860px"
    expect(btn(p,"brief")).to_be_disabled()
    assert not errors,errors
    c.close()

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("--chromium",default="/usr/bin/chromium")
    parser.add_argument("--screenshot",help="Optional screenshot of MOCK reviewed state, not native proof")
    opts=parser.parse_args()
    with sync_playwright() as pw:
        b=pw.chromium.launch(headless=True,executable_path=opts.chromium)
        try:
            check(b,opts.screenshot)
            print("PASS controlled-run v1 UI (actual HTML/JS, mock-only Tauri): denied/unavailable/incompatible, typed handoff/approval/cancel, proof guard, explicit consent, UTF-8 bound, lost reply/reload no resend, narrow layout.")
        finally:
            b.close()
