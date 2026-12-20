using System.Buffers.Binary;

namespace Overclock.Collector.Protocol;

/// <summary>The reason that a frame cannot cross the stream.</summary>
public enum FrameError
{
    Empty,
    TooLarge,
    Truncated,
}

/// <summary>The start of the next frame is unknown, so the caller must close the stream.</summary>
public sealed class FrameException(FrameError error, string message) : IOException(message)
{
    public FrameError Error { get; } = error;
}

/// <summary>
/// Frames on a byte stream: a 32-bit little-endian length and then that number of payload bytes.
/// </summary>
/// <remarks>
/// A canceled call can leave a part of a frame on the stream. The caller must then close the stream.
/// </remarks>
public static class Frames
{
    /// <summary>The largest payload. The length prefix is not part of this limit.</summary>
    public const int MaxPayloadBytes = 1_048_576;

    private const int HeaderBytes = sizeof(uint);

    /// <summary>Reads the next payload, or returns null when the stream ends between two frames.</summary>
    /// <exception cref="FrameException">The length is not valid, or the stream ends inside a frame.</exception>
    public static async Task<byte[]?> ReadAsync(Stream stream, CancellationToken cancellationToken)
    {
        var header = new byte[HeaderBytes];
        var count = await stream.ReadAtLeastAsync(header, HeaderBytes, throwOnEndOfStream: false, cancellationToken);
        if (count == 0)
        {
            return null;
        }

        CheckComplete(count, HeaderBytes);
        var length = BinaryPrimitives.ReadUInt32LittleEndian(header);
        CheckLength(length);

        var payload = new byte[length];
        count = await stream.ReadAtLeastAsync(payload, payload.Length, throwOnEndOfStream: false, cancellationToken);
        CheckComplete(count, payload.Length);
        return payload;
    }

    /// <summary>Writes one frame and flushes the stream.</summary>
    /// <exception cref="FrameException">The payload is empty or too large. The stream has no new byte.</exception>
    public static async Task WriteAsync(
        Stream stream, ReadOnlyMemory<byte> payload, CancellationToken cancellationToken)
    {
        CheckLength((uint)payload.Length);
        var header = new byte[HeaderBytes];
        BinaryPrimitives.WriteUInt32LittleEndian(header, (uint)payload.Length);
        await stream.WriteAsync(header, cancellationToken);
        await stream.WriteAsync(payload, cancellationToken);
        await stream.FlushAsync(cancellationToken);
    }

    private static void CheckLength(uint length)
    {
        if (length == 0)
        {
            throw new FrameException(FrameError.Empty, "The frame payload is empty.");
        }

        if (length > MaxPayloadBytes)
        {
            throw new FrameException(
                FrameError.TooLarge, $"The frame payload has {length} bytes and the limit is {MaxPayloadBytes}.");
        }
    }

    private static void CheckComplete(int count, int expected)
    {
        if (count < expected)
        {
            throw new FrameException(FrameError.Truncated, "The stream ended inside a frame.");
        }
    }
}
