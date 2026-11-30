# Configuration

Nap reads one TOML 1.1 file. Its location, in order of precedence:

1. `--config PATH`
2. the `NAP_CONFIG` environment variable
3. `$XDG_CONFIG_HOME/nap/nap.toml`, or `~/.config/nap/nap.toml` when `XDG_CONFIG_HOME` is unset

The same location is used on macOS and Linux.

## Loading

The file is deserialized directly into typed values. Unknown keys, unknown variants, values of the wrong type and badly written units are load errors, reported with file, line and column. Value formats are specified in [Values](values.md).

`nap check` loads the file and then runs the checks that need the machine; see [CLI](cli.md#nap-check).

`nap schema` prints a JSON Schema generated from the same types. A Taplo directive on the first line of the config associates it with the schema:

```toml
# :schema ./nap.schema.json
```

## Rules

The file is a list of rules, one `[[rule]]` block each:

```toml
[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
when = { disk-free = { below = "30GiB" } }
action = {
  exec = ["cargo", "sweep", "--time", "14", "-r", "~/code"],
  timeout = "30m",
}
```

| Key        | Required | Value                                                        |
| ---------- | -------- | ------------------------------------------------------------ |
| `name`     | yes      | Rule name. See [Names](values.md#names).                     |
| `trigger`  | yes      | When the rule runs. See [Triggers](#triggers).               |
| `action`   | yes      | What the rule does. See [Actions](#actions).                 |
| `when`     | no       | Machine condition. See [Conditions](conditions.md).          |
| `for-each` | no       | Run the action once per item. See [Iteration](iteration.md). |

A rule is written entirely inside its `[[rule]]` block using inline tables, which may span several lines. No `[rule.…]` sub-headers are used.

## Triggers

A trigger is a table with exactly one key, or a bare string for triggers that take no value.

```toml
trigger = { every = "6h" }
trigger = { at = "03:00" }
trigger = { watch = ["~/Downloads"] }
trigger = "login"
trigger = "manual"
```

| Trigger  | Value                                       | Due                                                                                |
| -------- | ------------------------------------------- | ---------------------------------------------------------------------------------- |
| `every`  | [duration](values.md#durations)             | One interval after the rule last started. At once if it has never run.             |
| `at`     | [time of day](values.md#times-of-day)       | Once the latest occurrence of that local time is later than the rule's last start. |
| `watch`  | non-empty array of [paths](values.md#paths) | Two seconds after the last change under any of the paths. Recursive.               |
| `login`  | none                                        | When `nap daemon` starts.                                                          |
| `manual` | none                                        | Never by the scheduler; only through `nap run`.                                    |

Exact semantics, including sleep, overlap and missed times, are in [Scheduling](scheduling.md). Nap never wakes the machine to run a rule.

## Actions

The key that names the action holds its main value; the action's options sit beside it in the same table. Options belong to one action: `title` beside `exec`, or `timeout` or `confirm` beside `notify`, is a load error.

### `exec`

Runs a command.

```toml
action = {
  exec = ["cargo", "clean"],
  cwd = "~/code",
  timeout = "30m",
  env = { NO_COLOR = "1" },
  confirm = { within = "2h" },
}
```

| Key       | Required | Value                                                                           |
| --------- | -------- | ------------------------------------------------------------------------------- |
| `exec`    | yes      | Non-empty array of strings: the program and its arguments.                      |
| `cwd`     | no       | Working directory. A [path](values.md#paths).                                   |
| `timeout` | no       | A [duration](values.md#durations). Without one the command runs until it exits. |
| `env`     | no       | Table of extra environment variables. Keys follow [Names](values.md#names).     |
| `confirm` | no       | `{ within = <duration> }`: ask before each scheduled run. See below.            |

`exec` is an argv array and is never passed to a shell: no quoting, globbing or variable expansion. A string such as `exec = "cargo clean"` is rejected. Shell features require invoking the shell explicitly: `exec = ["sh", "-c", "…"]`. The only transformation applied is [tilde expansion](values.md#tilde-expansion).

`exec[0]` is resolved on `PATH`; for the scheduler's `PATH`, see [Scheduling](scheduling.md#environment). Process handling is specified in [Execution](execution.md).

`confirm` makes the scheduler ask a person before running the command, each time the rule fires; `within` ([duration](values.md#durations), required) is how long it waits for an answer. Nothing runs without a yes. `nap run` does not ask. See [Confirmation](execution.md#confirmation).

### `notify`

Shows a desktop notification.

```toml
action = { notify = "Disk is almost full", title = "Nap" }
```

| Key      | Required | Value                                         |
| -------- | -------- | --------------------------------------------- |
| `notify` | yes      | Message.                                      |
| `title`  | no       | Notification title. Default: the rule's name. |
