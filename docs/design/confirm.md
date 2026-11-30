# Proposal: `confirm`, asking before a destructive action

Status: **for review.** Nothing here is implemented.

## Problem

Once the daemon fires a rule, nothing stands between the trigger and the action. For `cargo clean` that is fine: everything it removes can be rebuilt. For an action that deletes something that cannot be rebuilt, a mistake in `under`, `where` or `measure` is carried out unattended, every time the trigger fires.

The load-time checks catch rules that are wrong in form, not rules that are wrong in intent. `nap run --dry-run` shows what a rule would do, but only to someone who runs it. That gap grows as rules are written by agents: a rule can be valid, pass `nap check`, and still point at the wrong directory.

Today's workaround is `trigger = "manual"`, which gives up scheduling altogether.

## Goals

- A rule can require a yes from a person before its action runs, each time it fires.
- The person sees what would be done, at least as much as `--dry-run` shows, before saying yes.
- No answer means nothing is done. The default is the safe one.
- The same behaviour on macOS and Linux.
- Rules without `confirm` behave exactly as now.

Not goals: confirming individual commands typed by hand (`nap run` is already a person asking), and an undo.

## Questions every alternative must answer

1. How the person is asked and answers.
2. What happens when nobody answers.
3. What one question covers in a `for-each` rule.
4. Where `confirm` goes in the config.
5. Whether `nap run` asks.
6. What is recorded in the history.

Questions 3 to 6 have the same answer in every alternative, so they are settled first.

## Shared decisions

### Config: an option beside the action

```toml
[[rule]]
name = "clean-stale-repos"
trigger = { every = "1d" }
for-each = {
  dir = { under = "~/code", containing = ".git" },
  where = { age = { above = "60d" } },
}
# Removes every untracked file, including ones never committed.
action = { exec = ["git", "clean", "-fdx"], confirm = { within = "2h" } }
```

- `confirm = { within = <duration> }` sits beside `exec`, like `timeout`, because it guards the action. `within` is how long to wait for an answer; there is no default, so the rule says how long a firing may stay open.
- A table rather than `confirm = "2h"` leaves room for later options without changing the shape.
- `confirm` beside `notify` is a load error: showing a notification is not destructive.
- Rejected: a rule-level `confirm` key. It would read well beside `when`, but it would allow `confirm` on a `notify` rule and separate the guard from the thing it guards.

### No answer: skip, like an unmet `when`

When `within` passes with no answer, the firing is skipped and used up, as when a `when` condition does not hold. It is never queued or retried early. While a rule waits for an answer it counts as running, so a firing that comes due meanwhile is skipped under the existing overlap rule.

### `for-each`: one question for the list

The question shows the items as the dry run does: path, size, age, in order. One answer covers the list. After a yes, the action runs only in approved items that are still selected when their turn comes: items are measured again as now, and `until` still stops the loop. An item that appeared after the question is not run. A yes never covers more than what was shown.

One question per item was rejected: a rule over twenty projects would ask twenty times.

### `nap run` does not ask

Typing `nap run <rule>` is the person's yes. `nap run --dry-run` reports that the rule would ask, and for how long; in `--json` as `"confirm": { "within_ms": 7200000 }`.

### History: two new results

| Result       | Meaning                                       |
| ------------ | --------------------------------------------- |
| `declined`   | Someone answered no. Nothing was done.        |
| `unanswered` | `within` passed with no answer. Nothing done. |

A confirmed run is recorded with the action's own result, as now. These are new values of `status`, not a new line shape. An older Nap reading a history that contains them skips those lines as unreadable and reports them, which it already does without failing.

## Alternative A: a dialog with Run and Skip

When the rule fires, Nap shows a dialog with the rule, what it would do and the items, and two buttons. The run thread waits for the click or for `within`.

| System | How                                                                                                            |
| ------ | -------------------------------------------------------------------------------------------------------------- |
| macOS  | `osascript` running `display dialog` with `buttons {"Skip", "Run"}` and `giving up after`; text passed as argv |
| Linux  | `notify-send --action=run=Run --action=skip=Skip --wait`, which prints the chosen action                       |

Gains:

