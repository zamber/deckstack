# Ticket DS-135 — GitHub pipelines fail to build; diagnose and fix

Date: 2026-11-28. Type: CI fix.

`main` pushes (e.g. 122abf7) trigger GH gates that fail at build. Use `gh run list`,
`gh run view <id> --log-failed` (or the API) on zamber/deckstack to find the failing
workflow/job, root-cause the build failure (likely toolchain drift vs the pinned
toolchain: rust version, hidapi/libusb system deps, python version for tools/,
node for clients/), fix .github/workflows/* or the packaging, and prove a green run.
Report: failing job logs summary, root cause, fix, pipeline URL of the green run.

## Links
repo .github/workflows/, packaging/, Cargo.toml rust-version.
