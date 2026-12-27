#!/usr/bin/env python3
"""Offline, disposable Rust HTTP benchmark. No external service or credential use."""
import argparse
import http.client
import json
import math
import os
import secrets
import platform
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def summarize(values):
    v = sorted(values)
    return {"n": len(v), "p50": statistics.median(v),
            "p95_nearest_rank": v[math.ceil(0.95*len(v))-1], "min": v[0], "max": v[-1]}


def request(port,path,payload=None,timeout=15,instance=None,client=None,seq=None,team_version=None):
    if payload is not None and path=="/api/goals":payload=dict(payload,expected_team_version=team_version)
    # One loopback connection per sample, identical from run to run. No proxy.
    body = None if payload is None else json.dumps(payload).encode()
    headers = {} if body is None else {"Content-Type": "application/json"}
    if body is not None:
        headers.update({"X-Workbench-Instance":instance,"X-Workbench-Client":client,"X-Workbench-Request-Seq":str(seq)})
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        start = time.perf_counter_ns()
        conn.request("GET" if body is None else "POST", path, body, headers)
        response = conn.getresponse()
        data = response.read()
        ms = (time.perf_counter_ns()-start)/1e6
        if response.status // 100 != 2:
            raise RuntimeError(f"{path}: HTTP {response.status}: {data[:160]!r}")
        state = json.loads(data)
        if not isinstance(state.get("goals"), list):
            raise ValueError("response is not a Workbench state")
        if payload is not None:
            r=state.get("mutation_receipt")
            if not r or r.get("client_id")!=client or r.get("request_seq")!=seq or r.get("replayed") is not False:
                raise RuntimeError("Invalid mutation receipt")
        return state, ms, len(data)
    finally:
        conn.close()


