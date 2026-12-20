using Overclock.Fixtures;

namespace Overclock.Collector.Tests.Fixtures;

/// <summary>
/// A running <c>Overclock.Fixtures.Workload</c> with a private temporary directory for its diagnostics endpoint.
/// </summary>
/// <remarks>
/// The directory makes the cleanup simple. It does not isolate the tool under test, because the search for published
/// processes also reads <c>/proc</c> and finds the processes of other developers. Give a tool the PID of this process.
/// </remarks>
internal sealed class WorkloadFixture : IAsyncDisposable
{
    private static readonly TimeSpan StartDeadline = TimeSpan.FromSeconds(30);
    private static readonly TimeSpan StopDeadline = TimeSpan.FromSeconds(30);

    private readonly DirectoryInfo directory;

    private WorkloadFixture(DirectoryInfo directory, ChildProcess process)
    {
        this.directory = directory;
        Process = process;
    }

    public ChildProcess Process { get; }

    public ReadySignal Ready { get; private set; } = null!;

    /// <summary>The value of <c>TMPDIR</c> of this process.</summary>
    public string TemporaryDirectory => directory.FullName;

    /// <summary>Starts the workload and waits for its ready signal. A failed start leaves no process.</summary>
    public static async Task<WorkloadFixture> StartAsync(
        CancellationToken cancellation, bool diagnostics = true, TimeSpan? deadline = null, string? marker = null,
        params string[] args)
    {
        var directory = Directory.CreateTempSubdirectory("overclock-fixture-");
        ChildProcess process;
        try
        {
            process = ChildProcess.Start(typeof(BusyWork).Assembly, directory.FullName, diagnostics, args, marker);
        }
        catch
        {
            directory.Delete(recursive: true);
            throw;
        }

        var fixture = new WorkloadFixture(directory, process);
        try
        {
            var line = await process.ReadLineAsync(deadline ?? StartDeadline, cancellation);
            fixture.Ready = JsonLine.Read<ReadySignal>(line);
            return fixture;
        }
        catch
        {
            await fixture.DisposeAsync();
            throw;
        }
    }

    /// <summary>Sends the stop signal and waits for a clean exit.</summary>
    public async Task<StoppedSignal> StopAsync(CancellationToken cancellation)
    {
        Process.WriteLine("stop");
        var stopped = JsonLine.Read<StoppedSignal>(await Process.ReadLineAsync(StopDeadline, cancellation));
        var exitCode = await Process.WaitForExitAsync(StopDeadline, cancellation);
        return exitCode == 0 ? stopped : throw new InvalidOperationException($"The workload exited with {exitCode}.");
    }

    public async ValueTask DisposeAsync()
    {
        await Process.DisposeAsync();

        // A killed runtime leaves its endpoint file here.
        directory.Delete(recursive: true);
    }
}
