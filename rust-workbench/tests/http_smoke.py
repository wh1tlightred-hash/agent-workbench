#!/usr/bin/env python3
"""Offline Rust-preview boundary and lifecycle test. Uses only temporary data."""

import argparse
import http.client
import json
import os
import socket
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


def require(ok, message):
    if not ok:
        raise AssertionError(message)


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class Client:
    def __init__(self, port):
        self.port = port
        self.origin = f"http://127.0.0.1:{port}"

    def request(self, method, path, *, obj=None, payload=None, headers=None):
        headers = dict(headers or {})
        if obj is not None:
            if payload is not None:
                raise ValueError("Cannot pass both obj and payload")
            payload = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            headers.setdefault("Content-Type", "application/json")
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request(method, path, body=payload, headers=headers)
            resp = conn.getresponse()
            return resp.status, dict((k.lower(), v) for k, v in resp.getheaders()), resp.read()
        finally:
            conn.close()

    def data(self, method, path, **kw):
        status, headers, raw = self.request(method, path, **kw)
        require(status == 200, f"{method} {path} returned {status}: {raw[:400]!r}")
        require(headers.get("content-type", "").startswith("application/json"), "Expected JSON")
        return json.loads(raw)

    def reject(self, method, path, *, status=None, **kw):
        got, _, raw = self.request(method, path, **kw)
        require(got == status if status else 400 <= got < 500,
                f"{method} {path}: expected {status or '4xx'}, got {got}")
        require(isinstance(json.loads(raw).get("error"), str), "Missing JSON error")


@contextmanager
def running(binary, db):
    port = free_port()
    client = Client(port)
    proc = subprocess.Popen(
        [str(binary), "serve", "--port", str(port), "--db", str(db)],
        cwd=db.parent, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise RuntimeError("Preview exited during startup: " +
                                   proc.stderr.read().decode("utf-8", errors="replace"))
            try:
                if client.request("GET", "/api/state")[0] == 200:
                    break
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(0.05)
        else:
            raise RuntimeError("Timeout waiting for local preview")
        yield client
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        proc.stderr.close()


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="awb-http-") as temp:
        db = Path(temp) / "offline-smoke.db"
        with running(binary, db) as c:
            initial = c.data("GET", "/api/state")
            require(initial["goals"] == [] and initial["approvals"] == [], "Expected empty database")
            require(initial["team"] and all(x["provider"] == "demo" for x in initial["team"]), "Non-demo member")

            for path, mime in (("/", "text/html"), ("/styles.css", "text/css"), ("/app.js", "text/javascript")):
                status, hdr, raw = c.request("GET", path)
                require(status == 200 and raw and hdr.get("content-type", "").startswith(mime), f"Missing asset {path}")
                csp = hdr.get("content-security-policy", "")
                require("frame-ancestors 'none'" in csp and "script-src 'self'" in csp, f"Missing CSP on {path}")
                require(hdr.get("x-content-type-options") == "nosniff", f"Missing nosniff on {path}")
            c.reject("GET", "/api/state", headers={"Host": "different.invalid"}, status=403)
            c.reject("POST", "/api/goals", obj={"title": "blocked"}, headers={"Origin": "https://other.invalid"}, status=403)
            c.reject("POST", "/api/goals", payload=b"{}", headers={"Content-Type": "text/plain"}, status=415)
            c.reject("GET", "/api/goals")
            c.reject("POST", "/api/goals", payload=b" " * 32769, headers={"Content-Type": "application/json"}, status=413)
            c.reject("POST", "/api/goals", obj={"title": "   "})
            require(c.data("GET", "/api/state") == initial, "Rejected request changed state")

            for i, (choice, expected) in enumerate((("approve", "approved"), ("deny", "denied")), 1):
                title = f"离线验收测试 {i}"
                created = c.data("POST", "/api/goals", obj={"title": title}, headers={"Origin": c.origin})
                goal = next(g for g in created["goals"] if g["title"] == title)
                require(goal["status"] == "queued", "Goal not queued")
                done = c.data("POST", "/api/demo/run", obj={"goal_id": goal["id"]})
                goal = next(g for g in done["goals"] if g["id"] == goal["id"])
                jobs = goal["jobs"]
                require(goal["status"] == "done" and len(jobs) == 5, "Demo incomplete")
                require(all(j["state"] == "done" and j["output"] for j in jobs), "Job missing completed output")
                require(any(len(j["depends"]) >= 2 for j in jobs), "Missing join in demo graph")
                a = next(a for a in done["approvals"] if a["goal_id"] == goal["id"])
                require(a["status"] == "pending", "Expected human review")
                c.reject("POST", "/api/demo/run", obj={"goal_id": goal["id"]})
                c.reject("POST", "/api/approvals", obj={"id": a["id"], "decision": "unknown"})
                require(c.data("GET", "/api/state") == done, "Replay or invalid review changed state")
                saved = c.data("POST", "/api/approvals", obj={"id": a["id"], "decision": choice})
                approved = next(v for v in saved["approvals"] if v["id"] == a["id"])
                require(approved["status"] == expected, "Review not applied")
                c.reject("POST", "/api/approvals", obj={"id": a["id"], "decision": choice})
            seqs = [e["seq"] for e in saved["events"]]
            require(seqs == sorted(set(seqs)) and seqs, "Unexpected event ordering")
            # A second process with a stale snapshot may not overwrite a newer one.
            with running(binary, db) as stale:
                require(stale.data("GET", "/api/state") == saved, "Second process failed to load")
                saved = c.data("POST", "/api/goals", obj={"title": "first writer"})
                stale.reject("POST", "/api/goals", obj={"title": "stale writer"}, status=409)
                require(c.data("GET", "/api/state") == saved, "Stale process overwrote committed state")
        # The same standalone database must reopen after terminating the first process.
        with running(binary, db) as c:
            require(c.data("GET", "/api/state") == saved, "State did not survive process restart")
    print("PASS: offline HTTP lifecycle, review decisions, input guards, assets, stale-writer conflict and durable restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "debug" / (
        "agent-workbench.exe" if os.name == "nt" else "agent-workbench"
    )
    parser.add_argument("--binary", type=Path, default=default, help="path to compiled preview binary")
    binary = parser.parse_args().binary.resolve(strict=True)
    exercise(binary)
