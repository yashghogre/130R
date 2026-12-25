# 130R Style Guide

This file has two parts. Part 1 is a verbatim copy of the Google Rust Style Guide digest from BeautifulRust (`https://github.com/morganlinton/BeautifulRust/blob/main/skills/rust-best-practices/references/google-rust-style-guide.md`), itself sourced from `https://google.github.io/styleguide/rustguide.html`. Part 2 (after the horizontal rule) holds 130R-specific additions. Follow both; where the 130R additions are stricter, they win.

---

# Part 1: Google Rust Style Guide (digest)

Source: https://google.github.io/styleguide/rustguide.html . Google's internal guide,
also adopted by Android, Chromium, and Fuchsia. It defers to the official Rust Style
Guide and API Guidelines and adds rules on top. API-design rules are binding for library
code and a strong recommendation for application code, which "should generally favor
simplicity and directness over broad reusability". Read this for formatting, imports,
module layout, accessor naming, and the application-vs-library distinction. Rules
specific to Chromium or Fuchsia builds are omitted below.

## Background and goals

Readability over writeability; automation (large-scale changes should be mechanical);
consistency with the Rust ecosystem; rules must pull their weight. Follow the official
Rust Style Guide and API Guidelines unless this guide conflicts. rustfmt enforces most
formatting automatically.

## Code organization

- Prefer small crates, ideally but not necessarily a single file. Larger crates are
  allowed for orphan-rule coherence or foundational libraries. Decide crate boundaries
  before submodules; the root may re-export from leaf submodules.
- Name a leaf module after its primary item: `Foo` gives `mod foo` / `foo.rs`.
- Non-leaf modules contain only `mod` declarations and re-exports. Small "ties things
  together" code is tolerated. Leaf modules may include `mod tests`.
- No glob imports, except at reviewer discretion: `use super::*` in inline modules,
  `use Enum::*` in enum method bodies, `pub use submodule::*` in non-leaf modules.
  Avoid defining preludes.
- One module per `use` statement (rustfmt `imports_granularity = Module`): no `::`
  inside braces.

  ```rust
  use foo::bar::{Bar, Baz};  // OK
  use foo::{Foo, bar::Bar};  // avoid
  ```

- Import traits inside function bodies unless the trait is used throughout the file.
- Qualify free function calls by module (`mem::transmute(y)`, not `transmute(y)`), but
  use types and traits unqualified (`Regex`, not `regex::Regex`). Exceptions: ambiguous
  names such as `io::Error` (or `use std::io::Error as IoError`), large type groups,
  macros and generated code.

## Formatting

- Always run the formatter. Recommended rustfmt settings: `max_width = 100`,
  `hex_literal_case = Lower`, `format_macro_matchers = true`.
- `#[rustfmt::skip]` only for deliberate manual alignment or generated code, never for
  personal style.

## Ownership and borrowing

- Avoid `Rc` / `Arc`; prefer unique ownership. Exception: when the alternative is
  unreasonably complex, a review judgment call.
- Borrow rather than `.clone()`. Clone when a real deep copy is needed or borrowing
  becomes excessively complex, and weigh performance. Cloning `Rc` / `Arc` is expected.

## Function inputs and outputs

- Accept the most flexible borrowed type: `&[T]` not `&Vec<T>`, `&str` not `&String`,
  `&T` not `&Box<T>`, `Option<&T>` not `&Option<T>` (clippy `borrowed_box`, `ptr_arg`).
- Library code returns iterators (concrete or `impl Iterator`) instead of `Vec<T>` and
  accepts `impl IntoIterator` when only iterating. Application code may return or take
  `Vec` / `&[T]` when simpler. Exceptions: callers need an owned vector, random
  indexing, or the function's purpose is building a collection.
- `impl Into<T>` parameters only where call-site ergonomics are paramount, weighed
  against code bloat. Application code should almost never use them.
- Use an `enum` instead of a `bool` parameter when the purpose isn't obvious. If you
  keep a `bool`, add an inline comment at the call site.
- Errors, chosen by API contract: `Option` for obvious failures (`checked_add`);
  `Result` when the caller needs details (`fn open_file(path: &Path) -> Result<File,
  io::Error>`); `panic!` for bugs and violated invariants, which must be fixed in the
  code, not handled at runtime. Developer-facing binaries may panic on non-fatal
  errors; tests may panic for assertions.

## Types

