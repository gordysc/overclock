using System.Collections.Immutable;
using System.Text.Json.Serialization;

namespace Overclock.Collector.Protocol;

// To add a message, add a record and one `JsonDerivedType` line on `Command` or `Event`.
//
// The decoder refuses an absent or null constructor parameter, unless the parameter has a default value. Three
// cases are different in System.Text.Json:
// - A record struct needs `[method: JsonConstructor]`, or an absent field silently gets its default value.
// - A list accepts null in place of a class. An element type must therefore be a struct.
// - A property of a union type needs `UnionConverter`.

/// <summary>The name and the version of the schema between the engine and a worker.</summary>
public static class WorkerSchema
{
    public const string Name = "worker";

    public static ProtocolVersion Version { get; } = new(1, 0);
}

/// <summary>The content of an envelope.</summary>
public abstract record Message
{
    /// <summary>Returns the target generation, or null when the message is not about a bound target.</summary>
    public abstract TargetGeneration? GetGeneration();

    /// <summary>Returns the rule between the fields that the message breaks, or null.</summary>
    internal virtual string? FindBrokenRule() => null;
}

/// <summary>The outer object of a message.</summary>
public abstract record Envelope
{
    public string Schema => WorkerSchema.Name;

    public uint Major => WorkerSchema.Version.Major;

    internal abstract Message Message { get; }
}

/// <summary>A message from the engine to a worker. The events that answer it repeat the request ID.</summary>
public sealed record CommandEnvelope(
    RequestId RequestId,
    Sequence Sequence,
    TimeoutMillis TimeoutMs,
    [property: JsonConverter(typeof(UnionConverter<Command>))] Command Command) : Envelope
{
    internal override Message Message => Command;
}

/// <summary>A message from a worker to the engine. The request ID names the command that it answers, if any.</summary>
public sealed record EventEnvelope(
    Sequence Sequence,
    [property: JsonConverter(typeof(UnionConverter<Event>))] Event Event,
    RequestId? RequestId = null) : Envelope
{
    internal override Message Message => Event;
}

/// <summary>What the engine can ask.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "type")]
[JsonDerivedType(typeof(HelloCommand), "hello")]
[JsonDerivedType(typeof(Enumerate), "enumerate")]
[JsonDerivedType(typeof(Bind), "bind")]
[JsonDerivedType(typeof(Stop), "stop")]
[JsonDerivedType(typeof(Shutdown), "shutdown")]
public abstract record Command : Message;

/// <summary>What a worker can report.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "type")]
[JsonDerivedType(typeof(HelloEvent), "hello")]
[JsonDerivedType(typeof(Enumerated), "enumerated")]
[JsonDerivedType(typeof(Bound), "bound")]
[JsonDerivedType(typeof(Counters), "counters")]
[JsonDerivedType(typeof(Progress), "progress")]
[JsonDerivedType(typeof(Dictionary), "dictionary")]
[JsonDerivedType(typeof(SampleBlock), "sample_block")]
[JsonDerivedType(typeof(Gap), "gap")]
[JsonDerivedType(typeof(Finished), "finished")]
[JsonDerivedType(typeof(Fault), "fault")]
public abstract record Event : Message;

/// <summary>Opens the connection with the capabilities of the engine. It is the first command.</summary>
public sealed record HelloCommand(ProtocolVersion Version, ImmutableSortedSet<Feature> Features) : Command
{
    public override TargetGeneration? GetGeneration() => null;
}

/// <summary>
/// Asks for the .NET processes that the engine can select. With a PID, the worker examines only that process.
/// </summary>
public sealed record Enumerate(ProcessId? Pid = null) : Command
{
    public override TargetGeneration? GetGeneration() => null;
}

/// <summary>
/// Attaches the worker to one process. The worker refuses a different process with the same PID. The cookie is null
/// when the engine does not know the runtime instance.
/// </summary>
public sealed record Bind(
    TargetId TargetId,
    TargetGeneration Generation,
    ProcessIdentity Process,
    RuntimeCookie? RuntimeCookie = null) : Command
{
    public override TargetGeneration? GetGeneration() => Generation;
}

/// <summary>
/// Names one process on one machine. A later process with the same PID has a different start or boot.
/// </summary>
public sealed record ProcessIdentity(BootId BootId, ProcessId Pid, StartId StartId);

/// <summary>Stops one session. A session that already stopped is not an error.</summary>
public sealed record Stop(
    TargetGeneration Generation,
    [property: JsonConverter(typeof(UnionConverter<Session>))] Session Session) : Command
{
    public override TargetGeneration? GetGeneration() => Generation;
}

