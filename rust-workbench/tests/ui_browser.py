#!/usr/bin/env python3
"""Playwright acceptance of the local Rust preview's actual bundled UI.

Requires Python Playwright and Chromium. This test never accesses external sites.
Use --screenshot PATH to save a synthetic-data screenshot after all checks pass.
"""

import argparse
import os
import tempfile
from pathlib import Path
from urllib.parse import urlsplit

from http_smoke import require, running, free_port


def browser_exercise(binary, executable=None, screenshot=None):
    from playwright.sync_api import expect, sync_playwright

    with tempfile.TemporaryDirectory(prefix="awb-ui-") as temp:
        db = Path(temp) / "ui-smoke.db"
        with running(binary, db) as client, sync_playwright() as p:
            opts = {"headless": True}
            if executable:
                opts["executable_path"] = str(executable)
            browser = p.chromium.launch(**opts)
            context = browser.new_context(viewport={"width": 1360, "height": 950})
            errors, external, bad_responses = [], [], []
            origin = urlsplit(client.origin)
            def restrict(route):
                url = urlsplit(route.request.url)
                if url.scheme == origin.scheme and url.netloc == origin.netloc:
                    route.continue_()
                else:
                    external.append(route.request.url)
                    route.abort()
            context.route("**/*", restrict)

            def observed_page():
                page = context.new_page()
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.on("console", lambda m: errors.append(m.text) if m.type == "error"
                        and not m.location.get("url", "").endswith("/favicon.ico") else None)
                page.on("response", lambda r: bad_responses.append((r.status, r.url))
                        if r.status >= 400 and not r.url.endswith("/favicon.ico") else None)
                return page

            def write(page, path, action):
                with page.expect_response(
                    lambda r: r.request.method == "POST" and urlsplit(r.url).path == path
                ) as info:
                    action()
                response = info.value
                require(response.status == 200, f"{path} failed via UI: {response.status} {response.text()[:300]}")
                return response.json()

            try:
                page = observed_page()
                page.goto(client.origin + "/", wait_until="domcontentloaded")
                expect(page.locator("#connection")).to_have_text("本地服务已连接")
                page.keyboard.press("Tab")
                expect(page.locator("a.skip")).to_be_focused()
                page.keyboard.press("Enter")
                expect(page.locator("#main")).to_be_focused()

                # Customizing a saved team should modify the actual server, not just local UI.
                page.locator("#edit-team").click()
                expect(page.locator("#team-editor")).to_be_visible()
                page.locator("#team-name").fill("浏览器协作演示")
                page.locator("#team-parallelism").fill("3")
                page.locator("#add-member").click()
                cards = page.locator("#member-editor-list .edit-member")
                expect(cards).to_have_count(4)
                added = cards.last
                added.get_by_label("名称", exact=True).fill("浏览器评审员")
                added.get_by_label("职责（选填）", exact=True).fill("交叉复核")
                added.get_by_label("小组（选填）", exact=True).fill("复核组")
                # Trigger name change and refresh reviewer menu before selecting it.
                added.get_by_label("提示词（选填）", exact=True).fill("只做离线演示")
                worker = cards.nth(1)
                worker.get_by_label("小组（选填）", exact=True).fill("试验组")
                worker.locator('select[data-reviewer-index="1"]').select_option("浏览器评审员")
                data = write(page, "/api/team", lambda: page.locator("#save-team").click())
                require(data["team_config"]["name"] == "浏览器协作演示", "Team name not saved")
                require(data["team_config"]["parallelism"] == 3, "Parallelism not saved")
                expect(page.locator("#team-editor")).to_be_hidden()
                expect(page.locator("#team-summary")).to_contain_text("浏览器协作演示")
                expect(page.locator("#team-list")).to_contain_text("浏览器评审员")

                # Run a named group whose reviewer belongs to another group.
                page.locator("#goal-title").fill("跨组协作验收")
                page.locator("#goal-mode").select_option("group")
                page.locator("#goal-group").select_option("试验组")
                data = write(page, "/api/goals", lambda: page.locator("#create-goal").click())
                goal = next(g for g in data["goals"] if g["title"] == "跨组协作验收")
                require(goal["dispatch_mode"] == "group" and goal["group"] == "试验组", "Group dispatch not saved")
                expect(page.locator("#goal-summary")).to_contain_text("指定小组 · 试验组")
                expect(page.locator("#workflow-body")).to_contain_text("浏览器评审员")
                data = write(page, "/api/demo/run",
                             lambda: page.get_by_role("button", name="开始本地演示", exact=True).click())
                done = next(g for g in data["goals"] if g["id"] == goal["id"])
                require(done["status"] == "done" and all(j["state"] == "done" for j in done["jobs"]),
                        "UI dispatch failed")
                expect(page.get_by_role("button", name="演示已完成", exact=True)).to_be_disabled()
                expect(page.locator("#workflow-body")).to_contain_text("查看任务产出")
                expect(page.locator("#approval-list")).to_contain_text("待处理")

                # Add two real milestones, wire a dependency, then edit the first.
                page.locator("#add-milestone").click()
                expect(page.locator("#milestone-editor")).to_be_visible()
                page.locator("#ms-name").fill("准备数据")
                page.locator("#ms-owner").fill("浏览器评审员")
                page.locator("#ms-due").fill("2030-01-10")
                page.locator("#ms-goal").select_option(str(goal["id"]))
                data = write(page, "/api/milestones", lambda: page.locator("#save-milestone").click())
                first = next(i for i in data["schedule"]["items"] if i["name"] == "准备数据")
                expect(page.locator("#milestone-editor")).to_be_hidden()
                page.locator("#add-milestone").click()
                page.locator("#ms-name").fill("验收数据")
                page.locator("#ms-owner").fill("负责人")
                page.locator("#ms-due").fill("2030-01-14")
                page.locator("#ms-deps").get_by_label(f"#{first['id']} 准备数据").check()
                data = write(page, "/api/milestones", lambda: page.locator("#save-milestone").click())
                second = next(i for i in data["schedule"]["items"] if i["name"] == "验收数据")
                require(second["depends"] == [first["id"]], "UI did not save dependency")
                target = page.locator("#milestone-list .milestone").filter(
                    has=page.get_by_role("heading", name=f"#{first['id']} 准备数据", exact=True))
                target.get_by_role("button", name="编辑", exact=True).click()
                page.locator("#ms-due").fill("2030-01-12")
                page.locator("#ms-state").select_option("done")
                page.locator("#ms-evidence").fill("检查通过（合成数据）")
                data = write(page, "/api/milestones", lambda: page.locator("#save-milestone").click())
                edited = next(i for i in data["schedule"]["items"] if i["id"] == first["id"])
                require(edited["due"] == "2030-01-12" and edited["state"] == "done", "Milestone edit not persisted")
                expect(page.locator("#milestone-list")).to_contain_text("检查通过（合成数据）")
                expect(page.locator("#milestone-editor")).to_be_hidden()

                # A malicious-looking title must be literal text in the actual browser DOM.
                # The input is intentionally inert, with no credential or external URL.
                payload = '<img src="/xss-probe" onerror="window.xssProbe=1">'
                page.locator("#goal-title").fill(payload)
                page.locator("#goal-mode").select_option("all")
                write(page, "/api/goals", lambda: page.locator("#create-goal").click())
                expect(page.locator("#goal-summary .current-title")).to_have_text(payload)
                require(page.locator("#goal-summary img, #goal-list img").count() == 0,
                        "User title was parsed as HTML")
                require(page.evaluate("typeof window.xssProbe === 'undefined'"), "XSS probe executed")
                page.locator("#goal-list .goal-button").filter(has_text="跨组协作验收").click()
                expect(page.locator("#goal-summary .current-title")).to_have_text("跨组协作验收")

                # Responsive check on a separate browser tab using the same durable state.
                mobile = observed_page()
                mobile.set_viewport_size({"width":390, "height":844})
                mobile.goto(client.origin + "/", wait_until="domcontentloaded")
                expect(mobile.locator("#connection")).to_have_text("本地服务已连接")
                expect(mobile.locator("#goal-list")).to_contain_text("跨组协作验收")
                require(mobile.evaluate("document.documentElement.scrollWidth <= window.innerWidth + 1"),
                        "390px saved-state page has horizontal overflow")
                mobile.locator("#edit-team").click()
                expect(mobile.locator("#team-editor")).to_be_visible()
                require(mobile.evaluate("document.documentElement.scrollWidth <= window.innerWidth + 1"),
                        "390px team editor has horizontal overflow")
                mobile.close()

                require(not errors, f"Browser/console errors: {errors}")
                require(not external, f"Unexpected external web requests: {external}")
                require(not bad_responses, f"Unexpected HTTP errors: {bad_responses}")
                if screenshot:
                    page.evaluate("window.scrollTo(0, 0)")
                    page.screenshot(path=str(screenshot), full_page=True, animations="disabled")
            finally:
                context.close()
                browser.close()
    print("PASS: actual Chromium UI, team edit, group execution, milestone edit, literal XSS probe, keyboard and 390px layout")


