#!/usr/bin/env python3
"""Offline HTTP acceptance test for customizable teams and snapshot-scoped planning."""

import argparse
import copy
import os
import tempfile
from pathlib import Path

from http_smoke import require, running, semantic_state


def member(name, *, group="", reviewer="", role="任务执行", provider="demo"):
    return dict(name=name, role=role, prompt="", provider=provider,
                model="", readBrief=False, reviewer=reviewer, group=group)


def team_definition():
    return dict(name="跨组验收", lead="负责人", parallelism=3, members=[
        member("负责人", group="协调组", role="负责人"),
        member("分析员甲", group="分析组", reviewer="复核员", role="分析甲"),
        member("分析员乙", group="分析组", role="分析乙"),
        member("复核员", group="质量组", role="独立审查"),
        member("旁组成员", group="其他组"),
    ])


def saved_team(client, team):
    before = client.data("GET", "/api/state")
    state = client.data("POST", "/api/team", obj={"team": team, "expected_version": before["team_version"]})
    require(state["team_version"] == before["team_version"] + 1, "Team revision did not increment")
    require({x["name"] for x in state["team"]} == {x["name"] for x in team["members"]},
            "Team member view does not reflect configuration")
    require(all(x["provider"] == "demo" for x in state["team"]), "Unexpected provider")
    if state.get("team_config") is not None:
        config = state["team_config"]
        require(config["name"] == team["name"] and config["lead"] == team["lead"],
                "Team configuration not updated")
        require(config["parallelism"] == team["parallelism"], "Parallelism not saved")
    return state


def reject_without_mutation(client, path, obj):
    before = client.data("GET", "/api/state")
    client.reject("POST", path, obj=obj)
    require(client.data("GET", "/api/state") == before, f"Invalid input changed state: {path}")


def goal_at(state, goal_id):
    return next(g for g in state["goals"] if g["id"] == goal_id)


def add_goal(client, mode, title, **extra):
    state = client.data("POST", "/api/goals", obj=dict(title=title, mode=mode, **extra))
    goal = next(g for g in state["goals"] if g["title"] == title)
    require(goal["status"] == "queued", "Goal should be queued")
    require(goal["dispatch_mode"] == mode and goal["team_snapshot"] == state["team_config"],
            "Goal mode or full team snapshot not saved")
    if mode == "group":
        require(goal["group"] == extra["group"], "Group not saved")
    return goal


def validate_graph(goal):
    jobs = goal["jobs"]
    indexed = {j["id"]: j for j in jobs}
    require(jobs and len(indexed) == len(jobs), "Duplicate or missing jobs")
    remaining = set(indexed)
    while remaining:
        ready = {i for i in remaining if all(d in indexed and d not in remaining
                                              for d in indexed[i]["depends"])}
        require(ready, "Missing dependency or cycle in planned jobs")
        remaining -= ready
    return indexed


def owners(goal, step):
    return {j["owner"] for j in goal["jobs"] if j["step"] == step}


