using System.Reflection;

namespace Overclock.Collector.Tests;

/// <summary>The files in <c>contracts/</c>, which the Rust tests also read.</summary>
internal static class Contracts
{
    private static readonly string Root = typeof(Contracts).Assembly
        .GetCustomAttributes<AssemblyMetadataAttribute>()
        .Single(attribute => attribute.Key == "Contracts").Value!;

    public static byte[] Read(string path) => File.ReadAllBytes(Path.Combine(Root, path));
}
