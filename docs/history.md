# History

Every run is appended to `history.jsonl` as one JSON object per line. Location: `$XDG_STATE_HOME/nap/history.jsonl`, default `~/.local/state/nap/history.jsonl`.

```json
{
  "rule": "tidy",
  "started_at": "2026-11-28T18:22:03.25Z",
  "duration_ms": 1234,
  "reason": "every",
  "result": { "status": "failed", "exit_code": 2 }
}
```

| Key           | Value                                                                                        |
| ------------- | -------------------------------------------------------------------------------------------- |
| `rule`        | Rule name                                                                                    |
| `started_at`  | Start time, RFC 3339, UTC                                                                    |
| `duration_ms` | Duration in milliseconds                                                                     |
| `reason`      | `manual`, `every`, `at`, `watch` or `login`                                                  |
| `result`      | `{ "status": … }`, plus `exit_code`, `signal`, `timeout_ms`, `message` or `failed` by status |
| `items`       | `for-each` runs only: array of `{ "path", "duration_ms", "result" }`                         |

`status` is one of the [results](execution.md#results).

## Compatibility

- The line format is covered by snapshot tests; changing it is a compatibility break.
- Lines that cannot be parsed are skipped and reported, not fatal.

## What is recorded

| Event                                                                    | Recorded                           |
| ------------------------------------------------------------------------ | ---------------------------------- |
| Rule ran (any result)                                                    | yes                                |
| `for-each` run that selected no items, or stopped by `until` immediately | yes                                |
| `when` fact could not be read                                            | yes, as `error`                    |
| `confirm` answered no, or not at all                                     | yes, as `declined` or `unanswered` |
| `when` did not hold                                                      | no (daemon log only)               |
| Rule skipped because it was still running                                | no (daemon log only)               |
| `nap run --dry-run`                                                      | no                                 |

The scheduler reads the history to find each rule's last start; see [Scheduling](scheduling.md#loop). `nap history` displays it in the local time zone.
