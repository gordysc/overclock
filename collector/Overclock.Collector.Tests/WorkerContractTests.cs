using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Overclock.Collector.Protocol;
using Xunit;

namespace Overclock.Collector.Tests;

/// <summary>Runs the worker schema against the files in <c>contracts/worker</c>.</summary>
public sealed class WorkerContractTests
{
    private static readonly TargetGeneration Generation = new(2);
    private static readonly CaptureId Capture = new("cap_01");
    private static readonly MonotonicNanos Start = new(82_000_000_000);
    private static readonly RuntimeCookie Cookie = new("9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d");

    public static TheoryData<string> Golden => [.. Files("commands"), .. Files("events")];

    public static TheoryData<string> Tolerated => [.. Files("tolerated")];

    public static TheoryData<string> Rejected => [.. Files("rejected")];

    [Fact]
    public void EveryDirectoryHasATest()
        => Assert.Equal(
            ["README.md", "commands", "events", "fault_codes.json", "rejected", "rejected.json", "tolerated"],
            Contracts.List("worker"));

    [Theory]
    [MemberData(nameof(Golden))]
    public void GoldenMessageRoundTrips(string path) => AssertDecodesTo(path, path);

    [Theory]
    [MemberData(nameof(Tolerated))]
    public void ToleratedMessageDecodesToItsGoldenValue(string path)
    {
        // The name is <direction>.<golden fixture>.<case>.json.
        var name = Path.GetFileName(path).Split('.');
        AssertDecodesTo(path, $"{name[0]}s/{name[1]}.json");
    }

    [Theory]
    [MemberData(nameof(Rejected))]
    public void RejectedMessageHasTheExpectedError(string path)
    {
        var expected = RejectedIndex().Single(entry => (string?)entry["file"] == Path.GetFileName(path));
        var error = Assert.Throws<MessageException>(() => Decode(path, Read(path)));

        Assert.Equal((string?)expected["error"], Category(error));
        Assert.Equal((string?)expected["request_id"], error.RequestId?.Value);
        Assert.Equal((long?)expected["sequence"], error.Sequence?.Value);
    }

    [Fact]
    public void RejectedIndexHasEveryFile()
        => Assert.Equal(
            Contracts.List("worker/rejected"),
            RejectedIndex().Select(entry => (string?)entry["file"]).Order(StringComparer.Ordinal));

    /// <summary>A round trip cannot show that a value is in the correct field. This test can.</summary>
    [Fact]
    public void GoldenDataHasTheExpectedValues()
    {
        var counters = GoldenEvent<Counters>("counters");
        Assert.Equal((Generation, Start, new RelativeNanos(1_000_250_000)),
            (counters.Generation, counters.Start, counters.DurationNs));
        Assert.Equal(
            [
                new("process/cpu", Unit.Cores, Valid(1.75)),
                new("System.Runtime/gc-heap-size", Unit.Bytes, Valid(73_400_320.5)),
                new("System.Runtime/alloc-rate", Unit.BytesPerSecond, Valid(31.245270191439438)),
                new("System.Runtime/exception-count", Unit.CountPerSecond, Valid(0.5)),
                new("System.Runtime/time-in-gc", Unit.Percent, Valid(12.5)),
                new("http/duration", Unit.Milliseconds, Valid(4.25)),
                new("gc/pause", Unit.Nanoseconds, Valid(-0.5)),
                new("System.Runtime/gen-0-gc-count", Unit.Count, new ResetReading()),
                new("System.Runtime/threadpool-queue-length", Unit.Count, new UnavailableReading()),
            ],
            counters.Values);

        var dictionary = GoldenEvent<Dictionary>("dictionary");
        Assert.Equal((Generation, Capture), (dictionary.Generation, dictionary.CaptureId));
        Assert.Equal(
            [
                new(new(0)),
                new(new(1), "Shop.Größe.Berechne<\"T\">(日本語)", "Shop.dll",
                    "3f2504e0-4f89-11d3-9a0c-0305e82c3301", 0x0600_0001),
                new(new(5), "Main"),
            ],
            dictionary.Frames);
        Assert.Equal(
            [new(new(0), new(5)), new(new(1), new(1), new(0)), new(new(7), new(0), new(1))], dictionary.Stacks);

        var block = GoldenEvent<SampleBlock>("sample_block");
        Assert.Equal((Generation, Capture, Start, Unit.Count),
            (block.Generation, block.CaptureId, block.Start, block.WeightUnit));
        Assert.Equal([0, 1_000_000, 1_000_000, Integer.MaxJson], block.OffsetsNs.Select(offset => offset.Value));
        Assert.Equal([4711, 4711, 4712, 4711], block.Threads.Select(thread => thread.Value));
        Assert.Equal([0, 1, 7, 1], block.Stacks.Select(stack => stack.Value));
        Assert.Equal([1, 1, 2, 1], block.Weights.Select(weight => weight.Value));

        Assert.Equal(
            new Fault(FaultCode.TargetExited, "Prozess \"café\" 😀 😀\té\0\\", Generation), GoldenEvent<Fault>("fault"));
        var unknown = GoldenEvent<Fault>("fault_unknown_code");
        Assert.Equal(new Fault(new FaultCode("a_later_code"), "m"), unknown);
        Assert.False(unknown.Code.IsKnown);

        static Reading Valid(double value) => new ValidReading(new FiniteValue(value));
    }

