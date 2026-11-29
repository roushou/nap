# Execution

## Commands

- Each command runs in its own process group, with stdin closed and stdout and stderr inherited. Nap does not capture output.
- Arguments are passed to the program as given, after [tilde expansion](values.md#tilde-expansion). No shell is involved.
- The environment is Nap's own, plus the action's `env`, plus `NAP_ITEM` in a [`for-each`](iteration.md) run.
- Without a `timeout`, a command runs until it exits.

### Stopping a command

On timeout, or when Nap receives `SIGINT`, `SIGTERM` or `SIGHUP`, the whole process group is stopped:

```text
timeout reached, or Nap receives SIGINT / SIGTERM / SIGHUP
   |
   v
send SIGTERM to the process group
   |
   +-- group exited within 5 s -------------------+
   |                                              |
   +-- still running after 5 s                    |
          |                                       |
          v                                       |
       send SIGKILL to the process group          |
          |                                       v
          +--------------------------> result: timed_out (timeout)
                                               or interrupted (signal)
```

The 5 second grace period is fixed.

## Results

Every run ends with one result. A failed action is a completed run with a result, not an internal error.

| Result         | Meaning                                                                      |
| -------------- | ---------------------------------------------------------------------------- |
| `success`      | Exited with code 0, or the notification was shown.                           |
| `failed`       | Exited with a non-zero code.                                                 |
| `signaled`     | Killed by a signal Nap did not send.                                         |
| `timed_out`    | Ran past its timeout and was stopped.                                        |
| `interrupted`  | Nap was asked to stop while it ran.                                          |
| `error`        | Could not be carried out: program not found, fact unreadable, search failed. |
| `items_failed` | A `for-each` run in which at least one item did not succeed.                 |

`nap run` exits 0 only for `success`.

## Notifications

Notifications use the system's own tool, called with an argv array:

| System | Tool          |
| ------ | ------------- |
| macOS  | `osascript`   |
| Linux  | `notify-send` |

The title and message are passed as separate arguments, never spliced into a script or an option.

## Dry runs

`nap run --dry-run` executes the same code path with effects that only note what they are asked to do: no process is started, no notification is shown and no history is written. Facts and the file system are read for real. See [Architecture](architecture.md#effects-and-senses).
