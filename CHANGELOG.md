# Changelog

All notable changes to Nap are listed here. Versions follow [Semantic Versioning](https://semver.org).

## [0.1.1](https://github.com/roushou/nap/releases/tag/v0.1.1) - 2026-12-01

### Features

- **cli**: Add --json output to check, run --dry-run and history ([82fd9d5](https://github.com/roushou/nap/commit/82fd9d511bb9b00c9013e60faee81e3cd051c79b))
- **cli**: Add `nap next` to show when each rule is next due ([82f764b](https://github.com/roushou/nap/commit/82f764b65fc6a6bb5ed08c1f66cbe2878642808f))
- **cli**: Give each condition check its fact, value and wanted range in JSON ([3f8b8d4](https://github.com/roushou/nap/commit/3f8b8d476f2d97b3174707bef042d37cfd61e25f))
- Ask before running a rule whose action has `confirm` ([0fea481](https://github.com/roushou/nap/commit/0fea48142aa7fdcf09e4ae96fe2bee2f897c5668))

### Documentation

- **cli**: Fix the `when` note under `nap next` ([b09e39f](https://github.com/roushou/nap/commit/b09e39f2f94d778a8fbf7012d5b75dd5bcb0f9c3))
- Mention --json in the README ([04c1047](https://github.com/roushou/nap/commit/04c1047cdf510354715285b82b9ea66c32fb1ab2))
- **design**: Propose `confirm` for destructive actions ([06dedf5](https://github.com/roushou/nap/commit/06dedf500e6af85dfe5d19df11df86b5eba50301))

### Tests

- Write fake tools without holding them open ([0a99677](https://github.com/roushou/nap/commit/0a99677e68029552278f662ec97cfac8a527f733))

## [0.1.0](https://github.com/roushou/nap/releases/tag/v0.1.0) - 2026-11-29

### Other

- Ready, Go! ([38a8768](https://github.com/roushou/nap/commit/38a87688c67bc6dbb35bbc785ff10929a880ec3f))

