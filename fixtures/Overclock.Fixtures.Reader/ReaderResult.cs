namespace Overclock.Fixtures;

/// <summary>What the reader saw. It writes one line of JSON on standard output.</summary>
/// <param name="HotSamples">The samples with <see cref="BusyWork.HotPath"/> on the stack.</param>
/// <param name="SleepSamples">The samples with <see cref="BusyWork.SleepPhase"/> on the stack.</param>
public sealed record ReaderResult(
    int Pid,
    string Runtime,
    string DiagnosticsClient,
    string TraceEvent,
    int CounterEvents,
    int Samples,
    int SamplesWithStacks,
    int HotSamples,
    int SleepSamples,
    int EventsLost);

public static class ReaderExitCode
{
    public const int Failed = 1;
    public const int Refused = 2;
    public const int DiagnosticsUnavailable = 3;
}