- Use a newtype rather than an alias for notable semantic differences, a type needing
  its own API, a possible future change of underlying type, or type safety
  (`Day` / `Month` / `Year`).
- Prefer named fields over tuples, since `.0` and `.1` get confusing. Exceptions:
  single-field newtypes and very local contexts.

## Traits

- Add trait impls when needed. Low-level library code anticipates needs; application
  code adds them on demand.
- Implement the std trait instead of a custom method: `impl FromStr for Foo`, not
  `fn from_str` (clippy `should_implement_trait`). Keeping both is acceptable.
- Use `#[derive]` wherever it can express the impl.
- Library code accepts generics (`T: Trait`, `impl Trait`) over `dyn Trait`, except when
  code size matters. Reasons: vtable indirection, no inlining, and some traits are not
  dyn-compatible (generic functions, associated functions without `self`, functions
  returning `Self`).
- Define a trait only for generic programming, for accepting or returning
  `impl` / `dyn Trait`, or as an extension trait. Otherwise use an inherent impl.
  Don't use traits merely to organize code.
- Extension traits: suffix `Ext`, sole purpose is adding methods (not for generics or
  `dyn`), owned by the team that owns the extended type.
- Trait guidance: types with public fields implement traits all subfields implement.
  Error types: `Copy` when possible. `Copy` whenever it will clearly stay `Copy`;
  `Clone` for most types except external resources; `Default` when there is a `new()` or
  default state (clippy `new_without_default`); `PartialEq` over `Eq` unless you need
  reflexivity; `PartialOrd` over `Ord` unless you need a total order; map keys get
  `Hash` and `Eq`, plus `Ord` if there is a clear total order.
- Pair an important `From` impl with an inherent `::new()`, `::new_from_foo()`, or
  `::from_foo()`.
- Bag-of-options structs with all-public fields implement `Default`, enabling
  `..Default::default()`.

## Concurrency

- Never reach inside a poisoned mutex, "no matter how tempting".
- Library code should not start threads itself.

## Macros

Preference order: plain functions, types, traits, and modules; then `macro_rules!`;
then other codegen; then `proc_macro`. Weigh IDE and code-search costs, dialect
creation, and difficulty of large-scale changes.

## Naming

- Methods follow std style: `as_`, `to_`, `into_` with the matching `self` convention
  (clippy `wrong_self_convention`).
- Lifetimes should be descriptive, especially on types. Exceptions: generic abstractions
  like `Cow`, `'_`, and single-character names for simple input/output relationships.
- Generic parameters: short, related to what they represent, ideally the letter from the
  most important bound. `T` / `U` for APIs meant for almost any type.
- Constructors: `new()` or `new_with_foo()`; `try_new()` if fallible. Value-to-value
  conversions: `from_foo()` with a `From` impl.
- Avoid abbreviations outsiders won't know, including acronyms and letter-dropping.
  Exceptions: Wikipedia-common terms and clear cases like `IpAddr`.

## Documentation

- Document public APIs; consider the `missing_docs` lint.
- Include examples somewhere in the crate, not necessarily on every function.
- Document panics caused by malformed input, and invariants of unsafe functions and
  traits.
- Use capitalization and punctuation. Don't explain language basics. Comments must add
  information: `/// Removes an element.` on `remove_element()` is bad; omit it or allow
  the lint. Enum variant docs are often omittable.
- `///` for items; `//!` at the top of a file for modules and crates; Markdown; `//` for
  implementation notes, TODOs, and commented-out code. Mixing `///` and `//` on one item
  is fine:

  ```rust
  /// Finds the first `FooItem` with the given `name`, or `None` if not present.
  // TODO(issue-12345): `name` should be &str, not String.
  ```

- Prefer plain doc comments over macro-generated docs.

## Other Rust features

- **Unsafe**: don't write it unless safe code cannot do the same. Wrap it in a safe
  abstraction, isolate it (ideally in its own crate with few dependencies), add a
  `SAFETY:` comment, and justify it, with benchmarks if performance is the reason.
- **Unstable features**: don't use them.
- **Accessors**: `foo()` returns the value or a reference, `foo_mut()`, `take_foo()`,
  `set_foo(T)`, `replace_foo(T) -> T`, and `with_foo(|f| ..)` / `with_mut_foo(|f| ..)`
  for closure access. Closure accessors suit interior-mutability wrappers (`Mutex`,
  `RefCell`) or follow-up validation where `set_foo` can't be used.
