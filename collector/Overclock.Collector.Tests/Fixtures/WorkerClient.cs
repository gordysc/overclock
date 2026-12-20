using System.IO.Pipelines;
using Overclock.Collector.Protocol;
using Overclock.Collector.Targets;
using Overclock.Collector.Worker;
using Xunit;

namespace Overclock.Collector.Tests.Fixtures;

/// <summary>The engine side of a connection. It checks the order and the request ID of each answer.</summary>
internal sealed class WorkerClient(Stream input, Stream output)
{
    private static readonly TimeSpan Deadline = TimeSpan.FromSeconds(60);

    private readonly MemoryStream received = new();
    private long sent;
    private long answers;

    private static CancellationToken Cancellation => TestContext.Current.CancellationToken;

    /// <summary>The bytes of all answers.</summary>
    public byte[] Received => received.ToArray();

    public async Task<Event> AskAsync(Command command, int timeoutMs = 30_000)
    {
        var id = await SendAsync(command, timeoutMs);
        var answer = await ReceiveAsync();
        Assert.Equal(id, answer!.RequestId);
        return answer.Event;
    }

    public Task<Event> HelloAsync() => AskAsync(new HelloCommand(WorkerSchema.Version, []));

    public async Task<RequestId> SendAsync(Command command, int timeoutMs = 30_000)
    {
        var id = new RequestId($"req_{++sent}");
        await SendAsync(MessageCodec.Encode(new CommandEnvelope(id, new(sent), new(timeoutMs), command)));
        return id;
    }

    public Task SendAsync(byte[] payload) => Frames.WriteAsync(input, payload, Cancellation).WaitAsync(Deadline);

    /// <summary>Returns the next event, or null when the worker closed its output.</summary>
    public async Task<EventEnvelope?> ReceiveAsync()
    {
        var payload = await Frames.ReadAsync(output, Cancellation).WaitAsync(Deadline);
        if (payload is null)
        {
            return null;
        }

        received.Write(payload);
        var envelope = MessageCodec.DecodeEvent(payload);
        Assert.Equal(new Sequence(++answers), envelope.Sequence);
        return envelope;
    }

    /// <summary>Counts a command that the test sends as bytes.</summary>
    public long NextSequence() => ++sent;
}

/// <summary>A worker loop in the test process, with a replaceable process table.</summary>
internal sealed class InProcessWorker : IAsyncDisposable
{
    private readonly Pipe commands = new();
    private readonly Pipe events = new();
    private readonly StringWriter log = new();
    private readonly Task<int> exit;

    public InProcessWorker(IProcessTable table)
    {
        Input = commands.Writer.AsStream();
        Client = new WorkerClient(Input, events.Reader.AsStream());
        exit = RunAsync(table);
    }

    /// <summary>The input of the worker. Disposal is the end of the input.</summary>
    public Stream Input { get; }

    public WorkerClient Client { get; }

    public string Log => log.ToString();

    public static async Task<InProcessWorker> StartAsync(IProcessTable table)
    {
        var worker = new InProcessWorker(table);
        Assert.IsType<HelloEvent>(await worker.Client.HelloAsync());
        return worker;
    }

    public Task<int> WaitForExitAsync()
        => exit.WaitAsync(TimeSpan.FromSeconds(60), TestContext.Current.CancellationToken);

    public async ValueTask DisposeAsync()
    {
        await Input.DisposeAsync();
        await exit.WaitAsync(TimeSpan.FromSeconds(60));
    }

    private async Task<int> RunAsync(IProcessTable table)
    {
        var code = await WorkerLoop.RunAsync(
            commands.Reader.AsStream(), events.Writer.AsStream(), TextWriter.Synchronized(log), table);
        await events.Writer.CompleteAsync();
        return code;
    }
}
