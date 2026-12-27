#!/usr/bin/env python3
"""Offline durable command acceptance using only a disposable local database."""
import argparse,json,os,sqlite3,tempfile
from contextlib import closing
from pathlib import Path
from http_smoke import require,running,semantic_state

ROUTE="/api/execution"
def state(c):return c.data("GET","/api/state")
def goal(s,g):return next(x for x in s["goals"] if x["id"]==g)
def jobs(s,g,phase):return [j for j in goal(s,g)["jobs"] if j["state"]==phase]
def read_committed(db, *, connect=sqlite3.connect):
    # Connection.__exit__ manages transactions, not the connection lifetime.
    # Windows refuses to remove a fixture DB while any SQLite reader remains.
    # Copy the (int, bytes) row and close BOTH reader and cursor immediately.
    with closing(connect(db.resolve().as_uri()+"?mode=ro",uri=True)) as conn:
        with closing(conn.execute("SELECT revision,payload FROM workbench_snapshot WHERE id=1")) as cursor:
            return cursor.fetchone()

def revision(db,s):
    row=read_committed(db)
    require(row and semantic_state(json.loads(row[1]))==semantic_state(s),"Acknowledged state not durable")
    return row[0]

def reader_lifetime_regression():
    # Deterministic even on Unix, where unlinking an open DB succeeds.
    # Retain an external reference to each real connection and assert that
    # the helper closed it on success AND if the query raises an exception.
    with tempfile.TemporaryDirectory(prefix="awb-reader-lifetime-") as temp:
        db=Path(temp)/"reader.sqlite"
        with closing(sqlite3.connect(db)) as setup:
            with closing(setup.execute("CREATE TABLE workbench_snapshot(id,revision,payload)")):
                pass
            with closing(setup.execute("INSERT INTO workbench_snapshot VALUES (1,7,?)", (b"{}",))):
                pass
            setup.commit()
        for query_fails in (False,True):
            if query_fails:
                with closing(sqlite3.connect(db)) as setup:
                    with closing(setup.execute("DROP TABLE workbench_snapshot")):
                        pass
                    setup.commit()
            reader=sqlite3.connect(db.resolve().as_uri()+"?mode=ro",uri=True)
            try:
                try:
                    row=read_committed(db,connect=lambda *_args,**_kwargs:reader)
                except sqlite3.OperationalError:
                    require(query_fails,"Unexpected SQLite read failure")
                else:
                    require(not query_fails and row==(7,b"{}"),"Unexpected fixture snapshot")
                try:
                    cursor=reader.execute("SELECT 1")
                except sqlite3.ProgrammingError:
                    pass
                else:
                    cursor.close()
                    raise AssertionError("Read-only snapshot connection was not closed")
            finally:
                reader.close()
def command(c,db,g,action,**args):
    before=state(c);ex=goal(before,g)["execution"]
    body={"goal_id":g,"command_id":1 if ex is None else ex["lastCommandId"]+1,"action":action,**args}
    after=c.data("POST",ROUTE,obj=body)
    require(goal(after,g)["execution"]["lastCommandId"]==body["command_id"],"Command did not advance")
    require(sum(len(jobs(after,x["id"],"running")) for x in after["goals"])<=2,"Project cap exceeded")
    revision(db,after);return after,body,c.last_receipt["request_seq"]
