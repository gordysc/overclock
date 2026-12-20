using Overclock.Collector.Targets;

namespace Overclock.Collector.Tests.Fixtures;

/// <summary>
/// The real process table with replaceable parts. It publishes only the PIDs that a test gives, so no test sends a
/// command to a process of another developer.
/// </summary>
internal sealed class TestProcessTable(params int[] published) : IProcessTable
{
    private static readonly LinuxProcessTable Real = new();

    public int WorkerPid { get; init; } = Real.WorkerPid;

    public uint WorkerUserId { get; init; } = Real.WorkerUserId;

    /// <summary>Replaces the read of a process.</summary>
    public Func<int, OsProcess> OnRead { get; set; } = Real.Read;

    /// <summary>Replaces the endpoint of a process.</summary>
    public Func<OsProcess, string> OnEndpoint { get; set; } = Real.GetEndpointPath;

    public IReadOnlyCollection<int> GetPublished() => published;

    public OsProcess Read(int pid) => OnRead(pid);

    public string GetEndpointPath(OsProcess process) => OnEndpoint(process);

    /// <summary>Returns the same process as one that the operating system started later with the same PID.</summary>
    public static OsProcess Recycle(OsProcess process)
        => process with { Identity = process.Identity with { StartId = new("1") } };
}
