using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using System.Text;
using Overclock.Collector.Protocol;
using Overclock.Collector.Targets;
using Overclock.Collector.Tests.Fixtures;
using Xunit;

namespace Overclock.Collector.Tests;

/// <summary>
/// The worker against real processes. A worker process gets only PIDs of fixtures, because its list would probe the
/// processes of other developers. The list runs in the test process with a replaced list of PIDs.
/// </summary>
[SupportedOSPlatform("linux")]
public sealed class TargetDiscoveryTests
{
    private const int SigStop = 19;
    private static readonly TimeSpan Deadline = TimeSpan.FromSeconds(60);
    private static readonly TargetGeneration Generation = new(1);

    private static CancellationToken Cancellation => TestContext.Current.CancellationToken;

    public static TheoryData<string> Conditions =>
    [
        "diagnostics disabled", "directory denied", "other user", "ended", "recycled", "container",
        "foreign endpoint", "stopped", "worker itself", "other worker",
    ];

    /// <summary>The list, a manual PID and a bind must never give different reasons.</summary>
    [Theory]
    [MemberData(nameof(Conditions))]
    public async Task EachPathGivesTheSameReason(string condition)
    {
        Assert.SkipWhen(
            condition == "directory denied" && Environment.IsPrivilegedProcess, "File modes do not stop this user.");

        await using var workload = await WorkloadFixture.StartAsync(Cancellation, condition != "diagnostics disabled");
        using var endpoint = new FakeEndpoint();
        await using var collector = condition == "other worker" ? StartCollector(workload, diagnostics: true) : null;
        if (collector is not null)
        {
            // The entry assembly has a name when the hello arrives.
            await new WorkerClient(collector.Input, collector.Output).HelloAsync();
        }

        var pid = collector?.Pid ?? workload.Process.Pid;
        var table = new TestProcessTable(pid) { WorkerPid = condition == "worker itself" ? pid : Environment.ProcessId };
        var identity = table.Read(pid).Identity;

        var (code, hint, isListed) = condition switch
        {
            "diagnostics disabled" => (FaultCode.DiagnosticsDisabledOrUnavailable, "DOTNET_EnableDiagnostics", true),
            "directory denied" => (FaultCode.AccessDenied, "permissions of the temporary directory", true),
            "other user" => (FaultCode.AccessDenied, "same user", false),
            "container" => (FaultCode.DiagnosticsDisabledOrUnavailable, "container", true),
            "foreign endpoint" => (FaultCode.DiagnosticsDisabledOrUnavailable, "belongs to another process", true),
            "stopped" => (FaultCode.TimedOut, "suspended", true),
            "worker itself" or "other worker" => (FaultCode.TargetExcluded, "belongs to Overclock", false),
            _ => (FaultCode.TargetExited, "ended", false),
        };
        var real = table.OnRead;
        switch (condition)
        {
            case "directory denied":
                File.SetUnixFileMode(workload.TemporaryDirectory, UnixFileMode.None);
                break;
            case "other user":
                table.OnRead = read => real(read) with { UserIds = [table.WorkerUserId + 1, table.WorkerUserId, 0] };
                break;
            case "ended":
                await workload.StopAsync(Cancellation);
                break;
            case "recycled":
                // The PID changes its owner after the first read. The next command sees the original process again.
                var isRecycled = false;
                var endpointPath = table.OnEndpoint;
                table.OnEndpoint = process =>
                {
                    isRecycled = true;
                    return endpointPath(process);
                };
                table.OnRead = read =>
                {
                    var process = isRecycled ? TestProcessTable.Recycle(real(read)) : real(read);
                    isRecycled = false;
                    return process;
                };
                break;
            case "container":
                table.OnRead = read => real(read) with { IsInContainer = true };
                break;
            case "foreign endpoint":
                table.OnEndpoint = _ => endpoint.Path;
                break;
            case "stopped":
                await StopProcessAsync(pid);
                break;
        }

        try
        {
            await using var worker = await InProcessWorker.StartAsync(table);

            var list = Assert.IsType<Enumerated>(await worker.Client.AskAsync(new Enumerate()));
            var manual = await worker.Client.AskAsync(new Enumerate(new ProcessId(pid)));
            var bind = Assert.IsType<Fault>(
                await worker.Client.AskAsync(new Bind(new("target-A"), Generation, identity)));

            Assert.Equal((code, Generation), (bind.Code, bind.Generation));
            Assert.Contains(hint, bind.Message);
            if (isListed)
            {
                var entry = Assert.Single(list.Processes);
                Assert.Equal(identity, entry.Process);
                Assert.Equal(new UnavailableProbe(code, bind.Message), entry.Probe);
                Assert.Equal(list.Processes, Assert.IsType<Enumerated>(manual).Processes);
            }
            else
            {
                Assert.Empty(list.Processes);
                Assert.Equal(code, Assert.IsType<Fault>(manual).Code);
            }

            Assert.Equal(new Count(0), list.Omitted);
        }
        finally
        {
            File.SetUnixFileMode(
                workload.TemporaryDirectory, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        }
    }

    [Fact]
    public async Task StoppedProcessDoesNotHideAHealthyOne()
    {
        await using var stopped = await WorkloadFixture.StartAsync(Cancellation);
        await using var healthy = await WorkloadFixture.StartAsync(Cancellation);
        await StopProcessAsync(stopped.Process.Pid);
        await using var worker = await InProcessWorker.StartAsync(
            new TestProcessTable(stopped.Process.Pid, healthy.Process.Pid));

        var start = Stopwatch.GetTimestamp();
        var list = Assert.IsType<Enumerated>(await worker.Client.AskAsync(new Enumerate(), timeoutMs: 60_000));
        // The limit for one probe ends the wait, and not the timeout of the command.
        Assert.InRange(Stopwatch.GetElapsedTime(start), TimeSpan.Zero, TimeSpan.FromSeconds(30));

        var entries = list.Processes.ToDictionary(entry => (int)entry.Process.Pid.Value);
        Assert.Equal(2, entries.Count);
        Assert.Equal(
            FaultCode.TimedOut, Assert.IsType<UnavailableProbe>(entries[stopped.Process.Pid].Probe).Code);
        Assert.StartsWith("11.", Assert.IsType<ReadyProbe>(entries[healthy.Process.Pid].Probe).RuntimeVersion);
        Assert.Equal("Overclock.Fixtures.Workload", entries[healthy.Process.Pid].Name);
    }

    [Theory]
    [InlineData("boot")]
    [InlineData("start")]
    [InlineData("cookie")]
    public async Task BindRefusesAnotherGenerationOfTheProcess(string difference)
    {
        await using var workload = await WorkloadFixture.StartAsync(Cancellation);
        await using var collector = StartCollector(workload);
        var client = new WorkerClient(collector.Input, collector.Output);
        await client.HelloAsync();
        var (identity, cookie) = await FindAsync(client, workload);

        var fault = Assert.IsType<Fault>(await client.AskAsync(new Bind(
            new("target-A"), Generation,
            difference switch
            {
                "boot" => identity with { BootId = new("other") },
                "start" => identity with { StartId = new("1") },
                _ => identity,
            },
            difference == "cookie" ? new RuntimeCookie("other") : cookie)));
        Assert.Equal(FaultCode.TargetExited, fault.Code);

        // The refusal leaves the worker free for the correct process.
        Assert.IsType<Bound>(await client.AskAsync(new Bind(new("target-A"), Generation, identity, cookie)));
    }

    [Fact]
    public async Task WorkerProcessBindsWithoutATraceOfPrivateData()
    {
        const string Argument = "argument-4f1c";
        const string Variable = "variable-9b2e";
        await using var workload = await WorkloadFixture.StartAsync(
            Cancellation, marker: Variable, args: ["--label", Argument]);
        await using var collector = StartCollector(workload);
        var client = new WorkerClient(collector.Input, collector.Output);
        await client.HelloAsync();

        var (identity, cookie) = await FindAsync(client, workload);
        var bind = new Bind(new("target-A"), Generation, identity, cookie);
        var before = DateTime.UtcNow;
        var bound = Assert.IsType<Bound>(await client.AskAsync(bind));
        Assert.Equal((bind.TargetId, Generation, cookie), (bound.TargetId, bound.Generation, bound.RuntimeCookie));
        Assert.InRange(
            bound.Anchor.Utc.Value / TimeSpan.NanosecondsPerTick,
            (before - DateTime.UnixEpoch).Ticks, (DateTime.UtcNow - DateTime.UnixEpoch).Ticks);
        Assert.IsType<Fault>(await client.AskAsync(bind));
        var own = Assert.IsType<Fault>(await client.AskAsync(new Enumerate(new ProcessId(collector.Pid))));
        Assert.Equal(FaultCode.TargetExcluded, own.Code);

        await client.SendAsync(new Shutdown());
        Assert.Equal(0, await collector.WaitForExitAsync(Deadline, Cancellation));
        Assert.Null(await client.ReceiveAsync());

        var errors = await collector.ReadErrorsAsync(Deadline, Cancellation);
        Assert.Empty(errors);
        foreach (var text in new[] { Argument, Variable, workload.TemporaryDirectory, "--label" })
        {
            Assert.Equal(-1, client.Received.AsSpan().IndexOf(Encoding.UTF8.GetBytes(text)));
            Assert.Equal(-1, client.Received.AsSpan().IndexOf(Encoding.Unicode.GetBytes(text)));
        }

        // The application continues after the worker.
        var stopped = await workload.StopAsync(Cancellation);
        Assert.Equal(workload.Ready.Instance, stopped.Instance);
    }

    [Fact]
    public async Task WorkerProcessExitsWhenTheEngineClosesDuringAHungProbe()
    {
        await using var workload = await WorkloadFixture.StartAsync(Cancellation);
        await StopProcessAsync(workload.Process.Pid);
        await using var collector = StartCollector(workload);
        var client = new WorkerClient(collector.Input, collector.Output);
        await client.HelloAsync();
        await client.SendAsync(new Enumerate(new ProcessId(workload.Process.Pid)));

        collector.CloseInput();

        Assert.Equal(0, await collector.WaitForExitAsync(Deadline, Cancellation));
        Assert.Null(await client.ReceiveAsync());
    }

    private static ChildProcess StartCollector(WorkloadFixture workload, bool diagnostics = false)
        => ChildProcess.Start(typeof(CommandLine).Assembly, workload.TemporaryDirectory, diagnostics, ["worker"]);

    private static async Task<(ProcessIdentity Identity, RuntimeCookie Cookie)> FindAsync(
        WorkerClient client, WorkloadFixture workload)
    {
        var answer = await client.AskAsync(new Enumerate(new ProcessId(workload.Process.Pid)));
        var entry = Assert.Single(Assert.IsType<Enumerated>(answer).Processes);
        Assert.Equal("Overclock.Fixtures.Workload", entry.Name);
        return (entry.Process, Assert.IsType<ReadyProbe>(entry.Probe).RuntimeCookie);
    }

    /// <summary>Stops all threads of a fixture. Its disposal still ends it, because SIGKILL does not wait.</summary>
    private static async Task StopProcessAsync(int pid)
    {
        Assert.Equal(0, Kill(pid, SigStop));
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(Cancellation);
        deadline.CancelAfter(Deadline);
        while (!File.ReadAllText($"/proc/{pid}/stat").Contains(") T "))
        {
            await Task.Delay(5, deadline.Token);
        }
    }

    [DllImport("libc", EntryPoint = "kill")]
    private static extern int Kill(int pid, int signal);
}