def memory(pid):
    """Process only (not browser children); missing counters stay unavailable."""
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes
        class Counters(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (name, ctypes.c_size_t) for name in ("peak", "working", "qp_peak",
                    "qp", "qn_peak", "qn", "page", "page_peak")]
        kernel, psapi = ctypes.WinDLL("kernel32"), ctypes.WinDLL("psapi")
        kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel.OpenProcess.restype = wintypes.HANDLE
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
        handle = kernel.OpenProcess(0x0400 | 0x0010, False, pid)
        if not handle:
            return None
        try:
            counters = Counters()
            counters.cb = ctypes.sizeof(counters)
            ok = psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb)
            return {"rss_kib": counters.working//1024, "hwm_kib": counters.peak//1024} if ok else None
        finally:
            kernel.CloseHandle(handle)
    try:
        entries = Path(f"/proc/{pid}/status").read_text().splitlines()
        fields = {line.partition(":")[0]: line.partition(":")[2].strip() for line in entries}
        return {out: int(fields[key].split()[0]) for key, out in
                [("VmRSS", "rss_kib"), ("VmHWM", "hwm_kib")] if key in fields} or None
    except (OSError, ValueError):
        return None


def unused_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def measurement(binary, prefill, gets, timeout):
    port = unused_port()
    with tempfile.TemporaryDirectory(prefix="awb-bench-") as tmp, tempfile.TemporaryFile() as log:
        db = Path(tmp)/"bench.sqlite"
        start = time.perf_counter_ns()
        proc = subprocess.Popen([str(binary), "serve", "--port", str(port), "--db", str(db)],
                                cwd=tmp, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        try:
            deadline = time.monotonic()+timeout
            while True:
                if proc.poll() is not None:
                    log.seek(0)
                    raise RuntimeError(f"server exited {proc.returncode}: {log.read(1000)!r}")
                try:
                    state, _, _ = request(port, "/api/state", timeout=max(.05,deadline-time.monotonic()))
                    break
                except (ConnectionRefusedError, ConnectionResetError):
                    if time.monotonic() >= deadline:
                        raise TimeoutError("server readiness deadline exceeded")
                    time.sleep(.003)
            startup = (time.perf_counter_ns()-start)/1e6
            initial = len(state["goals"])
            startup_mem = memory(proc.pid)
            client=secrets.token_hex(16);seq=1
            for i in range(prefill):
                state, _, _ = request(port, "/api/goals", {"title":f"bench fixture {i}"},timeout,state["workspace_instance"],client,seq,state["team_version"])
                seq+=1
            if len(state["goals"]) != initial + prefill:
                raise RuntimeError("fixture cardinality mismatch")
            # GETs see exactly the same state; do not interleave growing DB writes.
            get_samples = []
            for _ in range(gets):
                _, ms, size = request(port, "/api/state", timeout=timeout)
                get_samples.append(ms)
            prior = {g["id"] for g in state["goals"]}
            state, create_ms, _ = request(port, "/api/goals", {"title":"Benchmark target"},timeout,state["workspace_instance"],client,seq,state["team_version"])
            seq+=1
            added = [g for g in state["goals"] if g["id"] not in prior]
            if len(added) != 1:
                raise RuntimeError("create did not add one goal")
            gid = added[0]["id"]
            done, run_ms, _ = request(port, "/api/demo/run", {"goal_id":gid},timeout,state["workspace_instance"],client,seq,state["team_version"])
            goal = next(g for g in done["goals"] if g["id"]==gid)
            jobs = goal.get("jobs", [])
            if len(jobs)!=5 or goal["status"]!="done" or any(j.get("state")!="done" for j in jobs):
                raise RuntimeError("workload mismatch: expected all five local demo jobs done")
            if not any(a.get("goal_id")==gid and a.get("status")=="pending" for a in done.get("approvals",[])):
                raise RuntimeError("workload mismatch: expected pending acceptance")
            return {"startup_to_state_ms": startup, "state_get_ms": get_samples,
                    "create_goal_ms":create_ms, "demo_dispatch_ms":run_ms,
                    "initial_goals":initial, "prefill_goals":prefill, "state_json_bytes":size,
                    "jobs_after_dispatch":len(jobs), "states_after_dispatch":[j["state"] for j in jobs],
                    "memory_ready":startup_mem, "memory_after":memory(proc.pid),
                    "db_and_wal_bytes":sum(p.stat().st_size for p in (db, Path(str(db)+"-wal")) if p.exists())}
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary",required=True,type=Path,help="absolute or relative path of release server executable")
    p.add_argument("--warmups",type=int,default=2)
    p.add_argument("--runs",type=int,default=20)
    p.add_argument("--prefill",type=int,default=0,help="additional queued goals per fresh database")
    p.add_argument("--gets",type=int,default=5,help="GET samples per fresh process")
    p.add_argument("--timeout",type=float,default=30)
    p.add_argument("--out",type=Path)
    args=p.parse_args()
    binary=args.binary.resolve(strict=True)
    if not binary.is_file() or not (0<=args.warmups<=100 and 1<=args.runs<=1000 and
        0<=args.prefill<=499 and 1<=args.gets<=1000 and 0<args.timeout<=300):
        p.error("out of range or missing binary")
    for _ in range(args.warmups):
        measurement(binary,args.prefill,args.gets,args.timeout)
    rows=[measurement(binary,args.prefill,args.gets,args.timeout) for _ in range(args.runs)]
    summary={k:summarize([r[k] for r in rows]) for k in (
        "startup_to_state_ms","create_goal_ms","demo_dispatch_ms")}
    summary["state_get_ms"]=summarize([x for r in rows for x in r["state_get_ms"]])
    peaks=[r["memory_after"]["hwm_kib"] for r in rows if (r["memory_after"] or {}).get("hwm_kib")]
    if peaks:
        summary["process_hwm_kib"]=summarize(peaks)
    report={"schema":1,"workload":"rust-loopback-demo-v1", "environment":{
        "os":platform.platform(),"machine":platform.machine(),"python":sys.version.split()[0],
        "logical_cpu_count":os.cpu_count(),"binary":binary.name,"binary_bytes":binary.stat().st_size},
        "config":{"runs":args.runs,"warmups":args.warmups,"prefill":args.prefill,"gets":args.gets},
        "summary":summary,"samples":rows}
    out=json.dumps(report,indent=2,ensure_ascii=False)
    if args.out:
        args.out.write_text(out+"\n",encoding="utf-8")
    else:
        print(out)


if __name__ == "__main__":
    main()
