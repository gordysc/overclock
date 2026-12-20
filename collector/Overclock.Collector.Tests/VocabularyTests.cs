using System.Buffers;
using System.Text;
using System.Text.Json;
using Overclock.Collector.Protocol;
using Xunit;

namespace Overclock.Collector.Tests;

/// <summary>The limits of the shared types, the negotiation and the sequence tracker.</summary>
public sealed class VocabularyTests
{
    private const long Max = 9_007_199_254_740_991;

    private static readonly string[] NotCanonical =
    [
        "\"01\"", "\"+1\"", "\"-0\"", "\"-01\"", "\"\"", "\" 1\"", "\"1 \"", "\"1\\u0000\"", "\"1.0\"", "\"1e3\"",
        "\"9223372036854775808\"", "\"\\ud800\"", "1", "null",
    ];

    [Fact]
    public void TextHasALengthAndACharacterSet()
    {
        string[] ids = ["\"a\"", "\"aZ09_-\"", Quoted(64)];
        string[] notIds =
        [
            "\"\"", Quoted(65), "\"é\"", "\"\\u00e9\"", "\"a b\"", "\"a.b\"", "\"a\\n\"", "\"\\ud800\"", "1", "null",
        ];
        Check<RequestId>(ids, notIds);
        Check<TargetId>(ids, notIds);
        Check<BootId>(ids, notIds);
        Check<StartId>(ids, notIds);
        Check<RuntimeCookie>(ids, notIds);
        Check<CaptureId>(ids, notIds);
        Check<Feature>(["\"gc_pauses2\"", Quoted(64)], ["\"GC\"", "\"gc-pauses\"", "\"\"", Quoted(65), "null"]);
        Assert.Throws<ArgumentException>(() => new RequestId("é"));

        static string Quoted(int length) => $"\"{new string('a', length)}\"";
    }

    [Fact]
    public void IntegersStayInRangeAndHaveOneForm()
    {
        string[] notIntegers =
        [
            "9007199254740992", "9223372036854775808", "18446744073709551616", "-1", "-0", "1.0", "1e3", "\"1\"",
            "null",
        ];
        Check<Count>(["0", $"{Max}"], notIntegers);
        Check<RelativeNanos>(["0", $"{Max}"], notIntegers);
        Check<FrameId>(["0", $"{Max}"], notIntegers);
        Check<StackId>(["0", $"{Max}"], notIntegers);
        Check<ThreadId>(["0", $"{Max}"], notIntegers);
        Check<Sequence>(["1", $"{Max}"], [.. notIntegers, "0"]);
        Check<TargetGeneration>(["1", $"{Max}"], [.. notIntegers, "0"]);
        Check<ProcessId>(["1", "2147483647"], [.. notIntegers, "0", "2147483648"]);
        Check<TimeoutMillis>(["1", "600000"], [.. notIntegers, "0", "600001"]);

        Assert.Throws<ArgumentOutOfRangeException>(() => new Count(Max + 1));
        Assert.Throws<ArgumentOutOfRangeException>(() => new Sequence(0));
        // No constructor checks `default`, so the writer does.
        Assert.Throws<ArgumentOutOfRangeException>(() => JsonSerializer.Serialize(default(Sequence)));
    }

    [Fact]
    public void AbsoluteTimesAreCanonicalDecimalStrings()
    {
        Check<UtcNanos>(
            ["\"0\"", "\"-1\"", "\"9223372036854775807\"", "\"-9223372036854775808\""],
            [.. NotCanonical, "\"-9223372036854775809\""]);
        Check<MonotonicNanos>(["\"0\"", "\"9223372036854775807\""], [.. NotCanonical, "\"-1\""]);
        Assert.Throws<ArgumentOutOfRangeException>(() => new MonotonicNanos(-1));
    }

    [Fact]
    public void MeasuredValuesAreFiniteAndExact()
    {
        Check<FiniteValue>(
            ["12.5", "31.245270191439438", "-0.25", "1.7976931348623157E+308"],
            ["1e999", "-1e999", "NaN", "Infinity", "\"1\"", "\"NaN\"", "null"]);
        Assert.All(
            ["1000", "1e3", "1000.0"],
            text => Assert.Equal(1000.0, JsonSerializer.Deserialize<FiniteValue>(text).Value));
        Assert.All(
            [double.NaN, double.PositiveInfinity, double.NegativeInfinity],
            value => Assert.Throws<ArgumentOutOfRangeException>(() => new FiniteValue(value)));
    }

    [Fact]
    public void EnumsHaveOneExactName()
    {
        Check<Unit>(
            ["\"count\"", "\"count_per_second\"", "\"nanoseconds\""],
            ["\"COUNT\"", "\"Count\"", "\" count\"", "\"count, bytes\"", "\"0\"", "\"\"", "0", "{}", "null"]);
        Assert.Throws<ArgumentOutOfRangeException>(() => JsonSerializer.Serialize((Unit)99));
    }

