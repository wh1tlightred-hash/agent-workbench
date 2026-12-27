#!/usr/bin/env python3
"""Offline Rust-preview boundary and lifecycle test. Uses only temporary data."""

import argparse
import http.client
import json
import os
import secrets
import socket
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


def require(ok, message):
    if not ok:
        raise AssertionError(message)


def semantic_state(state):
    return {k:v for k,v in state.items() if k not in {"workspace_instance","mutation_receipt","request_ledger"}}


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def assert_host_denied(binary, db, *, cwd=None, expected=("already owned by another host",)):
    """A second owner must exit, not listen or wait for the current owner's death."""
    # Caller passes only disposable fixture paths. Never terminate unrelated PIDs.
    with tempfile.TemporaryFile() as errors:
        proc = subprocess.Popen(
            [str(binary), "serve", "--port", str(free_port()), "--db", str(db)],
            cwd=cwd if cwd is not None else db.parent,
            stdout=subprocess.DEVNULL, stderr=errors,
        )
        try:
            try:
                code = proc.wait(timeout=6)
            except subprocess.TimeoutExpired:
                raise AssertionError("Competing workspace host did not exit")
            require(code != 0, "Competing workspace host exited successfully")
            errors.seek(0)
            diagnostic = errors.read(4096).decode("utf-8", errors="replace").lower()
            require("cannot bind local port" not in diagnostic, "Second host failed for port, not ownership")
            require(any(word in diagnostic for word in expected),
                    "Competing host failed without the expected ownership/path diagnostic")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


class Client:
    def __init__(self, port):
        self.port = port
        self.origin = f"http://127.0.0.1:{port}"
        self.workspace_instance = None
        self.client_id=secrets.token_hex(16)
        self.next_seq=1
        self.team_version=0
        self.last_receipt=None

    def request(self,method,path,*,obj=None,payload=None,headers=None,include_instance=True,include_request=True,include_versions=True,request_seq=None):
        headers = dict(headers or {})
        if obj is not None:
            if payload is not None:
                raise ValueError("Cannot pass both obj and payload")
            if include_versions and isinstance(obj,dict):
                obj=dict(obj)
                if path=="/api/goals":obj.setdefault("expected_team_version",self.team_version)
                elif path=="/api/team":obj.setdefault("expected_version",self.team_version)
            payload = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            headers.setdefault("Content-Type", "application/json")
        if (method=="POST" or path.startswith("/api/mutation-receipt?")) and include_instance and self.workspace_instance:
            if not any(k.lower()=="x-workbench-instance" for k in headers):headers["X-Workbench-Instance"]=self.workspace_instance
        sent_seq=self.next_seq if request_seq is None else request_seq
        if method=="POST" and include_request:
            if not any(k.lower()=="x-workbench-client" for k in headers):headers["X-Workbench-Client"]=self.client_id
            if not any(k.lower()=="x-workbench-request-seq" for k in headers):headers["X-Workbench-Request-Seq"]=str(sent_seq)
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request(method, path, body=payload, headers=headers)
            resp = conn.getresponse()
            raw=resp.read()
            if resp.status==200 and path.startswith("/api/") and not path.startswith("/api/mutation-receipt?"):
                state=json.loads(raw)
                instance=state.get("workspace_instance")
                require(isinstance(instance,str) and len(instance)==32 and all(ch in "0123456789abcdef" for ch in instance),"Invalid service instance")
                if self.workspace_instance is None:self.workspace_instance=instance
                else:require(self.workspace_instance==instance,"Client switched workspace")
                self.team_version=state["team_version"]
                if method=="POST":
                    receipt=state.get("mutation_receipt")
                    require(receipt and receipt["client_id"]==self.client_id and receipt["request_seq"]==sent_seq,"Missing/crossed mutation receipt")
                    self.last_receipt=receipt
                    self.next_seq=max(self.next_seq,sent_seq+1)
            return resp.status,dict((k.lower(),v) for k,v in resp.getheaders()),raw
        finally:
            conn.close()

    def data(self, method, path, **kw):
        status, headers, raw = self.request(method, path, **kw)
        require(status == 200, f"{method} {path} returned {status}: {raw[:400]!r}")
        require(headers.get("content-type", "").startswith("application/json"), "Expected JSON")
        value=json.loads(raw)
        if isinstance(value,dict):value.pop("mutation_receipt",None)
        return value

    def reject(self, method, path, *, status=None, **kw):
        got, _, raw = self.request(method, path, **kw)
        require(got == status if status else 400 <= got < 500,
                f"{method} {path}: expected {status or '4xx'}, got {got}")
        require(isinstance(json.loads(raw).get("error"), str), "Missing JSON error")


