using System.Text;
using Overclock.Collector.Protocol;
using Overclock.Collector.Targets;
using Overclock.Collector.Tests.Fixtures;
using Overclock.Collector.Worker;
using Xunit;

namespace Overclock.Collector.Tests;

/// <summary>The rules of the connection, with a worker in the test process.</summary>
public sealed class WorkerLoopTests : IDisposable
{
    private static readonly int Pid = Environment.ProcessId;
    private static readonly TargetGeneration Generation = new(2);

    private readonly FakeEndpoint endpoint = new();
    private readonly TestProcessTable table;

    public WorkerLoopTests()
    {
        table = new TestProcessTable(Pid) { WorkerPid = 0, OnEndpoint = _ => endpoint.Path };
    }

    private static CancellationToken Cancellation => TestContext.Current.CancellationToken;

    public void Dispose() => endpoint.Dispose();

    [Fact]
    public async Task HelloIsTheFirstCommandAndComesOnce()
    {
        await using var worker = new InProcessWorker(table);

        AssertFault(FaultCode.InvalidCommand, await worker.Client.AskAsync(new Enumerate()));
        AssertFault(FaultCode.InvalidCommand, await worker.Client.AskAsync(new Shutdown()));
        AssertFault(
            FaultCode.IncompatibleProtocol, await worker.Client.AskAsync(new HelloCommand(new(2, 0), [])));
        AssertFault(FaultCode.InvalidCommand, await worker.Client.AskAsync(new Enumerate()));

        var hello = Assert.IsType<HelloEvent>(
            await worker.Client.AskAsync(new HelloCommand(new(1, 9), [new Feature("later")])));
        Assert.Equal(WorkerSchema.Version, hello.Version);
        Assert.Empty(hello.Features);
        AssertFault(FaultCode.InvalidCommand, await worker.Client.HelloAsync());
        Assert.False(endpoint.HasConnection);
    }

    [Theory]
    [InlineData("\"schema\":\"worker\",\"major\":1", "\"type\":\"later\"", "unknown_command")]
    [InlineData("\"schema\":\"worker\",\"major\":1", "\"type\":\"bind\"", "invalid_command")]
    [InlineData("\"schema\":\"worker\",\"major\":2", "\"type\":\"later\"", "incompatible_protocol")]
    [InlineData("\"schema\":\"client\",\"major\":1", "\"type\":\"later\"", "incompatible_protocol")]
    public async Task RefusedMessageGetsAnAnswerAndTheConnectionContinues(string header, string body, string code)
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        var sequence = worker.Client.NextSequence();
        await worker.Client.SendAsync(Encoding.UTF8.GetBytes(
            $$$"""{{{{header}}},"request_id":"bad","sequence":{{{sequence}}},"timeout_ms":1000,"command":{{{{body}}}}}"""));

        var answer = await worker.Client.ReceiveAsync();

