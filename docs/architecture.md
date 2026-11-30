# Architecture

## Layout

Nap is one binary crate, `nap-rs`, building the `nap` executable. There is no library. `src/main.rs` reads the process environment into an `Env` and hands it to the command line: `Cli::parse().run(&env)`. `Cli::run` builds `Files` from it and the `--config` override.

| Module     | Path                | Responsibility                                                                                                                               |
| ---------- | ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| `manifest` | `src/manifest/`     | Config types, TOML loading, span-annotated diagnostics, JSON Schema. No I/O beyond reading the file.                                         |
| `engine`   | `src/engine/`       | Rule execution, dry runs, condition and item evaluation, the scheduling planner, run history, and the traits for everything system-specific. |
| `platform` | `src/platform/`     | macOS and Linux implementations: processes, signals, notifications, facts, file search, path watching, service units, the daemon lock.       |
| `env`      | `src/env.rs`        | What Nap reads from the process environment (home, `PATH`, XDG base directories, `NO_COLOR`), read once in `main`.                           |
| `files`    | `src/files.rs`      | Where Nap's own files are (config, history, daemon lock, daemon log). Every file name is written here once.                                  |
| `cli`      | `src/cli/mod.rs`    | The arguments (clap types), `Cli::parse`, and `Cli::run`, which dispatches to the subcommand and reports its error.                          |
| ↳ commands | `src/cli/commands/` | One module per subcommand (`check`, `run`, `daemon`, `history`, `service`, `schema`), each with an `execute` that returns the exit code.     |
| ↳ output   | `src/cli/output/`   | What Nap prints: dry runs, run summaries, the history table, rendered config errors.                                                         |

```text
+---------------------------------------------------------------+
| main.rs        Env::from_process, Cli::parse().run(&env)      |
+---------------------------------------------------------------+
| cli            arguments, dispatch                            |
|   commands     one module per subcommand                      |
|   output       formatting only                                |
+---------------------------------------------------------------+
| files          config, history, daemon lock and log locations |
+---------------------------------------------------------------+
| env            process environment, XDG base directories      |
+---------------------------------------------------------------+
| platform       macOS / Linux implementations of engine traits |
+---------------------------------------------------------------+
| engine         run_rule, Planner, Effects, Senses, history    |
+---------------------------------------------------------------+
| manifest       types, loader, diagnostics, schema             |
+---------------------------------------------------------------+
```

Each module uses only the modules below it. Outside `cli`, only `Cli::parse` and `Cli::run` are visible: the subcommands, their arguments and the output are private to it. Within `cli`, `output` only formats; it does not use `commands`, `platform`, `env` or `files`. The layering tests in `src/main.rs` fail if a source file names a module it may not use. Within a module, files refer to each other through `super::`. Each module root re-exports what the modules above it use; items re-exported only for other modules' tests are marked `#[cfg(test)]`.

Every item is private to the crate, so the compiler reports anything nothing uses.

Platform differences are confined to `platform`, which implements the traits `engine` defines. Both the macOS and the Linux implementation compile on every system; `cfg!(target_os = …)` picks one at run time in one place per concern, so both are type-checked and tested everywhere. There is no async runtime: the daemon runs each rule on its own thread.

## Config loading

The TOML file deserializes directly into typed Rust values. Every struct uses `#[serde(deny_unknown_fields)]`, and every value with a unit or a format (durations, sizes, times of day, paths, rule names, argv) has its own newtype that validates while deserializing. A `Config` value is well-formed by construction.

Enums are externally tagged: the variant name is the key (`{ every = "6h" }`), and variants without data are bare strings (`"login"`). `Action` has a hand-written `Deserialize` so that its options sit beside the key that names it (`{ exec = [...], timeout = "30m" }`) with errors as specific as derived ones.

Config types hold plain values. `LoadedConfig` keeps a span tree next to the config; checks that run after loading report through `LoadedConfig::error_at(&KeyPath, message)`, which points at the value and names the rule. Diagnostics are rendered with `miette`.

The JSON Schema is generated from the same types with `schemars`, so schema and loader cannot drift.

## Effects and senses

`run_rule` and `run_triggered` take two separate capabilities:

| Interface | Purpose                           | Members                                               | Dry run                       |
| --------- | --------------------------------- | ----------------------------------------------------- | ----------------------------- |
| `Effects` | Everything that changes the world | `exec`, `notify`, `record`, `confirm`                 | `DryRun`: notes requests only |
| `Senses`  | Everything that only observes     | `Facts` (machine facts), `Items` (search and measure) | Real implementations          |

```text
 Senses (read only)                          &mut dyn Effects
+------------------+                     +-----------------------------------+
| Facts            |                     | Live                              |
| Items            | --> run_rule    --> |   ProcessRunner, Notifier,        |
+------------------+     run_triggered   |   HistoryStore, Confirmations     |
                                         | or                                |
                                         | DryRun                            |
                                         |   notes requests, holds nothing   |
                                         +-----------------------------------+
```

