# Scheduling

`nap daemon` is the scheduler: one resident process per user. The OS service manager only keeps that process running; see [`nap service`](cli.md#nap-service-install--uninstall--status).

## Loop

One loop owns all scheduling state. A pure `Planner` decides what is due; the loop feeds it events and starts what it returns, each run on its own thread.

```text
run threads           path watcher              signal handler
    |                      |                          |
    | Finished(rule)       | Changed(paths)           | Stop
    v                      v                          v
+--------------------------------------------------------------+
| daemon loop                                                  |
|                                                              |
|   reload config if its file changed                          |
|   planner.observe(history) if its file changed               |
|   planner.poll(rules, now) -> start, skipped, wake_at        |
|   spawn run_triggered on a new thread for each start         |
|   wait for an event, until wake_at and for at most 60 s      |
|     Finished -> planner.finished(rule, now)                  |
|     Changed  -> planner.path_changed(rule, now)              |
|     Stop     -> stop running commands, exit                  |
+--------------------------------------------------------------+
```

The watcher covers every `watch` rule's paths and the config file's directory, so a config edit wakes the loop at once. The planner learns each rule's last start from the history, so schedules survive restarts and include runs started by `nap run`.

A last start later than the current time means the clock was set back; such a rule is due at once and counts afresh from that run.

## Triggers

| Trigger  | Due                                                                                                                                            |
| -------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `every`  | One interval after the rule last started, in wall-clock time. Any start counts, including `nap run`. A rule that has never run is due at once. |
| `at`     | Once the latest occurrence of its local time is later than the rule's last start. A rule that has never run is due at once.                    |
| `watch`  | Once its paths, watched recursively, have been quiet for two seconds.                                                                          |
| `login`  | When the daemon starts, including after a restart following a crash. A `login` rule added while the daemon runs waits for the next start.      |
| `manual` | Never.                                                                                                                                         |

### `at` and missed times

An `at` time missed while the machine was asleep or off runs once when the daemon next polls; earlier missed occurrences are not replayed. A local time skipped by a daylight-saving transition is taken as late as the clocks moved (02:30 becomes 03:30).

### `watch` quiet period

Changes that arrive while a `watch` rule runs, and for two seconds after it ends, are ignored, so a rule that writes under a path it watches does not trigger itself.

```text
        change             quiet for 2 s            run ends
Idle ----------> Pending ----------------> Running ----------> Settling
 ^               |     ^                   (changes            (changes
 |               +-----+                    ignored)            ignored)
 |          change: restart 2 s                                    |
 |                                                                 |
 +------------------------- 2 s elapsed ---------------------------+
```

## Sleep and wake

The loop never sleeps longer than a minute and compares wall-clock times when it wakes. No platform sleep hook is used: after a wake, anything that became due runs within a minute, once. Nap never wakes the machine to run a rule.

## Overlap

A rule still running when it comes due again is skipped, not queued, and its next turn is counted from that moment. A rule waiting for [confirmation](execution.md#confirmation) counts as running. Different rules may run concurrently.

## Conditions

A due rule's `when` is evaluated on its run thread before the action; see [Conditions](conditions.md#evaluation). A rule with `confirm` asks only once `when` holds.

## Config changes

The daemon watches the config file's directory and reloads the config when it changes. A file modified less than 250 ms ago is given that long to settle before it is read, so a file still being written is not loaded half-way. A config that fails to load is logged with its diagnostics and the previously loaded rules stay in force. A config that does not exist at start is waited for.

## Stopping

`SIGTERM`, `SIGINT` and `SIGHUP` stop the daemon. Running commands are stopped as on a timeout (see [Execution](execution.md#stopping-a-command)) and recorded as `interrupted`, as are rules waiting for confirmation, whose requests are removed; the daemon then exits 0.

A lock file next to the history prevents a second daemon from running against the same history.

## Environment

Service managers start jobs with a minimal environment. `nap service install` records in the unit the installing shell's `PATH`, `XDG_CONFIG_HOME` and `XDG_STATE_HOME` when set, and an explicit `--config` made absolute. The daemon therefore resolves programs with the same `PATH` that `nap check` used at install time.

## Logs

| System | Destination                                                                                                                                   |
| ------ | --------------------------------------------------------------------------------------------------------------------------------------------- |
| macOS  | `daemon.log` next to the history: the daemon's own lines and the commands' output. A log over 10 MiB is renamed to `daemon.log.old` at start. |
| Linux  | The systemd journal (`journalctl --user -u nap`).                                                                                             |
