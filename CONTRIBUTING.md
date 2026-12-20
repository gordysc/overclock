# Contributing to Overclock

Overclock is in early development. Bug reports, design feedback and pull requests are welcome.

## Find something to work on

The [implementation roadmap](README.md#implementation-roadmap) orders the work by milestone. Each issue links to its design section and lists acceptance criteria. Check its **Blocked by** links first, then comment on the issue to say that you are working on it.

Open an issue before you start a large change or one that departs from the [design guides](README.md#design). Small fixes can go straight to a pull request.

## Report a bug

Report vulnerabilities privately instead. See [SECURITY.md](SECURITY.md).

[Open an issue](https://github.com/gordysc/overclock/issues/new) with the steps to reproduce, what you expected, what happened, and your OS and tool versions. Issues are public. Remove secrets and private data from logs, traces and captures before you attach them.

## Make a change

1. Fork the repository and create a branch from `master`.
2. [Set up a checkout](docs/development.md).
3. Make the change. Add or update tests when behavior changes, and update the docs that describe it.
4. Run the [checks](docs/development.md#check-a-change) for the parts you touched. For documentation under `docs`, [build the site](README.md#architecture-site).
5. Open a pull request against `master`. Explain what changed and why, and link the issue. CI must pass before a merge.

Keep each pull request to one concern.

## Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) with an imperative summary.

```text
<type>(<optional scope>): <summary>
```

For example, `feat(engine): list running .NET processes`. The types are `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore` and `revert`. Mark a breaking change with `!` before the colon and a `BREAKING CHANGE:` footer.

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
