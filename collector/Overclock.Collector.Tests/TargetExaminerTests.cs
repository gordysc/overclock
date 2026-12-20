using System.Text;
using Overclock.Collector.Protocol;
using Overclock.Collector.Targets;
using Overclock.Collector.Tests.Fixtures;
using Xunit;

namespace Overclock.Collector.Tests;

/// <summary>The checks around one process, with an endpoint in the test process.</summary>
public sealed class TargetExaminerTests : IDisposable
{
    private static readonly int Pid = Environment.ProcessId;

    private readonly FakeEndpoint endpoint = new();
    private readonly TestProcessTable table;

    public TargetExaminerTests()
    {
        // The owner of the endpoint is the test, so the test is the target. A different worker then examines it.
        table = new TestProcessTable(Pid) { WorkerPid = 0, OnEndpoint = _ => endpoint.Path };
    }

    private static CancellationToken Cancellation => TestContext.Current.CancellationToken;

    public void Dispose() => endpoint.Dispose();

    [Fact]
    public async Task OnlyProcessInfoIsSentAndTheAnswerIsRead()
    {
        var served = endpoint.ServeAsync(FakeEndpoint.Reply(Pid), closeAfterReply: true, Cancellation);

        var examination = await ExamineAsync();

        Assert.Equal(new RuntimeInfo("Shop.Api", "11.0.1", new(FakeEndpoint.Cookie.ToString())), examination.Runtime);
        Assert.Equal([.. "DOTNET_IPC_V1\0"u8, 20, 0, 4, 4, 0, 0], await served);
    }

    [Theory]
    [InlineData("11.0.1", "11.0.1")]
    [InlineData("11.0.0-preview.1+sha.1", "11.0.0-preview.1")]
    [InlineData("8.0.1", null)]
    [InlineData("12.0.0", null)]
    [InlineData("110.0.0", null)]
    [InlineData("", null)]
    [InlineData("text", null)]
    [InlineData("11.0.1 <b>", null)]
    [InlineData("11.0.1\n", null)]
    [InlineData("11.00000000000000000000000000000000000000000000000000000000000000", null)]
    public async Task OnlyRuntime11IsSupported(string version, string? expected)
    {
        var served = endpoint.ServeAsync(FakeEndpoint.Reply(Pid, version: version), closeAfterReply: true, Cancellation);

        var examination = await ExamineAsync();

        Assert.Equal(expected, examination.Runtime?.Version);
        Assert.Equal(expected is null ? Refusal.Unsupported : null, examination.Failure);
        await served;
    }

    public static TheoryData<string> BadReplies =>
        ["empty", "short header", "magic", "short length", "truncated", "pid", "command set", "long string", "4 GiB string",
            "2 GiB string", "no string", "other error", "empty error"];

    [Theory]
    [MemberData(nameof(BadReplies))]
    public async Task BadReplyIsRefused(string reply)
    {
        var bytes = FakeEndpoint.Reply(Pid);
        const int FirstString = 20 + 8 + 16;
        switch (reply)
        {
            case "empty": bytes = []; break;
            case "short header": bytes = bytes[..19]; break;
            case "magic": bytes[3] ^= 1; break;
            case "short length": (bytes[14], bytes[15]) = (19, 0); break;
            case "truncated": bytes = bytes[..^1]; break;
            case "pid": bytes[20] ^= 1; break;
            case "command set": bytes[16] = 4; break;
            case "long string": BitConverter.GetBytes(bytes.Length).CopyTo(bytes, FirstString); break;
            case "4 GiB string": BitConverter.GetBytes(uint.MaxValue).CopyTo(bytes, FirstString); break;
            case "2 GiB string": BitConverter.GetBytes(0x8000_0000).CopyTo(bytes, FirstString); break;
            case "no string": bytes = FakeEndpoint.Frame(0, bytes[20..FirstString]); break;
            case "other error": bytes = FakeEndpoint.Frame(0xFF, [1, 2, 3, 4]); break;
            case "empty error": bytes = FakeEndpoint.Frame(0xFF, []); break;
        }

        var served = endpoint.ServeAsync(bytes, closeAfterReply: true, Cancellation);

        Assert.Equal(Refusal.BadReply, (await ExamineAsync()).Failure);
        await served;
    }

