using System.Reflection;

namespace Overclock.Collector;

public static class CommandLine
{
    private const int UsageError = 2;

    public static string Version { get; } =
        typeof(CommandLine).Assembly
            .GetCustomAttribute<AssemblyInformationalVersionAttribute>()!
            .InformationalVersion;

    /// <summary>Runs the worker and returns its exit code. Only requested output goes to <paramref name="output"/>.</summary>
    public static int Run(IReadOnlyList<string> args, TextWriter output, TextWriter error)
    {
        if (args is ["--version"])
        {
            output.WriteLine($"overclock-collector {Version}");
            return 0;
        }

        error.WriteLine("usage: Overclock.Collector --version");
        return UsageError;
    }
}
