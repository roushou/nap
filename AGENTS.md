# AGENTS.md — Nap

Instructions for coding agents working on this repository. Read this file in full before making changes.

## What Nap is

Nap is a personal automation tool for **macOS and Linux**. The user declares **rules** in a TOML file; each rule says _when_ something should happen and _what_ to do. Nap runs those rules periodically, on events, or when conditions are met.

Motivating example (not a special case — Nap must stay generic): run `cargo clean` / `cargo sweep` on stale Rust projects when disk space runs low.

## Non-negotiable design decisions

These are settled. Do not revisit, work around, or "improve" them without explicit approval from the user.

1. **Language: Rust.** One codebase for macOS and Linux. Platform differences live behind traits/modules, never scattered `cfg` blocks through business logic.
2. **Config format: TOML 1.1.** Rules are hand-written in a plain TOML file. Editing a rule must never require recompiling Nap.
3. **Strictly typed at load time.**
   - Config deserializes directly into Rust types with `#[serde(deny_unknown_fields)]` everywhere.
   - Durations (`"6h"`, `"30m"`) and sizes (`"30GiB"`) are parsed into real types (`Duration`, byte-size newtype) during deserialization. Never keep them as `String` past the loader.
   - Unknown keys, unknown variants, bad units → error at load, with file/line/column.
   - One spelling per value. Durations are one or more `<whole number><unit>` parts with units `s`, `m`, `h`, `d`, `w` (`"6h"`, `"1h 30m"`); `"6 hours"`, months and years are rejected. Times of day are 24-hour `"HH:MM"`. Sizes are one `<whole number><unit>` with `B`, decimal `KB` `MB` `GB` `TB`, or binary `KiB` `MiB` `GiB` `TiB` (`"30GiB"`, `"500MB"`); `"1.5GiB"` and `"30 GiB"` are rejected.
   - Path values (`cwd`, `watch`, `disk-free.path`, `dir.under`) must be absolute or start with `~/`. Relative paths are rejected at load: a scheduled rule has no meaningful current directory.
   - Rule names are letters, digits, `-` and `_`, starting with a letter or digit, at most 64 characters, and unique. Environment variable names are letters, digits and `_`, not starting with a digit.
