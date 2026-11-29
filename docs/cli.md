# CLI

```
nap [--config PATH] <COMMAND>
```

`--config` may be given before or after the command. It overrides `NAP_CONFIG` and the default location; see [Configuration](configuration.md).

## `nap check`

Validates the config and exits non-zero on any error. It checks:

- the file parses and matches the schema;
- rule names are unique;
- every `cwd`, `watch` path, `disk-free` path and `for-each` `under` exists (`under` must be a directory);
- every `exec[0]` resolves on `PATH`;
- every fact used in `when` or `until` can be read on this machine.

It does not evaluate whether conditions currently hold.

## `nap run <rule> [--dry-run]`

Runs one rule now, regardless of its trigger.

- `when` is ignored.
- `for-each` is applied in full: items are found, filtered, ordered, and `until` is checked before each one.
- The command's output is passed through; a one-line summary goes to stderr.
- The run is recorded in the history and counts as the rule's last start for scheduling.
- The machine checks of `nap check` are not repeated.

Exit status is 0 only if the action succeeded. A failing, timed-out, interrupted or unstartable action, or any failed item, exits 1.

### `--dry-run`

Reports what would happen and performs no side effects: no process is started, no notification is shown, nothing is recorded.

- Facts are read for real, since reading changes nothing. Each part of `when` is shown with its current value and whether the scheduler would run the rule.
- For a `for-each` rule, the search and measurements run for real and the items are listed in order with their size and age. Where `until` would stop the loop cannot be known without running the action.

The mechanism is described in [Architecture](architecture.md#effects-and-senses).

## `nap daemon [--log-file PATH]`

Runs the scheduler in the foreground until stopped. See [Scheduling](scheduling.md).

`--log-file` writes the daemon's log and the output of the commands it starts to `PATH` instead of the terminal.

Only one daemon runs per history file; a second one exits with an error. `SIGTERM`, `SIGINT` and `SIGHUP` stop it cleanly with exit status 0.

## `nap service install | uninstall | status`

Manages the one launchd agent (macOS, label `nap.daemon`) or systemd user service (Linux, `nap.service`) that keeps `nap daemon` running: started at login, restarted after a crash.

| Subcommand  | Effect                                                                                           |
| ----------- | ------------------------------------------------------------------------------------------------ |
| `install`   | Writes the unit, loads it and starts the daemon.                                                 |
| `uninstall` | Stops the daemon and removes the unit.                                                           |
| `status`    | Shows whether the unit is installed and the daemon running. Exits non-zero if it is not running. |

`install` records in the unit:

- the current shell's `PATH`, because service managers start jobs with a minimal one;
- `XDG_CONFIG_HOME` and `XDG_STATE_HOME`, when set;
- an explicit `--config`, made absolute.

These values and the path of the `nap` executable are fixed at install time. `status` reports when the recorded `PATH` differs from the current one.

## `nap history [<rule>]`

Shows past runs, newest last: start time (local time zone), rule, reason, duration and result. For a `for-each` run it shows the number of items and how many failed. With `<rule>`, only that rule's runs are shown.

Unreadable lines in the history file are skipped and reported. The record format is in [History](history.md).

## `nap schema`

Prints the JSON Schema of the config, generated from the config types. See [Loading](configuration.md#loading).

## Files

| File               | Location                                                                                    |
| ------------------ | ------------------------------------------------------------------------------------------- |
| Config             | `$XDG_CONFIG_HOME/nap/nap.toml`, default `~/.config/nap/nap.toml`                           |
| History            | `$XDG_STATE_HOME/nap/history.jsonl`, default `~/.local/state/nap/history.jsonl`             |
| Daemon lock        | next to the history                                                                         |
| Daemon log (macOS) | `daemon.log` next to the history; moved to `daemon.log.old` at start once it exceeds 10 MiB |

On Linux the daemon's output goes to the systemd journal (`journalctl --user -u nap`).

## Environment

| Variable          | Effect                                |
| ----------------- | ------------------------------------- |
| `NAP_CONFIG`      | Config file, overridden by `--config` |
| `XDG_CONFIG_HOME` | Base directory for the config         |
| `XDG_STATE_HOME`  | Base directory for the history        |