    [Fact]
    public async Task RuntimeWithoutTheCommandIsNotSupported()
    {
        var served = endpoint.ServeAsync(
            FakeEndpoint.Frame(0xFF, [0x85, 0x13, 0x13, 0x80]), closeAfterReply: true, Cancellation);

        Assert.Equal(Refusal.Unsupported, (await ExamineAsync()).Failure);
        await served;
    }

    [Fact]
    public async Task SilentEndpointEndsAtTheDeadlineAndTheConnectionCloses()
    {
        var served = endpoint.ServeAsync([], closeAfterReply: false, Cancellation);
        using var deadline = new CancellationTokenSource(TimeSpan.FromMilliseconds(200));

        var examination = await new TargetExaminer(table).ExamineAsync(Pid, null, deadline.Token, Cancellation);

        Assert.Equal(Refusal.Silent, examination.Failure);
        await served;
    }

    [Fact]
    public async Task EndpointOfAnotherUserGetsNoByte()
    {
        const uint OtherUser = 4_000_000_000;
        var other = new TestProcessTable(Pid) { WorkerPid = 0, WorkerUserId = OtherUser, OnEndpoint = table.OnEndpoint };
        other.OnRead = pid => table.Read(pid) with { UserIds = [OtherUser, OtherUser, OtherUser] };
        var client = AcceptAndWaitForCloseAsync();

        var examination = await new TargetExaminer(other).ExamineAsync(Pid, null, Cancellation, Cancellation);

        Assert.Equal(Refusal.ForeignEndpoint, examination.Failure);
        await client;
    }

    [Theory]
    [InlineData(0)]
    [InlineData(1)]
    [InlineData(2)]
    public async Task EachUserIdMustBeThatOfTheWorker(int index)
    {
        table.OnRead = pid =>
        {
            var process = new TestProcessTable().Read(pid);
            var userIds = process.UserIds.ToArray();
            userIds[index]++;
            return process with { UserIds = userIds };
        };

        var error = await Assert.ThrowsAsync<RefusedException>(ExamineAsync);

        Assert.Equal(Refusal.OtherUser, error.Refusal);
        Assert.False(endpoint.HasConnection);
    }

    [Fact]
    public async Task RecycledPidGetsNoConnection()
    {
        var expected = table.Read(Pid).Identity;
        table.OnRead = pid => TestProcessTable.Recycle(new TestProcessTable().Read(pid));

        var error = await Assert.ThrowsAsync<RefusedException>(
            () => new TargetExaminer(table).ExamineAsync(Pid, expected, Cancellation, Cancellation));

        Assert.Equal(Refusal.Replaced, error.Refusal);
        Assert.False(endpoint.HasConnection);
    }

    /// <summary>The exit must also win over a failure of the probe, because it is the cause.</summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task ProcessThatIsReplacedAfterTheConnectionIsAnExit(bool validReply)
    {
        var replaced = false;
        table.OnRead = pid =>
        {
            var process = new TestProcessTable().Read(pid);
            return Volatile.Read(ref replaced) ? TestProcessTable.Recycle(process) : process;
        };
        var served = ServeAsync();

        var error = await Assert.ThrowsAsync<RefusedException>(ExamineAsync);

        Assert.Equal(Refusal.Replaced, error.Refusal);
        await served;

        async Task ServeAsync()
        {
            await using var client = await endpoint.AcceptAsync(Cancellation);
            await client.ReadExactlyAsync(new byte[20], Cancellation);
            Volatile.Write(ref replaced, true);
            await client.WriteAsync(validReply ? FakeEndpoint.Reply(Pid) : new byte[20], Cancellation);
            await FakeEndpoint.WaitForCloseAsync(client, Cancellation);
        }
    }

