using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;
using System.Text.Unicode;

namespace Overclock.Collector.Protocol;

/// <summary>The decode steps that can fail, in order. The names in <c>contracts/</c> are the same.</summary>
public enum MessageError
{
    MalformedJson,
    InvalidHeader,
    WrongSchema,
    UnsupportedMajor,
    UnknownType,
    InvalidBody,
    InvalidMessage,
}

/// <summary>A payload that does not hold a valid message. The stream stays usable.</summary>
/// <remarks>The text can repeat values from the payload. Do not log it without a check for private data.</remarks>
public sealed class MessageException(MessageError error, string message, Exception? cause = null)
    : Exception(message, cause)
{
    public MessageError Error { get; } = error;

    /// <summary>The ID of the refused request, if it is readable. Use it to answer the sender.</summary>
    public RequestId? RequestId { get; init; }

    /// <summary>
    /// The position of the refused message, if it is readable. Give it to the <see cref="SequenceTracker"/>, or the
    /// next message shows a gap.
    /// </summary>
    public Sequence? Sequence { get; init; }
}

/// <summary>Converts between a frame payload and a checked message.</summary>
public static class MessageCodec
{
    // 64 levels are the limit of the contract. The serializer has the same limit by default.
    private static readonly JsonDocumentOptions StrictDocument =
        new() { AllowDuplicateProperties = false, MaxDepth = 64 };

    /// <summary>Checks the message and converts it to a payload.</summary>
    /// <remarks>
    /// The payload can be larger than a frame. <see cref="Frames.WriteAsync"/> refuses it then, and the caller must
    /// split the message. An unpaired surrogate in a string becomes U+FFFD, because UTF-8 cannot carry it.
    /// </remarks>
    /// <exception cref="ArgumentException">The message breaks a rule of the schema.</exception>
    public static byte[] Encode(Envelope envelope)
        => envelope.Message.FindBrokenRule() is { } rule
            ? throw new ArgumentException(rule, nameof(envelope))
            : JsonSerializer.SerializeToUtf8Bytes(envelope, ProtocolJson.Strict.GetTypeInfo(envelope.GetType())!);

    /// <exception cref="MessageException">The payload does not hold a valid command.</exception>
    public static CommandEnvelope DecodeCommand(ReadOnlyMemory<byte> payload)
        => Decode(payload, ProtocolJson.Strict.CommandEnvelope, "command", ProtocolJson.Strict.Command);

    /// <exception cref="MessageException">The payload does not hold a valid event.</exception>
    public static EventEnvelope DecodeEvent(ReadOnlyMemory<byte> payload)
        => Decode(payload, ProtocolJson.Strict.EventEnvelope, "event", ProtocolJson.Strict.Event);

    private static T Decode<T>(
        ReadOnlyMemory<byte> payload, JsonTypeInfo<T> envelopeType, string messageField, JsonTypeInfo messageType)
        where T : Envelope
    {
        var header = ReadHeader(payload.Span);
        if (header.Schema != WorkerSchema.Name)
        {
            throw Refuse(MessageError.WrongSchema, $"The message has the schema '{header.Schema}'.");
        }

        if (header.Major != WorkerSchema.Version.Major)
        {
            throw Refuse(MessageError.UnsupportedMajor, $"The message has the major version {header.Major}.");
        }

        T envelope;
        try
        {
            using var document = JsonDocument.Parse(payload, StrictDocument);
            CheckValues(document.RootElement);
            if (document.RootElement.TryGetProperty(messageField, out var message)
                && messageType.ReadDiscriminator(message) is { } name
                && messageType.FindType(name) is null)
            {
                throw Refuse(MessageError.UnknownType, $"The message type '{name}' is unknown.");
            }

            envelope = document.RootElement.Deserialize(envelopeType)!;
        }
        catch (Exception error) when (error is JsonException or InvalidOperationException)
        {
            // `InvalidOperationException` is the result of an unpaired surrogate.
            throw Refuse(MessageError.InvalidBody, error.Message, error);
        }

        return envelope.Message.FindBrokenRule() is { } rule
            ? throw Refuse(MessageError.InvalidMessage, rule)
            : envelope;

        MessageException Refuse(MessageError error, string text, Exception? cause = null)
            => new(error, text, cause) { RequestId = header.RequestId, Sequence = header.Sequence };
    }

