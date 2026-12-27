#!/usr/bin/env python3
"""Offline end-to-end test of milestone editing, approval guards and durable history."""

import argparse
import json
import os
import tempfile
from pathlib import Path

from http_smoke import require, running, semantic_state

PATH = "/api/milestones"
STATE = "/api/state"


def item(name, **fields):
    data = {
        "id": 0, "name": name, "owner": "", "due": "", "state": "todo",
        "evidence": "", "blocker": "", "depends": [], "goalId": "",
        "sourceJob": 0, "sourceRow": 0, "recheck": False,
    }
    return data | fields


def byid(state, milestone_id):
    return next(i for i in state["schedule"]["items"] if i["id"] == milestone_id)


def submit(c, state, action, **fields):
    return {"expected_version": state["schedule"]["version"], "action": action, **fields}


def unchanged(c, old, body, *, status=None):
    c.reject("POST", PATH, obj=body, status=status)
    require(c.data("GET", STATE) == old, "A rejected milestone edit mutated the workspace")


def upsert(c, old, value):
    data = c.data("POST", PATH, obj=submit(c, old, "upsert", item=value | {"recheck": False}))
    require(data["schedule"]["version"] == old["schedule"]["version"] + 1,
            "Milestone update must increment plan version exactly once")
    require(len(data["schedule"]["history"]) == len(old["schedule"]["history"]) + 1,
            "Milestone update must append one history event")
    require(c.data("GET", STATE) == data, "Write response differs from current state")
    return data


