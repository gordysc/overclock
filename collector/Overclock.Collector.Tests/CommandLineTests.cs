using Xunit;

namespace Overclock.Collector.Tests;

public sealed class CommandLineTests
{
    private readonly StringWriter output = new();
    private readonly StringWriter error = new();

    [Fact]
    public void VersionFlagPrintsTheVersion()
    {
        var exitCode = CommandLine.Run(["--version"], output, error);

        Assert.Equal(0, exitCode);
        Assert.Equal("overclock-collector 0.1.0", output.ToString().Trim());
        Assert.Empty(error.ToString());
    }

    [Theory]
    [InlineData]
    [InlineData("--unknown")]
    public void OtherArgumentsLeaveStandardOutputEmpty(params string[] args)
    {
        var exitCode = CommandLine.Run(args, output, error);

        Assert.Equal(2, exitCode);
        Assert.Empty(output.ToString());
        Assert.StartsWith("usage:", error.ToString());
    }
}
