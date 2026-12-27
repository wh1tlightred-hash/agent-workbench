#!/usr/bin/env python3
"""Produce a deterministic legacy-compatible project snapshot, without personal data."""
import argparse
import json
from pathlib import Path


def make(n):
    names = [f"worker{i+1:02d}" for i in range(n)]
    members = [{"name": name, "role": "writer", "prompt": "",
                "provider": "demo", "model": "", "readBrief": False,
                "reviewer": "", "group": "fixture"} for name in names]
    team = {"name": "Benchmark", "lead": names[0], "members": members, "parallelism": 4}
    goal = {"id": "goal-001", "title": f"Benchmark {n}", "criteria": "fixture",
            "brief": "", "team": team, "apiBase": "https://example.invalid/v1",
            "group": "", "paused": False, "accepted": False, "questions": [], "jobs": []}
    # First parallel wave -> second wave with unique predecessors -> fan-in summary.
    width = n//2
    for i in range(n+1):
        deps = ([] if i < width else ([i-width+1] if i<n else list(range(width+1,n+1))))
        goal["jobs"].append({"id":i+1, "step":"work" if i<n else "summary",
            "owner":names[i%n], "title":f"Fixture job {i+1}", "input":"input",
            "depends":deps,"state":"done","output":"x"*1024,"error":"","replaces":0,
            "feedback":"","attempt":1,"created":"2026-01-01T00:00:00+00:00",
            "finished":"2026-01-01T00:00:00+00:00"})
    return {"id":"project-001", "name":f"Offline fixture {n}", "team":team, "allowed":[],
        "hasDshKey":False, "apiBase":"https://example.invalid/v1", "goals":[goal],
        "schedule":{"version":0,"nextId":1,"items":[],"history":[]}}


if __name__=="__main__":
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("agents",type=int,choices=[8,64])
    ap.add_argument("output",type=Path)
    args=ap.parse_args()
    args.output.write_text(json.dumps(make(args.agents),ensure_ascii=False,separators=(",",":")),encoding="utf-8")
