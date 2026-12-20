using System.Collections.Frozen;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Overclock.Collector.Protocol;

// A converter writes through `Create`, because `default` is a value that no constructor checked.

internal sealed class TextConverter<T> : JsonConverter<T>
    where T : struct, IText<T>
{
    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        => TryRead(ref reader) ?? throw new JsonException($"The value is not a valid {typeof(T).Name}.");

    public static T? TryRead(ref Utf8JsonReader reader)
        => JsonText.TryRead(ref reader) is { } text && Text.IsValid<T>(text) ? T.Create(text) : null;

    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options)
        => writer.WriteStringValue(T.Create(value.Value).Value);
}

internal sealed class IntegerConverter<T> : JsonConverter<T>
    where T : struct, IInteger<T>
{
    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        => TryRead(ref reader)
            ?? throw new JsonException($"{typeof(T).Name} must be an integer from {T.Min} to {T.Max}.");

    // `TryGetInt64` refuses a fraction and an exponent, but it accepts "-0".
    public static T? TryRead(ref Utf8JsonReader reader)
        => reader.TokenType == JsonTokenType.Number
            && reader.TryGetInt64(out var value)
            && (value != 0 || !double.IsNegative(reader.GetDouble()))
            && Integer.IsValid<T>(value)
                ? T.Create(value)
                : null;

    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options)
        => writer.WriteNumberValue(T.Create(value.Value).Value);
}

internal sealed class TimeConverter<T> : JsonConverter<T>
    where T : struct, ITime<T>
{
    // `TryParse` accepts "01" and "-0". Only the canonical text survives a second conversion without a change.
    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        => JsonText.TryRead(ref reader) is { } text
            && long.TryParse(text, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out var value)
            && Format(value) == text
            && value >= T.Min
                ? T.Create(value)
                : throw new JsonException($"{typeof(T).Name} must be a canonical decimal string in range.");

    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options)
        => writer.WriteStringValue(Format(value.Value));

    private static string Format(long value) => value.ToString(CultureInfo.InvariantCulture);
}

internal sealed class FiniteValueConverter : JsonConverter<FiniteValue>
{
    public override FiniteValue Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        => reader.TokenType == JsonTokenType.Number && reader.TryGetDouble(out var value) && double.IsFinite(value)
            ? new FiniteValue(value)
            : throw new JsonException("A measured value must be a finite number.");

    public override void Write(Utf8JsonWriter writer, FiniteValue value, JsonSerializerOptions options)
        => writer.WriteNumberValue(value.Value);
}

/// <summary>
/// Reads the exact name in snake case. The converter of the framework also accepts numbers and other letter cases.
/// </summary>
internal sealed class EnumConverter<T> : JsonConverter<T>
    where T : struct, Enum
{
    private static readonly FrozenDictionary<string, T> Values = Enum.GetValues<T>().ToFrozenDictionary(Name);

    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        => JsonText.TryRead(ref reader) is { } name && Values.TryGetValue(name, out var value)
            ? value
            : throw new JsonException($"The value is not a known {typeof(T).Name}.");

    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options)
        => writer.WriteStringValue(
            Enum.IsDefined(value) ? Name(value) : throw new ArgumentOutOfRangeException(nameof(value), value, null));

    private static string Name(T value) => JsonNamingPolicy.SnakeCaseLower.ConvertName(value.ToString());
}

internal static class JsonText
{
    /// <summary>Returns null for a different JSON type and for a string with an unpaired surrogate.</summary>
    public static string? TryRead(ref Utf8JsonReader reader)
    {
        if (reader.TokenType is not (JsonTokenType.String or JsonTokenType.PropertyName))
        {
            return null;
        }

        try
        {
            return reader.GetString();
        }
        catch (InvalidOperationException)
        {
            return null;
        }
    }
}