def browser_lost_reply(binary,executable=None):
    """True committed response loss and explicit retry through the actual UI."""
    from playwright.sync_api import expect,sync_playwright
    with tempfile.TemporaryDirectory(prefix="awb-ui-receipt-") as temp,sync_playwright() as p:
        path=Path(temp)/"receipt.sqlite";port=free_port()
        browser=p.chromium.launch(headless=True,**({"executable_path":str(executable)} if executable else {}))
        try:
            page=browser.new_page();posts=[];mode=["drop_commit"]
            def intercept(route):
                req=route.request
                if req.method!="POST":route.continue_();return
                headers=req.all_headers()
                posts.append((headers["x-workbench-client"],headers["x-workbench-request-seq"],req.post_data))
                kind,mode[0]=mode[0],"normal"
                if kind=="drop_commit":
                    actual=route.fetch(timeout=10000)
                    require(actual.status==200 and actual.json()["mutation_receipt"]["replayed"] is False,"Missing durable commit")
                    route.abort()
                elif kind=="drop_send":route.abort()
                else:route.continue_()
            page.route("**/api/goals",intercept)
            with running(binary,path,port=port) as c:
                page.goto(c.origin+"/",wait_until="domcontentloaded")
                expect(page.locator("#create-goal")).to_be_enabled()
                title="持久回执 — 雪"
                page.locator("#goal-title").fill(title);page.locator("#create-goal").click()
                expect(page.locator("#connection")).to_have_text("连接中断")
                expect(page.locator("#create-goal")).to_be_disabled()
                stored=page.evaluate("sessionStorage.getItem('awb-request-client-v1')")
                require(title not in stored and "payload" not in stored,"Private body persisted")
                goals=c.data("GET","/api/state")["goals"]
                require(len(goals)==1 and goals[0]["title"]==title,"Commit missing before drop")
                require(len(posts)==1,"Automatic retransmission")
            with running(binary,path,port=port) as c:
                page.reload(wait_until="domcontentloaded")
                expect(page.locator("#notice")).to_contain_text("回执已核对")
                expect(page.locator("#create-goal")).to_be_enabled()
                expect(page.locator(".current-title")).to_have_text(title)
                require(len(posts)==1 and len(c.data("GET","/api/state")["goals"])==1,"Duplicate after restart/reload")
                new_id=page.evaluate("JSON.parse(sessionStorage.getItem('awb-request-client-v1')).id")
                require(new_id!=posts[0][0],"Recovery reused previous document's write identity")
                mode[0]="drop_commit";page.locator("#goal-title").fill("同页丢包");page.locator("#create-goal").click()
                expect(page.locator("#connection")).to_have_text("连接中断")
                page.locator("#refresh").click()
                expect(page.locator("#notice")).to_contain_text("回执已核对")
                expect(page.locator("#goal-title")).to_have_value("")
                require(len(posts)==2 and len(c.data("GET","/api/state")["goals"])==2,"Duplicate same-page")
                mode[0]="drop_send";page.locator("#goal-title").fill("未到达");page.locator("#create-goal").click()
                expect(page.locator("#connection")).to_have_text("连接中断")
                require(len(c.data("GET","/api/state")["goals"])==2,"Dropped send reached host")
                dialogs=[]
                def confirm(dialog):dialogs.append(dialog.message);dialog.accept()
                page.on("dialog",confirm);page.locator("#refresh").click()
                expect(page.locator("#notice")).to_contain_text("同一请求回执已确认")
                expect(page.locator("#goal-title")).to_have_value("")
                require(dialogs and "相同请求编号" in dialogs[0] and len(posts)==4 and posts[-1]==posts[-2],"Retry lacked confirmation or changed identity")
                require(len(c.data("GET","/api/state")["goals"])==3,"Explicit retry not applied once")
        finally:browser.close()
    print("PASS: browser committed response loss, restart, same-page recovery and explicit same-ID retry")


