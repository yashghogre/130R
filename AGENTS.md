# 130R project instructions

This repository builds **130R**, a terminal formula racing game. Its Rust workspace has four crates: `engine` (core library: simulation, rules, input, profile, tracks), `cli` (the `130r` terminal app), and the dev-only tools `track-import` and `track-author` (never shipped in the binary). These rules add to the global agent instructions; follow the stricter rule when they differ.

## Must-follow documents

- **`STYLEGUIDE.md`** — mandatory for every line of Rust code. It holds the Google Rust Style Guide digest plus 130R-specific rules (determinism, units, hot paths, errors, testing, vocabulary). Read it before writing or reviewing code.
- **`GLOSSARY.md`** — canonical domain words. Use them in code, UI text and tests, and avoid the listed synonyms.
- **`docs/adr/`** — architecture decisions (Kitty graphics 3D view with Textmode fallback; deterministic simulation for future multiplayer).
- **`.devlocal/deferred.md`** — agreed out-of-scope list for v1. Do not build these unless asked. Internal and untracked; kept in the main checkout's git-ignored `.devlocal/` workspace.
- In the main checkout only (git-ignored, untracked, absent from worktrees): the spec and tickets live under `.devlocal/specs/130r-v1/`, and research reports under `.devlocal/research/`.

## Commit messages

- Format: `type: imperative summary`, where type is one of `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`, `chore`. Keep the subject under 72 characters, lowercase after the colon, no trailing period.
- Add a body when the change needs a why or a short list of what changed; wrap it at 72 characters.
- Never mention tickets, ticket numbers, or the word "ticket" in commit or merge messages. Ticket tracking lives in the ticket files.
- Examples: `feat: add Monza Textmode driving session`, `fix: stop reverse gear engaging on throttle`, `docs: add commit message conventions`.

## Working rules

- Before every commit: `cargo fmt --all -- --check`, `CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets`, `cargo nextest run --workspace` (or `cargo test --workspace`) and `cargo test --workspace --doc`.
- While developing or using subagents, run focused tests (`cargo nextest run -p <crate>` or `-E 'test(...)'` filters). Only the integrating agent runs the full `cargo nextest run --workspace` after merging, one full run at a time (`./scripts/test-full.sh` takes an exclusive lock and refuses a second concurrent run). Rerun a failed PTY test alone before treating it as a real failure; parallel suites can cause PTY timing flakes.
- When a change touches docs, data, manifests or dependencies, also run `typos`, `cargo shear --deny-warnings` and `cargo deny check`. After committing, check the message with `git log -1 --format=%B | committed --commit-file -`.
- Workspace lints enforce `unsafe_code = "deny"`, `unwrap_used`, `dbg_macro`, `todo`, `unimplemented`, `allow_attributes_without_reason` and `undocumented_unsafe_blocks`. `engine`, `track-import` and `track-author` use `#![forbid(unsafe_code)]`; only the two reviewed `cli` modules that call `libc` may allow `unsafe_code` with a reason. `crates/engine/clippy.toml` bans wall-clock types, `HashMap`/`HashSet`, `f32` and thread spawning.
- Every `#[allow(...)]` needs `reason = "..."`. `.unwrap()` is for tests only; integration tests declare a file-level `#![allow(clippy::unwrap_used, reason = "...")]`.
- Tests live at the two agreed seams: the headless session boundary (public core library API) and the terminal boundary (the real `130r` binary in a PTY). Never assert on private helpers.
- The simulation crate must stay deterministic and free of wall-clock, OS randomness, terminal, GPU and UI dependencies.
- Write only inside your assigned worktree and branch. Do not modify the main checkout, push, or rewrite history without explicit approval.
- No real F1/FIA marks, real team or driver names, official maps or satellite imagery. Use fictional teams and drivers only. OpenStreetMap data keeps its ODbL attribution.
