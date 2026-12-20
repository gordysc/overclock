using System.Diagnostics;
using System.Threading.Channels;
using Overclock.Collector.Protocol;
using Overclock.Collector.Targets;

namespace Overclock.Collector.Worker;

/// <summary>
/// Answers the commands of one engine, one at a time and in order. A separate reader sees the end of the input while a
/// command runs, so a target that does not answer cannot keep the worker alive.
/// </summary>
internal sealed class WorkerLoop
{
    public const int Success = 0;
    public const int ConnectionFailed = 1;

    /// <summary>The limit of the contract. 512 entries of the largest size fit in one frame.</summary>
    private const int MaxListedProcesses = 512;

    /// <summary>The engine waits for each answer, so a full queue is a defect of the engine.</summary>
    private const int MaxQueuedCommands = 16;

    private static readonly Capabilities Own = new(WorkerSchema.Version, []);

    private readonly Stream input;
    private readonly Stream output;
    private readonly TextWriter log;
    private readonly IProcessTable table;
    private readonly TargetExaminer examiner;
    private readonly CancellationTokenSource closing = new();
    private readonly Channel<Received> queue = Channel.CreateBounded<Received>(MaxQueuedCommands);

    private readonly Lock closeLock = new();
    private bool closed;
    private int exitCode = Success;
    private long sent;
    private volatile bool greeted;
    private TargetGeneration? bound;

    private WorkerLoop(Stream input, Stream output, TextWriter log, IProcessTable table)
    {
        this.input = input;
        this.output = output;
        this.log = log;
        this.table = table;
        examiner = new TargetExaminer(table);
    }

    /// <summary>Runs until the engine closes the input or sends a shutdown, and returns the exit code.</summary>
    /// <param name="log">Gets fixed text only, because an exception can repeat data of the target.</param>
    public static Task<int> RunAsync(Stream input, Stream output, TextWriter log, IProcessTable table)
        => new WorkerLoop(input, output, log, table).RunAsync();

    private async Task<int> RunAsync()
    {
        _ = Task.Run(ReadCommandsAsync);
        try
        {
            await foreach (var received in queue.Reader.ReadAllAsync(closing.Token))
            {
                await HandleAsync(received);
            }
        }
        catch (OperationCanceledException) when (closing.IsCancellationRequested)
        {
        }
        catch (IOException)
        {
            Close(ConnectionFailed, "The engine closed the output.");
        }

        return exitCode;
    }

    private async Task ReadCommandsAsync()
    {
        var tracker = new SequenceTracker();
        try
        {
            while (await Frames.ReadAsync(input, closing.Token) is { } payload)
            {
                var received = Decode(payload);
                var order = received.Sequence is { } sequence ? tracker.Observe(sequence, null).Order : Order.Contiguous;
                if (order == Order.Stale)
                {
                    continue;
                }

                // A shutdown does not wait for the command that runs. Before the hello, the queue refuses it.
                if (greeted && received.Command?.Command is Shutdown)
                {
                    break;
                }

                if (!queue.Writer.TryWrite(received with { IsAfterGap = order != Order.Contiguous }))
                {
                    Close(ConnectionFailed, "The engine sent too many commands.");
                    return;
                }
            }

            Close(Success);
        }
        catch (OperationCanceledException)
        {
        }
        catch (IOException)
        {
            // After a frame error, the start of the next frame is unknown.
            Close(ConnectionFailed, "The input does not hold a valid frame.");
        }
        catch (Exception error)
        {
            Close(ConnectionFailed, $"The reader failed: {error.GetType().Name}.");
        }
    }

    private static Received Decode(byte[] payload)
    {
        var time = Stopwatch.GetTimestamp();
        try
        {
            var command = MessageCodec.DecodeCommand(payload);
            return new Received(command, null, command.RequestId, command.Sequence, time);
        }
        catch (MessageException error)
        {
            return new Received(null, error.Error, error.RequestId, error.Sequence, time);
        }
    }

    private async Task HandleAsync(Received received)
    {
        if (received.IsAfterGap)
        {
            await SendAsync(new Fault(FaultCode.InvalidCommand, "Commands before this one are missing."), null);
        }

        if (received.Command is not { } envelope)
        {
            await SendAsync(ToFault(received.Error), received.RequestId);
            return;
        }

        var answer = await AnswerAsync(envelope, received.Time);
        if (answer is Bound target)
        {
            bound = target.Generation;
        }

        if (answer is not null)
        {
            await SendAsync(answer, envelope.RequestId);
        }

        greeted |= answer is HelloEvent;
    }

    /// <summary>Returns the answer within the timeout of the command, or null when the command has none.</summary>
    private async Task<Event?> AnswerAsync(CommandEnvelope envelope, long receivedAt)
    {
        var generation = envelope.Command.GetGeneration();
        var left = TimeSpan.FromMilliseconds(envelope.TimeoutMs.Value) - Stopwatch.GetElapsedTime(receivedAt);
        left = left > TimeSpan.Zero ? left : TimeSpan.Zero;

        // The wait for the runtimes ends earlier, so that the answer about the other processes is still in time.
        using var deadline = new CancellationTokenSource(left * 0.75);
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(closing.Token);
        timeout.CancelAfter(left);
        try
        {
            // A read of the operating system has no cancellation, so this method can return before the work ends.
            return await Task.Run(() => ExecuteAsync(envelope.Command, deadline.Token, timeout.Token), timeout.Token)
                .WaitAsync(timeout.Token);
        }
        catch (RefusedException error)
        {
            return new Fault(error.Refusal.Code, error.Refusal.Message, generation);
        }
        catch (OperationCanceledException) when (!closing.IsCancellationRequested)
        {
            return new Fault(FaultCode.TimedOut, "The worker did not finish the command in time. Try again.", generation);
        }
        catch (Exception error) when (error is not OperationCanceledException)
        {
            log.WriteLine($"A command failed: {error.GetType().Name}.");
            return new Fault(FaultCode.Internal, "The worker has a defect. Report it to Overclock.", generation);
        }
    }