    /// <summary>A later session opens inside the same two checks, so a race must close it.</summary>
    [Theory]
    [InlineData(false, false)]
    [InlineData(true, false)]
    [InlineData(true, true)]
    public async Task ReplacedProcessClosesWhatTheWorkOpened(bool replace, bool isAsync)
    {
        var isOpen = true;
        object opened = isAsync ? new AsyncSession(() => isOpen = false) : new Session(() => isOpen = false);
        var work = new TargetExaminer(table).RunVerifiedAsync(Pid, null, process =>
        {
            if (replace)
            {
                table.OnRead = _ => TestProcessTable.Recycle(process);
            }

            return Task.FromResult(opened);
        });

        if (replace)
        {
            Assert.Equal(Refusal.Replaced, (await Assert.ThrowsAsync<RefusedException>(() => work)).Refusal);
        }
        else
        {
            Assert.Same(opened, await work);
        }

        Assert.Equal(!replace, isOpen);
    }

    [Fact]
    public async Task ReplacedProcessExplainsFailedWork()
    {
        var error = await Assert.ThrowsAsync<RefusedException>(
            () => new TargetExaminer(table).RunVerifiedAsync<string>(Pid, null, process =>
            {
                table.OnRead = _ => TestProcessTable.Recycle(process);
                throw new IOException("The session ended.");
            }));
        Assert.Equal(Refusal.Replaced, error.Refusal);
    }

    [Fact]
    public void RefusalsObeyTheLimitsOfTheContract()
    {
        Assert.NotEmpty(AllRefusals);
        Assert.All(AllRefusals, refusal =>
        {
            Assert.True(Ascii.IsValid(refusal.Message), refusal.Message);
            Assert.InRange(refusal.Message.Length, 1, 300);
            Assert.True(refusal.Code.IsKnown);
        });
    }

    internal static Refusal[] AllRefusals { get; } =
        [.. typeof(Refusal).GetFields().Select(field => field.GetValue(null)).OfType<Refusal>()];

    [Theory]
    [InlineData("Shop.Api", "Shop.Api")]
    [InlineData("", "dotnet")]
    [InlineData("a\n\u001b[31m\u0085\u2028\u202eb", "a\ufffd\ufffd[31m\ufffd\ufffd\ufffdb")]
    public void NameIsPlainText(string assembly, string expected) => Assert.Equal(expected, Name(assembly));

    [Fact]
    public void NameHasNoPartOfACharacter()
    {
        Assert.Equal("a\ufffdb", Name("a\ud800b"));
        Assert.Equal(new string('x', 128), Name(new string('x', 129)));
        Assert.Equal(new string('x', 127), Name(new string('x', 127) + "😀"));
        Assert.Equal(new string('x', 126) + "😀", Name(new string('x', 126) + "😀😀"));
    }

    private static string Name(string assembly)
        => DisplayName.Create(new Examination(
            new OsProcess(new(new("boot"), new(1), new("1")), "dotnet", [], false),
            new RuntimeInfo(assembly, "11.0.1", new("cookie")), null));

    private Task<Examination> ExamineAsync()
        => new TargetExaminer(table).ExamineAsync(Pid, null, Cancellation, Cancellation);

    private async Task AcceptAndWaitForCloseAsync()
    {
        await using var client = await endpoint.AcceptAsync(Cancellation);
        await FakeEndpoint.WaitForCloseAsync(client, Cancellation);
    }

    private sealed class Session(Action close) : IDisposable
    {
        public void Dispose() => close();
    }

    private sealed class AsyncSession(Action close) : IAsyncDisposable
    {
        public ValueTask DisposeAsync()
        {
            close();
            return ValueTask.CompletedTask;
        }
    }
}