/// <summary>Closes all sessions and then the worker. The application continues.</summary>
public sealed record Shutdown : Command
{
    public override TargetGeneration? GetGeneration() => null;
}

/// <summary>A worker has at most one watch session and one capture session.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "kind")]
[JsonDerivedType(typeof(WatchSession), "watch")]
[JsonDerivedType(typeof(CaptureSession), "capture")]
public abstract record Session;

/// <summary>The live counters.</summary>
public sealed record WatchSession : Session;

/// <summary>A recording.</summary>
public sealed record CaptureSession(CaptureId CaptureId) : Session;

/// <summary>Answers the hello command with the capabilities of the worker.</summary>
public sealed record HelloEvent(ProtocolVersion Version, ImmutableSortedSet<Feature> Features) : Event
{
    public override TargetGeneration? GetGeneration() => null;
}

/// <summary>
/// One moment on two clocks. It converts the monotonic times of a session to UTC. The uncertainty is the largest
/// possible distance between the two reads.
/// </summary>
public sealed record ClockAnchor(MonotonicNanos Monotonic, UtcNanos Utc, RelativeNanos UncertaintyNs);

/// <summary>
/// Answers the enumerate command with the live processes of the same user. No process of Overclock is in the list.
/// The worker found the omitted processes too, but did not list them because of its limit.
/// </summary>
public sealed record Enumerated(IReadOnlyList<DiscoveredProcess> Processes, Count Omitted) : Event
{
    public override TargetGeneration? GetGeneration() => null;
}

/// <summary>
/// One process that the worker found. The name is for a person. The process controls it, so never use it as an
/// identity.
/// </summary>
[method: JsonConstructor]
public readonly record struct DiscoveredProcess(
    ProcessIdentity Process, string Name, [property: JsonConverter(typeof(UnionConverter<Probe>))] Probe Probe);

/// <summary>Tells whether the worker can attach to a process.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "result")]
[JsonDerivedType(typeof(ReadyProbe), "ready")]
[JsonDerivedType(typeof(UnavailableProbe), "unavailable")]
public abstract record Probe;

/// <summary>The runtime answered and the worker supports it. The cookie names the instance that answered.</summary>
public sealed record ReadyProbe(string RuntimeVersion, RuntimeCookie RuntimeCookie) : Probe;

/// <summary>
/// The worker cannot attach now. Programs use the code only. The text is for a person and has no private data from
/// the target.
/// </summary>
public sealed record UnavailableProbe(FaultCode Code, string Message) : Probe;

/// <summary>
/// The worker attached to a target. The cookie names the runtime instance. The anchor gives the clocks at that
/// moment.
/// </summary>
public sealed record Bound(
    TargetId TargetId,
    TargetGeneration Generation,
    string RuntimeVersion,
    RuntimeCookie RuntimeCookie,
    ClockAnchor Anchor) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;
}

/// <summary>The counter values of one interval. The duration is the measured one, not the requested one.</summary>
public sealed record Counters(
    TargetGeneration Generation,
    MonotonicNanos Start,
    RelativeNanos DurationNs,
    [property: JsonPropertyName("counters")] IReadOnlyList<Counter> Values) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;
}

/// <summary>One counter. The metric is the provider and the name of the counter.</summary>
[method: JsonConstructor]
public readonly record struct Counter(
    string Metric, Unit Unit, [property: JsonConverter(typeof(UnionConverter<Reading>))] Reading Reading);

/// <summary>A counter value with its validity. A missing value is never a zero.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "validity")]
[JsonDerivedType(typeof(ValidReading), "valid")]
[JsonDerivedType(typeof(ResetReading), "reset")]
[JsonDerivedType(typeof(UnavailableReading), "unavailable")]
public abstract record Reading;

/// <summary>The value is correct for the interval.</summary>
public sealed record ValidReading(FiniteValue Value) : Reading;

/// <summary>The counter started again in the interval, so a difference has no meaning.</summary>
public sealed record ResetReading : Reading;

/// <summary>The runtime did not report the counter.</summary>
public sealed record UnavailableReading : Reading;

/// <summary>The state of a capture that still runs.</summary>
public sealed record Progress(
    TargetGeneration Generation, CaptureId CaptureId, Phase Phase, RelativeNanos ElapsedNs) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;
}

/// <summary>The phases of a capture in the worker, in order.</summary>
[JsonConverter(typeof(EnumConverter<Phase>))]
public enum Phase
{
    Recording,