def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="awb-execution-") as temp:
        db=Path(temp)/"test.sqlite"
        with running(binary,db) as c:
            for title in ("A","B"):
                s=c.data("POST","/api/goals",obj={"title":title,"mode":"all"})
            a,b=[g["id"] for g in s["goals"]]
            command(c,db,a,"start")
            s,claim,seq=command(c,db,a,"claim");require(len(jobs(s,a,"running"))==2,"Wrong claim size")
            before=revision(db,s)
            failed_seq=c.next_seq
            status,_,raw=c.request("POST","/api/demo/run",obj={"goal_id":b},request_seq=failed_seq)
            require(status==409 and json.loads(raw)["definitive_rejection"] is True,"Normal business 409 reported unknown")
            require(revision(db,state(c))==before,"Rejected business operation changed state")
            query=f"/api/mutation-receipt?client_id={c.client_id}&request_seq={failed_seq}"
            require(c.data("GET",query)=={"status":"unknown"},"Rejected operation has a committed receipt")
            c.next_seq+=1 # caller explicitly discards rejected ID, not auto-resubmits
            command(c,db,b,"start")
            s,blocked,bseq=command(c,db,b,"claim");require(not jobs(s,b,"running"),"Cross-goal bypass")
            old_revision=revision(db,s);same=c.data("POST",ROUTE,obj=claim,request_seq=seq)
            require(c.last_receipt["replayed"] and same==s and revision(db,same)==old_revision,"Service replay wrote or dispatched")
            status,_,raw=c.request("POST",ROUTE,obj=claim|{"action":"pause"},request_seq=seq)
            require(status==409 and json.loads(raw)["definitive_rejection"] is False,"Identity conflict reported definite")
            require(revision(db,state(c))==old_revision,"Identity conflict changed state")
            running_jobs=jobs(s,a,"running");j=running_jobs[0]
            c.reject("POST",ROUTE,obj={"goal_id":a,"command_id":3,"action":"finish","job_id":j["id"],"attempt":2},status=409)
            s,_,_=command(c,db,a,"finish",job_id=j["id"],attempt=j["attempt"])
            # A different service request ID replaying the older execution
            # command must reuse original empty-claim decision, not new capacity.
            replay=c.data("POST",ROUTE,obj=blocked);require(replay==s,"Old claim obtained new slot")
            s,_,_=command(c,db,b,"claim");require(len(jobs(s,b,"running"))==1,"Free slot not allocated")
            s,_,_=command(c,db,b,"pause");require(goal(s,b)["status"]=="paused","Pause not persisted")
            old=jobs(s,a,"running")[0];s,_,_=command(c,db,a,"stop",job_id=old["id"])
            s,_,_=command(c,db,a,"retry",job_id=old["id"])
            s,_,_=command(c,db,a,"claim")
            require(any(j["id"]==old["id"] and j["attempt"]==2 for j in jobs(s,a,"running")),"Retry retained old lease")
            c.reject("POST",ROUTE,obj={"goal_id":a,"command_id":goal(s,a)["execution"]["lastCommandId"]+1,"action":"finish","job_id":old["id"],"attempt":1},status=409)
            c.reject("POST","/api/demo/run",obj={"goal_id":a})
            last=revision(db,s)
        with running(binary,db) as c:
            s=state(c);require(revision(db,s)>last and not jobs(s,a,"running") and not jobs(s,b,"running"),"Recovery not persisted")
            for g in (a,b):
                require(goal(s,g)["status"]=="paused","Recovery did not pause")
                for j in jobs(s,g,"stopped"):
                    s,_,_=command(c,db,g,"retry",job_id=j["id"])
                s,_,_=command(c,db,g,"resume")
                for _ in range(40):
                    if goal(s,g)["status"]=="done":break
                    active=jobs(s,g,"running")
                    if active:s,_,_=command(c,db,g,"finish",job_id=active[0]["id"],attempt=active[0]["attempt"])
                    else:s,_,_=command(c,db,g,"claim")
                require(goal(s,g)["status"]=="done","Execution failed to complete")
                require(sum(x["goal_id"]==g for x in s["approvals"])==1,"Duplicate/missing approval")
                s=c.data("POST","/api/approvals",obj={"id":g,"decision":"approve"})
            final=s;last=revision(db,final)
        with running(binary,db) as c:
            s=state(c);require(semantic_state(s)==semantic_state(final) and revision(db,s)==last,"Finished goals changed after restart")
    print("PASS: durable explicit commands, concurrency, no-write replay, stale lease, pause/stop/retry, crash recovery, approval uniqueness")

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary",type=Path,default=Path(__file__).resolve().parents[1]/"target"/"debug"/("agent-workbench.exe" if os.name=="nt" else "agent-workbench"))
    reader_lifetime_regression()
    exercise(p.parse_args().binary.resolve(strict=True))
