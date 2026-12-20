using System.Globalization;
using Overclock.Fixtures;

const int UsageError = 2;
const int LifetimeExpired = 3;

var ignoreStop = false;
var noReady = false;
var lifetime = TimeSpan.FromMinutes(5);
for (var i = 0; i < args.Length; i++)
{
    if (args[i] == "--ignore-stop")
    {
        ignoreStop = true;
    }
    else if (args[i] == "--no-ready")
    {
        noReady = true;
    }
    else if (args[i] == "--max-seconds" && i + 1 < args.Length
        && int.TryParse(args[i + 1], NumberStyles.None, CultureInfo.InvariantCulture, out var seconds)
        && seconds is > 0 and <= 3600)
    {
        lifetime = TimeSpan.FromSeconds(seconds);
        i++;
    }
    else if (args[i] == "--label" && i + 1 < args.Length)
    {
        i++;
    }
    else
    {
        Console.Error.WriteLine("usage: Overclock.Fixtures.Workload [--max-seconds <1-3600>] [--ignore-stop] [--no-ready] [--label <text>]");
        return UsageError;
    }
}

// The process ends without help when its owner forgets it.
using var expiry = new Timer(
    _ =>
    {
        Console.Error.WriteLine($"The lifetime of {lifetime.TotalSeconds} s expired.");
        Environment.Exit(LifetimeExpired);
    },
    null, lifetime, Timeout.InfiniteTimeSpan);

using var stop = new CancellationTokenSource();
var input = new Thread(() =>
{
    // The input also ends when the owner of the pipe exits, for example after SIGKILL.
    while (Console.ReadLine() is { } line && line != "stop")
    {
    }

    if (!ignoreStop)
    {
        stop.Cancel();
    }
})
{
    IsBackground = true,
    Name = "stop signal",
};
input.Start();

var ready = ReadySignal.Create();
BusyWork.HotPath();
BusyWork.SleepPhase();
if (!noReady)
{
    Console.WriteLine(JsonLine.Write(ready));
}

long cycles = 1;
while (!stop.IsCancellationRequested)
{
    BusyWork.HotPath();
    BusyWork.SleepPhase();
    cycles++;
}

Console.WriteLine(JsonLine.Write(new StoppedSignal(ready.Instance, cycles)));
return 0;
