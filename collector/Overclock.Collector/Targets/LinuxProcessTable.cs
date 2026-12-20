using System.Globalization;
using System.Text;
using Microsoft.Diagnostics.NETCore.Client;
using Overclock.Collector.Protocol;

namespace Overclock.Collector.Targets;

/// <summary>Reads <c>/proc</c>.</summary>
internal sealed class LinuxProcessTable : IProcessTable
{
    private const int NoSuchProcess = 3;

    /// <summary>The size of the path in a Unix socket address. A longer directory cannot hold an endpoint.</summary>
    private const int SocketPathBytes = 108;

    private static readonly UTF8Encoding StrictUtf8 = new(false, throwOnInvalidBytes: true);

    private readonly BootId boot = new(File.ReadAllText("/proc/sys/kernel/random/boot_id").Trim());

    public int WorkerPid => Environment.ProcessId;

    public uint WorkerUserId { get; } = ParseStatus(File.ReadAllText("/proc/self/status")).UserIds[1];

    public IReadOnlyCollection<int> GetPublished()
    {
        try
        {
            return [.. DiagnosticsClient.GetPublishedProcesses()];
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new RefusedException(Refusal.ListDenied);
        }
    }

    public OsProcess Read(int pid)
        => Guard(() =>
        {
            // The fields come from two files. An equal start on both sides shows that they describe one process.
            var (name, start) = ParseStat(File.ReadAllText($"/proc/{pid}/stat"));
            var (userIds, isInContainer) = ParseStatus(File.ReadAllText($"/proc/{pid}/status"));
            return ParseStat(File.ReadAllText($"/proc/{pid}/stat")).Start == start
                ? new OsProcess(new ProcessIdentity(boot, new ProcessId(pid), start), name, userIds, isInContainer)
                : throw new RefusedException(Refusal.Exited);
        });

    public string GetEndpointPath(OsProcess process)
    {
        var pid = process.Identity.Pid.Value;
        var directory = Guard(() =>
        {
            // No buffer in the stream, so only the buffer of the scan holds values of the environment.
            using var environment = new FileStream(
                $"/proc/{pid}/environ", FileMode.Open, FileAccess.Read, FileShare.ReadWrite, bufferSize: 0);
            return FindTemporaryDirectory(environment);
        });
        return Path.Combine(directory, $"dotnet-diagnostic-{pid}-{process.Identity.StartId.Value}-socket");
    }

    /// <summary>Returns the name and the start from <c>/proc/pid/stat</c>.</summary>
    internal static (string Name, StartId Start) ParseStat(string stat)
    {
        // The process controls the name, which can hold spaces, parentheses and line feeds. No later field can.
        var nameStart = stat.IndexOf('(') + 1;
        var nameEnd = stat.LastIndexOf(')');
        var fields = stat[(nameEnd + 2)..].Split(' ');
        return fields[0] is "Z" or "X" or "x"
            ? throw new RefusedException(Refusal.Exited)
            : (stat[nameStart..nameEnd], new StartId(fields[19]));
    }

    /// <summary>Returns the user IDs and the namespace from <c>/proc/pid/status</c>.</summary>
    internal static (IReadOnlyList<uint> UserIds, bool IsInContainer) ParseStatus(string status)
    {
        // The kernel escapes a line feed in the name, so the name cannot add a line.
        var lines = status.Split('\n');
        return (
            [.. Values("Uid:").Take(3).Select(id => uint.Parse(id, CultureInfo.InvariantCulture))],
            Values("NSpid:").Length > 1);

        string[] Values(string key)
            => lines.First(line => line.StartsWith(key, StringComparison.Ordinal))[key.Length..]
                .Split('\t', StringSplitOptions.RemoveEmptyEntries);
    }

    /// <summary>
    /// Finds <c>TMPDIR</c> in <c>/proc/pid/environ</c> with the rules of the runtime. It converts no other entry to
    /// text and keeps no byte.
    /// </summary>
    internal static string FindTemporaryDirectory(Stream environment)
    {
        var name = "TMPDIR="u8;
        Span<byte> entry = stackalloc byte[name.Length + SocketPathBytes];
        var buffer = new byte[4096];
        try
        {
            var length = 0;
            while (environment.Read(buffer) is > 0 and var count)
            {
                foreach (var value in buffer.AsSpan(0, count))
                {
                    if (value == 0)
                    {
                        if (entry[..Math.Min(length, entry.Length)].StartsWith(name))
                        {
                            return ToDirectory(entry[name.Length..Math.Min(length, entry.Length)]);
                        }

                        length = 0;
                    }
                    else
                    {
                        // A longer entry keeps its first bytes, which are already too many for a socket path.
                        if (length < entry.Length)
                        {
                            entry[length] = value;
                        }

                        length++;
                    }
                }
            }

            return "/tmp";
        }
        finally
        {
            Array.Clear(buffer);
            entry.Clear();
        }
    }

    private static string ToDirectory(ReadOnlySpan<byte> value)
    {
        if (value.IsEmpty)
        {
            return "/tmp";
        }

        if (value[0] != '/' || value.Length >= SocketPathBytes)
        {
            throw new RefusedException(Refusal.BadDirectory);
        }

        try
        {
            return StrictUtf8.GetString(value);
        }
        catch (DecoderFallbackException)
        {
            // A .NET socket address is a string, so it cannot name this directory.
            throw new RefusedException(Refusal.BadDirectory);
        }
    }

    private static T Guard<T>(Func<T> read)
    {
        try
        {
            return read();
        }
        catch (UnauthorizedAccessException)
        {
            throw new RefusedException(Refusal.ProcessHidden);
        }
        catch (IOException error) when (
            error is FileNotFoundException or DirectoryNotFoundException || error.HResult == NoSuchProcess)
        {
            throw new RefusedException(Refusal.Exited);
        }
    }
}
