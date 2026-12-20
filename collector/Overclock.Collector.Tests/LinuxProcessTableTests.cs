using System.Text;
using Overclock.Collector.Protocol;
using Overclock.Collector.Targets;
using Overclock.Collector.Tests.Fixtures;
using Xunit;

namespace Overclock.Collector.Tests;

public sealed class LinuxProcessTableTests
{
    private const string FieldsToStart = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 8234567 20 21";

    [Theory]
    [InlineData("dotnet")]
    [InlineData("a) Z 1 (b")]
    [InlineData(") S 1 2 3")]
    [InlineData("two words\nand a line")]
    [InlineData("")]
    public void NameInStatCannotMoveTheOtherFields(string name)
        => Assert.Equal((name, new StartId("8234567")), LinuxProcessTable.ParseStat($"4711 ({name}) {FieldsToStart}"));

    [Theory]
    [InlineData('Z')]
    [InlineData('X')]
    public void DeadProcessIsAnExit(char state)
    {
        var error = Assert.Throws<RefusedException>(
            () => LinuxProcessTable.ParseStat($"4711 (dotnet) {state}{FieldsToStart[1..]}"));
        Assert.Equal(Refusal.Exited, error.Refusal);
    }

    [Theory]
    [InlineData("4711", false)]
    [InlineData("4711\t1", true)]
    public void StatusGivesTheUsersAndTheNamespace(string pids, bool isInContainer)
    {
        var status = $"Name:\tx\\nUid:\t0\t0\t0\t0\nUmask:\t0022\nUid:\t1000\t1001\t1002\t1003\nNSpid:\t{pids}\nNSsid:\t1\t1\n";
        var (userIds, container) = LinuxProcessTable.ParseStatus(status);
        Assert.Equal([1000u, 1001u, 1002u], userIds);
        Assert.Equal(isInContainer, container);
    }

    [Theory]
    [InlineData("", "/tmp")]
    [InlineData("HOME=/home/a\0", "/tmp")]
    [InlineData("TMPDIR=\0", "/tmp")]
    [InlineData("TMPDIR=/var/tmp/\0", "/var/tmp/")]
    [InlineData("A=1\0TMPDIR=/first\0TMPDIR=/second\0", "/first")]
    [InlineData("OLD_TMPDIR=/no\0A=TMPDIR=/no\0tmpdir=/no\0TMPDIR=/yes\0", "/yes")]
    [InlineData("TMPDIR=/größe\0", "/größe")]
    public void TemporaryDirectoryHasTheRulesOfTheRuntime(string environment, string expected)
        => Assert.Equal(expected, Find(Encoding.UTF8.GetBytes(environment)));

    [Fact]
    public void TemporaryDirectoryCanCrossTheReadBuffer()
    {
        for (var padding = 4080; padding < 4100; padding++)
        {
            Assert.Equal("/x/y", Find(Encoding.UTF8.GetBytes($"A={new string('a', padding)}\0TMPDIR=/x/y\0")));
        }
    }

    public static TheoryData<byte[]> BadDirectories =>
    [
        "relative"u8.ToArray(),
        new byte[] { (byte)'/', 0xFF, 0xFE },
        Encoding.UTF8.GetBytes("/" + new string('a', 107)),
        Encoding.UTF8.GetBytes("/" + new string('a', 100_000)),
    ];

    [Theory]
    [MemberData(nameof(BadDirectories))]
    public void DirectoryWithoutAPossibleEndpointIsRefused(byte[] directory)
    {
        var error = Assert.Throws<RefusedException>(() => Find([.. "TMPDIR="u8, .. directory, 0]));
        Assert.Equal(Refusal.BadDirectory, error.Refusal);
    }

    [Fact]
    public async Task RealFixtureIsPublishedAndHasItsEndpoint()
    {
        await using var workload = await WorkloadFixture.StartAsync(TestContext.Current.CancellationToken);
        var table = new LinuxProcessTable();

        // This test reads the list only. It connects to no process.
        Assert.Contains(workload.Process.Pid, table.GetPublished());

        var process = table.Read(workload.Process.Pid);
        Assert.Equal(workload.Process.Pid, process.Identity.Pid.Value);
        Assert.Equal([table.WorkerUserId, table.WorkerUserId, table.WorkerUserId], process.UserIds);
        Assert.Equal(
            [table.GetEndpointPath(process)],
            Directory.GetFiles(workload.TemporaryDirectory, "dotnet-diagnostic-*"));
    }

    private static string Find(byte[] environment)
        => LinuxProcessTable.FindTemporaryDirectory(new MemoryStream(environment));
}
