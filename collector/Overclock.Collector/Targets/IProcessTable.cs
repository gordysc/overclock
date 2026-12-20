using Overclock.Collector.Protocol;

namespace Overclock.Collector.Targets;

/// <summary>
/// What the operating system says about the processes. The tests replace parts of it to show races and other users
/// around real processes.
/// </summary>
internal interface IProcessTable
{
    int WorkerPid { get; }

    /// <summary>The effective user ID of the worker.</summary>
    uint WorkerUserId { get; }

    /// <summary>Returns the PIDs that can have a diagnostics endpoint. An entry can be out of date.</summary>
    /// <exception cref="RefusedException">The worker cannot search.</exception>
    IReadOnlyCollection<int> GetPublished();

    /// <exception cref="RefusedException">The process ended or is hidden.</exception>
    OsProcess Read(int pid);

    /// <summary>
    /// Returns the path where the runtime of this process creates its endpoint. The endpoint can be absent.
    /// </summary>
    /// <exception cref="RefusedException">The process ended, is hidden or cannot have an endpoint.</exception>
    string GetEndpointPath(OsProcess process);
}

/// <summary>A live process.</summary>
/// <param name="Name">A short name from the operating system. The process controls it.</param>
/// <param name="UserIds">The real, effective and saved user ID.</param>
/// <param name="IsInContainer">The process is in a PID namespace below that of the worker.</param>
internal sealed record OsProcess(
    ProcessIdentity Identity, string Name, IReadOnlyList<uint> UserIds, bool IsInContainer);