- If you implement `len()`, also implement `is_empty()` (clippy `len_without_is_empty`).
- Don't access `#[doc(hidden)]` items you don't own.
- Mark a public function `const` only if it will stay `const`; removing `const` is
  breaking.
- Overload operators only for their mathematical or logical meaning, not as sugar.
- `#[non_exhaustive]` on public enums and public-field structs used across teams.
  Exceptions: stable ontologies (`Color`), two-state enums, or a commitment to fixing
  breakage with a large-scale change (clippy `exhaustive_enums`).
- `#[must_use]` on functions when ignoring the return is a misuse (pure functions like
  `HashMap::get()`) or the return carries errors or critical info; not needed if the
  return type already has it (`Result`). On types returned by such functions: error
  types and lazy computations.
- Run no code before `main()` (no `ctor` crate).

## Implementation concerns

- Don't overuse inference. Add explicit types for `.into()`, `.parse()`, and complex
  iterator results. Prefer typed variable declarations to turbofish; use `_` where the
  compiler forces a turbofish.
- Pattern-match instead of check-then-unwrap: `if let Some(value) = option { .. }`, not
  `is_some()` followed by `unwrap()`.
- Use `expect("reason")` over `unwrap()` when a panic is unavoidable.
- On `#[non_exhaustive]` enums, list every variant you handle, with a wildcard for the
  rest. Use `if let` or `let .. else` when you care about one variant
  (lint `non_exhaustive_omitted_patterns`).
- Add context strings to `assert!`, especially when a human will see the failure or to
  distinguish API misuse from bugs:

  ```rust
  assert!(self.stream.is_some(), "Call connect() before executing queries");
  ```

  Don't repeat the condition as the message.
- Avoid long or complex iterator chains. Don't put a chain in a `for` header; bind it to
  a variable first. Avoid `for_each`. Short chains are fine:
  `values.iter().any(|&v| v > threshold)`.
- Don't call `panic::catch_unwind` in first-party code, except as defense in depth that
  is never relied on, and only where `panic = "unwind"` applies.
- Use `format!` / `write!` to concatenate more than two strings (`format!("{a}{b}{c}")`)
  and for substitutions instead of `str::replace`.

## Tests

Use the codebase's test framework. Tests may use panics for assertions. Tests live in a
`mod tests` inside leaf modules.

---

# Part 2: 130R project additions

These rules cover what the Google digest does not: deterministic simulation, units, hot paths, tooling, terminal lifecycle, testing seams, and this game's vocabulary. Where both parts apply, follow both; where a rule here is stricter, it wins.

## Tooling and enforcement

- Before every commit run: `cargo fmt --all -- --check`, `CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets`, `cargo nextest run --workspace` (or `cargo test --workspace`) and `cargo test --workspace --doc`. CI runs these on macOS.
- CI also runs `typos`, `cargo shear --deny-warnings`, `cargo deny check` (advisories, licences, bans and sources) and `committed` on new non-merge commits.
- Workspace lints enforce `unsafe_code = "deny"`, `unwrap_used`, `dbg_macro`, `todo`, `unimplemented`, `allow_attributes_without_reason` and `undocumented_unsafe_blocks`. `engine`, `track-import` and `track-author` use `#![forbid(unsafe_code)]`; only the two reviewed `cli` modules that call `libc` may allow `unsafe_code` with a reason. `crates/engine/clippy.toml` bans wall-clock types (`Instant`, `SystemTime`), `HashMap`/`HashSet`, `f32` and thread spawning, which turns the determinism rules below into compiler-checked lints.
- Fix a clippy lint instead of silencing it. Any `#[allow(...)]` needs `reason = "..."`. `.unwrap()` is for tests only: unit tests are covered by `allow-unwrap-in-tests`, and integration tests declare a file-level `#![allow(clippy::unwrap_used, reason = "...")]`.
- `rustfmt.toml` sets `max_width = 100` and `hex_literal_case = "Lower"`. The digest's one-module-per-`use` rule (`imports_granularity = Module`) and `format_macro_matchers` need nightly rustfmt, so stable CI cannot enforce them; apply them by hand in review.
- Dependencies: prefer the standard library, then crates already in the workspace. A new crate needs a reason (size, maintenance, licence compatible with the allowlist in `deny.toml` — no GPL/AGPL in shipped code). Keep `Cargo.lock` committed; `cargo shear` and `cargo deny` must stay green.