@contextmanager
def running(binary,db,port=None):
    port=free_port() if port is None else port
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
            # Ownership prevents another process from opening/recovering an
            # active workspace at all, rather than relying on stale-write CAS.
            assert_host_denied(binary, db)
            require(c.data("GET", "/api/state") == saved, "Competing process changed workspace")
            saved = c.data("POST", "/api/goals", obj={"title": "first owner still writes"})
        # The same standalone database must reopen after terminating the first process.
        with running(binary, db) as c:
            require(semantic_state(c.data("GET","/api/state"))==semantic_state(saved),"State did not survive process restart")
            seq=c.next_seq;body={"title":"lost reply","expected_team_version":c.team_version}
            committed=c.data("POST","/api/goals",obj=body,request_seq=seq)
            receipt=c.last_receipt;cid=c.client_id
            replay=c.data("POST","/api/goals",obj=body,request_seq=seq)
            require(c.last_receipt["replayed"] and receipt["created_goal_id"]==c.last_receipt["created_goal_id"] and committed==replay,"Duplicate goal on replay")
            c.reject("POST","/api/goals",obj=body|{"title":"conflicting"},request_seq=seq,status=409)
            query=f"/api/mutation-receipt?client_id={cid}&request_seq={seq}"
            result=c.data("GET",query)
            require(result["status"]=="applied" and result["receipt"]["created_goal_id"]==receipt["created_goal_id"],"Missing receipt")
            oversized=json.dumps(body).encode()+b" "*32768
            status,_,raw=c.request("POST","/api/goals",payload=oversized,headers={"Content-Type":"application/json"},request_seq=seq)
            require(status==413 and json.loads(raw)["definitive_rejection"] is False,"Oversize incorrectly ruled out prior commit")
            require(c.data("GET",query)==result,"Oversize changed prior receipt")
            conn=http.client.HTTPConnection("127.0.0.1",c.port,timeout=5)
            try:
                headers={"Content-Type":"application/json","X-Workbench-Instance":c.workspace_instance,
                         "X-Workbench-Client":c.client_id,"X-Workbench-Request-Seq":str(seq)}
                conn.request("POST","/api/goals",body=iter((oversized[:1024],oversized[1024:])),headers=headers,encode_chunked=True)
                reply=conn.getresponse()
                require(reply.status==413 and json.loads(reply.read())["definitive_rejection"] is False,"Chunked oversize ruled out prior commit")
            finally:conn.close()
            require(c.data("GET",query)==result,"Chunked oversize changed old receipt")
            c.reject("POST","/api/goals",obj={"title":"no version"},include_versions=False,status=400)
            c.reject("POST","/api/goals",obj={"title":"no ID"},include_request=False,status=400)
            c.reject("POST","/api/goals",obj={"title":"stale","expected_team_version":c.team_version+1},status=409)
            c.reject("GET",query,include_instance=False,status=409)
            c.reject("GET",query,headers={"Origin":"https://other.invalid"},status=403)
            for first in ["0","18446744073709551616"]:
                c.reject("GET",query.replace(f"request_seq={seq}",f"request_seq={first}&request_seq={seq}"),status=400)
            require("request_ledger" not in c.data("GET","/api/state"),"Private ledger exposed")
            old_instance=c.workspace_instance
        with running(binary,db) as c:
            c.client_id=cid
            require(c.workspace_instance!=old_instance,"Instance reused")
            require(c.data("GET",query)==result,"Receipt not durable")
            assert semantic_state(c.data("POST","/api/goals",obj=body,request_seq=seq))==semantic_state(committed)
            require(c.last_receipt["replayed"],"Not replayed after real restart")
    print("PASS: offline HTTP lifecycle, review decisions, input guards, assets, exclusive ownership and durable restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "debug" / (
        "agent-workbench.exe" if os.name == "nt" else "agent-workbench"
    )
    parser.add_argument("--binary", type=Path, default=default, help="path to compiled preview binary")
    binary = parser.parse_args().binary.resolve(strict=True)
    exercise(binary)
