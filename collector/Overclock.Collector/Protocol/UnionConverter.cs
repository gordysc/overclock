using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;

namespace Overclock.Collector.Protocol;

/// <summary>
/// Reads a union from its <see cref="JsonDerivedTypeAttribute"/> list. Put it on each property of a union type.
/// </summary>
/// <remarks>
/// The reader of the framework refuses each unknown field that starts with "$", but the contract ignores it. For an
/// absent discriminator the framework throws <see cref="NotSupportedException"/>, as for a defect in the program.
/// </remarks>
internal sealed class UnionConverter<T> : JsonConverter<T>
    where T : class
{
    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
    {
        var element = JsonElement.ParseValue(ref reader);
        var union = options.GetTypeInfo(typeof(T));
        var name = union.ReadDiscriminator(element) ?? throw new JsonException($"The {typeof(T).Name} has no type.");
        var derived = union.FindType(name) ?? throw new JsonException($"The {typeof(T).Name} has an unknown type.");
        return (T)element.Deserialize(options.GetTypeInfo(derived))!;
    }

    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options)
        => JsonSerializer.Serialize(writer, value, options.GetTypeInfo(typeof(T)));
}

internal static class UnionType
{
    /// <summary>Returns the discriminator of a union value, or null when it is not a string.</summary>
    public static string? ReadDiscriminator(this JsonTypeInfo union, JsonElement value)
        => value.ValueKind == JsonValueKind.Object
            && value.TryGetProperty(union.PolymorphismOptions!.TypeDiscriminatorPropertyName, out var name)
            && name.ValueKind == JsonValueKind.String
                ? name.GetString()
                : null;

    public static Type? FindType(this JsonTypeInfo union, string name)
        => union.PolymorphismOptions!.DerivedTypes
            .FirstOrDefault(type => name.Equals(type.TypeDiscriminator)).DerivedType;
}