        AssertFault(new FaultCode(code), answer!.Event);
        Assert.Equal("bad", answer.RequestId?.Value);
        // The next command must not look like the end of a gap.
        AssertFault(FaultCode.InvalidCommand, await worker.Client.HelloAsync());
    }

    [Fact]
    public async Task MissingCommandsAreReportedAndStaleOnesAreIgnored()
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        var stale = new CommandEnvelope(new("stale"), new(1), new(1000), new Enumerate());
        await worker.Client.SendAsync(MessageCodec.Encode(stale));
        worker.Client.NextSequence();
        var id = await worker.Client.SendAsync(new HelloCommand(WorkerSchema.Version, []));

        var gap = await worker.Client.ReceiveAsync();
        AssertFault(FaultCode.InvalidCommand, gap!.Event);
        Assert.Null(gap.RequestId);
        Assert.Equal(id, (await worker.Client.ReceiveAsync())!.RequestId);
    }

    [Fact]
    public async Task BoundWorkerKeepsItsTargetAndChecksTheGeneration()
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        AssertFault(
            FaultCode.InvalidCommand, await worker.Client.AskAsync(new Stop(Generation, new WatchSession())), Generation);
        var served = endpoint.ServeAsync(FakeEndpoint.Reply(Pid), closeAfterReply: true, Cancellation);
        var bind = new Bind(new("target-A"), Generation, table.Read(Pid).Identity);

        var bound = Assert.IsType<Bound>(await worker.Client.AskAsync(bind));
        await served;

        Assert.Equal(
            (bind.TargetId, Generation, "11.0.1", FakeEndpoint.Cookie.ToString()),
            (bound.TargetId, bound.Generation, bound.RuntimeVersion, bound.RuntimeCookie.Value));
        AssertFault(FaultCode.InvalidCommand, await worker.Client.AskAsync(bind), Generation);
        Assert.False(endpoint.HasConnection);
        AssertFault(
            FaultCode.GenerationMismatch, await worker.Client.AskAsync(new Stop(new(3), new WatchSession())), new(3));

        // This stop has no answer, because no session exists. The next answer belongs to the next command.
        await worker.Client.SendAsync(new Stop(Generation, new WatchSession()));
        AssertFault(FaultCode.InvalidCommand, await worker.Client.HelloAsync());
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task EndOfInputAndShutdownInterruptASilentTarget(bool shutdown)
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        await worker.Client.SendAsync(new Enumerate(new ProcessId(Pid)));
        await using var target = await endpoint.AcceptAsync(Cancellation);
        await target.ReadExactlyAsync(new byte[20], Cancellation);

        if (shutdown)
        {
            await worker.Client.SendAsync(new Shutdown());
        }
        else
        {
            await worker.Input.DisposeAsync();
        }

        Assert.Equal(WorkerLoop.Success, await worker.WaitForExitAsync());
        // Without the interruption, the worker would first report that the target did not answer.
        Assert.Null(await worker.Client.ReceiveAsync());
        await FakeEndpoint.WaitForCloseAsync(target, Cancellation);
        Assert.Empty(worker.Log);
    }

    [Theory]
    [InlineData(new byte[] { 9, 0 })]
    [InlineData(new byte[] { 9, 0, 0, 0, 1 })]
    [InlineData(new byte[] { 0, 0, 0, 0 })]
    [InlineData(new byte[] { 1, 0, 16, 0 })]
    public async Task FrameErrorEndsTheWorkerWithAFailure(byte[] bytes)
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        await worker.Input.WriteAsync(bytes, Cancellation);
        await worker.Input.DisposeAsync();

        Assert.Equal(WorkerLoop.ConnectionFailed, await worker.WaitForExitAsync());
        Assert.Null(await worker.Client.ReceiveAsync());
    }

    [Fact]
    public async Task EngineThatDoesNotWaitForAnswersLosesTheConnection()
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        await worker.Client.SendAsync(new Enumerate(new ProcessId(Pid)));
        await using var target = await endpoint.AcceptAsync(Cancellation);
        for (var command = 0; command < 17; command++)
        {
            await worker.Client.SendAsync(new Enumerate());
        }

        Assert.Equal(WorkerLoop.ConnectionFailed, await worker.WaitForExitAsync());
    }

    [Fact]
    public async Task ShortTimeoutStillGivesTheList()
    {
        await using var worker = await InProcessWorker.StartAsync(table);
        var served = endpoint.ServeAsync([], closeAfterReply: false, Cancellation);

        // This is less than the limit for one probe.
        var list = Assert.IsType<Enumerated>(await worker.Client.AskAsync(new Enumerate(), timeoutMs: 1900));

        Assert.Equal(FaultCode.TimedOut, Assert.IsType<UnavailableProbe>(Assert.Single(list.Processes).Probe).Code);
        await served;
    }

    [Fact]
    public async Task SlowOperatingSystemIsATimeout()
    {
        using var release = new ManualResetEventSlim();
        table.OnRead = _ =>
        {
            release.Wait(Cancellation);
            throw new RefusedException(Refusal.Exited);
        };
        await using var worker = await InProcessWorker.StartAsync(table);

        AssertFault(FaultCode.TimedOut, await worker.Client.AskAsync(new Enumerate(), timeoutMs: 100));
        release.Set();
    }

    [Fact]
    public async Task DefectIsReportedWithoutItsText()
    {
        table.OnRead = _ => throw new InvalidOperationException("secret");
        await using var worker = await InProcessWorker.StartAsync(table);

        AssertFault(FaultCode.Internal, await worker.Client.AskAsync(new Enumerate()));
        Assert.Contains(nameof(InvalidOperationException), worker.Log);
        Assert.DoesNotContain("secret", worker.Log + Encoding.UTF8.GetString(worker.Client.Received));
    }

    /// <summary>The frame reader refuses an answer above the frame limit.</summary>
    [Fact]
    public async Task LargestListFitsInOneFrame()
    {
        var longestId = new string('a', 64);
        var longest = TargetExaminerTests.AllRefusals.MaxBy(refusal => refusal.Message.Length)!;
        var many = new TestProcessTable([.. Enumerable.Range(1_000_000, 600).Reverse()])
        {
            OnRead = pid => new OsProcess(
                new(new(longestId), new(pid), new(longestId)),
                string.Concat(Enumerable.Repeat("😀", 100)), [table.WorkerUserId], false),
            OnEndpoint = _ => throw new RefusedException(longest),
        };
        await using var worker = await InProcessWorker.StartAsync(many);

        var list = Assert.IsType<Enumerated>(await worker.Client.AskAsync(new Enumerate()));

        Assert.Equal(Enumerable.Range(1_000_000, 512), list.Processes.Select(entry => (int)entry.Process.Pid.Value));
        Assert.Equal(new Count(88), list.Omitted);
        Assert.All(list.Processes, entry => Assert.Equal(128, entry.Name.Length));
    }

    private static void AssertFault(FaultCode code, Event answer, TargetGeneration? generation = null)
    {
        var fault = Assert.IsType<Fault>(answer);
        Assert.Equal((code, generation), (fault.Code, fault.Generation));
    }
}