- An answer needs a person at the screen. An agent with shell access cannot answer for them.
- Nothing new to learn: the question comes to the person.

Costs:

- Linux is uneven. Actions need libnotify 0.8 and a notification daemon that supports them, and a session bus the daemon can reach. Over SSH or on a headless machine there is no one to ask, and every firing ends `unanswered`. This breaks "the same on both systems" in practice.
- A dialog has little room: a list of twenty items does not fit, so the person approves a summary.
- Testing needs stand-ins that answer like the real tools, for each kind of tool.

## Alternative B: pending requests, answered with `nap confirm`

When the rule fires, Nap writes a pending request next to the history and shows an ordinary notification: "`clean-stale-repos` wants to run on 3 items: `nap confirm clean-stale-repos`". The run thread waits for the request to be answered, removed or expired.

```text
nap pending [--json]           # what is waiting: rule, when asked, until when, what it would do
nap confirm <rule>             # yes
nap skip <rule>                # no: recorded as declined
```

- `nap pending` shows the full dry run of each request, items included, and the deadline.
- The request file is the only shared state: the daemon creates it, `nap confirm` and `nap skip` write the answer, the daemon watches the directory as it already watches the config. Answering takes effect within the loop's next wake, at most seconds.
- A request names the firing it belongs to, so a stale `nap confirm` cannot approve a later firing.

Gains:

- Identical on macOS and Linux, needing only what Nap already uses: notifications, file watching, the state directory.
- The person sees the whole list, in a terminal, before answering.
- Scriptable: `nap pending --json` gives programs the same view.
- Testable end to end with the existing daemon test harness: start the daemon, wait for the request file, run `nap confirm`, wait for the history record.

Costs:

- Answering needs a terminal, one step more than clicking.
- Anything that can run `nap` as the user can answer, agents included. `confirm` then guards against unattended mistakes, not against an agent that is allowed to run `nap confirm`.
- Three new subcommands and one new file kind (requests), all part of the compatibility surface.

## Alternative C: announce, then run unless stopped

No question. When the rule fires, Nap shows a notification of what it is about to do and waits `within`; then it runs unless someone ran `nap skip <rule>` meanwhile. The config would read `confirm = { after = "10m" }`, or better, a differently named option such as `announce`.

Gains:

- Smallest change: one subcommand, no answer needed for the common case.
- Never leaves work undone because nobody looked.

Costs:

- No answer means the action runs. That fails the main goal: a wrong rule on an unattended machine still runs, just later.
- Kept here as the opposite end of the trade-off, not as a candidate.

## Comparison

|                                       | A: dialog      | B: pending + `nap confirm` | C: announce       |
| ------------------------------------- | -------------- | -------------------------- | ----------------- |
| No answer                             | nothing runs   | nothing runs               | **action runs**   |
| Same on macOS and Linux               | no             | yes                        | yes               |
| Person sees the full list             | a summary      | yes                        | in a notification |
| An agent with shell access can answer | no             | **yes**                    | yes (by skipping) |
| New CLI surface                       | none           | 3 subcommands              | 1 subcommand      |
| Testable without a desktop            | with stand-ins | yes                        | yes               |

## Recommendation

**B**, with A's dialog as a possible later addition on top of the same pending request: a macOS dialog would only be another way to write the answer.

B meets every goal on both systems, and it is the one that shows the person everything before they agree. Its real limit is that confirmation is consent from whoever can run `nap` as the user. If `confirm` is meant to stop an agent rather than an unattended mistake, B does not do that, and the choice is A, accepting uneven Linux support, or keeping such rules `manual`.

## Decisions for the reviewer

1. Is `confirm` a guard against unattended mistakes (B), or against agents acting for the user (A)?
2. `confirm = { within = "2h" }` beside the action, with no default for `within`: accepted?
3. `declined` and `unanswered` as new history results: accepted?
4. Is the `for-each` rule "a yes covers only the items shown" right, or should a yes cover whatever is selected when the run starts?

Once decided, this page is folded into `docs/configuration.md`, `docs/execution.md`, `docs/history.md`, `docs/cli.md` and the rationale in `docs/architecture.md`, and deleted.
