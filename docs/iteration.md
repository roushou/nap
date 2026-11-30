# Iteration

`for-each` runs the action once in each of several directories.

```toml
[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
when = { disk-free = { below = "30GiB" } }
for-each = {
  dir = { under = "~/code", containing = "Cargo.toml" },
  measure = "target",
  where = { size = { above = "1GiB" }, age = { above = "14d" } },
  first = "largest",
  until = { disk-free = { above = "50GiB" } },
}
action = { exec = ["cargo", "clean"], timeout = "10m" }
```

This runs `cargo clean` in each Rust project under `~/code` whose `target` directory exceeds 1 GiB and has not been modified for 14 days, largest first, stopping once more than 50 GiB is free.

| Key       | Required | Value                                                                                                  |
| --------- | -------- | ------------------------------------------------------------------------------------------------------ |
| `dir`     | yes      | Item source. See [Items](#items).                                                                      |
| `measure` | no       | Relative path inside each item that `size`, `age` and `first` look at. Default: the item.              |
| `where`   | no       | [Item facts](#item-facts) an item must satisfy.                                                        |
| `first`   | no       | `"largest"`, `"smallest"`, `"oldest"` or `"newest"`. Default: path order.                              |
| `until`   | no       | [Machine facts](conditions.md#machine-facts). Checked before each item; the loop stops once they hold. |

## Items

`dir = { under, containing }` yields every directory under `under` that contains an entry named `containing`. The search:

- does not follow symbolic links;
- does not enter hidden directories;
- does not descend into a directory that already matched, so a Cargo workspace is one item, not one per member.

`under` is a [path](values.md#paths) and must be a directory. `containing` is a single file or directory name.

## Measuring

`measure` is a relative path without `.` or `..` components, so it cannot leave the item. An item that does not contain it is passed over.

## Item facts

`where` takes item facts, with the same [comparisons](conditions.md#comparisons) and [combinators](conditions.md#combinators) as `when`:

| Fact   | Value                                          | Meaning                                                                                        |
| ------ | ---------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `size` | comparison of [sizes](values.md#sizes)         | Sum of the sizes of all files under the measured path. Differs from `du`, which counts blocks. |
| `age`  | comparison of [durations](values.md#durations) | Time since anything under the measured path was last modified.                                 |

Machine facts and item facts are separate types: `disk-free` in `where`, or `size` in `when` or `until`, is an unknown key.

`first` sorts by `size` (`largest`, `smallest`) or `age` (`oldest`, `newest`) of the measured path. Ties keep path order.

## The action

The action runs with the item as its working directory and the item's absolute path in `NAP_ITEM`. Nothing in the action names the item. A rule with `for-each` must therefore use `exec` without `cwd`; a `notify` action or a `cwd` is a load error.

## The loop

Items are found, measured, filtered and ordered before any action runs. Then they are processed one at a time:

```text
find directories under `under` containing `containing`
   |
   v
measure each item at `measure`
   |
   v
filter by `where`, order by `first`
   |
   v
+-> next item? ------ none --------------------> record run
|      | yes
|      v
|   until holds? ---- yes ---------------------> record run
|      |    `-------- fact unreadable ---------> record run as error
|      | no
|      v
|   exec with cwd = item, NAP_ITEM = item
|      |    `-------- interrupted -------------> record run as interrupted
|      | success or failure
+------+
```

- `timeout` applies to each item separately.
- A failing item does not stop the loop. The run's result is `items_failed` if any item did not succeed.
- An interrupt stops the current item's command and ends the loop.
- An item that disappears before it is reached is skipped.
- A run that selects no items, or whose `until` already holds, is still recorded.
- The run produces one history record listing each item's path, result and duration; see [History](history.md).
- With `confirm`, the scheduler asks once about the list before the loop, and the loop runs only in items that were shown; see [Confirmation](execution.md#confirmation).

## CLI behaviour

- `nap run` ignores `when` but applies all of `for-each`.
- `nap run --dry-run` performs the search and measurements and lists the selected items in order with size and age. It starts no process, so where `until` would stop the loop is not known.
- `nap check` verifies that `under` is a directory and that the facts `until` uses can be read.