    /// <summary>The same check for the messages that find a process and attach to it.</summary>
    [Fact]
    public void GoldenProcessMessagesHaveTheExpectedValues()
    {
        Assert.Equal(new Enumerate(), GoldenCommand("enumerate"));
        Assert.Equal(new Enumerate(new ProcessId(4711)), GoldenCommand("enumerate_pid"));

        var bind = new Bind(new("target-A"), Generation, Identity(4711, "8234567"), Cookie);
        Assert.Equal(bind, GoldenCommand("bind"));
        Assert.Equal(bind with { RuntimeCookie = null }, GoldenCommand("bind_without_cookie"));

        var enumerated = GoldenEvent<Enumerated>("enumerated");
        Assert.Equal(
            [
                new(Identity(1, "17"), "Überwachung 日本語",
                    new UnavailableProbe(FaultCode.AccessDenied, "Check that the process has the same user.")),
                new(Identity(4711, "8234567"), "Shop.Api", new ReadyProbe("11.0.1", Cookie)),
                new(Identity(int.MaxValue, "start_Z-9"), "", new UnavailableProbe(new("a_later_code"), "m")),
            ],
            enumerated.Processes);
        Assert.Equal(new Count(3), enumerated.Omitted);
        Assert.False(Assert.IsType<UnavailableProbe>(enumerated.Processes[2].Probe).Code.IsKnown);

        var empty = GoldenEvent<Enumerated>("enumerated_empty");
        Assert.Empty(empty.Processes);
        Assert.Equal(new Count(0), empty.Omitted);

        Assert.Equal(
            new Bound(
                new("target-A"), Generation, "11.0.1", Cookie,
                new ClockAnchor(new(81_000_000_000), new(1_790_000_000_000_000_000), new(1200))),
            GoldenEvent<Bound>("bound"));

        static Command GoldenCommand(string name)
            => MessageCodec.DecodeCommand(Read($"commands/{name}.json")).Command;

        static ProcessIdentity Identity(long pid, string start)
            => new(new("7c2d7c39-5f7c-4a0e-9d3b-2f1c8b6a4e10"), new(pid), new(start));
    }

    [Fact]
    public void EveryListedFaultCodeIsKnown()
        => Assert.Equal(
            JsonSerializer.Deserialize<string[]>(Contracts.Read("worker/fault_codes.json"))!.Order(),
            FaultCode.Known.Select(code => code.Value).Order());

    [Theory]
    [InlineData("", "", "malformed_json")]
    [InlineData("{\"schema\":\"worker\",\"major\":1,\"event\":", "}", "invalid_body")]
    [InlineData("{\"schema\":\"worker\",\"major\":2,\"event\":", "}", "unsupported_major")]
    public void DeepNestingIsAnErrorAndNotAStackOverflow(string before, string after, string expected)
    {
        var json = before + new string('[', 100_000) + new string(']', 100_000) + after;
        Assert.Equal(expected, Category(Assert.Throws<MessageException>(() => DecodeEvent(json))));
    }

    /// <summary>
    /// Puts a wrong value in each place of each golden message. A type that misses one of the rules in
    /// <c>Messages.cs</c> then accepts null or throws a different exception.
    /// </summary>
    [Theory]
    [MemberData(nameof(Golden))]
    public void WrongValueNeverCausesAnUnexpectedException(string path)
    {
        var document = JsonNode.Parse(Read(path))!;
        foreach (var (parent, key) in Places(document).ToList())
        {
            var original = key is int at ? parent[at] : parent[(string)key];
            foreach (var value in new[] { "null", "true", "0", "-1", "\"\"", "\"0\"", "[]", "[null]", "{}" })
            {
                Put(parent, key, JsonNode.Parse(value));
                var error = Record.Exception(() => Decode(path, Encoding.UTF8.GetBytes(document.ToJsonString())));

                var place = $"{value} in {parent.GetPath()} at {key}: {error}";
                Assert.True(error is null or MessageException { Error: not MessageError.MalformedJson }, place);
                // A golden file has no unknown field, so null is wrong in each of its lists.
                Assert.True(
                    value != "null" || key is string || error is MessageException { Error: MessageError.InvalidBody },
                    place);
            }

            Put(parent, key, original);
        }

        static IEnumerable<(JsonNode Parent, object Key)> Places(JsonNode? node)
            => node switch
            {
                JsonObject fields => fields.SelectMany(field => Places(field.Value).Prepend((fields, field.Key))),
                JsonArray items => items.SelectMany((item, index) => Places(item).Prepend((items, index))),
                _ => [],
            };

        static void Put(JsonNode parent, object key, JsonNode? value)
        {
            if (key is int index)
            {
                parent[index] = value;
            }
            else
            {
                parent[(string)key] = value;
            }
        }
    }

