using System.Diagnostics.Tracing;
using System.Reflection;
using System.Runtime.InteropServices;
using Microsoft.Diagnostics.NETCore.Client;
using Microsoft.Diagnostics.Tracing;
using Microsoft.Diagnostics.Tracing.Etlx;
using Microsoft.Diagnostics.Tracing.Parsers;

namespace Overclock.Fixtures;

/// <summary>Repeats the feasibility check in <c>docs/diagnostics.md</c>: a sample session on top of a counter session.</summary>
internal static class Recording
{
    private const string SampleProvider = "Microsoft-DotNETCore-SampleProfiler";
    private static readonly TimeSpan SampleTime = TimeSpan.FromSeconds(3);

    public static async Task<ReaderResult> RunAsync(int pid)
    {
        var client = new DiagnosticsClient(pid);
        var scratch = Directory.CreateTempSubdirectory("overclock-reader-");
        try
        {
            var trace = Path.Combine(scratch.FullName, "samples.nettrace");
            var counterEvents = await RecordAsync(client, trace);
            return Decode(pid, trace, counterEvents);
        }
        finally
        {
            scratch.Delete(recursive: true);
        }
    }

    private static async Task<int> RecordAsync(DiagnosticsClient client, string trace)
    {
        var counterEvents = 0;
        var firstCounter = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);

        using var counters = await client.StartEventPipeSessionAsync(
            [
                new EventPipeProvider("System.Runtime", EventLevel.Informational, (long)EventKeywords.None,
                    new Dictionary<string, string> { ["EventCounterIntervalSec"] = "1" }),
            ],
            requestRundown: false, circularBufferMB: 8, CancellationToken.None);
        var readCounters = Task.Run(() =>
        {
            using var source = new EventPipeEventSource(counters.EventStream);
            source.Dynamic.All += data =>
            {
                if (data.EventName == "EventCounters")
                {
                    counterEvents++;
                    firstCounter.TrySetResult();
                }
            };
            source.Process();
        });

        using (var samples = await client.StartEventPipeSessionAsync(
            [
                new EventPipeProvider(SampleProvider, EventLevel.Informational),
                new EventPipeProvider("Microsoft-Windows-DotNETRuntime", EventLevel.Informational,
                    (long)ClrTraceEventParser.Keywords.Default),
            ],
            requestRundown: true, circularBufferMB: 32, CancellationToken.None))
        {
            await using var file = File.Create(trace);
            var copy = samples.EventStream.CopyToAsync(file);

            // The counter event is the signal that both sessions overlap. The stream ends early if the target exits.
            if (await Task.WhenAny(firstCounter.Task, readCounters) == readCounters)
            {
                await readCounters;
                throw new EndOfStreamException("The counter stream ended before the first counter event.");
            }

            // This delay is the length of the measurement.
            await Task.Delay(SampleTime);
            await samples.StopAsync(CancellationToken.None);
            await copy;
        }

        await counters.StopAsync(CancellationToken.None);
        await readCounters;
        return counterEvents;
    }

    private static ReaderResult Decode(int pid, string trace, int counterEvents)
    {
        var etlx = TraceLog.CreateFromEventPipeDataFile(trace);
        using var log = new TraceLog(etlx);

        int samples = 0, withStacks = 0, hot = 0, sleep = 0;
        foreach (var data in log.Events.Where(data => data.ProviderName == SampleProvider))
        {
            samples++;
            var methods = Methods(data.CallStack()).ToHashSet();
            withStacks += methods.Count > 0 ? 1 : 0;
            hot += methods.Contains(BusyWork.HotMethod) ? 1 : 0;
            sleep += methods.Contains(BusyWork.SleepMethod) ? 1 : 0;
        }

        return new ReaderResult(
            pid,
            RuntimeInformation.FrameworkDescription,
            PackageVersion(typeof(DiagnosticsClient)),
            PackageVersion(typeof(TraceLog)),
            counterEvents,
            samples,
            withStacks,
            hot,
            sleep,
            log.EventsLost);
    }

    /// <summary>Returns the method names from the leaf to the root, without the parameter lists.</summary>
    private static IEnumerable<string> Methods(TraceCallStack? stack)
    {
        for (var frame = stack; frame is not null; frame = frame.Caller)
        {
            yield return frame.CodeAddress.FullMethodName.Split('(')[0];
        }
    }

    private static string PackageVersion(Type type) =>
        type.Assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()!.InformationalVersion;
}
