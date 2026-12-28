# Isolated Windows synthetic supervisor review rules

These instructions apply only to this experimental crate. They do not change repository-wide release, model, workflow, or legacy-module policies.

- Keep the dedicated helper and parent test driver fixed to the compile-enrolled synthetic bundle. No task-supplied executable, argv, path, credential, shell, provider, or real Agent. The default and unsupported-platform gates must fail closed.
- Preserve exact owned Job and handle lifetimes, explicit handle lists, bounded pipe/control I/O, independent root/job/pipe cleanup evidence, and honest cancellation/deadline and unknown outcomes. A receipt, input digest, historical observation, or source check is not execution authority.
- Require exact tracked Cargo target sources and clean-checkout locked build checks; include Windows-specific fixture sources even if a generic ignore rule would hide them.
- For lifecycle changes, test deterministic cancellation/deadline races and actual native process ownership using runner-owned disposable synthetic fixtures and exact held handles. Do not substitute a mock process claim, source-only cross-check, or historical sample for the native evidence.
- Report Linux tests, MSVC cross-target checks, and actual hosted Windows process tests separately; preserve exact candidate hashes, named test results and limitations. Do not weaken negative tests to pass CI.
- Do not integrate or enable this experimental helper in the runtime or desktop until its isolated native gates and the separate private storage/ledger/authorization integration have passed their explicit review and acceptance boundaries.
