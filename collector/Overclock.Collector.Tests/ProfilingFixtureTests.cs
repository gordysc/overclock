using System.Runtime.InteropServices;
using Overclock.Collector.Tests.Fixtures;
using Overclock.Fixtures;
using Xunit;

namespace Overclock.Collector.Tests;

/// <summary>These tests attach only to a workload that they started. See <c>fixtures/README.md</c>.</summary>
public sealed class ProfilingFixtureTests(ITestOutputHelper output)
{
    private static readonly TimeSpan Deadline = TimeSpan.FromSeconds(90);

    private static CancellationToken Cancellation => TestContext.Current.CancellationToken;

    [Fact]
    public async Task ASeparateReaderFindsBothPhases()
    {
        await using var workload = await StartAsync();
        await using var reader = StartReader(workload, workload.Process.Pid);

        var line = await reader.ReadLineAsync(Deadline, Cancellation);
        output.WriteLine($"reader: {line}");
        Assert.Equal(0, await reader.WaitForExitAsync(Deadline, Cancellation));

        var result = JsonLine.Read<ReaderResult>(line);
        Assert.Equal(workload.Process.Pid, result.Pid);
        Assert.NotEqual(Environment.ProcessId, reader.Pid);
        Assert.StartsWith(".NET 11.", result.Runtime);

        // The counts depend on the load of the machine, so only their presence is certain.
        Assert.True(result.CounterEvents > 0, line);
        Assert.True(result.HotSamples > 0, line);
        Assert.True(result.SleepSamples > 0, line);

        // The workload continues after the reader detaches.
        var stopped = await workload.StopAsync(Cancellation);
        Assert.Equal(workload.Ready.Instance, stopped.Instance);
    }

    [Fact]
    public async Task TheReadySignalIdentifiesTheProcess()
    {
        await using var workload = await StartAsync();

        Assert.Equal(workload.Process.Pid, workload.Ready.Pid);
        Assert.Equal(typeof(BusyWork).Module.ModuleVersionId, workload.Ready.Build);
        Assert.Equal(RuntimeInformation.FrameworkDescription, workload.Ready.Runtime);
    }

    [Fact]
    public async Task TheReaderCannotAttachWhenDiagnosticsAreDisabled()
    {
        await using var workload = await StartAsync(diagnostics: false);
        await using var reader = StartReader(workload, workload.Process.Pid);

        Assert.Equal(ReaderExitCode.DiagnosticsUnavailable, await reader.WaitForExitAsync(Deadline, Cancellation));
        await workload.StopAsync(Cancellation);
    }

    [Fact]
    public async Task TheReaderRefusesAProcessThatIsNotAFixture()
    {
        await using var workload = await StartAsync();
        await using var reader = StartReader(workload, Environment.ProcessId);

        Assert.Equal(ReaderExitCode.Refused, await reader.WaitForExitAsync(Deadline, Cancellation));
    }

    [Fact]
    public async Task TheWorkloadStopsWhenItsOwnerCloses()
    {
        await using var workload = await StartAsync();

        // The operating system closes this pipe when the test process dies.
        workload.Process.CloseInput();

        Assert.Equal(0, await workload.Process.WaitForExitAsync(Deadline, Cancellation));
    }

    [Fact]
    public async Task TheWorkloadExitsWhenItsLifetimeExpires()
    {
        await using var workload = await StartAsync(args: ["--ignore-stop", "--max-seconds", "2"]);

        Assert.Equal(3, await workload.Process.WaitForExitAsync(Deadline, Cancellation));
    }

    [Fact]
    public async Task AFailedTestLeavesNoProcess()
    {
        WorkloadFixture? started = null;

        await Assert.ThrowsAsync<InvalidOperationException>(async () =>
        {
            await using var workload = started = await StartAsync(args: "--ignore-stop");
            throw new InvalidOperationException("The test failed.");
        });

        Assert.Equal(128 + 9, started!.Process.ExitCode);
        Assert.False(Directory.Exists(started.TemporaryDirectory));
    }

    [Fact]
    public async Task AFailedStartLeavesNoProcess()
    {
        var error = await Assert.ThrowsAsync<TimeoutException>(
            () => WorkloadFixture.StartAsync(Cancellation, deadline: TimeSpan.FromMilliseconds(500), args: "--no-ready"));

        var pid = error.Message.Split(' ')[1];
        Assert.False(Directory.Exists($"/proc/{pid}"), error.Message);
    }

    private async Task<WorkloadFixture> StartAsync(bool diagnostics = true, params string[] args)
    {
        var workload = await WorkloadFixture.StartAsync(Cancellation, diagnostics, args: args);
        output.WriteLine($"workload: {JsonLine.Write(workload.Ready)} diagnostics: {diagnostics}");
        return workload;
    }

    private static ChildProcess StartReader(WorkloadFixture workload, int pid) =>
        ChildProcess.Start(typeof(ReaderResult).Assembly, workload.TemporaryDirectory, diagnostics: false,
            ["--pid", $"{pid}"]);
}
