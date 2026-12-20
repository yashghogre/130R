# 130R project instructions

This repository builds **130R**, a terminal formula racing game. Its Rust workspace has four crates: `engine` (core library: simulation, rules, input, profile, tracks), `cli` (the `130r` terminal app), and the dev-only tools `track-import` and `track-author` (never shipped in the binary). These rules add to the global agent instructions; follow the stricter rule when they differ.

## Must-follow documents

- **`STYLEGUIDE.md`** — mandatory for every line of Rust code. It holds the Google Rust Style Guide digest plus 130R-specific rules (determinism, units, hot paths, errors, testing, vocabulary). Read it before writing or reviewing code.
- **`GLOSSARY.md`** — canonical domain words. Use them in code, UI text and tests, and avoid the listed synonyms.
- **`docs/adr/`** — architecture decisions (Kitty graphics 3D view with Textmode fallback; deterministic simulation for future multiplayer).
- **`docs/deferred.md`** — agreed out-of-scope list for v1. Do not build these unless asked.
- In the main checkout only (git-ignored, absent from worktrees): the spec and tickets live under `.devlocal/specs/130r-v1/`, and research reports under `.devlocal/research/`.

## Commit messages

- Format: `type: imperative summary`, where type is one of `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`, `chore`. Keep the subject under 72 characters, lowercase after the colon, no trailing period.
- Add a body when the change needs a why or a short list of what changed; wrap it at 72 characters.
- Never mention tickets, ticket numbers, or the word "ticket" in commit or merge messages. Ticket tracking lives in the ticket files.
- Examples: `feat: add Monza Textmode driving session`, `fix: stop reverse gear engaging on throttle`, `docs: add commit message conventions`.

## Working rules

- Before every commit: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`.
- Tests live at the two agreed seams: the headless session boundary (public core library API) and the terminal boundary (the real `130r` binary in a PTY). Never assert on private helpers.
- The simulation crate must stay deterministic and free of wall-clock, OS randomness, terminal, GPU and UI dependencies.
- Write only inside your assigned worktree and branch. Do not modify the main checkout, push, or rewrite history without explicit approval.
- No real F1/FIA marks, real team or driver names, official maps or satellite imagery. Use fictional teams and drivers only. OpenStreetMap data keeps its ODbL attribution.
