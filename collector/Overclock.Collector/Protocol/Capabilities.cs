using System.Collections.Immutable;

namespace Overclock.Collector.Protocol;

/// <summary>
/// The version of a schema. The major version changes when an older peer cannot read the messages. The minor
/// version changes when the schema gets optional parts.
/// </summary>
public sealed record ProtocolVersion(uint Major, uint Minor);

/// <summary>What one peer can do, or what both peers can do after <see cref="Negotiate"/>.</summary>
public sealed record Capabilities(ProtocolVersion Version, ImmutableSortedSet<Feature> Features)
{
    /// <summary>
    /// Returns the lower minor version and the common features, or null when the major versions differ. Both peers
    /// get the same result. A peer must not send an optional part that the result does not cover.
    /// </summary>
    public Capabilities? Negotiate(Capabilities theirs)
        => Version.Major == theirs.Version.Major
            ? new Capabilities(
                Version with { Minor = Math.Min(Version.Minor, theirs.Version.Minor) },
                Features.Intersect(theirs.Features))
            : null;
}