def browser_definite_rejection_and_duplicate_tabs(binary,executable=None):
    """Real browser: normal 409 unblocks controls; copied tab metadata cannot replay another tab."""
    import json
    from playwright.sync_api import expect,sync_playwright
    with tempfile.TemporaryDirectory(prefix="awb-ui-isolation-") as temp:
        with running(binary,Path(temp)/"isolation.sqlite") as c,sync_playwright() as p:
            browser=p.chromium.launch(headless=True,**({"executable_path":str(executable)} if executable else {}))
            try:
                cfg=c.data("GET","/api/state")["team_config"];cfg["parallelism"]=1
                c.data("POST","/api/team",obj={"team":cfg})
                a=c.data("POST","/api/goals",obj={"title":"容量 A","mode":"all"})["goals"][-1]["id"]
                b=c.data("POST","/api/goals",obj={"title":"等待 B","mode":"all"})["goals"][-1]["id"]
                c.data("POST","/api/execution",obj={"goal_id":a,"command_id":1,"action":"start"})
                s0=c.data("POST","/api/execution",obj={"goal_id":a,"command_id":2,"action":"claim"})
                job=next(j for g in s0["goals"] if g["id"]==a for j in g["jobs"] if j["state"]=="running")
                context=browser.new_context()
                page=context.new_page();page.goto(c.origin+"/",wait_until="domcontentloaded")
                expect(page.locator(".current-title")).to_have_text("等待 B")
                expect(page.locator("#create-goal")).to_be_enabled()
                with page.expect_response(lambda r:r.request.method=="POST" and r.url.endswith("/api/demo/run")) as result:
                    page.get_by_role("button",name="开始本地演示",exact=True).click()
                refused=result.value
                require(refused.status==409 and refused.json()["definitive_rejection"] is True,"Domain rejection not definitive")
                expect(page.locator("#notice")).to_contain_text("此操作未提交")
                expect(page.locator("#connection")).to_have_text("本地服务已连接")
                expect(page.locator("#create-goal")).to_be_enabled()
                require(page.evaluate("JSON.parse(sessionStorage.getItem('awb-request-client-v1')).pending") is None,"Rejected request locks page")
                page.locator(f'[data-goal-id="{a}"]').click()
                page.locator(f'[data-execution-action="stop"][data-execution-job-id="{job["id"]}"]').click()
                expect(page.locator("#notice")).to_contain_text("已同步")
                page.locator(f'[data-goal-id="{b}"]').click()
                page.get_by_role("button",name="开始本地演示",exact=True).click()
                expect(page.get_by_role("button",name="演示已完成",exact=True)).to_be_disabled()
                # Exact sessionStorage clone before startup, like a browser duplicate.
                old=page.evaluate("sessionStorage.getItem('awb-request-client-v1')")
                duplicate=context.new_page()
                duplicate.add_init_script("sessionStorage.setItem('awb-request-client-v1',"+json.dumps(old)+")")
                duplicate.goto(c.origin+"/",wait_until="domcontentloaded")
                expect(duplicate.locator("#create-goal")).to_be_enabled()
                identity=lambda x:x.evaluate("JSON.parse(sessionStorage.getItem('awb-request-client-v1')).id")
                require(identity(page)!=identity(duplicate),"Duplicated tab reused a live request identity")
                def create(target,title):
                    target.locator("#goal-title").fill(title)
                    with target.expect_response(lambda r:r.request.method=="POST" and r.url.endswith("/api/goals")) as info:
                        target.locator("#create-goal").click()
                    require(info.value.status==200 and info.value.json()["mutation_receipt"]["replayed"] is False,"Independent intent falsely replayed/conflicted")
                    expect(target.locator(".current-title")).to_have_text(title)
                for target,title in [(page,"same"),(duplicate,"same"),(page,"different A"),(duplicate,"different B")]:create(target,title)
                goals=c.data("GET","/api/state")["goals"]
                require(sum(g["title"]=="same" for g in goals)==2 and len(goals)==6,"Distinct same/different intents not preserved")

                attempts=[]
                def lost(route):
                    if route.request.method=="POST":
                        attempts.append(route.request.url)
                        actual=route.fetch()
                        require(actual.status==200,"Missing committed response")
                        route.abort()
                    else:route.continue_()
                page.route("**/api/goals",lost)
                page.locator("#goal-title").fill("pending original")
                page.locator("#create-goal").click()
                expect(page.locator("#connection")).to_have_text("连接中断")
                copied=page.evaluate("sessionStorage.getItem('awb-request-client-v1')")
                fork=context.new_page()
                fork.add_init_script("sessionStorage.setItem('awb-request-client-v1',"+json.dumps(copied)+")")
                fork.goto(c.origin+"/",wait_until="domcontentloaded")
                expect(fork.locator("#notice")).to_contain_text("另一个标签页持有待确认请求")
                expect(fork.locator("#create-goal")).to_be_disabled()
                require(len(c.data("GET","/api/state")["goals"])==7,"Pending clone posted automatically")
                fork.on("dialog",lambda d:d.accept())
                fork.locator("#refresh").click()
                expect(fork.locator("#create-goal")).to_be_enabled()
                require(identity(fork)!=identity(page),"Confirmed clone fork kept old ID")
                # Silent polling, if it already resolved the receipt, is
                # allowed; it must never cause another POST.
                if page.evaluate("JSON.parse(sessionStorage.getItem('awb-request-client-v1')).pending") is not None:
                    page.locator("#refresh").click()
                    expect(page.locator("#notice")).to_contain_text("回执已核对")
                expect(page.locator("#create-goal")).to_be_enabled()
                require(len(attempts)==1 and len(c.data("GET","/api/state")["goals"])==7,"Fork changed original pending outcome")
                # Critical sequential stale clone: capture CLEAN identity,
                # let A commit the copied sequence, close A, then launch B.
                # B must not reuse that now-unlocked client ID/sequence.
                page.unroute("**/api/goals",lost)
                stale=page.evaluate("sessionStorage.getItem('awb-request-client-v1')")
                original_id=identity(page)
                create(page,"after-close same")
                page.close()
                late=context.new_page()
                late.add_init_script("sessionStorage.setItem('awb-request-client-v1',"+json.dumps(stale)+")")
                late.goto(c.origin+"/",wait_until="domcontentloaded")
                expect(late.locator("#create-goal")).to_be_enabled()
                require(identity(late)!=original_id,"Closed-original stale copy regained old write identity")
                create(late,"after-close same");create(late,"after-close different")
                goals=c.data("GET","/api/state")["goals"]
                require(sum(g["title"]=="after-close same" for g in goals)==2 and len(goals)==10,"Sequential copied identity falsely replayed new intent")

                # First HTTP send is intentionally delivered an unexpected
                # replay receipt by a transport fault. Never claim success.
                collision=context.new_page()
                def unexpected_replay(route):
                    if route.request.method=="POST":
                        original=route.fetch()
                        repeated=route.fetch()
                        require(original.json()["mutation_receipt"]["replayed"] is False and repeated.json()["mutation_receipt"]["replayed"] is True,"Collision fixture incorrect")
                        route.fulfill(response=repeated)
                    else:route.continue_()
                collision.route("**/api/goals",unexpected_replay)
                collision.goto(c.origin+"/",wait_until="domcontentloaded")
                expect(collision.locator("#create-goal")).to_be_enabled()
                collision.locator("#goal-title").fill("unexpected replay")
                collision.locator("#create-goal").click()
                expect(collision.locator("#notice")).to_contain_text("首次提交收到旧回执")
                expect(collision.locator("#create-goal")).to_be_disabled()
                require(collision.evaluate("JSON.parse(sessionStorage.getItem('awb-request-client-v1')).pending.collision") is True,"Unexpected replay marker not durable")
                collision.reload(wait_until="domcontentloaded")
                expect(collision.locator("#notice")).to_contain_text("旧回执身份冲突")
                expect(collision.locator("#create-goal")).to_be_disabled()
                collision.on("dialog",lambda d:d.accept())
                collision.locator("#refresh").click()
                expect(collision.locator("#create-goal")).to_be_enabled()
                require(len(c.data("GET","/api/state")["goals"])==11,"Collision recovery posted new mutation")
                context.close()
            finally:browser.close()
    print("PASS: real Chromium definitive business conflicts and independent duplicated tabs")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "debug" / (
        "agent-workbench.exe" if os.name == "nt" else "agent-workbench"
    )
    parser.add_argument("--binary", type=Path, default=default)
    parser.add_argument("--browser-executable", type=Path)
    parser.add_argument("--screenshot", type=Path)
    a = parser.parse_args()
    binary=a.binary.resolve(strict=True)
    browser_exercise(binary,a.browser_executable,a.screenshot)
    browser_lost_reply(binary,a.browser_executable)
    browser_definite_rejection_and_duplicate_tabs(binary,a.browser_executable)
