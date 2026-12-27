#!/usr/bin/env python3
"""Process-level exclusive workspace ownership; synthetic temporary databases only."""
import argparse
import errno
import http.client
import os
import sqlite3
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

from execution_integration import command, goal, jobs, revision, state
from http_smoke import Client, assert_host_denied, free_port, require, running, semantic_state

PATH_DENIED = ("unsafe or unrecognized workspace database/lock path",)


def committed(db):
    # Include the exact private ledger-bearing snapshot bytes: public API
    # state alone cannot show whether a denied startup wrote recovery.
    with sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True) as conn:
        row = conn.execute("SELECT revision,payload FROM workbench_snapshot WHERE id=1").fetchone()
    require(row is not None, "Expected committed synthetic snapshot")
    return row


@contextmanager
def owned_process(binary, db):
    port = free_port()
    with tempfile.TemporaryFile() as errors:
        proc = subprocess.Popen(
            [str(binary), "serve", "--port", str(port), "--db", str(db)],
            cwd=db.parent, stdout=subprocess.DEVNULL, stderr=errors,
        )
        try:
            c = Client(port)
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                require(proc.poll() is None, "Owner unexpectedly exited")
                try:
                    if c.request("GET", "/api/state")[0] == 200:
                        break
                except (OSError, http.client.HTTPException):
                    pass
                time.sleep(0.05)
            else:
                raise AssertionError("Owner startup timed out")
            yield proc, c
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)

@contextmanager
def racing_recovery(binary, db):
    """Race two new hosts; exactly one may recover/publish state."""
    ports = [free_port()]
    ports.append(free_port())
    while ports[0] == ports[1]:
        ports[1] = free_port()
    children = []
    with tempfile.TemporaryFile() as errors_a, tempfile.TemporaryFile() as errors_b:
        try:
            for port, errors in zip(ports, (errors_a, errors_b), strict=True):
                proc = subprocess.Popen(
                    [str(binary), "serve", "--port", str(port), "--db", str(db)],
                    cwd=db.parent, stdout=subprocess.DEVNULL, stderr=errors,
                )
                children.append((proc, Client(port), errors))
            deadline = time.monotonic() + 15
            ready = set()
            while time.monotonic() < deadline:
                for i, (proc, client, _) in enumerate(children):
                    if proc.poll() is None and i not in ready:
                        try:
                            if client.request("GET", "/api/state")[0] == 200:
                                ready.add(i)
                        except (OSError, http.client.HTTPException):
                            pass
                require(len(ready) <= 1, "Two hosts published a recovered workspace")
                if len(ready) == 1:
                    winner = next(iter(ready))
                    loser, _, errors = children[1-winner]
                    if loser.poll() is not None:
                        require(loser.returncode != 0, "Losing host exited successfully")
                        errors.seek(0)
                        diagnostic = errors.read(4096).decode("utf-8", errors="replace").lower()
                        require("already owned by another host" in diagnostic, "Race loser did not reject on ownership")
                        require(children[winner][0].poll() is None, "Winning host exited")
                        yield children[winner][1]
                        return
                require(not all(proc.poll() is not None for proc, _, _ in children), "Neither recovery host succeeded")
                time.sleep(0.05)
            raise AssertionError("Recovery ownership race did not settle")
        finally:
            for proc, _, _ in children:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)


