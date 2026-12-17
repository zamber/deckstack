# Ticket DS-193 — CI flake: `plugins::tests::handshake_happy_path_and_lifecycle_state_exposure` reads `/plugins` before the state task publishes `running`

- **Date:** 2026-12-17
- **Type:** test-only bugfix (CI flake)
- **Status: Open**

## Scope

`crates/ds-daemon/src/plugins/tests.rs` only. Test code, no production behavior change.

## Evidence

CI run 49993728762 (head cceee75, which touched only crates/ds-antilight) failed in
`cargo test --workspace` with exactly one failure:

```
plugins::tests::handshake_happy_path_and_lifecycle_state_exposure
  crates/ds-daemon/src/plugins/tests.rs:237: assertion `left == right` failed
  left: String("installing")  right: String("running")
```

Log timeline shows the host reached Running and logged `plugin 't4' registered` at the
same millisecond the assertion fired — the `/plugins` state document is published by
the state task asynchronously, and the test does a one-shot `state_get("/plugins")`
immediately after `wait_running`, so it can observe the stale `"installing"`.
Runs 49996439937 and 50000700575 on later heads passed — classic race, unrelated to
any code change (the failing head changed only the ambilight crate).

## Task

In `handshake_happy_path_and_lifecycle_state_exposure` (and any sibling test with the
same one-shot pattern), replace the one-shot `state_get("/plugins")` status assertion
with the existing `poll_state`/`poll_plugin_field` helpers: poll `/plugins` (timeout
~5 s) until `plugins[id].status == "running"`, then assert manifest/stats fields on
that polled value. Keep the host `list()` assertion as-is (host view is synchronous).

## Acceptance criteria

- `cargo test -p ds-daemon plugins::tests` run 20x consecutively: 20/20 pass
  (`for i in $(seq 20); do cargo test -p ds-daemon plugins::tests || break; done`).
- Full `cargo test -p ds-daemon` green; `cargo fmt --check` and
  `cargo clippy -p ds-daemon --all-targets -- -D warnings` clean.
- CI run on the pushed head: success.

## File ownership

`crates/ds-daemon/src/plugins/tests.rs`, this ticket file. Nothing else.

## Links

- CI run 49993728762 (failure log), runs 49996439937 / 50000700575 (same code, pass),
  `crates/ds-daemon/src/plugins/tests.rs` (`rig`, `poll_state`, `poll_plugin_field`),
  `crates/ds-daemon/src/plugins/host.rs` (`wait_ready`).
