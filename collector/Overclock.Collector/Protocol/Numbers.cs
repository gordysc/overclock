using System.Text.Json.Serialization;

namespace Overclock.Collector.Protocol;

/// <summary>An integer that JSON carries as a number, with a range that construction and decode both check.</summary>
public interface IInteger<TSelf>
    where TSelf : struct, IInteger<TSelf>
{
    static virtual long Min => 0;

    static virtual long Max => Integer.MaxJson;

    long Value { get; }

    static abstract TSelf Create(long value);
}

public static class Integer
{
    /// <summary>2^53 − 1. A 64-bit float, which is the number type of JavaScript, is exact up to this value.</summary>
    public const long MaxJson = (1L << 53) - 1;

    internal static bool IsValid<T>(long value)
        where T : struct, IInteger<T>
        => value >= T.Min && value <= T.Max;

    internal static long Check<T>(long value)
        where T : struct, IInteger<T>
        => IsValid<T>(value)
            ? value
            : throw new ArgumentOutOfRangeException(
                nameof(value), value, $"{typeof(T).Name} must be from {T.Min} to {T.Max}.");
}

/// <summary>The position of a message in one direction of a connection. The first message has 1.</summary>
[JsonConverter(typeof(IntegerConverter<Sequence>))]
public readonly record struct Sequence(long Value) : IInteger<Sequence>
{
    public static long Min => 1;

    public long Value { get; } = Integer.Check<Sequence>(Value);

    public static Sequence Create(long value) => new(value);
}

/// <summary>Counts the processes that one target had. A restart starts a new generation.</summary>
[JsonConverter(typeof(IntegerConverter<TargetGeneration>))]
public readonly record struct TargetGeneration(long Value) : IInteger<TargetGeneration>
{
    public static long Min => 1;

    public long Value { get; } = Integer.Check<TargetGeneration>(Value);

    public static TargetGeneration Create(long value) => new(value);

    /// <summary>
    /// Tells whether a receiver that is bound to this generation accepts a message for <paramref name="received"/>.
    /// Null means that the message is not about a target, so every receiver accepts it.
    /// </summary>
    public bool Accepts(TargetGeneration? received) => received is null || received == this;
}

/// <summary>The time to answer, from the moment that the receiver has the frame. The maximum is ten minutes.</summary>
[JsonConverter(typeof(IntegerConverter<TimeoutMillis>))]
public readonly record struct TimeoutMillis(long Value) : IInteger<TimeoutMillis>
{
    public static long Min => 1;

    public static long Max => 600_000;

    public long Value { get; } = Integer.Check<TimeoutMillis>(Value);

    public static TimeoutMillis Create(long value) => new(value);
}

/// <summary>A duration or an offset in nanoseconds.</summary>
[JsonConverter(typeof(IntegerConverter<RelativeNanos>))]
public readonly record struct RelativeNanos(long Value) : IInteger<RelativeNanos>
{
    public long Value { get; } = Integer.Check<RelativeNanos>(Value);

    public static RelativeNanos Create(long value) => new(value);
}

/// <summary>A number of things, or the weight of a sample.</summary>
[JsonConverter(typeof(IntegerConverter<Count>))]
public readonly record struct Count(long Value) : IInteger<Count>
{
    public long Value { get; } = Integer.Check<Count>(Value);

    public static Count Create(long value) => new(value);
}

/// <summary>Names a frame in the dictionary of one capture.</summary>
[JsonConverter(typeof(IntegerConverter<FrameId>))]
public readonly record struct FrameId(long Value) : IInteger<FrameId>
{
    public long Value { get; } = Integer.Check<FrameId>(Value);

    public static FrameId Create(long value) => new(value);
}

/// <summary>Names a stack in the dictionary of one capture.</summary>
[JsonConverter(typeof(IntegerConverter<StackId>))]
public readonly record struct StackId(long Value) : IInteger<StackId>
{
    public long Value { get; } = Integer.Check<StackId>(Value);

    public static StackId Create(long value) => new(value);
}

/// <summary>The operating system ID of a thread. The system can use it again after the thread ends.</summary>
[JsonConverter(typeof(IntegerConverter<ThreadId>))]
public readonly record struct ThreadId(long Value) : IInteger<ThreadId>
{
    public long Value { get; } = Integer.Check<ThreadId>(Value);

    public static ThreadId Create(long value) => new(value);
}

/// <summary>
/// The operating system ID of a process. The system can use it again after the process ends, so only a
/// <see cref="ProcessIdentity"/> names one process.
/// </summary>
[JsonConverter(typeof(IntegerConverter<ProcessId>))]
public readonly record struct ProcessId(long Value) : IInteger<ProcessId>
{
    public static long Min => 1;

    public static long Max => int.MaxValue;

    public long Value { get; } = Integer.Check<ProcessId>(Value);

    public static ProcessId Create(long value) => new(value);
}

/// <summary>An absolute time that JSON carries as a decimal string of nanoseconds.</summary>
public interface ITime<TSelf>
    where TSelf : struct, ITime<TSelf>
{
    static virtual long Min => long.MinValue;

    long Value { get; }

    static abstract TSelf Create(long value);
}

/// <summary>Nanoseconds since the Unix epoch. Use it to align sources, never to measure a duration.</summary>
[JsonConverter(typeof(TimeConverter<UtcNanos>))]
public readonly record struct UtcNanos(long Value) : ITime<UtcNanos>
{
    public static UtcNanos Create(long value) => new(value);
}

/// <summary>Nanoseconds on the monotonic clock of one machine since its boot. It is never negative.</summary>
[JsonConverter(typeof(TimeConverter<MonotonicNanos>))]
public readonly record struct MonotonicNanos(long Value) : ITime<MonotonicNanos>
{
    public static long Min => 0;

    public long Value { get; } = Value >= Min
        ? Value
        : throw new ArgumentOutOfRangeException(nameof(Value), Value, "A monotonic time is never negative.");

    public static MonotonicNanos Create(long value) => new(value);
}

/// <summary>A measured value. It is never infinite and never NaN, because JSON has neither.</summary>
[JsonConverter(typeof(FiniteValueConverter))]
public readonly record struct FiniteValue(double Value)
{
    public double Value { get; } = double.IsFinite(Value)
        ? Value
        : throw new ArgumentOutOfRangeException(nameof(Value), Value, "A measured value must be finite.");
}

/// <summary>The unit of a measured value or of a sample weight.</summary>
[JsonConverter(typeof(EnumConverter<Unit>))]
public enum Unit
{
    Count,
    CountPerSecond,
    Bytes,
    BytesPerSecond,

    /// <summary>Processor cores. The value 1.0 is one full core over the interval.</summary>
    Cores,
    Percent,
    Milliseconds,
    Nanoseconds,
}
