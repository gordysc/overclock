using Overclock.Collector.Protocol;

namespace Overclock.Collector.Targets;

/// <summary>
/// Why the worker cannot use a process, and what to check next. The text is fixed, so it can never carry a path, an
/// argument or an environment value of the target. The contract permits 300 ASCII characters.
/// </summary>
internal sealed record Refusal(FaultCode Code, string Message)
{
    public static readonly Refusal Exited = new(
        FaultCode.TargetExited, "No process with this PID is visible. It ended, or it runs in a different PID namespace.");

    public static readonly Refusal Replaced = new(
        FaultCode.TargetExited, "The selected process ended or replaced its program. List the processes again.");

    public static readonly Refusal OwnProcess = new(
        FaultCode.TargetExcluded, "This process belongs to Overclock. Select a process of your application.");

    public static readonly Refusal OtherUser = new(
        FaultCode.AccessDenied,
        "The process does not run only as the user of Overclock. Start the application and Overclock as the same user.");

    public static readonly Refusal ProcessHidden = new(
        FaultCode.AccessDenied,
        "The operating system refused access to the process. Check that it runs as the same user and without extra privileges.");

    public static readonly Refusal EndpointDenied = new(
        FaultCode.AccessDenied,
        "The operating system refused access to the diagnostics endpoint. Check the permissions of the temporary directory of the process.");

    public static readonly Refusal ListDenied = new(
        FaultCode.AccessDenied,
        "Overclock cannot read its own temporary directory. Check TMPDIR of Overclock and the permissions of that directory.");

    public static readonly Refusal InContainer = new(
        FaultCode.DiagnosticsDisabledOrUnavailable,
        "The process runs in a container with its own PID namespace. Overclock can only attach to processes outside a container.");

    public static readonly Refusal BadDirectory = new(
        FaultCode.DiagnosticsDisabledOrUnavailable,
        "The temporary directory of the process cannot hold a diagnostics endpoint. Start the process with TMPDIR set to a short absolute path.");

    public static readonly Refusal NoEndpoint = new(
        FaultCode.DiagnosticsDisabledOrUnavailable,
        "The process has no diagnostics endpoint. Check that it is a .NET process, that DOTNET_EnableDiagnostics is not 0, and that Overclock sees the same temporary directory.");

    public static readonly Refusal ForeignEndpoint = new(
        FaultCode.DiagnosticsDisabledOrUnavailable,
        "The diagnostics endpoint belongs to another process. Check who can write to the shared temporary directory, then restart the application.");

    public static readonly Refusal BadReply = new(
        FaultCode.DiagnosticsDisabledOrUnavailable,
        "The diagnostics endpoint did not give a valid answer. Try again, then restart the application.");

    public static readonly Refusal Unsupported = new(
        FaultCode.RuntimeUnsupported, "Overclock supports .NET 11 only. Run the application on .NET 11.");

    public static readonly Refusal Silent = new(
        FaultCode.TimedOut,
        "The runtime did not answer in time. Check that the process is not suspended or stopped in a debugger, then try again.");
}

/// <summary>Ends the work on one process.</summary>
internal sealed class RefusedException(Refusal refusal) : Exception(refusal.Message)
{
    public Refusal Refusal { get; } = refusal;
}