def try_link(create, path, target, *, directory=False):
    try:
        if create == os.symlink:
            create(target, path, target_is_directory=directory)
        else:
            create(target, path)
        return True
    except (OSError, NotImplementedError) as e:
        # On Windows a symlink often needs developer mode/elevation; the
        # mandatory exact, relative, parent alias and crash gates still run.
        # No privilege escalation and no substitute filesystem outside temp.
        if isinstance(e, OSError) and e.errno not in (
            errno.EACCES, errno.EPERM, errno.ENOSYS, errno.ENOTSUP, errno.EXDEV
        ) and getattr(e, "winerror", None) not in (50, 1314):
            raise
        print(f"SKIP: link fixture unavailable ({type(e).__name__})")
        return False


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="awb-host-ownership-") as tmp:
        root = Path(tmp).resolve()
        nested = root / "nested"
        nested.mkdir()
        db = root / "owned.sqlite"
        independent = root / "separate.sqlite"
        with owned_process(binary, db) as (first, c):
            s = c.data("POST", "/api/goals", obj={"title": "active owner", "mode": "all"})
            g = s["goals"][0]["id"]
            command(c, db, g, "start")
            s, _, _ = command(c, db, g, "claim")
            active = jobs(s, g, "running")
            require(len(active) == 2, "Fixture must own two real scheduler leases")
            original = committed(db)
            require(original[0] == revision(db, s), "Owner snapshot not durable")

            aliases = [(db, root), (Path("owned.sqlite"), root),
                       (nested / ".." / "owned.sqlite", root)]
            alternate_case = root / "OWNED.SQLITE"
            if alternate_case.exists() and os.path.samefile(db, alternate_case):
                aliases.append((alternate_case, root))
            for alias, cwd in aliases:
                try:
                    assert_host_denied(binary, alias, cwd=cwd)
                except AssertionError as e:
                    after = committed(db)
                    raise AssertionError(f"Competing {alias.name}: {e}; revision {original[0]} -> {after[0]}") from e
                require(first.poll() is None, "Second host terminated original owner")
                require(committed(db) == original and state(c) == s, "Denied startup changed workspace")
            alias_paths = []
            if try_link(os.symlink, root / "db-symlink.sqlite", db):
                alias_paths.append(root / "db-symlink.sqlite")
            if try_link(os.symlink, root / "root-alias", root, directory=True):
                alias_paths.append(root / "root-alias" / "owned.sqlite")
            hardlink = root / "db-hardlink.sqlite"
            if try_link(os.link, hardlink, db):
                alias_paths.append(hardlink)
            for alias in alias_paths:
                try:
                    assert_host_denied(binary, alias, cwd=root, expected=PATH_DENIED)
                except AssertionError as e:
                    # Show whether the denial regression allowed recovery,
                    # retaining only synthetic diagnostics.
                    after = committed(db)
                    raise AssertionError(f"Competing {alias.name}: {e}; revision {original[0]} -> {after[0]}") from e
                require(first.poll() is None, "Second host terminated original owner")
                require(committed(db) == original, "Denied startup mutated committed snapshot")
                require(state(c) == s, "Denied startup changed live owner state")
            if hardlink.exists():
                hardlink.unlink()
            print(f"PASS: {len(aliases)+len(alias_paths)} same-database access paths denied before recovery")

            # A lock path pointing at someone else's file must fail closed,
            # before the DB is created, without changing the target. Use
            # separate, unowned DBs and synthetic sentinels only.
            sentinel = root / "untouched-lock-target"
            sentinel.write_bytes(b"synthetic target must not change")
            expected_bytes = sentinel.read_bytes()
            for link_fn, label in ((os.symlink, "symbolic"), (os.link, "hard")):
                unrelated = root / f"{label}-lock-target.sqlite"
                invalid_lock = unrelated.with_name(unrelated.name + ".awb-host.lock")
                if try_link(link_fn, invalid_lock, sentinel):
                    assert_host_denied(binary, unrelated, expected=PATH_DENIED)
                    require(not unrelated.exists(), f"{label} lock rejection created a database")
                    require(sentinel.read_bytes() == expected_bytes, f"{label} lock rejection modified target")
                    invalid_lock.unlink()

            # Different databases must continue independently (lock key is
            # scoped to DB identity, not the parent directory or process).
            with running(binary, independent) as other:
                empty = state(other)
                require(not empty["goals"], "Independent DB reused owner state")
                separate = other.data("POST", "/api/goals", obj={"title": "independent workspace"})
                require(separate["goals"][0]["title"] == "independent workspace", "Independent owner cannot write")
                require(committed(db) == original and state(c) == s, "Independent DB changed original")
                j = active[0]
                s, _, _ = command(c, db, g, "finish", job_id=j["id"], attempt=j["attempt"])
                require(any(k["id"] == j["id"] for k in jobs(s, g, "done")), "Original valid lease was lost")
                active = jobs(s, g, "running")
                require(active, "Fixture must retain a live lease for crash recovery")
                last_revision = committed(db)[0]
                last_command = goal(s, g)["execution"]["lastCommandId"]
                separate_committed = committed(independent)
                # Kill only the directly owned subprocess and wait for actual
                # death. No simulated lock release or arbitrary PID.
                first.kill()
                first.wait(timeout=5)
                require(first.poll() is not None, "Owner did not die")
                with racing_recovery(binary, db) as recovered:
                    restored = state(recovered)
                    require(revision(db, restored) == last_revision + 1, "Recovery must commit exactly once after owner death")
                    require(goal(restored, g)["status"] == "paused", "Recovery did not pause interrupted goal")
                    require(not jobs(restored, g, "running"), "Recovery retained active leases")
                    require(goal(restored, g)["execution"]["lastCommandId"] == last_command + 1, "Wrong recovery command count")
                    stopped = jobs(restored, g, "stopped")
                    require(all(any(j["id"] == k["id"] and j["attempt"] == k["attempt"] for k in stopped) for j in active),
                            "Recovery lost interrupted attempt identity")
                    require(committed(independent) == separate_committed and state(other) == separate, "Recovery affected independent DB")
                    after_recovery = committed(db)
                    assert_host_denied(binary, db)
                    require(committed(db) == after_recovery, "Competing recovery repeated a durable commit")
                with running(binary, db) as reopened:
                    require(committed(db) == after_recovery, "Second reopening re-applied recovery")
                    require(semantic_state(state(reopened)) == semantic_state(restored), "Recovered state changed")
                    require(committed(independent) == separate_committed, "Second reopening changed another DB")
        print("PASS: exclusive owner lease intact, independent DB live, abrupt owner death, exactly-once recovery")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, default=Path(__file__).resolve().parents[1] / "target" / "debug" /
                   ("agent-workbench.exe" if os.name == "nt" else "agent-workbench"))
    exercise(p.parse_args().binary.resolve(strict=True))
