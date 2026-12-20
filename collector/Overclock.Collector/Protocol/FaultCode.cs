using System.Buffers;
using System.Collections.Frozen;
using System.Text.Json.Serialization;

namespace Overclock.Collector.Protocol;

/// <summary>
/// The stable code of a <see cref="Fault"/> or of an <see cref="UnavailableProbe"/>. The set is open, so a code
/// from a newer peer keeps its text and is not <see cref="IsKnown"/>.
/// </summary>
[JsonConverter(typeof(TextConverter<FaultCode>))]
public readonly record struct FaultCode(string Value) : IText<FaultCode>
{
    public static readonly FaultCode TargetExited = new("target_exited");
    public static readonly FaultCode DiagnosticsDisabledOrUnavailable = new("diagnostics_disabled_or_unavailable");
    public static readonly FaultCode AccessDenied = new("access_denied");
    public static readonly FaultCode TargetExcluded = new("target_excluded");
    public static readonly FaultCode RuntimeUnsupported = new("runtime_unsupported");
    public static readonly FaultCode SessionBusy = new("session_busy");
    public static readonly FaultCode IncompatibleProtocol = new("incompatible_protocol");
    public static readonly FaultCode UnknownCommand = new("unknown_command");
    public static readonly FaultCode InvalidCommand = new("invalid_command");
    public static readonly FaultCode GenerationMismatch = new("generation_mismatch");
    public static readonly FaultCode TimedOut = new("timed_out");
    public static readonly FaultCode Internal = new("internal");

    /// <summary>The codes that this version knows.</summary>
    public static readonly FrozenSet<FaultCode> Known =
    [
        TargetExited, DiagnosticsDisabledOrUnavailable, AccessDenied, TargetExcluded, RuntimeUnsupported,
        SessionBusy, IncompatibleProtocol, UnknownCommand, InvalidCommand, GenerationMismatch, TimedOut, Internal,
    ];

    public static SearchValues<char> Allowed => Text.NameCharacters;

    public string Value { get; } = Text.Check<FaultCode>(Value);

    public bool IsKnown => Known.Contains(this);

    public static FaultCode Create(string value) => new(value);
}
