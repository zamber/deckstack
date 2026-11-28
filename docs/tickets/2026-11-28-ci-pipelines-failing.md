# Ticket DS-135 — GitHub pipelines fail to build; diagnose and fix

Date: 2026-11-28. Type: CI fix.
**Status: implemented on main** (2026-11-28, 7495020 — CI gates fixed: rustfmt drift,
clippy `manual_div_ceil`, DS-112 vdev test, stale `preview_web` assertion; follow-ups
58dc2b6 safety_040 and e57a625 rustfmt on the DS-133 hello-advertises test).

`main` pushes (e.g. 122abf7) trigger GH gates that fail at build. Use `gh run list`,
`gh run view <id> --log-failed` (or the API) on zamber/deckstack to find the failing
workflow/job, root-cause the build failure (likely toolchain drift vs the pinned
toolchain: rust version, hidapi/libusb system deps, python version for tools/,
node for clients/), fix .github/workflows/* or the packaging, and prove a green run.
Report: failing job logs summary, root cause, fix, pipeline URL of the green run.

## Links
repo .github/workflows/, packaging/, Cargo.toml rust-version.
