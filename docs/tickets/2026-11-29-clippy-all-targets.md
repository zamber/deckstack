# Ticket DS-155 — clippy --all-targets test-code lint cleanup

Date: 2026-11-29. Type: hygiene. Status: **Implemented** (2026-11-29, `4ec89b1` on main): `cargo clippy --workspace --all-targets -- -D warnings` clean workspace-wide.

`cargo clippy --workspace --all-targets -- -D warnings` currently fails on
unused imports / never-used items in `#[cfg(test)]` builds — known spots: ds-daemon
test module (placement-related helpers after DS-134/DS-149 refactors), ds-vdev
`ds112_permutations`, ds-device lib test, `bins/ds`. The plain
`cargo clippy --workspace -- -D warnings` gate passes, so test code has drifted.

## Scope

Make the workspace clean under `--all-targets` and keep it that way.

## Task

1. Run `cargo clippy --workspace --all-targets -- -D warnings`; fix every warning at its
   root (remove the unused import / dead test helper / never-used item; do NOT slap
   `#[allow]` on it — if an item is genuinely test-only-but-unused, delete it or wire
   it into a test).
2. `tools/check.sh`: keep the existing CI gate `cargo clippy --workspace -- -D warnings`
   and add a second pass `cargo clippy --workspace --all-targets -- -D warnings` right
   after it (same pass/bad reporting style as the existing clippy line).

## Acceptance criteria

- `cargo clippy --workspace --all-targets -- -D warnings` exits 0.
- `cargo fmt --check` and `cargo test --workspace` still green (no behavior change —
  lint-only diff; if a test helper was deleted, its assertion must still be covered
  elsewhere or the deletion is wrong).
- `tools/check.sh` runs both clippy passes and reports both.

## File ownership (avoid parallel-agent conflicts)

- `#[cfg(test)]` code in **all** crates (`crates/*/src/**`, `crates/*/tests/**`) and
  `bins/*` test modules, plus `tools/check.sh`.
- **Not owned here**: any non-test code, `docs/**` except none, `clients/**`.
  If a fix genuinely requires touching non-test code, stop and report instead of
  editing outside the test modules.

## Links

`tools/check.sh` (gate script), workspace lints in root `Cargo.toml`
(`[workspace.lints]`), DS-134/DS-149 (source of the drifted test helpers).
