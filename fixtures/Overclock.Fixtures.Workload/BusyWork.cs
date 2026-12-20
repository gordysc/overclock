using System.Diagnostics;
using System.Runtime.CompilerServices;

namespace Overclock.Fixtures;

/// <summary>The two phases of the workload. A profile of the fixture must contain both methods.</summary>
public static class BusyWork
{
    public const string HotMethod = $"{nameof(Overclock)}.{nameof(Fixtures)}.{nameof(BusyWork)}.{nameof(HotPath)}";
    public const string SleepMethod = $"{nameof(Overclock)}.{nameof(Fixtures)}.{nameof(BusyWork)}.{nameof(SleepPhase)}";

    private static readonly TimeSpan Phase = TimeSpan.FromMilliseconds(50);
    private static uint sink = 1;

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static void HotPath()
    {
        var start = Stopwatch.GetTimestamp();
        var value = sink;
        while (Stopwatch.GetElapsedTime(start) < Phase)
        {
            for (var i = 0; i < 10_000; i++)
            {
                value = value * 1_664_525 + 1_013_904_223;
            }
        }

        // The store keeps the loop from removal as dead code.
        sink = value;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static void SleepPhase() => Thread.Sleep(Phase);
}
