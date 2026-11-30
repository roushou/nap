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

| Result         | Meaning                                                                       |
| -------------- | ----------------------------------------------------------------------------- |
| `success`      | Exited with code 0, or the notification was shown.                            |
| `failed`       | Exited with a non-zero code.                                                  |
| `signaled`     | Killed by a signal Nap did not send.                                          |
| `timed_out`    | Ran past its timeout and was stopped.                                         |
| `interrupted`  | Nap was asked to stop while it ran.                                           |
| `error`        | Could not be carried out: program not found, fact unreadable, search failed.  |
| `items_failed` | A `for-each` run in which at least one item did not succeed.                  |
| `declined`     | The rule asked for [confirmation](#confirmation) and the answer was no.       |
| `unanswered`   | The rule asked for [confirmation](#confirmation) and nobody answered in time. |

`nap run` exits 0 only for `success`.

## Confirmation

A rule whose `exec` has `confirm = { within = … }` asks before each run the scheduler starts. After `when` holds:

1. Nap writes a request to `pending/<rule>.json` next to the history: the command, and for a `for-each` rule the items it would run in, in order, with size and age.
2. It shows a notification saying the rule is waiting and how to answer.
3. It waits for `nap confirm <rule>` (yes) or `nap skip <rule>` (no), for at most `within`. `nap pending` lists what is waiting.

| Answer               | What happens                                     | Result        |
| -------------------- | ------------------------------------------------ | ------------- |
| yes                  | The action runs.                                 | the action's  |
| no                   | Nothing runs.                                    | `declined`    |
| none within `within` | Nothing runs. The firing is used up, not queued. | `unanswered`  |
| daemon stopped       | Nothing runs.                                    | `interrupted` |

- A `for-each` rule asks one question for the whole list. A yes covers only the items shown: after it, items are measured again and `until` applies as usual, but an item that turned up after the question is not run in. A rule that finds no items does not ask.
- The run is recorded as starting when the rule asked, and its duration includes the wait.
- A notification that cannot be shown withdraws the request and records `error`: a request nobody hears of would only expire.
- An answer takes effect within a fraction of a second. An answer given in the moment the request expires may be too late; `nap confirm` reports an expired request as an error.
- The daemon removes requests left behind by an earlier daemon when it starts.
- Anything that can run `nap` as the user can answer. `confirm` guards against a rule doing the wrong thing unattended, not against someone who is allowed to run `nap confirm`.

## Notifications

Notifications use the system's own tool, called with an argv array:

| System | Tool          |
| ------ | ------------- |
| macOS  | `osascript`   |
| Linux  | `notify-send` |

The title and message are passed as separate arguments, never spliced into a script or an option.

## Dry runs

`nap run --dry-run` executes the same code path with effects that only note what they are asked to do: no process is started, no notification is shown and no history is written. Facts and the file system are read for real. See [Architecture](architecture.md#effects-and-senses).
