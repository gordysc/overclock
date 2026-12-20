using System.Text;
using Overclock.Collector.Protocol;

namespace Overclock.Collector.Targets;

/// <summary>
/// A live process that the engine can show. Exactly one of <paramref name="Runtime"/> and <paramref name="Failure"/>
/// is present.
/// </summary>
internal sealed record Examination(OsProcess Process, RuntimeInfo? Runtime, Refusal? Failure);

/// <summary>
/// Decides whether a process is a target. The list, a manual PID and a bind all use <see cref="ExamineAsync"/>, so
/// no path has weaker checks.
/// </summary>
internal sealed class TargetExaminer(IProcessTable table)
{
    private const int MaxParallelProbes = 16;
    private const string CollectorAssembly = "Overclock.Collector";

    /// <summary>One process that does not answer must not use the time of the others.</summary>
    private static readonly TimeSpan ProbeTimeout = TimeSpan.FromSeconds(2);

    /// <summary>
    /// Examines all published processes, in the order of their PIDs. Processes that ended, that belong to another user
    /// or that belong to Overclock are absent.
    /// </summary>
    /// <param name="deadline">Ends the wait for the runtimes. A runtime without an answer is then an entry.</param>
    /// <param name="cancellation">Ends the complete call.</param>
    public async Task<IReadOnlyList<Examination>> ListAsync(
        CancellationToken deadline, CancellationToken cancellation)
    {
        var pids = table.GetPublished().Order().ToArray();
        var found = new Examination?[pids.Length];
        var options = new ParallelOptions
        {
            MaxDegreeOfParallelism = MaxParallelProbes,
            CancellationToken = cancellation,
        };
        await Parallel.ForAsync(0, pids.Length, options, async (index, token) =>
        {
            try
            {
                found[index] = await ExamineAsync(pids[index], null, deadline, token);
            }
            catch (RefusedException)
            {
                // The process is not an entry.
            }
        });
        return [.. found.OfType<Examination>()];
    }

    /// <summary>
    /// Examines one process. A process that the worker cannot attach to has a failure in the result.
    /// </summary>
    /// <param name="expected">The process that the PID must still name, or null for the current one.</param>
    /// <exception cref="RefusedException">The process ended, has another user or belongs to Overclock.</exception>
    public Task<Examination> ExamineAsync(
        int pid, ProcessIdentity? expected, CancellationToken deadline, CancellationToken cancellation)
        => RunVerifiedAsync(pid, expected, async process =>
        {
            try
            {
                return new Examination(process, await AskAsync(process, deadline, cancellation), null);
            }
            catch (RefusedException error) when (error.Refusal.Code != FaultCode.TargetExcluded)
            {
                return new Examination(process, null, error.Refusal);
            }
        });

    /// <summary>
    /// Runs <paramref name="work"/> between two checks of the process. If the PID names a different process after the
    /// work, this method disposes the result and throws. The second check also runs after a failure, because an exit
    /// explains a failure better.
    /// </summary>
    /// <remarks>
    /// An exec keeps the PID and the start. A caller that opens a session must also compare the runtime cookie.
    /// </remarks>
    /// <exception cref="RefusedException">The process is not the expected one, or is not permitted.</exception>
    public async Task<T> RunVerifiedAsync<T>(int pid, ProcessIdentity? expected, Func<OsProcess, Task<T>> work)
        where T : notnull
    {
        var process = ReadPermitted(pid, expected);
        T result;
        try
        {
            result = await work(process);
        }
        catch
        {
            ReadPermitted(pid, process.Identity);
            throw;
        }

        try
        {
            ReadPermitted(pid, process.Identity);
            return result;
        }
        catch
        {
            switch (result)
            {
                case IAsyncDisposable disposable:
                    await disposable.DisposeAsync();
                    break;
                case IDisposable disposable:
                    disposable.Dispose();
                    break;
            }

            throw;
        }
    }

    private OsProcess ReadPermitted(int pid, ProcessIdentity? expected)
    {
        if (pid == table.WorkerPid)
        {
            throw new RefusedException(Refusal.OwnProcess);
        }

        var process = table.Read(pid);
        if (expected is not null && process.Identity != expected)
        {
            throw new RefusedException(Refusal.Replaced);
        }

        // A process that changed its user can have more rights than the worker, or had them before.
        return process.UserIds.All(id => id == table.WorkerUserId)
            ? process
            : throw new RefusedException(Refusal.OtherUser);
    }

    private async Task<RuntimeInfo> AskAsync(
        OsProcess process, CancellationToken deadline, CancellationToken cancellation)
    {
        if (process.IsInContainer)
        {
            throw new RefusedException(Refusal.InContainer);
        }

        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(deadline, cancellation);
        timeout.CancelAfter(ProbeTimeout);
        RuntimeInfo runtime;
        try
        {
            runtime = await RuntimeEndpoint.AskAsync(
                table.GetEndpointPath(process), process.Identity.Pid, table.WorkerUserId, timeout.Token);
        }
        catch (OperationCanceledException) when (!cancellation.IsCancellationRequested)
        {
            throw new RefusedException(Refusal.Silent);
        }

        return runtime.EntryAssembly == CollectorAssembly
            ? throw new RefusedException(Refusal.OwnProcess)
            : runtime;
    }
}

/// <summary>Text that a target controls and a person reads.</summary>
internal static class DisplayName
{
    public const int MaxLength = 128;

    /// <summary>Replaces the characters that can change the layout of other text, and cuts the name.</summary>
    public static string Create(Examination examination)
    {
        var source = examination.Runtime?.EntryAssembly is { Length: > 0 } assembly ? assembly : examination.Process.Name;
        var name = new StringBuilder(Math.Min(source.Length, MaxLength));
        // A rune is never half of a surrogate pair.
        foreach (var rune in source.EnumerateRunes())
        {
            var safe = IsSafe(rune) ? rune : Rune.ReplacementChar;
            if (name.Length + safe.Utf16SequenceLength > MaxLength)
            {
                break;
            }

            name.Append(safe);
        }

        return name.ToString();
    }

    private static bool IsSafe(Rune rune)
        => Rune.GetUnicodeCategory(rune) is not (
            System.Globalization.UnicodeCategory.Control
            or System.Globalization.UnicodeCategory.Format
            or System.Globalization.UnicodeCategory.LineSeparator
            or System.Globalization.UnicodeCategory.ParagraphSeparator);
}