4. **Externally tagged enums** (serde's default). The variant name is the key:
   ```toml
   trigger = { every = "6h" } # ✅
   trigger = "manual" # ✅ variants without a value are bare strings
   trigger = { kind = "interval", every = "6h" } # ❌ do not use internal tagging
   ```
   Actions follow the same idea with one twist: the key that names the action holds its main value and the action's options sit beside it in the same table (`{ exec = [...], timeout = "30m" }`, not `{ exec = { argv = [...], timeout = "30m" } }`). `Action` therefore has a hand-written `Deserialize`; keep its errors as specific as the derived ones.
5. **One rule per `[[rule]]` block.** Use (multi-line) inline tables inside it. Do not design the schema so users need `[rule.trigger.foo]` sub-headers.
6. **Commands are argv arrays**, never shell strings: `exec = ["cargo", "clean"]`. Never pass user config through `sh -c`. If shell support is ever added it will be a separate, explicit variant — do not add it unprompted.
   - The only expansion Nap performs is a leading `~` or `~/`, replaced by the home directory, in path fields and in every argv element. No `~user`, no `$VAR`, no globs. Values are stored as written and expanded at use.
7. **Editor support via JSON Schema.** Every config type derives `schemars::JsonSchema`; the schema is generated from the Rust types (single source of truth) and consumed by Taplo.
8. **Explicitly rejected — do not propose or implement:**
   - String expression languages inside config (e.g. `when = "disk.free < 30GiB"`).
   - Embedded scripting runtimes (Deno/V8, Lua, Rhai, …).
   - Rules written as Rust code / requiring recompilation.
   - Monit or other existing tools as the engine.

## Design changes — do NOT decide these unilaterally

Anything that changes the config's shape, adds a kind of trigger, action, fact or item source, or changes what a run may do is a design question: stop and propose it in `docs/design/<topic>.md` for the user to review, with at least two alternatives and their trade-offs. Once a proposal is accepted and implemented, fold the result into the reference docs (the topic pages under `docs/`, indexed in `README.md`, and the rationale in `docs/architecture.md`) and delete the proposal.

Known gaps that would need such a proposal: an `idle` fact that works on Linux, a `limit` on items per run, items that are files, and "wait until the condition holds" as an alternative to skipping.

Settled designs, with their rationale in `docs/architecture.md`:

- **Conditions** are a table of facts. See "Conditions" below. One enum variant per check (`DiskFreeBelow`, `DiskFreeAbove`, …) is rejected.
- **Per-item iteration** is `for-each`, with the action run in each item. See "Iteration" below.
- **Scheduling** is a resident Nap process. See "Scheduling" below.
- **Confirmation** is a pending request answered with `nap confirm` or `nap skip`. See "Execution" below.

## Reference

How Nap behaves is specified in `docs/`, indexed in `README.md`. Read the page for the area you change and keep it accurate:

| Area                                       | Page                    |
| ------------------------------------------ | ----------------------- |
| Config file, rules, triggers, actions      | `docs/configuration.md` |
| `when`                                     | `docs/conditions.md`    |
| `for-each`                                 | `docs/iteration.md`     |
| Durations, sizes, times, paths, names      | `docs/values.md`        |
| Commands, exit status, files, environment  | `docs/cli.md`           |
| Daemon and trigger semantics               | `docs/scheduling.md`    |
| Processes, signals, results, notifications | `docs/execution.md`     |
| History record format                      | `docs/history.md`       |
| Modules, interfaces, design rationale      | `docs/architecture.md`  |

The sections below hold only the rules for changing each area.

## Config

- Richer trigger forms (weekdays for `at`, a configurable debounce for `watch`) are not designed yet; add them without breaking the existing shapes.
- Nap never wakes the machine to run a rule. Do not promise it.
- `cwd`, `timeout` and `env` belong to `exec`; `title` belongs to `notify`. An option beside the wrong action is a load error.
- `confirm` belongs to `exec`, and `within` has no default.

## Execution

- **One effects interface.** `engine::Effects` (run a command, show a notification, record a run) is the only way Nap touches the outside world. `run_rule` takes `&mut dyn Effects`; `Live` acts, `DryRun` holds no runner, notifier or history. Never add an `if dry_run` around a side effect: add the effect to the trait.
- **Looking is separate from acting.** `Facts` and `Items` change nothing, so they are not effects and a dry run uses the real ones. They reach a run as `Senses` and are traits so tests can supply the answers.
- **A dry run records nothing.** Writing history is a side effect.
- **A failed action is still a run.** Its failure is the record's result, not an `Err`.
- **Commands are never captured or shelled.** Output is inherited; text for notifications is passed as separate argv elements, never spliced into a script or an option.
- **`confirm` asks only when the scheduler fires a rule**, after `when` holds; `nap run` never asks. No answer means nothing runs. A `for-each` yes covers only the items shown. The request file is the only state the daemon and `nap confirm` share, and anything that can run `nap` can answer it: it guards against unattended mistakes, not against agents. A dialog was considered and may later be added as another way to write the same answer.
- **History format is a compatibility contract.** It is snapshot-tested; changing a line's shape is a break. Moving storage off JSONL is a new decision.

## Conditions

- `When` is a struct, not an externally tagged enum, on purpose: the common case needs no wrapper. One enum variant per check (`DiskFreeBelow`, …) is rejected.
- `Comparison<T>` is shared by every ordered fact. Adding a fact never adds comparison variants; a new relation applies everywhere.
- A new fact is one field on `When`, one method on `Facts`, and an implementation in `platform` for both systems. Do not add a fact only one system can answer without asking.
- Machine facts and item facts are separate types. A fact of the wrong kind must stay an unknown key.
- A skipped firing is used up; "wait until it holds" was considered and not built.
- A fact that cannot be read is never treated as false, including under `not`.
- `idle` is wanted but waits for a design that works on Linux.

## Iteration

- The action runs in the item (`cwd` and `NAP_ITEM`); nothing in the action names it. A string placeholder (`"{item}"`), a typed argv element and an implied last argument were rejected; do not add any without a proposal.
- Items come from the typed `dir = { under, containing }` source only. A command's output and glob patterns were rejected as sources.
- `measure` is a `RelativePath` and must not be able to leave the item.
- `nap run --dry-run` for a `for-each` rule searches and measures for real and constructs no effects at all.
- A `limit` on items per run and items that are files are known gaps.

## Scheduling

- `nap daemon` is the scheduler. Per-rule launchd/systemd units and a once-a-minute tick were rejected; see `docs/architecture.md`. The OS service manager only keeps the daemon alive.
- `engine::Planner` is pure: it reads no clock and starts nothing. New trigger behaviour goes there, with tests that use made-up times; the daemon is only the loop around it.
- No platform sleep hook: the loop never sleeps longer than a minute and compares wall-clock times.
- No async runtime: each run gets its own thread.

## Suggested crates

Use these unless there's a concrete reason not to (state the reason in the PR):
`serde`, `toml` (TOML 1.1 support required), `schemars`, `bytesize` or a small in-house newtype, `clap` (derive), `thiserror` (library errors), `anyhow` (`cli` only; `env` and `files` use typed errors), `miette` for span-annotated config errors, `jiff` for timestamps and local time, `rustix` for signalling process groups without `unsafe`, `signal-hook` for noticing signals, `notify` for watching paths, `tracing`.

Decided against, with the reason:

- `humantime`: it accepts several spellings per unit plus months and years of approximate length. Durations use a small in-house parser so there is one spelling and the JSON Schema pattern is exact.
- `directories`: the config location is XDG on both OSes (see CLI), which `directories` does not give on macOS. It is resolved by hand.
- `notify-rust`: it adds 32 crates on Linux (zbus and its async stack) and 21 on macOS (objc2 plus a C build). Notifications run the system tool instead.

Keep the dependency tree lean. Ask before adding anything heavy (async runtimes, databases, GUI toolkits). History storage is append-only JSONL behind the `HistoryStore` trait; moving to SQLite would be a new decision.

## Repository layout

```
src/
  main.rs          # reads the process environment, then `Cli::parse().run(&env)`; layering tests
  manifest/        # TOML types, parsing, validation, schema generation (no I/O beyond reading the file)
  engine/          # rule execution, dry-run, conditions, items, scheduling planner, history, platform traits
  platform/        # macOS + Linux implementations (processes, notifications, facts, file search, file watching, the service unit, the daemon lock)
  env.rs           # `Env`: what Nap reads from the process environment, read once in `main`
  files.rs         # `Files`: where Nap's own files are; every file name lives here
  cli/
    mod.rs         # clap types, `Cli::parse`, `Cli::run` (dispatch); the only public surface of `cli`
    commands/      # one module per subcommand, each with `execute`; `mod.rs` holds what they share
    output/        # what Nap prints; `diagnostics.rs` renders config errors
tests/             # end-to-end tests of the `nap` binary, with their snapshots
tests/fixtures/    # sample configs, valid and invalid
docs/              # user and architecture documentation
docs/design/       # design proposals under review
cliff.toml         # git-cliff: changelog and release notes
CHANGELOG.md       # generated; never edited by hand
.github/workflows/ # ci.yml (also called by releases), release.yml (started by hand)
```

The config types hold plain values, not spans. `LoadedConfig` keeps a span tree next to the config; checks that run after loading report through `LoadedConfig::error_at(&KeyPath, message)`, which points at the value and names the rule.

## Code conventions

- Rust edition 2024, stable toolchain. Pin in `rust-toolchain.toml`.
- `cargo fmt` clean; `cargo clippy --all-targets --all-features -- -D warnings` clean.
- No `unwrap()` / `expect()` outside tests and truly-impossible invariants (comment why).
- Error messages are user-facing: name the rule, the key, the expected type, and what was found. Prefer "expected a duration like `6h`, found `6 hours`" over "invalid value". Say "key", "table" and "array" (TOML's words), not "field", "map" and "sequence" (serde's).
- Nap is one binary crate, `nap-rs`: no workspace, no library. Modules are layers, each using only those below it: `manifest` → `engine` → `platform` → `env` → `files` → `cli` → `main.rs`. The layering tests in `src/main.rs` enforce this; do not weaken them. `main.rs` only reads the environment into an `Env` and calls `Cli::parse().run(&env)`; it knows nothing about subcommands. `cli` exposes only `Cli::parse` and `Cli::run`; its subcommands (`cli::commands`) and printing (`cli::output`) stay private to it. A new subcommand is a `Command` variant, a dispatch arm in `Cli::run`, and a module in `cli::commands` with `execute`. Read the process environment only in `Env`; name Nap's files only in `Files`. Use `mod.rs` for modules with several files, and `super::` within a module. Re-export from a module root only what a higher module uses, and mark re-exports needed only by tests `#[cfg(test)]`. Do not silence dead-code warnings: delete the code, or gate it with `#[cfg(test)]` if only tests use it.
- Prefer newtypes over primitives for anything with units or meaning (`RuleName`, `Bytes`, `Timeout`).
- All side effects (spawning processes, notifications, file deletion, writing history) go through a single effects interface so `--dry-run` is enforced structurally, not by scattered `if dry_run` checks.

## Testing

- Commands: `cargo test`, plus fmt and clippy as above. All must pass before you consider a task done.
- Every config type gets round-trip and rejection tests (unknown key, wrong unit, wrong variant).
- Error-message output is snapshot-tested (`insta`). Every file in `tests/fixtures/invalid/` is picked up automatically; add a fixture for each new way a config can be wrong. `dprint` skips `tests/fixtures/` because those files are deliberately invalid.
- **Tests must never run real destructive commands or touch the user's real files.** Use temp dirs and harmless commands (`true`, `false`, `echo`, `sleep`, or a one-line `sh` script written by the test that only touches its temp dir). `--dry-run` must have a test proving no process is spawned.
- End-to-end tests run the `nap` binary with a cleared environment and a throwaway `HOME`, so they never read the real config or history. They put stand-ins for `osascript`, `notify-send`, `launchctl` and `systemctl` first on `PATH`: no test may show a real notification or load a real service.
- Daemon tests start the real `nap daemon` with one-second rules and stop it with `SIGTERM`, through a guard that also stops it if the test fails. Wait for an observable effect (a history record, a log line) rather than sleeping for a fixed time.
- CI matrix: `ubuntu-latest` and `macos-latest`.

## Releasing

- Commits follow [Conventional Commits](https://www.conventionalcommits.org) (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `ci:`, `chore:`; `!` or a `BREAKING CHANGE:` footer for breaking changes). git-cliff groups the changelog by these prefixes and derives the next version from them; anything else lands under "Other".
- `CHANGELOG.md` is generated by git-cliff from `cliff.toml`. Do not edit it by hand.
- Releases are made by `.github/workflows/release.yml`, started by hand from the Actions tab or with `gh workflow run release` (`-f version=X.Y.Z` to choose the version; otherwise git-cliff derives it from the commits). It runs CI on `main`, then sets the version in `Cargo.toml` and `Cargo.lock`, regenerates `CHANGELOG.md`, commits `chore(release): vX.Y.Z`, tags it, and pushes both atomically. From that tag it builds static binaries for macOS and Linux (x86_64 and aarch64), creates the GitHub Release with the git-cliff notes, and publishes to crates.io through trusted publishing. Never bump the version, write the changelog or create release tags by hand.
- Do not start a release, create tags, push, or publish unless the user asks.

## Working agreement for agents

- Make small, focused changes; one concern per commit/PR.
- If a request conflicts with the decisions above, say so and stop rather than working around it.
- If you hit an open design question, write a proposal in `docs/design/` with at least two alternatives and their trade-offs, then stop for review.
- Update this file and the docs when a decision changes (only with the user's approval).
