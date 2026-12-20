<img src="assets/icon.svg" width="64" height="64" alt="">

# Overclock

A local profiler for running .NET and Aspire applications. Find a slow request, inspect the services it touches, then capture managed stacks and runtime events from the process that needs investigation. Local agents can inspect the same evidence through MCP.

**Status** — Early development. The workspaces build, but no profiler or MCP server ships yet.

## How it will work

Select a running .NET process or an Aspire AppHost. Use the request waterfall to locate a slow service when spans are available. Record a short managed profile during a reproduction, then explore the flame graph, GC pauses and thread pool activity. Compare the same workload after a change.

Inspired by [OpenIDEA](https://github.com/l0ng-ai/openidea), Overclock pairs a Tauri and React desktop with a headless Rust engine. A .NET worker collects EventPipe data. The desktop, CLI and local MCP clients query the same saved evidence.

For example, an agent with read access could investigate this request.

> Find slow checkouts in the last capture. Compare database client time on fast and slow requests, cite the relevant spans and tell me what to measure next.

Recording through MCP requires a separate grant. Managed thread samples include waiting threads, so Overclock reports process CPU separately.

## Design

- [Architecture and delivery plan](docs/architecture.md) covers the desktop, headless engine, process model, storage, and release gates.
- [Collection and diagnosis](docs/diagnostics.md) describes attachment, Aspire integration, measurements, and evidence quality.
- [MCP contract](docs/mcp.md) defines agent permissions, tools, example results, and failure handling.

## Development

[Set up a checkout](docs/development.md) to build, run and test the desktop, engine and collector.

## Implementation roadmap

Start with [#1, the build and CI setup](https://github.com/gordysc/overclock/issues/1). Each issue links to its design section and lists acceptance criteria. Follow GitHub's **Blocked by** links for prerequisites.

| Milestone | Outcome | Verification |
| --- | --- | --- |
| [1 · Standalone .NET profiler](https://github.com/gordysc/overclock/milestone/1) | Attach, watch, record and reopen a profile across desktop, CLI and read-only MCP. | [Standalone workflow](https://github.com/gordysc/overclock/issues/17) |
| [2 · Aspire investigations](https://github.com/gordysc/overclock/milestone/2) | Follow a slow request across services and verify the target process. | [Multi-AppHost tests](https://github.com/gordysc/overclock/issues/25) |
| [3 · Diagnosis and agent recording](https://github.com/gordysc/overclock/milestone/3) | Explain findings, compare captures and authorize bounded agent recordings. | [Diagnosis and isolation tests](https://github.com/gordysc/overclock/issues/35) |
| [4 · Linux distribution](https://github.com/gordysc/overclock/milestone/4) | Measure overhead and ship a self-contained collector with the Linux x64 application. | [Release checklist](https://github.com/gordysc/overclock/issues/40) |

The [optional backlog](https://github.com/gordysc/overclock/labels/later) tracks Windows, macOS, container attachment, standalone OTLP ingestion and OS-backed CPU profiling.

## Architecture site

The VitePress site includes the three design guides above. Edit those Markdown files directly. Only pages under [docs/site](docs/site) and their included content enter the site and local search index.

With Node.js 26 and pnpm 12, run the following from the repository root.

```sh
cd docs
pnpm install --frozen-lockfile
pnpm dev
```

Open the printed URL under `/overclock/`. To test the production build, run `pnpm build` followed by `pnpm preview` from the same directory.

### GitHub Pages

The [Architecture site workflow](.github/workflows/docs.yml) builds documentation changes on pull requests. Publishing is opt-in. **A Pages site can be public even when the repository is private.** Check [plan eligibility and site visibility](https://docs.github.com/en/pages/getting-started-with-github-pages/about-github-pages) and review the generated site before publishing.

1. Under **Settings → Pages**, select **GitHub Actions** as the source.
2. Under **Settings → Secrets and variables → Actions → Variables**, create a repository variable named `DOCS_PAGES_ENABLED` with the value `true`.
3. Run **Actions → Architecture site → Run workflow** on `master`. The deployment job reports the site URL. The default project address is `https://gordysc.github.io/overclock/`.

After setup, pushes to `master` that change the docs, site icon or workflow redeploy the site. Removing the variable stops future deployments. To take down an existing site, unpublish it in Pages settings.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) to report a bug or propose a change.

## License

Overclock is available under the [MIT License](LICENSE).