    [Fact]
    public void EncoderRefusesAMessageThatBreaksARule()
    {
        var reversed = new Gap(new SequenceRange(new(2), new(1)), GapReason.QueueFull);
        Assert.Throws<ArgumentException>(() => MessageCodec.Encode(new EventEnvelope(new(3), reversed)));
        // No constructor checks `default`, so the encoder does.
        var withDefault = FaultEnvelope(1, "m") with { RequestId = default(RequestId) };
        Assert.Throws<ArgumentException>(() => MessageCodec.Encode(withDefault));
    }

    /// <summary>A Rust string cannot hold an unpaired surrogate. A .NET string can, also in a method name.</summary>
    [Fact]
    public void EncoderReplacesAnUnpairedSurrogate()
    {
        var payload = MessageCodec.Encode(FaultEnvelope(1, "a\ud800b"));
        Assert.Equal("a\ufffdb", Assert.IsType<Fault>(MessageCodec.DecodeEvent(payload).Event).Message);
    }

    [Fact]
    public void RealisticSampleBlockFitsInOneFrame()
    {
        var samples = Enumerable.Range(0, 8_192).ToArray();
        var block = new SampleBlock(
            Generation, Capture, new MonotonicNanos(123_456_789_012_345), Unit.Count,
            [.. samples.Select(sample => new RelativeNanos(sample * 1_000_000L))],
            [.. samples.Select(sample => new ThreadId(1_000_000 + sample))],
            [.. samples.Select(sample => new StackId(100_000 + sample))],
            [.. samples.Select(_ => new Count(1))]);

        var payload = MessageCodec.Encode(new EventEnvelope(new(1), block));

        Assert.InRange(payload.Length, 1, Frames.MaxPayloadBytes);
        var decoded = Assert.IsType<SampleBlock>(MessageCodec.DecodeEvent(payload).Event);
        Assert.Equal(block.OffsetsNs, decoded.OffsetsNs);
        Assert.Equal(block.Stacks, decoded.Stacks);
    }

    /// <summary>
    /// The limits of the worker for one answer. The encoder escapes a character outside the basic plane with six
    /// bytes for each UTF-16 unit, which is the largest size of a name. A quote has two bytes, which is the largest
    /// size of a printable ASCII character.
    /// </summary>
    [Theory]
    [InlineData("語", 128)]
    [InlineData("😀", 64)]
    public void LargestEnumeratedEventFitsInOneFrame(string nameText, int repeats)
    {
        var longestId = new string('a', 64);
        var process = new DiscoveredProcess(
            new ProcessIdentity(new(longestId), new(int.MaxValue), new(longestId)),
            string.Concat(Enumerable.Repeat(nameText, repeats)),
            new UnavailableProbe(
                FaultCode.DiagnosticsDisabledOrUnavailable, new string('"', 300)));
        var enumerated = new Enumerated([.. Enumerable.Repeat(process, 512)], new Count(Integer.MaxJson));

        var payload = MessageCodec.Encode(
            new EventEnvelope(new(Integer.MaxJson), enumerated, new RequestId(longestId)));

        Assert.InRange(payload.Length, 1, Frames.MaxPayloadBytes);
        var decoded = Assert.IsType<Enumerated>(MessageCodec.DecodeEvent(payload).Event);
        Assert.Equal(enumerated.Processes, decoded.Processes);
        Assert.Equal(enumerated.Omitted, decoded.Omitted);
    }

