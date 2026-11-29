# Values

Each kind of value has exactly one spelling. Values are parsed into typed values at load; a malformed value is a load error that names the expected form.

## Durations

One or more `<whole number><unit>` parts, separated by spaces.

| Unit | Meaning |
| ---- | ------- |
| `s`  | seconds |
| `m`  | minutes |
| `h`  | hours   |
| `d`  | days    |
| `w`  | weeks   |

Valid: `"30s"`, `"6h"`, `"1h 30m"`, `"14d"`. Rejected: `"6 hours"`, `"1.5h"`, months, years.

## Sizes

One `<whole number><unit>`, with no space.

| Units                      | Base  |
| -------------------------- | ----- |
| `B`                        | bytes |
| `KB`, `MB`, `GB`, `TB`     | 1000  |
| `KiB`, `MiB`, `GiB`, `TiB` | 1024  |

Valid: `"30GiB"`, `"500MB"`. Rejected: `"1.5GiB"`, `"30 GiB"`, `"30gb"`.

## Times of day

24-hour `"HH:MM"` in local time: `"03:00"`, `"18:30"`.

## Paths

Path values (`cwd`, `watch`, `disk-free.path`, `dir.under`) must be absolute or start with `~/`. Relative paths are rejected: a scheduled rule has no meaningful current directory.

`measure` is the exception: it is relative to the item and may not contain `.` or `..`.

## Tilde expansion

A leading `~` or `~/` is replaced by the home directory, in path values and in every element of `exec`. No other expansion is performed: no `~user`, no `$VAR`, no globs. Values are stored as written and expanded when used.

## Names

| Name                             | Rules                                                                                       |
| -------------------------------- | ------------------------------------------------------------------------------------------- |
| Rule name                        | Letters, digits, `-` and `_`; starts with a letter or digit; at most 64 characters; unique. |
| Environment variable (`env` key) | Letters, digits and `_`; does not start with a digit.                                       |
