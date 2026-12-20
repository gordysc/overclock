using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;

namespace Overclock.Collector.Tests.Fixtures;

/// <summary>
/// A .NET program that a test owns. Disposal ends the process in all cases, also after a failure or a cancellation.
/// </summary>
internal sealed class ChildProcess : IAsyncDisposable
{
    private readonly Process process;
    private readonly Task<string> errors;

    private ChildProcess(Process process)
    {
        this.process = process;
        Pid = process.Id;
        errors = process.StandardError.ReadToEndAsync();
    }

    public int Pid { get; }

    /// <summary>The exit code, or <see langword="null"/> while the process runs.</summary>
    public int? ExitCode { get; private set; }

    /// <summary>The bytes of standard input. Do not use it together with <see cref="WriteLine"/>.</summary>
    public Stream Input => process.StandardInput.BaseStream;

    /// <summary>The bytes of standard output. Do not use it together with <see cref="ReadLineAsync"/>.</summary>
    public Stream Output => process.StandardOutput.BaseStream;

    /// <param name="temporaryDirectory">
    /// The directory for the diagnostics endpoint. It does not hide the process from a tool with another directory.
    /// </param>
    /// <param name="marker">A value for the environment variable <c>OVERCLOCK_TEST_MARKER</c>.</param>
    public static ChildProcess Start(
        Assembly program, string temporaryDirectory, bool diagnostics, IEnumerable<string> args, string? marker = null)
    {
        // The host runs the program in its own process, so the PID is the PID of the target.
        var host = Path.GetFullPath(Path.Combine(RuntimeEnvironment.GetRuntimeDirectory(), "../../../dotnet"));
        var start = new ProcessStartInfo(host, [program.Location, .. args])
        {
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };

        // An inherited setting can disable the endpoint, or suspend the runtime until a tool connects.
        foreach (var name in start.Environment.Keys.Where(IsDiagnosticsSetting).ToArray())
        {
            start.Environment.Remove(name);
        }

        start.Environment["TMPDIR"] = temporaryDirectory;
        if (marker is not null)
        {
            start.Environment["OVERCLOCK_TEST_MARKER"] = marker;
        }

        if (!diagnostics)
        {
            start.Environment["DOTNET_EnableDiagnostics"] = "0";
        }

        return new ChildProcess(Process.Start(start)!);
    }

    /// <summary>Reads the next line of standard output. The end of the output is an error.</summary>
    public async Task<string> ReadLineAsync(TimeSpan deadline, CancellationToken cancellation)
    {
        string? line;
        try
        {
            line = await process.StandardOutput.ReadLineAsync(cancellation).AsTask().WaitAsync(deadline, cancellation);
        }
        catch (TimeoutException)
        {
            throw new TimeoutException($"Process {Pid} wrote no line in {deadline.TotalSeconds} s.");
        }

        return line ?? throw new InvalidOperationException(
            $"Process {Pid} closed its output. Standard error: {await ReadErrorsAsync(deadline, cancellation)}");
    }

    /// <summary>Reads all of standard error. It completes when the process exits.</summary>
    public Task<string> ReadErrorsAsync(TimeSpan deadline, CancellationToken cancellation) =>
        errors.WaitAsync(deadline, cancellation);

    public void WriteLine(string line)
    {
        process.StandardInput.WriteLine(line);
        process.StandardInput.Flush();
    }

    public void CloseInput() => process.StandardInput.Close();

    public async Task<int> WaitForExitAsync(TimeSpan deadline, CancellationToken cancellation)
    {
        await process.WaitForExitAsync(cancellation).WaitAsync(deadline, cancellation);
        ExitCode = process.ExitCode;
        return process.ExitCode;
    }

    public async ValueTask DisposeAsync()
    {
        // This handle is for a child of this process, so the signal cannot reach a process that reused the PID.
        process.Kill();
        await process.WaitForExitAsync(CancellationToken.None);
        ExitCode = process.ExitCode;
        process.Dispose();
    }

    private static bool IsDiagnosticsSetting(string name) =>
        name.StartsWith("DOTNET_EnableDiagnostics", StringComparison.OrdinalIgnoreCase)
        || name.StartsWith("DOTNET_DiagnosticPorts", StringComparison.OrdinalIgnoreCase)
        || name.StartsWith("DOTNET_DefaultDiagnosticPort", StringComparison.OrdinalIgnoreCase)
        || name.StartsWith("COMPlus_EnableDiagnostics", StringComparison.OrdinalIgnoreCase);
}