## Determinism (ADR 0002)

- The simulation crate never reads the wall clock, the terminal, the renderer or OS randomness, and never depends on terminal, GPU or UI crates.
- Every random draw comes from the session seed carried in the session config. Never use a thread-local RNG, `Instant::now()`, `SystemTime::now()` or hash-map iteration order for anything that affects simulation state.
- Simulation state advances in whole ticks (integer counts of 2 ms ticks). Never accumulate elapsed time in floating point for game state; only the app loop turns real time into tick counts.
- Simulation stays single-threaded. Rendering and terminal I/O may run on separate threads, and they only read snapshots.
- Simulation math uses `f64`; GPU and render data use `f32`, converted once at the render boundary.

## Units, numbers and constants

- Store SI units internally: metres, seconds, kilograms, radians, newtons, watts, joules. Convert only at the HUD/UI boundary or when reading track/import data.
- When a value is not in SI units (display speed, lap times, degrees, km/h limits), put the unit in the name or the doc comment, for example `speed_kmh`, `pit_limit_kmh`, `steer_angle_deg`.
- Physics, rules and balance numbers live in named constants with a doc comment citing their source (2026 rules research, FIA figures, measured spike results). No unexplained magic numbers in formulas.
- Use explicit types wherever `.into()`, `.parse()` or numeric literals could be ambiguous; physics code is where inference bites.

## Hot paths

- The 500 Hz simulation step and the per-frame render loop allocate nothing on the heap and format no strings in the normal case. Reuse buffers, borrow slices, and keep per-tick state `Copy` where practical.
- Do not `.clone()` a collection to quiet the borrow checker in per-tick or per-frame code; restructure the borrow or split the struct.
- Cloning in setup, menu and test code is fine when it keeps the code simple.

## Errors, panics and terminal lifecycle

- Do not `unwrap()` or `expect()` on I/O, file contents, environment variables or user input. Return an error that the caller turns into a clear message and a non-zero exit code.
- `expect("reason")` is for violated invariants only, and the reason must say what invariant broke.
- Never call `process::exit` or panic while the terminal is in raw mode without the terminal guard restoring it. Terminal ownership stays behind an RAII guard, and the panic hook and normal exit share the same restore path.
- First-party `unsafe` is not allowed unless safe code cannot do the job; it needs a `SAFETY:` comment, a safe wrapper, and reviewer agreement.

## Domain vocabulary and provenance

- Code, comments, UI, error messages and tests use the words defined in `GLOSSARY.md` (3D view, Textmode, Beginner, Advanced, Time Trial, Quick Race, Grand Prix, Qualifying, Career, Ghost, Player profile, Spec car, Compound, Tyre wear, Aero damage, Chase camera, T-cam, Cockpit camera, Look back, AI difficulty, Race distance, Weather preset) and avoid the listed `_Avoid_` synonyms, including in variable names.
- Track data keeps its provenance and licence header (OpenStreetMap ODbL, TUM LGPL where used). Never copy official F1/FIA maps, satellite imagery, real team or driver names, or F1/FIA marks into code, data, tests or shipped text.

## Testing

- Test at the two agreed seams: the headless session boundary (public library API, scripted canonical inputs, seeds, snapshots and events) and the terminal boundary (the real `130r` binary in a PTY with a screen model). Do not assert private helpers.
- While developing and in parallel worktrees, run focused tests (`cargo nextest run -p <crate>` or `-E` filters). Serialize full workspace runs one at a time with `./scripts/test-full.sh`; rerun a failed PTY test alone before calling it a real failure.
- Keep full-race golden tests to a small representative set: a one-off parity matrix belongs in the evidence, not the default suite. PR CI skips the seven release-only full-race tests listed in `scripts/full-race-tests.regex`; the release workflow runs them with a 10-minute timeout.
- Name tests after the behaviour they protect, for example `overtake_mode_unlocks_at_one_second`.
- Tests never touch the real user config directory or the network: use temporary directories and cached fixtures. Simulation tests use fixed seeds.
- No bare `sleep` for synchronisation in PTY tests; wait for expected screen text or output with a timeout.
- Every bug fix gets a regression test at the highest seam that can catch it.
- PTY tests stay Unix-gated (`#[cfg(unix)]`) so Windows CI stays green; Windows coverage comes from CLI and headless tests.