def run_demo(client, goal_id):
    state = client.data("POST", "/api/demo/run", obj={"goal_id": goal_id})
    goal = goal_at(state, goal_id)
    require(goal["status"] == "done" and goal["jobs"], f"Task {goal_id} did not finish")
    validate_graph(goal)
    require(all(j["state"] == "done" and j["output"] for j in goal["jobs"]),
            "Demo execution failed or omitted an output")
    require(any(a["goal_id"] == goal_id and a["status"] == "pending"
                for a in state["approvals"]), "Review request missing")
    return goal


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="awb-team-http-") as temp:
        db = Path(temp) / "team-smoke.db"
        with running(binary, db) as client:
            team = team_definition()
            state = saved_team(client, team)
            client.reject("POST", "/api/team", obj={"team": team, "expected_version": 0}, status=409)
            require(client.data("GET", "/api/state") == state, "Stale team edit changed state")

            for update in (
                lambda t: t["members"][1].update(provider="api", model="unavailable"),
                lambda t: t["members"][1].update(provider="codex"),
                lambda t: t["members"][1].update(name="bad name"),
                lambda t: t["members"][1].update(name="@bad"),
                lambda t: t["members"][1].update(name=t["members"][2]["name"]),
                lambda t: t["members"][1].update(reviewer="未知复核员"),
                lambda t: t["members"][1].update(reviewer=t["members"][1]["name"]),
                lambda t: t.update(lead="未知负责人"),
                lambda t: t.update(parallelism=0),
                lambda t: t.update(parallelism=9),
            ):
                invalid = copy.deepcopy(team)
                update(invalid)
                reject_without_mutation(client, "/api/team", {"team": invalid})
            reject_without_mutation(client, "/api/goals",
                                    {"title": "未知小组", "mode": "group", "group": "不存在"})
            reject_without_mutation(client, "/api/goals",
                                    {"title": "缺失小组", "mode": "group"})

            group_goal = add_goal(client, "group", "按分析组派工", group="分析组")
            group_index = validate_graph(group_goal)
            require(owners(group_goal, "work") == {"分析员甲", "分析员乙"}, "Group scoping failed")
            require(owners(group_goal, "review") == {"复核员"}, "Cross-group reviewer was omitted")
            require(owners(group_goal, "summary") == {"负责人"}, "Lead summary was omitted")
            review = next(j for j in group_goal["jobs"] if j["step"] == "review")
            require(len(review["depends"]) == 1 and group_index[review["depends"][0]]["owner"] == "分析员甲",
                    "Review not scoped to the assigned member")
            summary = next(j for j in group_goal["jobs"] if j["step"] == "summary")
            require(review["id"] in summary["depends"] and review["depends"][0] not in summary["depends"],
                    "Summary bypassed the review result")
            all_goal = add_goal(client, "all", "全员派工")
            validate_graph(all_goal)
            require(owners(all_goal, "work") == {x["name"] for x in team["members"]},
                    "All-team mode omitted members")
            lead_goal = add_goal(client, "leader", "负责人派工")
            require(owners(lead_goal, "plan") == {"负责人"}, "Leader plan missing")

            # Edit the active team after goal creation. Queued goals must use frozen owners.
            changed = dict(name="新团队", lead="新负责人", parallelism=1,
                           members=[member("新负责人"), member("新执行员")])
            state = saved_team(client, changed)
            for old in (group_goal, all_goal, lead_goal):
                frozen = goal_at(state, old["id"])
                require(frozen == old, "Editing the team altered an existing goal")
                done = run_demo(client, old["id"])
                require(owners(done, "summary") == {"负责人"}, "Old goal used the new lead")
                require(all(j["owner"] not in {"新负责人", "新执行员"} for j in done["jobs"]),
                        "Old goal used edited team members")
                require(done["team_snapshot"] == old["team_snapshot"],
                        "Running the old goal changed its team snapshot")
                if old["dispatch_mode"] == "leader":
                    require(owners(done, "work") == {m["name"] for m in team["members"]},
                            "Leader planning did not expand the original snapshot")
            current = add_goal(client, "all", "变更后派工")
            require(owners(current, "work") == {"新负责人", "新执行员"}, "New goal used stale configuration")
            run_demo(client, current["id"])

            # Test the original 64-member supported boundary, not just scalar capacity validation.
            boundary = dict(name="64人团队", lead="成员01", parallelism=8,
                            members=[member(f"成员{i:02}") for i in range(1, 65)])
            saved_team(client, boundary)
            oversized = copy.deepcopy(boundary)
            oversized["members"].append(member("成员65"))
            reject_without_mutation(client, "/api/team", {"team": oversized})
            large = add_goal(client, "all", "64人离线演示")
            require(len(owners(large, "work")) == 64, "64-member plan missing work")
            run_demo(client, large["id"])
            saved = client.data("GET", "/api/state")
        with running(binary, db) as client:
            require(semantic_state(client.data("GET", "/api/state")) == semantic_state(saved), "Team or goal snapshots lost at restart")
    print("PASS: team validation, group/external reviewer, all/leader plans, frozen owners, 64-member demo, durable restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "debug" / (
        "agent-workbench.exe" if os.name == "nt" else "agent-workbench"
    )
    parser.add_argument("--binary", type=Path, default=default)
    exercise(parser.parse_args().binary.resolve(strict=True))