    private async Task<Event?> ExecuteAsync(Command command, CancellationToken deadline, CancellationToken cancellation)
    {
        switch (command)
        {
            case HelloCommand hello when !greeted:
                return Own.Negotiate(new Capabilities(hello.Version, hello.Features)) is null
                    ? new Fault(FaultCode.IncompatibleProtocol, "The engine and the worker have different major versions.")
                    : new HelloEvent(Own.Version, Own.Features);
            case HelloCommand:
                return Invalid("The connection already has a hello.");
            case not null when !greeted:
                return Invalid("The first command must be a hello.");
            case Enumerate { Pid: null }:
                return ToEvent(await examiner.ListAsync(deadline, cancellation));
            case Enumerate { Pid: { } pid }:
                return ToEvent([await examiner.ExamineAsync((int)pid.Value, null, deadline, cancellation)]);
            case Bind when bound is not null:
                return Invalid("The worker already has a target.");
            case Bind bind:
                return await BindAsync(bind, deadline, cancellation);
            case Stop when bound is null:
                return Invalid("The worker has no target.");
            case Stop stop:
                // No command starts a session yet, so each session already stopped.
                return stop.Generation == bound
                    ? null
                    : new Fault(
                        FaultCode.GenerationMismatch, "The worker has another generation of the target.", stop.Generation);
            default:
                // The reader decoded this shutdown before the worker answered the hello.
                Close(Success);
                return null;
        }

        Fault Invalid(string message) => new(FaultCode.InvalidCommand, message, command.GetGeneration());
    }

    private async Task<Event> BindAsync(Bind bind, CancellationToken deadline, CancellationToken cancellation)
    {
        var examination = await examiner.ExamineAsync((int)bind.Process.Pid.Value, bind.Process, deadline, cancellation);
        if (examination.Runtime is not { } runtime)
        {
            throw new RefusedException(examination.Failure!);
        }

        // An exec keeps the PID and the start, but not the runtime.
        return bind.RuntimeCookie is { } cookie && cookie != runtime.Cookie
            ? throw new RefusedException(Refusal.Replaced)
            : new Bound(bind.TargetId, bind.Generation, runtime.Version, runtime.Cookie, ReadClocks());
    }

    private static Enumerated ToEvent(IReadOnlyList<Examination> examinations)
        => new(
            [.. examinations.Take(MaxListedProcesses).Select(examination => new DiscoveredProcess(
                examination.Process.Identity,
                DisplayName.Create(examination),
                examination.Runtime is { } runtime
                    ? new ReadyProbe(runtime.Version, runtime.Cookie)
                    : new UnavailableProbe(examination.Failure!.Code, examination.Failure.Message)))],
            new Count(Math.Max(0, examinations.Count - MaxListedProcesses)));

    private static ClockAnchor ReadClocks()
    {
        // On Linux, the stopwatch is the monotonic clock in nanoseconds since the boot.
        var before = Stopwatch.GetTimestamp();
        var utc = (DateTime.UtcNow - DateTime.UnixEpoch).Ticks * TimeSpan.NanosecondsPerTick;
        var after = Stopwatch.GetTimestamp();
        return new ClockAnchor(
            new MonotonicNanos(before), new UtcNanos(utc),
            new RelativeNanos(after - before + TimeSpan.NanosecondsPerTick));
    }

    /// <summary>Maps the decode steps of the contract. The text of the decoder can repeat the payload.</summary>
    private static Fault ToFault(MessageError? error)
        => error switch
        {
            MessageError.WrongSchema or MessageError.UnsupportedMajor
                => new(FaultCode.IncompatibleProtocol, "The worker does not support the schema of the command."),
            MessageError.UnknownType => new(FaultCode.UnknownCommand, "The worker does not know the command."),
            _ => new(FaultCode.InvalidCommand, "The command does not obey the contract."),
        };

    private async Task SendAsync(Event message, RequestId? requestId)
    {
        var payload = MessageCodec.Encode(new EventEnvelope(new Sequence(++sent), message, requestId));
        // The engine can stop reading, so also the write must end when the input ends.
        await Frames.WriteAsync(output, payload, closing.Token).WaitAsync(closing.Token);
    }

    /// <summary>Ends all work. The first reason decides the exit code.</summary>
    private void Close(int code, string? reason = null)
    {
        lock (closeLock)
        {
            if (closed)
            {
                return;
            }

            closed = true;
            exitCode = code;
            if (reason is not null)
            {
                log.WriteLine(reason);
            }
        }

        closing.Cancel();
    }

    /// <summary>A command or the reason that it is not one, and the time when its frame was complete.</summary>
    private sealed record Received(
        CommandEnvelope? Command, MessageError? Error, RequestId? RequestId, Sequence? Sequence, long Time)
    {
        public bool IsAfterGap { get; init; }
    }
}
