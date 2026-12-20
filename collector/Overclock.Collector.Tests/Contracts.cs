using System.Reflection;

namespace Overclock.Collector.Tests;

/// <summary>The files in <c>contracts/</c>, which the Rust tests also read.</summary>
internal static class Contracts
{
    private static readonly string Root = typeof(Contracts).Assembly
        .GetCustomAttributes<AssemblyMetadataAttribute>()
        .Single(attribute => attribute.Key == "Contracts").Value!;

    public static byte[] Read(string path) => File.ReadAllBytes(Path.Combine(Root, path));

    /// <summary>Returns the names in a directory. An absent or empty directory is an error.</summary>
    public static string[] List(string directory)
    {
        var names = Directory.EnumerateFileSystemEntries(Path.Combine(Root, directory))
            .Select(path => Path.GetFileName(path)!)
            .Order(StringComparer.Ordinal)
            .ToArray();
        return names.Length > 0 ? names : throw new InvalidOperationException($"{directory} has no fixture.");
    }
}