    [Fact]
    public void NegotiationGivesBothPeersTheCommonPart()
    {
        var ours = Peer(1, 2, "a", "b");
        foreach (var (theirs, expected) in new[]
        {
            (Peer(1, 2, "a", "b"), Peer(1, 2, "a", "b")),
            (Peer(1, 0, "b", "not_known_here"), Peer(1, 0, "b")),
            (Peer(1, 9), Peer(1, 2)),
        })
        {
            foreach (var result in new[] { ours.Negotiate(theirs), theirs.Negotiate(ours) })
            {
                Assert.Equal(expected.Version, result!.Version);
                Assert.Equal(expected.Features, result.Features);
            }
        }

        Assert.Null(ours.Negotiate(Peer(0, 2, "a")));
        Assert.Null(ours.Negotiate(Peer(2, 2, "a")));

        static Capabilities Peer(uint major, uint minor, params string[] features)
            => new(new ProtocolVersion(major, minor), [.. features.Select(name => new Feature(name))]);
    }

    [Fact]
    public void GenerationAcceptsItselfAndMessagesWithoutATarget()
    {
        var bound = new TargetGeneration(2);

        Assert.True(bound.Accepts(new TargetGeneration(2)));
        Assert.True(bound.Accepts(null));
        Assert.False(bound.Accepts(new TargetGeneration(1)));
        Assert.False(bound.Accepts(new TargetGeneration(3)));
    }

    /// <summary>The earlier sequences, the received one, the announced range, and the expected result.</summary>
    public static TheoryData<long[], long, long[]?, Order, long[]?> Sequences => new()
    {
        { [], 1, null, Order.Contiguous, null },
        { [], 3, null, Order.UnannouncedGap, [1, 2] },
        { [1], 2, null, Order.Contiguous, null },
        { [1], 3, null, Order.UnannouncedGap, [2, 2] },
        { [1], 1000, null, Order.UnannouncedGap, [2, 999] },
        { [1, 2], 2, null, Order.Stale, null },
        { [1, 2, 3], 1, null, Order.Stale, null },
        { [1, 5], 3, null, Order.Stale, null },
        { [1, 5], 6, null, Order.Contiguous, null },
        { [1, 5, 3], 6, null, Order.Contiguous, null },
        { [1], Max, null, Order.UnannouncedGap, [2, Max - 1] },
        { [Max - 1], Max, null, Order.Contiguous, null },
        { [Max], Max, null, Order.Stale, null },
        { [1], 4, [2, 3], Order.AnnouncedGap, [2, 3] },
        { [], 2, [1, 1], Order.AnnouncedGap, [1, 1] },
        { [1], 5, [2, 3], Order.MismatchedGap, [2, 4] },
        { [1], 4, [2, 4], Order.MismatchedGap, [2, 3] },
        { [1], 2, [1, 1], Order.MismatchedGap, null },
        { [1, 2], 2, [1, 1], Order.Stale, null },
    };

    [Theory]
    [MemberData(nameof(Sequences))]
    public void TrackerClassifiesEverySequence(
        long[] before, long received, long[]? announced, Order order, long[]? missing)
    {
        var tracker = new SequenceTracker();
        foreach (var sequence in before)
        {
            tracker.Observe(new Sequence(sequence), null);
        }

        Assert.Equal(
            new Observation(order, Range(missing)), tracker.Observe(new Sequence(received), Range(announced)));

        static SequenceRange? Range(long[]? ends)
            => ends is null ? null : new SequenceRange(new Sequence(ends[0]), new Sequence(ends[1]));
    }

    /// <summary>Each valid text comes back unchanged and each invalid one is refused.</summary>
    private static void Check<T>(string[] valid, string[] invalid)
    {
        foreach (var read in new Func<string, T?>[] { text => JsonSerializer.Deserialize<T>(text), ReadInPieces<T> })
        {
            Assert.All(valid, text => Assert.Equal(text, JsonSerializer.Serialize(read(text))));
            Assert.All(invalid, text => Assert.ThrowsAny<JsonException>(() => read(text)));
        }
    }

    /// <summary>Reads a value that has each byte in a separate buffer, as a pipe can supply it.</summary>
    private static T? ReadInPieces<T>(string text)
    {
        Piece? first = null;
        Piece? last = null;
        foreach (var value in Encoding.UTF8.GetBytes(text))
        {
            last = new Piece(value, last);
            first ??= last;
        }

        var reader = new Utf8JsonReader(new ReadOnlySequence<byte>(first!, 0, last!, 1));
        return JsonSerializer.Deserialize<T>(ref reader);
    }

    private sealed class Piece : ReadOnlySequenceSegment<byte>
    {
        public Piece(byte value, Piece? previous)
        {
            Memory = new[] { value };
            if (previous is not null)
            {
                RunningIndex = previous.RunningIndex + 1;
                previous.Next = this;
            }
        }
    }
}
