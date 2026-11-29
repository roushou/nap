# Conditions

`when` gates a rule on facts about the machine.

```toml
when = { disk-free = { below = "30GiB" }, power = "ac" }
```

`when` is a table of facts. Every fact named in a table must hold. An empty table is a load error.

## Machine facts

| Fact        | Value                                                                   | Meaning                                                                                                   |
| ----------- | ----------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| `disk-free` | [comparison](#comparisons) of [sizes](values.md#sizes), optional `path` | Space available to an unprivileged user on the volume holding `path`. Default `path`: the home directory. |
| `power`     | `"ac"` or `"battery"`                                                   | Current power source. A UPS counts as battery; a machine without a battery is on AC.                      |

```toml
when = { disk-free = { path = "/Volumes/Data", above = "5GiB", below = "30GiB" } }
```

| Fact        | Source                                                                                              |
| ----------- | --------------------------------------------------------------------------------------------------- |
| `disk-free` | `statvfs`. On macOS this excludes purgeable space, so it can be lower than the figure Finder shows. |
| `power`     | `pmset -g batt` on macOS; `/sys/class/power_supply` on Linux.                                       |

## Comparisons

Ordered facts take `below`, `above`, or both:

| Form                                  | Holds when             |
| ------------------------------------- | ---------------------- |
| `{ below = "30GiB" }`                 | value < 30 GiB         |
| `{ above = "5GiB" }`                  | value > 5 GiB          |
| `{ above = "5GiB", below = "30GiB" }` | 5 GiB < value < 30 GiB |

Both bounds are exclusive. A range no value can satisfy (`above` ≥ `below`) is a load error. The same comparison type is used by every ordered fact, including the item facts of [`where`](iteration.md#item-facts).

## Combinators

`any`, `all` and `not` take tables of the same shape as `when`:

```toml
when = { any = [{ power = "ac" }, { disk-free = { below = "5GiB" } }] }
when = { disk-free = { below = "30GiB" }, not = { power = "battery" } }
when = { all = [
  { disk-free = { below = "30GiB" } },
  { disk-free = { path = "/Volumes/Data", below = "100GiB" } },
] }
```

| Key   | Value           | Holds when               |
| ----- | --------------- | ------------------------ |
| `any` | array of tables | at least one table holds |
| `all` | array of tables | every table holds        |
| `not` | table           | the table does not hold  |

Keys in one table are already conjoined; `all` is needed only to test the same fact twice.

## Evaluation

`when` is evaluated once each time the trigger fires.

```text
                                 holds
                            +------------> run
                            |
trigger fires --> evaluate `when`
                            |  does not hold
                            +------------> skip: firing used up, one daemon
                            |              log line, no history record
                            |  a fact cannot be read
                            +------------> no run: error recorded in history
```

- A skipped firing is not retried. For an `every` rule the interval is therefore also the interval at which the condition is checked.
- The skip log line names the fact that did not hold.
- A fact that cannot be read (an unmounted volume, a power source that cannot be queried) is neither true nor false, including inside `not`. The rule does not run and an `error` result is recorded.
- `nap run` ignores `when`. `nap run --dry-run` reads the facts and shows each part of the condition with its current value and whether the scheduler would run the rule.
- `nap check` verifies that every fact used can be read on this machine and that each `disk-free` path exists. It does not evaluate the condition.
