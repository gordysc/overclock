using System.Globalization;
using Microsoft.Diagnostics.NETCore.Client;
using Overclock.Fixtures;

if (args is not ["--pid", var text]
    || !int.TryParse(text, NumberStyles.None, CultureInfo.InvariantCulture, out var pid))
{
    Console.Error.WriteLine("usage: Overclock.Fixtures.Reader --pid <pid of Overclock.Fixtures.Workload>");
    return ReaderExitCode.Refused;
}

// The reader is test code. It must not attach to another application after a mistake in the PID.
if (!IsWorkload(pid))
{
    Console.Error.WriteLine($"Process {pid} is not Overclock.Fixtures.Workload.");
    return ReaderExitCode.Refused;
}

if (!DiagnosticsClient.GetPublishedProcesses().Contains(pid))
{
    Console.Error.WriteLine($"Process {pid} has no diagnostics endpoint in {Path.GetTempPath()}.");
    return ReaderExitCode.DiagnosticsUnavailable;
}

// A hung session can block a thread that has no cancellation, so the deadline ends the process.
using var deadline = new Timer(
    _ =>
    {
        Console.Error.WriteLine("The reader did not finish before its deadline.");
        Environment.Exit(ReaderExitCode.Failed);
    },
    null, TimeSpan.FromSeconds(60), Timeout.InfiniteTimeSpan);

try
{
    Console.WriteLine(JsonLine.Write(await Recording.RunAsync(pid)));
    return 0;
}
catch (Exception error) when (error is IOException or DiagnosticsClientException)
{
    // This is the usual result when the target exits during the recording.
    Console.Error.WriteLine($"The recording failed: {error.Message}");
    return ReaderExitCode.Failed;
}

static bool IsWorkload(int pid)
{
    try
    {
        // The first argument is the dotnet host or the program. The second is the program after a dotnet host.
        return File.ReadAllText($"/proc/{pid}/cmdline").Split('\0').Take(2)
            .Any(argument => Path.GetFileName(argument) is "Overclock.Fixtures.Workload" or "Overclock.Fixtures.Workload.dll");
    }
    catch (IOException)
    {
        return false;
    }
}
