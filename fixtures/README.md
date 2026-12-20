# Fixtures

Repeatable test workloads. Nothing in this directory ships with Overclock.

| Project | Purpose |
| --- | --- |
| `Overclock.Fixtures.Workload` | A disposable .NET 11 target. It alternates a hot method and a sleep. |
| `Overclock.Fixtures.Reader` | A separate .NET 11 process that attaches to the workload and counts what it sees. |

The reader repeats the [feasibility check](../docs/diagnostics.md#feasibility-check-performed-during-design). It runs a three-second sample session on top of a `System.Runtime` counter session. Then it searches the stacks for the two methods.

## Workload contract

| Signal | Meaning |
| --- | --- |
| First line of standard output | The workload is ready. Both phases ran at least once, and the diagnostics endpoint exists. The line is a JSON object with the PID, the runtime, the build ID and the names of the two methods. |
| `stop` on standard input, or the end of standard input | The workload completes its current cycle, writes a stopped line and exits with code 0. |
| Last line of standard output | The workload stopped cleanly. The line gives the number of cycles. |

`BusyWork.HotPath` uses the CPU for 50 ms. `BusyWork.SleepPhase` then sleeps for 50 ms. The compiler cannot inline them, so each has its own frame.

| Option | Effect |
| --- | --- |
| `--max-seconds <1-3600>` | The workload exits with code 3 after this time. The default is 300. |
| `--ignore-stop` | The workload ignores the stop signal. Use it to test a forced stop. |
| `--no-ready` | The workload runs but does not write the ready line. Use it to test a failed start. |
| `--label <text>` | No effect. Use it to test that a tool does not report the arguments of a process. |

To disable diagnostics, set `DOTNET_EnableDiagnostics=0` before the workload starts. The runtime reads this variable before any managed code runs.

## Run the tests

```sh
dotnet build collector
dotnet test --solution collector/Overclock.Collector.slnx --no-build --output Detailed
```

The output gives the runtime of each process, the identity of the workload, the package versions and the counts. CI uses the same command.

## Run by hand

Start the workload in one terminal. Keep its standard input open.

```sh
dotnet run --project fixtures/Overclock.Fixtures.Workload
```

Copy the `pid` from the ready line. Start the reader in a second terminal with the same `TMPDIR`.

```sh
dotnet run --project fixtures/Overclock.Fixtures.Reader -- --pid <pid>
```

To stop the workload, type `stop` and press Enter.

The reader refuses a process that is not the workload, with exit code 2. It exits with code 3 if the workload has no diagnostics endpoint, and with code 1 if the recording fails. The sample counts change with the load of the machine, so do not compare them exactly.

## Use the workload in a test

Use `WorkloadFixture.StartAsync` in `collector/Overclock.Collector.Tests`. It waits for the ready signal, and its disposal always ends the process.

Each workload gets a private `TMPDIR`, which holds its diagnostics endpoint and makes the cleanup simple.

**A private `TMPDIR` does not isolate a test.** `DiagnosticsClient.GetPublishedProcesses()` also reads `/proc`, so it finds the .NET processes of every directory. Never connect to each process that it returns. Give the tool under test the PID of the workload, or replace the list of PIDs as `TestProcessTable` does. Never attach a test to a process that the test did not start.