`--dry-run` is enforced by the type passed in: `DryRun` holds no process runner, notifier or history store, so it cannot start a process or write a record. No code path checks a dry-run flag before a side effect; a new side effect is a new `Effects` method.

`Effects`, `Facts` and `Items` are traits, so tests supply their own implementations and never touch the real system.

## Scheduling

`engine::Planner` is a pure state machine. It is told the current time and what has happened (past runs from the history, runs finishing, paths changing) and returns which rules to start, which were skipped because they are still running, and when to poll again. `Planner::next` answers when a rule is next due without counting as a start, for `nap next`. It reads no clock and starts nothing, so every trigger rule is tested with fixed times, including sleep gaps, clock changes and time zone transitions.

The daemon in `cli::commands::daemon` is the loop around it; see [Scheduling](scheduling.md#loop).

## Design rationale

### A resident scheduler

Nap runs its own scheduler (`nap daemon`) and uses the OS service manager only to keep that one process alive. The alternatives were one generated launchd job or systemd unit per rule, and a single OS timer that starts `nap` once a minute.

- **One behaviour on both systems.** launchd and systemd differ on intervals across sleep, catch-up of calendar times missed during power-off, and recursive path watching. Per-rule units would expose those differences in every rule.
- **No sync step.** Config edits take effect when the file changes. Per-rule units drift from the config until regenerated and leave stale units behind for renamed rules.
- **Conditions and iteration.** A running process reads facts at the moment a rule comes due and carries a `for-each` loop across items. Neither maps onto OS timers.
- **`watch`.** Recursive, debounced watching with identical semantics on both systems. A once-a-minute timer could only poll.

Cost: one mostly idle process per user.

### Conditions as a table of facts

`when` is a struct with one optional key per fact; all keys present must hold, and `any`, `all` and `not` nest tables of the same shape.

- The common case, one or two facts that must both hold, is one flat table.
- It is an ordinary struct, so `deny_unknown_fields`, the derived schema and editor completion work without special handling.
- Adding a fact is one field. Relations (`below`, `above`) live in one shared `Comparison<T>`, so a new relation applies to every ordered fact and variants do not multiply as facts × comparisons.
- Machine facts (`When`) and item facts (`Where`) are separate types, so using one in place of the other is an unknown-key error at load.

Alternatives: a strict tree where every table has exactly one key (`all = [...]` for any conjunction) is more uniform with `trigger` but makes the common case verbose. Rows such as `{ fact = "disk-free", below = "30GiB" }` are internal tagging and an expression language in disguise.

### The action runs in the item

A `for-each` action runs with the item as its working directory and the item's path in `NAP_ITEM`. Nothing in the argv refers to the item.

- No new syntax: the action is an ordinary `exec`, with nothing to escape.
- It matches manual use: `cd` into the project and run the command.
- A rule can be tested on one item by running the same command in that directory.

Alternatives: placeholders in strings (`"{item}/target"`) introduce an interpolation language. A typed argv element (`{ item = "target" }`) makes `exec` no longer a plain string array and covers only one argument shape. An implied trailing argument hides what is passed to commands such as `rm -rf`. As a consequence, items are directories.

### Items from a typed source

Items come from `dir = { under, containing }` rather than a command's output or a glob. A typed source has no side effects, so `--dry-run` performs the search and shows the real items; a user command could not be run in a dry run. Globs cannot express "contains `Cargo.toml`".

### Confirmation through pending requests

A rule with `confirm` posts a request file and waits for `nap confirm` or `nap skip` to write the answer into it. `Live::confirm` posts the request, then announces it with an ordinary notification, then waits; `platform::PendingConfirmations` does the waiting, looking at the file a few times a second and giving up on the deadline or on a stop signal. Only the scheduler asks: `run_triggered` asks, `run_rule` (behind `nap run`) does not, because typing the command is the yes.

- **The same on both systems.** It needs only what Nap already uses: notifications and its state directory.
- **The person sees everything.** `nap pending` shows the full command and item list in a terminal, which a dialog cannot fit.
- **Testable end to end.** The daemon tests answer requests with the real commands.
- **No answer, no run.** The default is the safe one, so an unattended machine never acts on a rule nobody looked at.

Alternatives: a dialog with Run and Skip buttons (`osascript display dialog`, `notify-send --action --wait`) needs a person at the screen, but Linux support depends on the notification daemon, and SSH or headless sessions could never answer. Announcing and running unless stopped leaves the action running when nobody looks. The cost of the chosen design is that anything able to run `nap` as the user can answer, so `confirm` guards against unattended mistakes, not against an agent allowed to run `nap confirm`. A dialog could later be added as another way to write the same answer.

### Environment and files

`Env` and `Files` separate two things. `Env` is input Nap does not control: the process environment, read once in `main`, with the XDG rule (a variable is used only when absolute, else a default under the home directory) applied in one place. Nothing else calls `std::env` for configuration. `Files` is Nap's own layout within those base directories, so every file name appears once and no caller builds a path from another. `Files` resolves lazily: a command that needs no file, such as `nap schema`, works without a home directory. The variables a service unit records come from `Env::for_service`, next to the fields they describe.
