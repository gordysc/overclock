using System.Runtime.InteropServices;
using System.Text.Json;

namespace Overclock.Fixtures;

/// <summary>The first line on standard output. Both phases ran at least once before the fixture writes it.</summary>
/// <param name="Build">The module version ID, which identifies the exact build of the fixture.</param>
/// <param name="Instance">A random ID for this process. It tells a restarted fixture from an earlier one.</param>
public sealed record ReadySignal(
    string Fixture,
    Guid Build,
    Guid Instance,
    int Pid,
    string Runtime,
    string RuntimeIdentifier,
    string HotMethod,
    string SleepMethod)
{
    public static ReadySignal Create() => new(
        "overclock-workload",
        typeof(ReadySignal).Module.ModuleVersionId,
        Guid.NewGuid(),
        Environment.ProcessId,
        RuntimeInformation.FrameworkDescription,
        RuntimeInformation.RuntimeIdentifier,
        BusyWork.HotMethod,
        BusyWork.SleepMethod);
}

/// <summary>The last line on standard output after a clean stop.</summary>
public sealed record StoppedSignal(Guid Instance, long Cycles);

/// <summary>Reads and writes one JSON object per line.</summary>
public static class JsonLine
{
    public static string Write<T>(T value) => JsonSerializer.Serialize(value, JsonSerializerOptions.Web);

    public static T Read<T>(string line) => JsonSerializer.Deserialize<T>(line, JsonSerializerOptions.Web)!;
}
