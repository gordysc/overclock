using System.Text.Json;
using Overclock.Collector.Protocol;
using Xunit;

namespace Overclock.Collector.Tests;

public sealed class FrameTests
{
    private static readonly JsonSerializerOptions VectorOptions =
        new(JsonSerializerDefaults.Web) { RespectRequiredConstructorParameters = true };

    private static CancellationToken Token => TestContext.Current.CancellationToken;

    [Fact]
    public async Task VectorsHaveTheExpectedResult()
    {
        var vectors = JsonSerializer.Deserialize<Vector[]>(Contracts.Read("frames/vectors.json"), VectorOptions)!;
        Assert.NotEmpty(vectors);

        foreach (var vector in vectors)
        {
            var bytes = vector.Stream.SelectMany(run => run.Expand()).ToArray();
            var frames = vector.Frames.Select(run => run.Expand()).ToArray();

            // One read returns all bytes, or one read returns one byte.
            foreach (var chunk in bytes.Length < 1024 ? new[] { int.MaxValue, 1 } : [int.MaxValue])
            {
                using var stream = new ChunkStream(bytes, chunk);
                var (payloads, end) = await ReadAllAsync(stream);

                var name = $"{vector.Name}, {chunk} bytes for each read";
                Assert.True(vector.End == end, $"{name}: {end}");
                Assert.True(vector.Unread == stream.Length - stream.Position, $"{name}: {stream.Position}");
                Assert.True(frames.Length == payloads.Count, $"{name}: {payloads.Count} frames");
                Assert.All(frames.Zip(payloads), pair => Assert.True(pair.First.SequenceEqual(pair.Second), name));
            }

            if (vector.End == "clean")
            {
                using var written = new MemoryStream();
                foreach (var frame in frames)
                {
                    await Frames.WriteAsync(written, frame, Token);
                }

                Assert.True(bytes.SequenceEqual(written.ToArray()), vector.Name);
            }
        }
    }

    [Fact]
    public async Task EveryCutInsideAFrameIsTruncated()
    {
        using var stream = new MemoryStream();
        await Frames.WriteAsync(stream, "{\"a\":1}"u8.ToArray(), Token);
        var frame = stream.ToArray();

        for (var length = 0; length < frame.Length; length++)
        {
            foreach (var chunk in new[] { int.MaxValue, 1 })
            {
                using var cut = new ChunkStream(frame[..length], chunk);
                var (payloads, end) = await ReadAllAsync(cut);
                Assert.Empty(payloads);
                Assert.True((length == 0 ? "clean" : "truncated") == end, $"{length} bytes: {end}");
            }
        }
    }

    [Theory]
    [InlineData(0, FrameError.Empty)]
    [InlineData(1_048_577, FrameError.TooLarge)]
    public async Task WriterRefusesALengthBeforeItWrites(int length, FrameError expected)
    {
        using var stream = new MemoryStream();
        var error = await Assert.ThrowsAsync<FrameException>(
            () => Frames.WriteAsync(stream, new byte[length], Token));

        Assert.Equal(expected, error.Error);
        Assert.Equal(0, stream.Length);
    }

    [Theory]
    [InlineData(1_048_577u)]
    [InlineData(uint.MaxValue)]
    public async Task ReaderRefusesALengthBeforeItAllocates(uint length)
    {
        using var stream = new MemoryStream([.. BitConverter.GetBytes(length), .. new byte[16]]);

        // A `MemoryStream` completes at once, so the complete read runs on this thread.
        var before = GC.GetAllocatedBytesForCurrentThread();
        var read = Frames.ReadAsync(stream, Token);
        var allocated = GC.GetAllocatedBytesForCurrentThread() - before;

        Assert.True(read.IsCompleted);
        Assert.Equal(FrameError.TooLarge, (await Assert.ThrowsAsync<FrameException>(() => read)).Error);
        Assert.Equal(4, stream.Position);
        Assert.InRange(allocated, 0, 100_000);
    }

    [Fact]
    public async Task CanceledTokenStopsAReadAndAWrite()
    {
        var canceled = new CancellationToken(canceled: true);
        using var stream = new MemoryStream(new byte[8]);

        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => Frames.ReadAsync(stream, canceled));
        await Assert.ThrowsAnyAsync<OperationCanceledException>(
            () => Frames.WriteAsync(stream, new byte[1], canceled));
        Assert.Equal(0, stream.Position);
    }

    private static async Task<(List<byte[]> Payloads, string End)> ReadAllAsync(Stream stream)
    {
        var payloads = new List<byte[]>();
        try
        {
            while (await Frames.ReadAsync(stream, Token) is { } payload)
            {
                payloads.Add(payload);
            }

            return (payloads, "clean");
        }
        catch (FrameException error)
        {
            return (payloads, JsonNamingPolicy.SnakeCaseLower.ConvertName(error.Error.ToString()));
        }
    }

    private sealed record Vector(string Name, Run[] Stream, Run[] Frames, string End, long Unread);

    /// <summary>Bytes in hexadecimal that repeat.</summary>
    private sealed record Run(string Hex, int Count = 1)
    {
        public byte[] Expand() => [.. Enumerable.Repeat(Convert.FromHexString(Hex), Count).SelectMany(bytes => bytes)];
    }

    /// <summary>Returns at most <paramref name="chunk"/> bytes for each read.</summary>
    private sealed class ChunkStream(byte[] bytes, int chunk) : MemoryStream(bytes)
    {
        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
            => base.ReadAsync(buffer[..Math.Min(chunk, buffer.Length)], cancellationToken);
    }
}