    /// <summary>The session stops and the runtime sends the method names.</summary>
    Draining,

    /// <summary>The worker decodes the trace.</summary>
    Indexing,
}

/// <summary>
/// Frames and stacks of one capture. The IDs in each list increase and the parent of a stack has a lower ID.
/// Chains of parents therefore always end, also across messages.
/// </summary>
public sealed record Dictionary(
    TargetGeneration Generation,
    CaptureId CaptureId,
    IReadOnlyList<Frame> Frames,
    IReadOnlyList<Stack> Stacks) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;

    internal override string? FindBrokenRule()
    {
        if (!Increases(Frames.Select(frame => frame.Id.Value)))
        {
            return "The frame IDs do not increase.";
        }

        if (!Increases(Stacks.Select(stack => stack.Id.Value)))
        {
            return "The stack IDs do not increase.";
        }

        return Stacks.Any(stack => stack.Parent is { } parent && parent.Value >= stack.Id.Value)
            ? "The parent of a stack does not have a lower ID."
            : null;
    }

    private static bool Increases(IEnumerable<long> ids)
    {
        long previous = -1;
        return ids.All(id =>
        {
            var increases = id > previous;
            previous = id;
            return increases;
        });
    }
}

/// <summary>
/// A method in a stack. A null field means that the worker could not resolve it. The module version is the GUID in
/// the metadata of the module, and the token names the method in that build.
/// </summary>
[method: JsonConstructor]
public readonly record struct Frame(
    FrameId Id, string? Method = null, string? Module = null, string? ModuleVersion = null, uint? MethodToken = null);

/// <summary>A stack: one frame and the stack of its callers. A root frame has no parent.</summary>
[method: JsonConstructor]
public readonly record struct Stack(StackId Id, FrameId Frame, StackId? Parent = null);

/// <summary>
/// A batch of samples in columns. Entry <c>n</c> of each column describes sample <c>n</c>. The offsets count from
/// the start and never decrease.
/// </summary>
public sealed record SampleBlock(
    TargetGeneration Generation,
    CaptureId CaptureId,
    MonotonicNanos Start,
    Unit WeightUnit,
    IReadOnlyList<RelativeNanos> OffsetsNs,
    IReadOnlyList<ThreadId> Threads,
    IReadOnlyList<StackId> Stacks,
    IReadOnlyList<Count> Weights) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;

    internal override string? FindBrokenRule()
    {
        var samples = OffsetsNs.Count;
        if (Threads.Count != samples || Stacks.Count != samples || Weights.Count != samples)
        {
            return "The sample columns have different lengths.";
        }

        for (var index = 1; index < samples; index++)
        {
            if (OffsetsNs[index].Value < OffsetsNs[index - 1].Value)
            {
                return "The sample offsets decrease.";
            }
        }

        return samples > 0 && OffsetsNs[^1].Value > long.MaxValue - Start.Value
            ? "A sample is later than the clock can be."
            : null;
    }
}

/// <summary>Messages that the worker dropped. It comes directly after the last dropped message.</summary>
public sealed record Gap(SequenceRange Missing, GapReason Reason) : Event
{
    public override TargetGeneration? GetGeneration() => null;

    internal override string? FindBrokenRule()
        => Missing.First.Value > Missing.Last.Value ? "The gap ends before it starts." : null;
}

[JsonConverter(typeof(EnumConverter<GapReason>))]
public enum GapReason
{
    /// <summary>The engine did not read fast enough and the bounded queue was full.</summary>
    QueueFull,
}

/// <summary>The end of a session. The loss count is null when the worker does not know the number.</summary>
public sealed record Finished(
    TargetGeneration Generation,
    [property: JsonConverter(typeof(UnionConverter<Session>))] Session Session,
    Outcome Outcome,
    ClockAnchor Start,
    ClockAnchor End,
    Count? EventsLost = null) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;

    internal override string? FindBrokenRule()
        => Start.Monotonic.Value > End.Monotonic.Value ? "The session ends before it starts." : null;
}

/// <summary>The completeness of the data of a session.</summary>
[JsonConverter(typeof(EnumConverter<Outcome>))]
public enum Outcome
{
    Complete,
    Partial,
}

/// <summary>
/// A failure. It ends no session by itself. Programs use the code only. The text is for a person and has no
/// private data from the target. The generation is null when the fault is not about a bound target.
/// </summary>
public sealed record Fault(FaultCode Code, string Message, TargetGeneration? Generation = null) : Event
{
    public override TargetGeneration? GetGeneration() => Generation;
}
