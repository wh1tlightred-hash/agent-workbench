# Synthetic owned external-process worker (alpha.6 experiment)

This crate is separate from published alpha.5. It launches a trusted, approved
absolute synthetic fixture executable, with no shell or caller-supplied argv,
no environment, and piped stdin/stdout/stderr. An actual connector must bind
executable identity, source authorization, working directory, budgets, and
durable dispatch intent independently. The caller owns all pipe readers and
writes bounded fixture input; terminate_and_wait before joining drainer
threads, including after ordinary root exit (descendants can inherit pipes).

Linux uses process_group(0), waitid(WNOWAIT), then sends SIGKILL only to its
still-owned process group, finally reaps the root. The result distinguishes
a successful signal syscall from ESRCH (group reported absent). Both can
precede an actually reaped root; neither proves descendants drained,
remote effects, hostile-child containment, or cleanup after abrupt death
of the supervisor. Explicit timeout never reports a reaped root. External concurrent reaping or children
escaping the group are outside the contract.

Windows and other OSes reject fixture spawn, with no uncontained fallback.
The independently prepared Windows Job Object prototype uses suspended
creation + JOB_LIST + verified membership and kill-on-close, awaiting target
compile, runtime and safe stdio handle-list integration. This crate does not
call production agents, credentials, direct models or user projects.

Linux cloud verification (Rust 1.101.0, locked libc 0.2.192): 4/4 tests
(invalid path, cooperative group kill + inherited pipe drain, leader exits
before descendants with non-reaping observation, and independent groups).
Strict `cargo clippy --offline --locked --all-targets -- -D warnings` passed.
Windows code path rejects unconditionally; no actual Windows pipe test or
real connector was run.
