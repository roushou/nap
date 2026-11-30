# Nap

Rule-based personal automation for macOS and Linux. Rules are declared in a TOML file; each says when something should happen and what to do. Nap runs them on a schedule, on file changes or at login, optionally only when conditions about the machine hold.

```toml
# ~/.config/nap/nap.toml
[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
when = { disk-free = { below = "30GiB" }, power = "ac" }
for-each = {
  dir = { under = "~/code", containing = "Cargo.toml" },
  measure = "target",
  where = { size = { above = "1GiB" }, age = { above = "14d" } },
  first = "largest",
  until = { disk-free = { above = "50GiB" } },
}
action = { exec = ["cargo", "clean"], timeout = "10m" }
```

## Install

Prebuilt binaries for macOS and Linux (x86_64 and aarch64) are attached to each [GitHub Release](https://github.com/roushou/nap/releases).

From source, with Rust 1.91 or later:

```sh
cargo install --locked nap-rs
```

The installed binary is `nap`.

## Usage

```sh
nap check                    # validate the config
nap run <rule> --dry-run     # show what a rule would do
nap run <rule>               # run a rule now
nap service install          # run the scheduler at login
nap next                     # show when each rule is next due
nap pending                  # show rules waiting for `nap confirm` or `nap skip`
nap history                  # show past runs
```

`check`, `run --dry-run`, `next`, `pending` and `history` take `--json` for scripts and agents; see [JSON output](docs/cli.md#json-output).

## Documentation

| Document                               | Contents                                                                |
| -------------------------------------- | ----------------------------------------------------------------------- |
| [Configuration](docs/configuration.md) | Config file location and loading, rules, triggers, actions              |
| [Conditions](docs/conditions.md)       | `when`: machine facts, comparisons, `any` / `all` / `not`               |
| [Iteration](docs/iteration.md)         | `for-each`: item source, measuring, filtering, ordering, the item loop  |
| [Values](docs/values.md)               | Durations, sizes, times of day, paths, tilde expansion, names           |
| [CLI](docs/cli.md)                     | Commands, exit status, files, environment variables                     |
| [Scheduling](docs/scheduling.md)       | The daemon, when each trigger is due, sleep, overlap, reloads, stopping |
| [Execution](docs/execution.md)         | Processes, timeouts and signals, results, notifications                 |
| [History](docs/history.md)             | Run record format                                                       |
| [Architecture](docs/architecture.md)   | Modules, internal interfaces, design rationale                          |

## Rule lifecycle

A rule fired by the scheduler passes through these stages. `nap run` skips the overlap check, `when` and `confirm`, and starts at `for-each`.

```text
trigger due
     |
     v
previous run still going? ---- yes ---> skipped, not queued
     | no
     v
when holds? ------------------ no ----> skipped: logged, not in history
     |    `------------ unreadable ---> error recorded in history
     | yes, or no `when`
     v
confirmed? ------------------- no ----> nothing runs: `declined` or `unanswered` recorded
     | yes, or no `confirm`
     v
for-each? ------- no ---> action ------------------+
     | yes                                         |
     v                                             v
item loop: action once per item ---------> one history record
```

## Contributing

See [AGENTS.md](AGENTS.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
