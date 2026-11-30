# CLI

```
nap [--config PATH] <COMMAND>
```

`--config` may be given before or after the command. It overrides `NAP_CONFIG` and the default location; see [Configuration](configuration.md).

## `nap check [--json]`

Validates the config and exits non-zero on any error. It checks:

- the file parses and matches the schema;
- rule names are unique;
- every `cwd`, `watch` path, `disk-free` path and `for-each` `under` exists (`under` must be a directory);
- every `exec[0]` resolves on `PATH`;
- every fact used in `when` or `until` can be read on this machine.

It does not evaluate whether conditions currently hold.

With `--json`, the result is printed as JSON on stdout; see [JSON output](#json-output).

## `nap run <rule> [--dry-run [--json]]`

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
- A rule with `confirm` is noted: the scheduler would ask first, `nap run` does not.
- For a `for-each` rule, the search and measurements run for real and the items are listed in order with their size and age. Where `until` would stop the loop cannot be known without running the action.

The mechanism is described in [Architecture](architecture.md#effects-and-senses).

`--json` prints the dry run as JSON on stdout instead; see [JSON output](#json-output). It needs `--dry-run`: a real run passes its command's output through, which would mix with the JSON. Read a real run's result with `nap history --json`.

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

## `nap history [<rule>] [--json]`

Shows past runs, newest last: start time (local time zone), rule, reason, duration and result. For a `for-each` run it shows the number of items and how many failed. With `<rule>`, only that rule's runs are shown.

Unreadable lines in the history file are skipped and reported. The record format is in [History](history.md).

With `--json`, the runs are printed as JSON Lines: one record per line, exactly as the history file stores them, oldest first. No runs prints nothing.

## `nap next [<rule>] [--json]`

Shows, for every rule or for `<rule>`, its trigger, when it last started (local time zone) and when it is next due. The times are the ones a running scheduler goes by: they come from the history, so they count runs started by `nap run`. `nap next` starts nothing, does not evaluate `when`, and does not check that a scheduler is running; `nap service status` does that.

| NEXT              | Meaning                                                                                             |
| ----------------- | --------------------------------------------------------------------------------------------------- |
| a time            | An `every` or `at` rule's next turn, or a `watch` rule's once its paths have been quiet             |
| `now`             | Due already, for instance an `every` or `at` rule that has never run: a scheduler starts it at once |
| `on change`       | A `watch` rule: when something changes under its paths                                              |
| `at login`        | A `login` rule: when the scheduler starts                                                           |
| only by `nap run` | A `manual` rule                                                                                     |

For a rule with a `when`, NEXT ends in "if `when` holds": the scheduler skips that turn if the condition does not hold then. See [Scheduling](scheduling.md#triggers).

With `--json`, see [Next](#next).

## `nap pending [--json]`

Lists the rules waiting for an answer before they run: what each would run, in which items, and until when it waits. Requests already answered or expired are left out. See [Confirmation](execution.md#confirmation).

With `--json`, see [Pending](#pending).

## `nap confirm <rule>` and `nap skip <rule>`

Answer a waiting rule: `confirm` lets it run, `skip` records it as `declined` and runs nothing. Both exit non-zero if the rule is not waiting, its request has expired, or it has already been answered. Neither loads the config.

## `nap schema`

Prints the JSON Schema of the config, generated from the config types. See [Loading](configuration.md#loading).

## JSON output

`--json` is for programs, scripts and agents. The document goes to stdout, pretty-printed, and the exit status is the same as without it. A config that cannot be loaded is reported the same way by every command that takes `--json`, and errors that are not about the config (no such rule, unreadable file) stay on stderr as text.

The shapes below are a compatibility contract, like the [history](history.md) format: keys may be added, but existing ones keep their meaning. Durations are whole milliseconds in keys ending `_ms`, sizes whole bytes in keys ending `_bytes`. Optional keys are left out rather than `null`.

### Config check

From `nap check --json`, and from `nap run --dry-run --json` when the config is invalid:

```json
{
  "file": "nap.toml",
  "valid": false,
  "errors": [
    {
      "message": "rule `tidy`: program `cargo-sweeep` was not found on `PATH`",
      "line": 5,
      "column": 11,
      "label": "resolves to `/home/me/bin/cargo-sweeep`",
      "help": "the first element of `exec` must be an executable on `PATH`, or the path to one"
    }
  ]
}
```

| Key      | Value                                                                                                   |
| -------- | ------------------------------------------------------------------------------------------------------- |
| `file`   | The config file, as given                                                                               |
| `valid`  | Whether nothing is wrong                                                                                |
| `rules`  | Number of rules; only when `valid`                                                                      |
| `errors` | One per problem, in file order: `message`, and when known `line` and `column` (from 1), `label`, `help` |

### Dry run

From `nap run <rule> --dry-run --json`:

```json
{
  "rule": "reclaim-rust-targets",
  "actions": [{ "exec": { "argv": ["cargo", "clean"], "timeout_ms": 600000 } }],
  "for_each": {
    "found": 12,
    "unmeasured": 3,
    "items": [
      {
        "path": "/home/me/code/big",
        "size_bytes": 9663676416,
        "age_ms": 1814400000
      }
    ],
    "until": {
      "holds": false,
      "checks": [
        {
          "text": "disk-free of `/home/me` is 22.5GiB, wanted above 50GiB",
          "holds": false
        }
      ]
    }
  },
  "when": {
    "holds": true,
    "checks": [{ "text": "power is ac, wanted ac", "holds": true }]
  }
}
```

| Key        | Value                                                                                                                                                    |
| ---------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `rule`     | Rule name                                                                                                                                                |
| `actions`  | What would be done, keyed like the config: `{ "exec": { argv, cwd, env, timeout_ms } }` with `~` expanded, or `{ "notify": { title, body } }`            |
| `for_each` | `for-each` rules only: `found`, `unmeasured`, the `items` in the order they would be visited, and `until`; or `{ "error" }` if the items cannot be found |
| `confirm`  | Rules with `confirm` only: `{ "within_ms" }`, how long the scheduler would wait for an answer (`nap run` does not ask)                                   |
| `when`     | Rules with `when` only: whether it holds right now (`nap run` ignores it; the scheduler would not)                                                       |

A condition (`when`, `until`) is `{ "holds", "checks" }`, or `{ "error" }` when a fact cannot be read. Each check has `text`, which says for people what was tested and what was found, and `holds`. The other keys say the same for programs:

```json
{
  "text": "disk-free of `/home/me` is 42.0GiB, wanted below 30GiB",
  "holds": false,
  "fact": "disk-free",
  "path": "/home/me",
  "value": 45097156608,
  "wanted": { "below": 32212254720 }
}
```

| Key      | Value                                                                                                     |
| -------- | --------------------------------------------------------------------------------------------------------- |
| `fact`   | A fact's key in the config: `disk-free` or `power`                                                        |
| `path`   | Where a fact that measures a place was read, with `~` expanded                                            |
| `value`  | What was read: whole bytes for a size, the config's word (`ac`) otherwise                                 |
| `wanted` | `{ "below", "above" }` with either or both, in the units of `value`; or the one word a fact must equal    |
| `group`  | `any`, `all` or `not`, with its `parts`. A table of several facts inside `any` or `all` is an `all` group |

For a `for-each` rule the `exec` has no `cwd`: it runs in each item.

### Next

From `nap next --json`:

```json
{
  "now": "2026-11-28T12:00:00Z",
  "rules": [
    {
      "rule": "reclaim-rust-targets",
      "trigger": { "every": "6h" },
      "conditional": true,
      "last_start": "2026-11-28T10:00:00Z",
      "next": { "at": "2026-11-28T16:00:00Z" }
    },
    {
      "rule": "hello",
      "trigger": "login",
      "conditional": false,
      "next": "at_login"
    }
  ]
}
```

| Key           | Value                                                                                                           |
| ------------- | --------------------------------------------------------------------------------------------------------------- |
| `now`         | The time the answer is for, RFC 3339, UTC                                                                       |
| `rule`        | Rule name                                                                                                       |
| `trigger`     | The trigger as written in the config                                                                            |
| `conditional` | Whether the rule has a `when`, which must hold for a turn to run                                                |
| `last_start`  | When it last started, RFC 3339, UTC; left out if it never ran                                                   |
| `next`        | `"now"`, `{ "at": time }`, `"on_change"`, `"at_login"`, `"manual"`, or `"unknown"` if no time can be worked out |

### Pending

From `nap pending --json`. Each request is the request file as stored:

```json
{
  "now": "2026-11-28T12:05:00Z",
  "requests": [
    {
      "rule": "clean-stale-repos",
      "asked_at": "2026-11-28T12:00:00Z",
      "deadline": "2026-11-28T14:00:00Z",
      "command": { "argv": ["git", "clean", "-fdx"], "timeout_ms": 600000 },
      "items": [
        {
          "path": "/home/me/code/old",
          "size_bytes": 1073741824,
          "age_ms": 7776000000
        }
      ]
    }
  ]
}
```

| Key        | Value                                                                                    |
| ---------- | ---------------------------------------------------------------------------------------- |
| `now`      | The time the answer is for, RFC 3339, UTC                                                |
| `rule`     | Rule name                                                                                |
| `asked_at` | When the rule asked, RFC 3339, UTC                                                       |
| `deadline` | When the request expires unanswered                                                      |
| `command`  | `{ argv, cwd, env, timeout_ms }` with `~` expanded; no `cwd` for a `for-each` rule       |
| `items`    | `for-each` rules only: the items a yes covers, in order, as measured when the rule asked |

## Files

| File               | Location                                                                                    |
| ------------------ | ------------------------------------------------------------------------------------------- |
| Config             | `$XDG_CONFIG_HOME/nap/nap.toml`, default `~/.config/nap/nap.toml`                           |
| History            | `$XDG_STATE_HOME/nap/history.jsonl`, default `~/.local/state/nap/history.jsonl`             |
| Daemon lock        | next to the history                                                                         |
| Pending requests   | `pending/<rule>.json` next to the history                                                   |
| Daemon log (macOS) | `daemon.log` next to the history; moved to `daemon.log.old` at start once it exceeds 10 MiB |

On Linux the daemon's output goes to the systemd journal (`journalctl --user -u nap`).

## Environment

| Variable          | Effect                                |
| ----------------- | ------------------------------------- |
| `NAP_CONFIG`      | Config file, overridden by `--config` |
| `XDG_CONFIG_HOME` | Base directory for the config         |
| `XDG_STATE_HOME`  | Base directory for the history        |