    [Fact]
    public async Task MessageOfExactlyTheFrameLimitCrossesAStream()
    {
        var overhead = MessageCodec.Encode(FaultEnvelope(1, "")).Length;
        var largest = FaultEnvelope(1, new string('x', Frames.MaxPayloadBytes - overhead));
        using var stream = new MemoryStream();

        await Frames.WriteAsync(stream, MessageCodec.Encode(largest), TestContext.Current.CancellationToken);
        stream.Position = 0;
        var payload = await Frames.ReadAsync(stream, TestContext.Current.CancellationToken);

        Assert.Equal(Frames.MaxPayloadBytes, payload!.Length);
        Assert.True(largest == MessageCodec.DecodeEvent(payload));
        var tooLarge = MessageCodec.Encode(FaultEnvelope(1, new string('x', Frames.MaxPayloadBytes - overhead + 1)));
        var error = await Assert.ThrowsAsync<FrameException>(
            () => Frames.WriteAsync(stream, tooLarge, TestContext.Current.CancellationToken));
        Assert.Equal(FrameError.TooLarge, error.Error);
    }

    /// <summary>A peer with a newer minor version can send an unknown type. It must not look like a gap.</summary>
    [Fact]
    public async Task ConnectionSurvivesARefusedMessage()
    {
        var token = TestContext.Current.CancellationToken;
        var next = FaultEnvelope(2, "m");
        using var stream = new MemoryStream();
        await Frames.WriteAsync(
            stream,
            """{"schema": "worker", "major": 1, "sequence": 1, "event": {"type": "later"}}"""u8.ToArray(),
            token);
        await Frames.WriteAsync(stream, MessageCodec.Encode(next), token);
        stream.Position = 0;
        var tracker = new SequenceTracker();

        var first = await Frames.ReadAsync(stream, token);
        var refused = Assert.Throws<MessageException>(() => MessageCodec.DecodeEvent(first));
        Assert.Equal(MessageError.UnknownType, refused.Error);
        Assert.Equal(Order.Contiguous, tracker.Observe(refused.Sequence!.Value, null).Order);

        var received = MessageCodec.DecodeEvent(await Frames.ReadAsync(stream, token));
        Assert.Equal(next, received);
        Assert.Equal(Order.Contiguous, tracker.Observe(received.Sequence, null).Order);
    }

    [Theory]
    [MemberData(nameof(Golden))]
    public void MessageAboutATargetHasItsGeneration(string path)
    {
        long? expected = Path.GetFileName(path) switch
        {
            "hello.json" or "gap.json" or "fault_unknown_code.json" or "shutdown.json" => null,
            "enumerate.json" or "enumerate_pid.json" or "enumerated.json" or "enumerated_empty.json" => null,
            "progress.json" => Integer.MaxJson,
            _ => 2,
        };
        var generation = Decode(path, Read(path)) switch
        {
            CommandEnvelope envelope => envelope.Command.GetGeneration(),
            EventEnvelope envelope => envelope.Event.GetGeneration(),
            _ => throw new InvalidOperationException("The envelope has no direction."),
        };
        Assert.Equal(expected, generation?.Value);
    }

    private static IEnumerable<string> Files(string directory)
        => Contracts.List($"worker/{directory}").Select(file => $"{directory}/{file}");

    private static byte[] Read(string path) => Contracts.Read($"worker/{path}");

    private static IEnumerable<JsonNode> RejectedIndex()
        => JsonNode.Parse(Read("rejected.json"))!.AsArray().Select(entry => entry!);

    private static T GoldenEvent<T>(string name)
        where T : Event
        => Assert.IsType<T>(MessageCodec.DecodeEvent(Read($"events/{name}.json")).Event);

    private static EventEnvelope FaultEnvelope(long sequence, string message)
        => new(new Sequence(sequence), new Fault(new FaultCode("a_later_code"), message));

    private static EventEnvelope DecodeEvent(string json) => MessageCodec.DecodeEvent(Encoding.UTF8.GetBytes(json));

    /// <summary>Decodes a payload in the direction that the path of its fixture gives.</summary>
    private static Envelope Decode(string path, byte[] payload)
        => path.Split('/', '.') switch
        {
            ["commands", ..] or [_, "command", ..] => MessageCodec.DecodeCommand(payload),
            ["events", ..] or [_, "event", ..] => MessageCodec.DecodeEvent(payload),
            _ => throw new ArgumentException($"{path} has no direction.", nameof(path)),
        };

    /// <summary>Compares JSON values, because the order of the fields has no meaning.</summary>
    private static void AssertDecodesTo(string path, string golden)
    {
        var encoded = MessageCodec.Encode(Decode(path, Read(path)));
        Assert.True(
            JsonNode.DeepEquals(JsonNode.Parse(Read(golden)), JsonNode.Parse(encoded)),
            Encoding.UTF8.GetString(encoded));
    }

    private static string Category(MessageException error)
        => JsonNamingPolicy.SnakeCaseLower.ConvertName(error.Error.ToString());
}
