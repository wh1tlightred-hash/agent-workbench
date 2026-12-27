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

from http_smoke import require, running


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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "debug" / (
        "agent-workbench.exe" if os.name == "nt" else "agent-workbench"
    )
    parser.add_argument("--binary", type=Path, default=default)
    parser.add_argument("--browser-executable", type=Path)
    parser.add_argument("--screenshot", type=Path)
    a = parser.parse_args()
    browser_exercise(a.binary.resolve(strict=True), a.browser_executable, a.screenshot)