def added(c, old, value):
    old_ids = {m["id"] for m in old["schedule"]["items"]}
    new = upsert(c, old, value)
    new_items = [m for m in new["schedule"]["items"] if m["id"] not in old_ids]
    require(len(new_items) == 1, "Creating a milestone must allocate exactly one new ID")
    require(new_items[0]["id"] > 0, "Milestone ID must be server-allocated and positive")
    return new, new_items[0]


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="awb-milestone-") as temp:
        db = Path(temp) / "milestone.db"
        with running(binary, db) as c:
            start = c.data("GET", STATE)
            require(start["schedule"]["version"] == 0, "Expected unmodified plan version zero")
            require(start["schedule"]["items"] == [] and start["schedule"]["history"] == [],
                    "Expected empty plan")
            initial = c.data("POST", "/api/goals", obj={"title": "Synthetic milestone test"})
            goal = str(initial["goals"][0]["id"])
            require(initial["schedule"] == start["schedule"], "Goal creation mutated planning state")
            unchanged(c, initial, submit(c, initial, "upsert", item=item("Other project", goalId="missing")))
            unchanged(c, initial, submit(c, initial, "upsert", item=item("Bad date", due="2027-02-29")))
            unchanged(c, initial, submit(c, initial, "upsert", item=item("No blocker", state="blocked")))

            state, a = added(c, initial, item("Prepare", owner="林岚", due="2027-06-01", goalId=goal))
            aid = a["id"]
            require(a["goalId"] == goal, "Lost valid project-local goal reference")
            unchanged(c, state, {"action": "upsert", "item": item("Stale edit"), "expected_version": 0})
            unchanged(c, state, submit(c, state, "upsert", item=item("Missing dep", depends=[999999])))
            unchanged(c, state, submit(c, state, "upsert", item=a | {"depends": [aid]}))

            # IDs are allocated by the server; dependencies are resolved against this plan.
            state, b = added(c, state, item("Review", due="2027-06-02", depends=[aid], goalId=goal))
            bid = b["id"]
            state, d = added(c, state, item("Deliver", due="2027-06-03", depends=[bid], goalId=goal))
            did = d["id"]
            state, independent = added(c, state, item("Independent", due="2027-06-01"))
            iid = independent["id"]
            require(len({aid, bid, did, iid}) == 4, "IDs must be unique")

            unchanged(c, state, submit(c, state, "upsert", item=a | {"depends": [did]}))
            unchanged(c, state, submit(c, state, "remove", id=aid))
            unchanged(c, state, submit(c, state, "upsert", item=a | {"state": "done"}))
            unchanged(c, state, submit(c, state, "upsert", item=a | {"state": "done", "evidence": "待确认"}))
            unchanged(c, state, submit(c, state, "upsert", item=b | {"state": "done", "evidence": "fake review"}))

            # Finish the entire chain with evidence in order.
            state = upsert(c, state, byid(state, aid) | {"state": "done", "evidence": "Prepared mock output"})
            state = upsert(c, state, byid(state, bid) | {"state": "done", "evidence": "Checked mock output"})
            state = upsert(c, state, byid(state, did) | {"state": "done", "evidence": "Accepted test"})
            require(not any(m["recheck"] for m in state["schedule"]["items"]), "Unexpected recheck before edit")

            # A predecessor moved later must mark both completed descendants, but not unrelated items.
            state = upsert(c, state, byid(state, aid) | {"due": "2027-06-05"})
            require(byid(state, aid)["state"] == "done" and not byid(state, aid)["recheck"],
                    "Edited parent itself should not be flagged")
            require(byid(state, bid)["recheck"] and byid(state, did)["recheck"],
                    "Transitive descendants must require review")
            require(not byid(state, iid)["recheck"], "Unrelated milestone incorrectly marked")
            unchanged(c, state, submit(c, state, "upsert", item=byid(state, did) | {"recheck": False}))
            unchanged(c, state, submit(c, state, "upsert", item=byid(state, bid) | {"recheck": False}))
            state = upsert(c, state, byid(state, bid) | {"due": "2027-06-06"})
            require(not byid(state, bid)["recheck"] and byid(state, did)["recheck"],
                    "Review must clear only the reviewed milestone")
            unchanged(c, state, submit(c, state, "upsert", item=byid(state, did) | {"recheck": False}))
            state = upsert(c, state, byid(state, did) | {"due": "2027-06-07"})
            require(not any(m["recheck"] for m in state["schedule"]["items"]),
                    "All descendants were reviewed, but recheck flags remain")

            # Client-supplied provenance/recheck can never forge imported source metadata.
            attempted = item("Forged provenance", goalId=goal, sourceJob=123, sourceRow=2, recheck=True)
            code, _, raw = c.request("POST", PATH, obj=submit(c, state, "upsert", item=attempted))
            if code == 200:
                new = json.loads(raw)
                forged = [m for m in new["schedule"]["items"] if m["name"] == "Forged provenance"]
                require(len(forged) == 1 and forged[0]["sourceJob"] == 0 and forged[0]["sourceRow"] == 0
                        and not forged[0]["recheck"], "Accepted client-supplied source provenance")
                state = new
            else:
                require(400 <= code < 500 and isinstance(json.loads(raw).get("error"), str),
                        f"Unexpected HTTP response to forged source: {code}")
                require(c.data("GET", STATE) == state, "Rejected forged provenance mutated state")

            old = state
            state = c.data("POST", PATH, obj=submit(c, state, "remove", id=iid))
            require(len(state["schedule"]["items"]) + 1 == len(old["schedule"]["items"])
                    and all(m["id"] != iid for m in state["schedule"]["items"]),
                    "Removing unreferenced milestone failed")
            require(state["schedule"]["version"] == old["schedule"]["version"] + 1 and
                    len(state["schedule"]["history"]) == len(old["schedule"]["history"]) + 1,
                    "Removal audit/version missing")
            unchanged(c, state, submit(c, old, "remove", id=did))
            unchanged(c, state, submit(c, state, "remove", id=aid))
            saved = c.data("GET", STATE)
            require(saved == state, "Final plan differed from stored snapshot")
        with running(binary, db) as c:
            require(semantic_state(c.data("GET", STATE)) == semantic_state(saved), "Milestones/history were not durable across restart")
    print("PASS: milestones goal linkage, version guards, DAG, evidence, transitive review, provenance, removal and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path(__file__).resolve().parents[1] /
                        "target" / "debug" / ("agent-workbench.exe" if os.name == "nt" else "agent-workbench"))
    exercise(parser.parse_args().binary.resolve(strict=True))
