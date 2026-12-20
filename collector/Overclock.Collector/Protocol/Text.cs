using System.Buffers;
using System.Text.Json.Serialization;

namespace Overclock.Collector.Protocol;

/// <summary>A string with 1 to 64 characters from a fixed set.</summary>
public interface IText<TSelf>
    where TSelf : struct, IText<TSelf>
{
    static abstract SearchValues<char> Allowed { get; }

    string Value { get; }

    static abstract TSelf Create(string value);
}

internal static class Text
{
    private const string LowercaseAndDigits = "abcdefghijklmnopqrstuvwxyz0123456789_";

    public static readonly SearchValues<char> IdCharacters =
        SearchValues.Create(LowercaseAndDigits + "ABCDEFGHIJKLMNOPQRSTUVWXYZ-");

    public static readonly SearchValues<char> NameCharacters = SearchValues.Create(LowercaseAndDigits);

    public static bool IsValid<T>(string? value)
        where T : struct, IText<T>
        => value is { Length: >= 1 and <= 64 } && !value.AsSpan().ContainsAnyExcept(T.Allowed);

    public static string Check<T>(string value)
        where T : struct, IText<T>
        => IsValid<T>(value)
            ? value
            : throw new ArgumentException($"{typeof(T).Name} must have 1 to 64 permitted characters.", nameof(value));
}

/// <summary>Names a request. The sender selects it and the reply repeats it.</summary>
[JsonConverter(typeof(TextConverter<RequestId>))]
public readonly record struct RequestId(string Value) : IText<RequestId>
{
    public static SearchValues<char> Allowed => Text.IdCharacters;

    public string Value { get; } = Text.Check<RequestId>(Value);

    public static RequestId Create(string value) => new(value);
}

/// <summary>Names a process that the engine selected. It is never a process ID.</summary>
[JsonConverter(typeof(TextConverter<TargetId>))]
public readonly record struct TargetId(string Value) : IText<TargetId>
{
    public static SearchValues<char> Allowed => Text.IdCharacters;

    public string Value { get; } = Text.Check<TargetId>(Value);

    public static TargetId Create(string value) => new(value);
}

/// <summary>Names a capture.</summary>
[JsonConverter(typeof(TextConverter<CaptureId>))]
public readonly record struct CaptureId(string Value) : IText<CaptureId>
{
    public static SearchValues<char> Allowed => Text.IdCharacters;

    public string Value { get; } = Text.Check<CaptureId>(Value);

    public static CaptureId Create(string value) => new(value);
}

/// <summary>Names one boot of the operating system. Process IDs and start IDs repeat after a boot.</summary>
[JsonConverter(typeof(TextConverter<BootId>))]
public readonly record struct BootId(string Value) : IText<BootId>
{
    public static SearchValues<char> Allowed => Text.IdCharacters;

    public string Value { get; } = Text.Check<BootId>(Value);

    public static BootId Create(string value) => new(value);
}

/// <summary>The start of a process, in a form that the operating system defines. Only compare it.</summary>
[JsonConverter(typeof(TextConverter<StartId>))]
public readonly record struct StartId(string Value) : IText<StartId>
{
    public static SearchValues<char> Allowed => Text.IdCharacters;

    public string Value { get; } = Text.Check<StartId>(Value);

    public static StartId Create(string value) => new(value);
}

/// <summary>Names one runtime instance. It changes when a process replaces its program but keeps its ID.</summary>
[JsonConverter(typeof(TextConverter<RuntimeCookie>))]
public readonly record struct RuntimeCookie(string Value) : IText<RuntimeCookie>
{
    public static SearchValues<char> Allowed => Text.IdCharacters;

    public string Value { get; } = Text.Check<RuntimeCookie>(Value);

    public static RuntimeCookie Create(string value) => new(value);
}

/// <summary>Names an optional part of the schema that both peers must support.</summary>
[JsonConverter(typeof(TextConverter<Feature>))]
public readonly record struct Feature(string Value) : IText<Feature>, IComparable<Feature>
{
    public static SearchValues<char> Allowed => Text.NameCharacters;

    public string Value { get; } = Text.Check<Feature>(Value);

    public static Feature Create(string value) => new(value);

    public int CompareTo(Feature other) => string.CompareOrdinal(Value, other.Value);
}
