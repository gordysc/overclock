using Overclock.Collector;
using Overclock.Collector.Targets;
using Overclock.Collector.Worker;

if (args is not ["worker"])
{
    return CommandLine.Run(args, Console.Out, Console.Error);
}

// Standard output carries frames only, so other text must not reach it.
var output = Console.OpenStandardOutput();
Console.SetOut(Console.Error);
try
{
    return await WorkerLoop.RunAsync(Console.OpenStandardInput(), output, Console.Error, new LinuxProcessTable());
}
catch (Exception error)
{
    // The default handler writes the message, which can repeat data of the target.
    Console.Error.WriteLine($"The worker failed: {error.GetType().Name}.");
    return WorkerLoop.ConnectionFailed;
}
