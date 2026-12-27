#!/usr/bin/env python3
"""Paired-process snapshot benchmark (same machine, alternating AB/BA order)."""
import argparse
import hashlib
import json
import os
import platform
import subprocess
import sys
import tempfile
from pathlib import Path
from make_fixture import make
from measure import summarize


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--dotnet",default="dotnet")
    p.add_argument("--cs-dll",required=True,type=Path)
    p.add_argument("--rust-binary",required=True,type=Path)
    p.add_argument("--batches",type=int,default=6)
    p.add_argument("--out",type=Path)
    a=p.parse_args()
    if not 2<=a.batches<=50: p.error("batches must be 2..50")
    adapters={"cs":[a.dotnet,str(a.cs_dll.resolve(strict=True))],
              "rs":[str(a.rust_binary.resolve(strict=True))]}
    report={"schema":1,"workload":"awb-durable-project-snapshot-v1",
            "host":platform.platform(),"cpu_count":os.cpu_count(),"python":sys.version.split()[0],
            "batches":a.batches,"sizes":{}}
    with tempfile.TemporaryDirectory(prefix="awb-perf-pair-") as td:
        for size in [8,64]:
            data=json.dumps(make(size),ensure_ascii=False,separators=(",",":")).encode()
            fixture=Path(td)/f"{size}.json"
            fixture.write_bytes(data)
            result={"fixture_sha256":hashlib.sha256(data).hexdigest(),"fixture_bytes":len(data),
                    "rounds":[],"summary":{}}
            for k in range(a.batches):
                order=["cs","rs"] if k%2==0 else ["rs","cs"]
                one={"order":order}
                for label in order:
                    # Reject failed/partial output, no substitution of missing adapter data.
                    proc=subprocess.run(adapters[label]+[str(fixture)],capture_output=True,text=True,
                                        stdin=subprocess.DEVNULL,timeout=180)
                    if proc.returncode:
                        raise SystemExit(f"{label}: exit {proc.returncode}: {proc.stderr[-2000:]}")
                    row=json.loads(proc.stdout)
                    if row.get("members")!=size or row.get("samples")!=30 or any(
                        len(row.get(key,[]))!=30 for key in ["save_ms","open_load_ms"]):
                        raise ValueError(f"{label}: mismatched sample cardinality")
                    one[label]=row
                result["rounds"].append(one)
            for label in adapters:
                result["summary"][label]={key:summarize([value for row in result["rounds"]
                    for value in row[label][key]]) for key in ["save_ms","open_load_ms"]}
            report["sizes"][size]=result
    s=json.dumps(report,indent=2)
    if a.out: a.out.write_text(s+"\n",encoding="utf-8")
    else: print(s)


if __name__=="__main__":
    main()
