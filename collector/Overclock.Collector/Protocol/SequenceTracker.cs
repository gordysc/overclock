namespace Overclock.Collector.Protocol;

/// <summary>An inclusive range of messages.</summary>
public sealed record SequenceRange(Sequence First, Sequence Last);

/// <summary>What a received sequence says about the messages before it.</summary>
public enum Order
{
    /// <summary>No message is missing.</summary>
    Contiguous,

    /// <summary>The sender announced exactly the missing range.</summary>
    AnnouncedGap,

    /// <summary>Messages are missing and the sender did not announce it.</summary>
    UnannouncedGap,

    /// <summary>The sender announced a range that is not the missing one.</summary>
    MismatchedGap,

    /// <summary>The message is a duplicate or older than the last one. The receiver must ignore it.</summary>
    Stale,
}

/// <summary>The result for one message. <paramref name="Missing"/> is null when no message is missing.</summary>
public readonly record struct Observation(Order Order, SequenceRange? Missing);

/// <summary>Finds lost, repeated and reordered messages in one direction of a connection.</summary>
public sealed class SequenceTracker
{
    private long last;

    /// <summary>
    /// Records a message. <paramref name="announced"/> is the range of a gap message and null for all other
    /// messages. The tracker expects the message after <paramref name="received"/> next, also after a gap.
    /// </summary>
    public Observation Observe(Sequence received, SequenceRange? announced)
    {
        var expected = last + 1;
        if (received.Value < expected)
        {
            return new Observation(Order.Stale, null);
        }

        last = received.Value;
        var missing = received.Value == expected
            ? null
            : new SequenceRange(new Sequence(expected), new Sequence(received.Value - 1));
        var order = (missing, announced) switch
        {
            (null, null) => Order.Contiguous,
            (_, null) => Order.UnannouncedGap,
            _ => missing == announced ? Order.AnnouncedGap : Order.MismatchedGap,
        };
        return new Observation(order, missing);
    }
}