    /// <summary>Checks the grammar of the complete payload and reads the header fields.</summary>
    private static Header ReadHeader(ReadOnlySpan<byte> payload)
    {
        if (!Utf8.IsValid(payload))
        {
            throw new MessageException(MessageError.MalformedJson, "The payload is not UTF-8.");
        }

        string? schema = null;
        uint? major = null;
        RequestId? requestId = null;
        Sequence? sequence = null;
        var names = new HashSet<string>();
        var repeated = false;
        try
        {
            // The reader does not recurse, so deep nesting cannot overflow the stack.
            var reader = new Utf8JsonReader(payload, new JsonReaderOptions { MaxDepth = int.MaxValue });
            reader.Read();
            if (reader.TokenType != JsonTokenType.StartObject)
            {
                throw new JsonException("The JSON value is not an object.");
            }

            while (reader.Read())
            {
                if (reader.TokenType != JsonTokenType.PropertyName || reader.CurrentDepth != 1)
                {
                    continue;
                }

                var name = JsonText.TryRead(ref reader);
                if (name is not ("schema" or "major" or "request_id" or "sequence"))
                {
                    continue;
                }

                repeated |= !names.Add(name);
                reader.Read();
                switch (name)
                {
                    case "schema":
                        schema = JsonText.TryRead(ref reader);
                        break;
                    case "major":
                        major = reader.TokenType == JsonTokenType.Number && reader.TryGetUInt32(out var value)
                            ? value
                            : null;
                        break;
                    case "request_id":
                        requestId = TextConverter<RequestId>.TryRead(ref reader);
                        break;
                    default:
                        sequence = IntegerConverter<Sequence>.TryRead(ref reader);
                        break;
                }
            }
        }
        catch (JsonException error)
        {
            throw new MessageException(MessageError.MalformedJson, error.Message, error);
        }

        return schema is not null && major is not null && !repeated
            ? new Header(schema, major.Value, requestId, sequence)
            : throw new MessageException(
                MessageError.InvalidHeader, "A header field is absent, repeated or of the wrong type.");
    }

    /// <summary>
    /// Refuses a number that a 64-bit float cannot hold. The read of a string fails on an unpaired surrogate. The
    /// parser already read the names to find the repeated ones.
    /// </summary>
    private static void CheckValues(JsonElement value)
    {
        switch (value.ValueKind)
        {
            case JsonValueKind.Object:
                foreach (var property in value.EnumerateObject())
                {
                    CheckValues(property.Value);
                }

                break;
            case JsonValueKind.Array:
                foreach (var item in value.EnumerateArray())
                {
                    CheckValues(item);
                }

                break;
            case JsonValueKind.String:
                _ = value.GetString();
                break;
            case JsonValueKind.Number when !double.IsFinite(value.GetDouble()):
                throw new JsonException("A number is out of range.");
        }
    }

    private readonly record struct Header(string Schema, uint Major, RequestId? RequestId, Sequence? Sequence);
}

[JsonSourceGenerationOptions(GenerationMode = JsonSourceGenerationMode.Metadata)]
[JsonSerializable(typeof(CommandEnvelope))]
[JsonSerializable(typeof(EventEnvelope))]
[JsonSerializable(typeof(Command))]
[JsonSerializable(typeof(Event))]
[JsonSerializable(typeof(Session))]
[JsonSerializable(typeof(Reading))]
[JsonSerializable(typeof(Probe))]
internal sealed partial class ProtocolJson : JsonSerializerContext
{
    public static ProtocolJson Strict { get; } = new(new JsonSerializerOptions
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        RespectNullableAnnotations = true,
        RespectRequiredConstructorParameters = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,

        // The default encoder uses six bytes for each character that HTML or another alphabet needs.
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    });
}
